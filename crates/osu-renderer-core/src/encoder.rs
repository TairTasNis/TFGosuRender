use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoEncoderKind {
    Auto,
    Nvenc,
    Libx264,
    Qsv,
    Amf,
}

impl Default for VideoEncoderKind {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderCapabilities {
    pub ffmpeg_found: bool,
    pub available_h264_encoders: Vec<String>,
    pub recommended: VideoEncoderKind,
}

pub fn probe_ffmpeg_encoders() -> EncoderCapabilities {
    let out = Command::new("ffmpeg").args(["-hide_banner", "-encoders"]).output();
    let Ok(output) = out else {
        return EncoderCapabilities {
            ffmpeg_found: false,
            available_h264_encoders: Vec::new(),
            recommended: VideoEncoderKind::Libx264,
        };
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut list = Vec::new();
    for candidate in ["h264_nvenc", "h264_qsv", "h264_amf", "libx264"] {
        if text.contains(candidate) {
            list.push(candidate.to_string());
        }
    }

    // Verify nvenc actually works on this machine (not just compiled into ffmpeg)
    let nvenc_works = if list.iter().any(|s| s == "h264_nvenc") {
        Command::new("ffmpeg")
            .args([
                "-v", "error", "-f", "lavfi", "-i", "color=c=black:s=256x256:d=0.05",
                "-c:v", "h264_nvenc", "-f", "null", "-",
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        false
    };

    let recommended = if nvenc_works {
        VideoEncoderKind::Nvenc
    } else if list.iter().any(|s| s == "h264_qsv") {
        VideoEncoderKind::Qsv
    } else if list.iter().any(|s| s == "h264_amf") {
        VideoEncoderKind::Amf
    } else {
        VideoEncoderKind::Libx264
    };

    EncoderCapabilities {
        ffmpeg_found: true,
        available_h264_encoders: list,
        recommended,
    }
}

pub struct VideoEncoderPipe {
    tx: Option<Sender<Vec<u8>>>,
    recycled_frames: Receiver<Vec<u8>>,
    writer_thread: Option<JoinHandle<Result<()>>>,
    stderr_thread: Option<JoinHandle<std::io::Result<Vec<u8>>>>,
    child: Child,
}

#[derive(Debug, thiserror::Error)]
#[error("FFmpeg writer channel closed unexpectedly")]
pub(crate) struct FrameChannelClosed;

impl VideoEncoderPipe {
    pub fn spawn(
        width: u32,
        height: u32,
        fps: u32,
        wav_audio_path: Option<&Path>,
        output_mp4_path: &Path,
        encoder: VideoEncoderKind,
        cq_or_crf: u32,
    ) -> Result<Self> {
        let resolved = match encoder {
            VideoEncoderKind::Auto => probe_ffmpeg_encoders().recommended,
            other => other,
        };

        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-y",
            "-v", "warning",
            "-f", "rawvideo",
            "-pix_fmt", "rgba",
            "-s", &format!("{width}x{height}"),
            "-r", &fps.to_string(),
            "-i", "pipe:0",
        ]);

        if let Some(wav) = wav_audio_path {
            cmd.arg("-i").arg(wav);
        }

        match resolved {
            VideoEncoderKind::Nvenc => {
                cmd.args([
                    "-c:v", "h264_nvenc",
                    "-preset", "p4",
                    "-tune", "hq",
                    "-rc", "vbr",
                    "-cq", &cq_or_crf.to_string(),
                    "-b:v", "0",
                    "-maxrate", "45M",
                    "-bufsize", "90M",
                ]);
            }
            VideoEncoderKind::Qsv => {
                cmd.args([
                    "-c:v", "h264_qsv",
                    "-preset", "faster",
                    "-global_quality", &cq_or_crf.to_string(),
                ]);
            }
            VideoEncoderKind::Amf => {
                cmd.args([
                    "-c:v", "h264_amf",
                    "-quality", "quality",
                    "-qp_i", &cq_or_crf.to_string(),
                    "-qp_p", &cq_or_crf.to_string(),
                ]);
            }
            VideoEncoderKind::Libx264 | VideoEncoderKind::Auto => {
                cmd.args([
                    "-c:v", "libx264",
                    "-preset", "fast",
                    "-crf", &cq_or_crf.to_string(),
                ]);
            }
        }

        cmd.args(["-pix_fmt", "yuv420p"]);
        if wav_audio_path.is_some() {
            cmd.args(["-c:a", "aac", "-b:a", "320k", "-af", "apad", "-shortest"]);
        }
        cmd.args(["-movflags", "+faststart"]);
        cmd.arg(output_mp4_path);

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().context("Failed to spawn ffmpeg encoder process")?;
        let mut stdin = child.stdin.take().context("Failed to capture ffmpeg stdin")?;
        let mut stderr = child.stderr.take().context("Failed to capture ffmpeg stderr")?;
        let stderr_thread = std::thread::spawn(move || {
            let mut diagnostics = Vec::new();
            stderr.read_to_end(&mut diagnostics)?;
            Ok(diagnostics)
        });

        // Bound queued frames by bytes as well as count so large resolutions
        // retain enough room for GPU readback and FFmpeg's own buffers.
        let frame_bytes = width as usize * height as usize * 4;
        let queue_depth = (64 * 1024 * 1024 / frame_bytes.max(1)).clamp(1, 8);
        let (tx, rx) = bounded::<Vec<u8>>(queue_depth);
        let (recycle, recycled_frames) = bounded(queue_depth + 2);
        let writer_thread = std::thread::spawn(move || -> Result<()> {
            while let Ok(frame_bytes) = rx.recv() {
                stdin.write_all(&frame_bytes)?;
                let _ = recycle.try_send(frame_bytes);
            }
            stdin.flush()?;
            Ok(())
        });

        Ok(Self {
            tx: Some(tx),
            recycled_frames,
            writer_thread: Some(writer_thread),
            stderr_thread: Some(stderr_thread),
            child,
        })
    }

    pub(crate) fn acquire_frame(&self) -> Vec<u8> {
        self.recycled_frames.try_recv().unwrap_or_default()
    }

    pub fn send_frame(&self, rgba_bytes: Vec<u8>) -> Result<()> {
        if let Some(ref tx) = self.tx {
            tx.send(rgba_bytes).map_err(|_| FrameChannelClosed)?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        drop(self.tx.take());
        let status = self.child.wait()?;
        let writer = self.writer_thread.take().unwrap().join();
        let stderr = self.stderr_thread.take().unwrap().join()
            .map_err(|_| anyhow::anyhow!("FFmpeg diagnostics thread panicked"))??;
        if !status.success() {
            bail!(
                "FFmpeg failed with status {}: {}",
                status,
                String::from_utf8_lossy(&stderr)
            );
        }
        writer.map_err(|_| anyhow::anyhow!("FFmpeg writer thread panicked"))??;
        Ok(())
    }

    pub fn abort(self) {
        drop(self);
    }
}

impl Drop for VideoEncoderPipe {
    fn drop(&mut self) {
        if let Some(writer) = self.writer_thread.take() {
            drop(self.tx.take());
            let _ = self.child.kill();
            let _ = writer.join();
            let _ = self.child.wait();
        }
        if let Some(stderr) = self.stderr_thread.take() {
            let _ = stderr.join();
        }
    }
}
