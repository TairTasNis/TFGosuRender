use crate::beatmap::{OsuObjectKind, ProcessedBeatmap};
use crate::simulation::{ObjectOutcome, SimulationResult};
use crate::skin::SkinPackage;
use anyhow::{Context, Result};
use rosu_map::section::hit_objects::hit_samples::{HitSampleInfo, HitSampleInfoName, SampleBank};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

#[derive(Debug, Clone)]
pub struct AudioRenderOptions {
    pub music_volume: f32,
    pub hitsound_volume: f32,
    pub ignore_beatmap_hitsounds: bool,
    pub play_combobreak: bool,
    pub play_applause: bool,
}

impl Default for AudioRenderOptions {
    fn default() -> Self {
        Self {
            music_volume: 0.65,
            hitsound_volume: 0.85,
            ignore_beatmap_hitsounds: false,
            play_combobreak: true,
            play_applause: true,
        }
    }
}

/// Decodes any audio file (wav/ogg/mp3) to stereo 48kHz f32 PCM via ffmpeg (fastest & handles all encodings/rates/resampling reliably)
fn decode_audio_to_f32_ffmpeg(input_path: &Path, clock_rate: f64, pitch_shift: bool) -> Result<Vec<f32>> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i"]);
    cmd.arg(input_path);

    if (clock_rate - 1.0).abs() > 0.001 {
        if pitch_shift {
            // Nightcore style: change sample rate then resample to 48000
            let sr = (SAMPLE_RATE as f64 * clock_rate).round() as u32;
            cmd.args(["-af", &format!("asetrate={sr},aresample={SAMPLE_RATE}")]);
        } else {
            // DoubleTime/HalfTime style: tempo change preserving pitch
            let mut filters = Vec::new();
            let mut r = clock_rate;
            while r > 2.0 {
                filters.push("atempo=2.0".to_string());
                r /= 2.0;
            }
            while r < 0.5 {
                filters.push("atempo=0.5".to_string());
                r /= 0.5;
            }
            filters.push(format!("atempo={r:.6}"));
            cmd.args(["-af", &filters.join(",")]);
        }
    }

    cmd.args([
        "-f", "f32le",
        "-acodec", "pcm_f32le",
        "-ac", "2",
        "-ar", "48000",
        "pipe:1",
    ]);

    let out = cmd.output().context("Failed to execute ffmpeg for audio decode")?;
    if !out.status.success() {
        anyhow::bail!(
            "ffmpeg audio decode failed for {}: {}",
            input_path.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let mut samples = Vec::with_capacity(out.stdout.len() / 4);
    for chunk in out.stdout.chunks_exact(4) {
        samples.push(f32::from_le_bytes(chunk.try_into().unwrap()));
    }
    Ok(samples)
}

fn decode_bytes_to_f32(bytes: &[u8], hint_ext: &str) -> Option<Vec<f32>> {
    // Try symphonia first for WAV/OGG/MP3 in-memory fast decoding, fallback to ffmpeg temp file if needed
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let cursor = std::io::Cursor::new(bytes.to_vec());
    let mss = MediaSourceStream::new(Box::new(cursor), Default::default());
    let mut hint = Hint::new();
    if !hint_ext.is_empty() {
        hint.with_extension(hint_ext);
    }

    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .ok()?;
    let mut format = probed.format;
    let track = format.default_track()?;
    let track_id = track.id;
    let src_rate = track.codec_params.sample_rate.unwrap_or(44100);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .ok()?;

    let mut stereo_src: Vec<f32> = Vec::new();
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track_id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else {
            continue;
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count();
        let mut sbuf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sbuf.copy_interleaved_ref(decoded);
        let raw = sbuf.samples();
        if ch == 1 {
            for &s in raw {
                stereo_src.push(s);
                stereo_src.push(s);
            }
        } else if ch >= 2 {
            for frame in raw.chunks_exact(ch) {
                stereo_src.push(frame[0]);
                stereo_src.push(frame[1]);
            }
        }
    }

    if stereo_src.is_empty() {
        return None;
    }
    if src_rate == SAMPLE_RATE {
        return Some(stereo_src);
    }

    // Linear resample from src_rate -> 48000 Hz
    let src_frames = stereo_src.len() / 2;
    let dst_frames = ((src_frames as f64) * (SAMPLE_RATE as f64) / (src_rate as f64)).round() as usize;
    let mut resampled = Vec::with_capacity(dst_frames * 2);
    let ratio = src_rate as f64 / SAMPLE_RATE as f64;
    for i in 0..dst_frames {
        let src_pos = (i as f64) * ratio;
        let idx = src_pos.floor() as usize;
        let frac = (src_pos - idx as f64) as f32;
        let idx0 = idx.min(src_frames.saturating_sub(1));
        let idx1 = (idx + 1).min(src_frames.saturating_sub(1));
        let l = stereo_src[idx0 * 2] * (1.0 - frac) + stereo_src[idx1 * 2] * frac;
        let r = stereo_src[idx0 * 2 + 1] * (1.0 - frac) + stereo_src[idx1 * 2 + 1] * frac;
        resampled.push(l);
        resampled.push(r);
    }
    Some(resampled)
}

struct SampleCache<'a> {
    skin: &'a SkinPackage,
    ignore_beatmap_hitsounds: bool,
    beatmap_audio_files: HashMap<String, PathBuf>,
    decoded: HashMap<String, Option<Vec<f32>>>,
}

impl<'a> SampleCache<'a> {
    fn new(skin: &'a SkinPackage, beatmap_dir: &Path, ignore_beatmap_hitsounds: bool) -> Self {
        let mut beatmap_audio_files = HashMap::new();
        if let Ok(entries) = std::fs::read_dir(beatmap_dir) {
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_file() {
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                            let el = ext.to_ascii_lowercase();
                            if matches!(el.as_str(), "wav" | "ogg" | "mp3") {
                                beatmap_audio_files.insert(stem.to_ascii_lowercase(), p);
                            }
                        }
                    }
                }
            }
        }
        Self {
            skin,
            ignore_beatmap_hitsounds,
            beatmap_audio_files,
            decoded: HashMap::new(),
        }
    }

    fn load_sample_by_name(&mut self, name: &str, check_beatmap: bool) -> Option<&[f32]> {
        let key = format!("{check_beatmap}:{name}");
        if !self.decoded.contains_key(&key) {
            let mut data = None;
            if check_beatmap && !self.ignore_beatmap_hitsounds {
                if let Some(p) = self.beatmap_audio_files.get(&name.to_ascii_lowercase()) {
                    if let Ok(bytes) = std::fs::read(p) {
                        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                        data = decode_bytes_to_f32(&bytes, ext);
                    }
                }
            }
            if data.is_none() {
                if let Some(bytes) = self.skin.get_audio_bytes(name) {
                    data = decode_bytes_to_f32(bytes, "");
                }
            }
            self.decoded.insert(key.clone(), data);
        }
        self.decoded.get(&key).and_then(|v| v.as_deref())
    }

    fn resolve_hit_sample(&mut self, s: &HitSampleInfo) -> Option<Vec<f32>> {
        let bank_str = match s.bank {
            SampleBank::None | SampleBank::Normal => "normal",
            SampleBank::Soft => "soft",
            SampleBank::Drum => "drum",
        };
        match &s.name {
            HitSampleInfoName::File(fname) => {
                // e.g. slidertick / sliderslide / custom filename
                let stem = fname
                    .rsplit('/')
                    .next()
                    .unwrap_or(fname)
                    .split('.')
                    .next()
                    .unwrap_or(fname);
                let mut candidates = Vec::new();
                if let Some(suf) = s.suffix {
                    candidates.push(format!("{bank_str}-{stem}{suf}"));
                }
                candidates.push(format!("{bank_str}-{stem}"));
                candidates.push(stem.to_string());

                for c in candidates {
                    if let Some(buf) = self.load_sample_by_name(&c, !self.ignore_beatmap_hitsounds) {
                        return Some(buf.to_vec());
                    }
                }
                None
            }
            HitSampleInfoName::Default(def_name) => {
                let dstr = def_name.to_lowercase_str();
                // Custom sample bank (>=2) checks beatmap files first (matching LegacySkin.UseCustomSampleBanks!)
                if let Some(suf) = s.suffix {
                    let custom = format!("{bank_str}-{dstr}{suf}");
                    if let Some(buf) = self.load_sample_by_name(&custom, true) {
                        return Some(buf.to_vec());
                    }
                }
                let standard = format!("{bank_str}-{dstr}");
                if let Some(buf) = self.load_sample_by_name(&standard, false) {
                    return Some(buf.to_vec());
                }
                if let Some(buf) = self.load_sample_by_name(dstr, false) {
                    return Some(buf.to_vec());
                }
                None
            }
        }
    }
}

fn mix_into(dst: &mut [f32], start_frame: usize, src: &[f32], gain_l: f32, gain_r: f32) {
    let src_frames = src.len() / 2;
    let dst_frames = dst.len() / 2;
    let end = (start_frame + src_frames).min(dst_frames);
    if start_frame >= end {
        return;
    }
    let count = end - start_frame;
    for i in 0..count {
        dst[(start_frame + i) * 2] += src[i * 2] * gain_l;
        dst[(start_frame + i) * 2 + 1] += src[i * 2 + 1] * gain_r;
    }
}

pub fn mix_replay_audio_to_wav(
    beatmap: &ProcessedBeatmap,
    beatmap_dir: &Path,
    sim: &SimulationResult,
    skin: &SkinPackage,
    video_start_ms: f64,
    total_video_duration_ms: f64,
    end_screen_start_ms: f64,
    clock_rate: f64,
    nightcore: bool,
    opts: &AudioRenderOptions,
    out_wav_path: &Path,
) -> Result<()> {
    let total_frames = ((total_video_duration_ms / 1000.0) * (SAMPLE_RATE as f64)).ceil() as usize;
    let mut mix = vec![0.0_f32; total_frames * CHANNELS];

    // 1. Decode & mix beatmap music track (aligned with video_start_ms in real video time!)
    let music_path = beatmap_dir.join(&beatmap.audio_file);
    if music_path.is_file() {
        if let Ok(music) = decode_audio_to_f32_ffmpeg(&music_path, clock_rate, nightcore) {
            let music_frames = music.len() / 2;
            // In beatmap time `t_map`, real audio offset is `t_map / clock_rate`.
            // Video frame time `t_vid = (t_map - video_start_ms) / clock_rate`.
            // At `t_map = 0`, `t_vid = -video_start_ms / clock_rate`.
            let music_start_vid_ms = -video_start_ms / clock_rate;
            let end_fade_start_vid = (end_screen_start_ms - video_start_ms) / clock_rate;

            let start_frame_signed = ((music_start_vid_ms / 1000.0) * SAMPLE_RATE as f64).round() as i64;
            for dst_i in 0..total_frames {
                let src_i = dst_i as i64 - start_frame_signed;
                if src_i >= 0 && (src_i as usize) < music_frames {
                    let vid_ms = (dst_i as f64 / SAMPLE_RATE as f64) * 1000.0;
                    let mut vol = opts.music_volume;
                    if vid_ms >= end_fade_start_vid {
                        let fade_t = ((vid_ms - end_fade_start_vid) / 500.0).clamp(0.0, 1.0) as f32;
                        vol *= 1.0 - 0.6 * fade_t; // Soften music slightly during applause on end screen
                    }
                    let si = src_i as usize;
                    mix[dst_i * 2] += music[si * 2] * vol;
                    mix[dst_i * 2 + 1] += music[si * 2 + 1] * vol;
                }
            }
        }
    }

    let mut cache = SampleCache::new(skin, beatmap_dir, opts.ignore_beatmap_hitsounds);

    let map_to_vid_frame = |map_ms: f64| -> Option<usize> {
        let vid_ms = (map_ms - video_start_ms) / clock_rate;
        if vid_ms < 0.0 || vid_ms >= total_video_duration_ms {
            return None;
        }
        Some(((vid_ms / 1000.0) * SAMPLE_RATE as f64).round() as usize)
    };

    // 2. Hit triggers
    for trig in &sim.audio_triggers {
        let Some(frame) = map_to_vid_frame(trig.time) else {
            continue;
        };
        let pan = (trig.balance_x - 0.5) * 0.5;
        let pan_l = (1.0 - pan).clamp(0.4, 1.0);
        let pan_r = (1.0 + pan).clamp(0.4, 1.0);
        for s in &trig.samples {
            if let Some(pcm) = cache.resolve_hit_sample(s) {
                let vol = (s.volume as f32 / 100.0).clamp(0.05, 1.0) * opts.hitsound_volume * 0.7;
                mix_into(&mut mix, frame, &pcm, vol * pan_l, vol * pan_r);
            }
        }
    }

    // 3. Slider slide loops & Spinner spin loops
    for (idx, outcome) in sim.object_outcomes.iter().enumerate() {
        if let ObjectOutcome::Slider(so) = outcome {
            if let OsuObjectKind::Slider(ref sl) = beatmap.objects[idx].kind {
                if let Some(slide_s) = sl.sliding_samples.first() {
                    if let Some(pcm) = cache.resolve_hit_sample(slide_s) {
                        let pcm_frames = pcm.len() / 2;
                        if pcm_frames > 0 {
                            let vol = (slide_s.volume as f32 / 100.0).clamp(0.1, 1.0)
                                * opts.hitsound_volume
                                * 0.45;
                            for &(s_ms, e_ms) in &so.tracking_intervals {
                                let Some(f0) = map_to_vid_frame(s_ms) else { continue };
                                let f1 = map_to_vid_frame(e_ms).unwrap_or(total_frames).min(total_frames);
                                for fi in f0..f1 {
                                    let si = (fi - f0) % pcm_frames;
                                    mix[fi * 2] += pcm[si * 2] * vol;
                                    mix[fi * 2 + 1] += pcm[si * 2 + 1] * vol;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. Combo break sound
    if opts.play_combobreak {
        if let Some(cb) = cache.load_sample_by_name("combobreak", true).map(|s| s.to_vec()) {
            let vol = opts.hitsound_volume * 0.65;
            for &t in &sim.combo_break_times {
                if let Some(f) = map_to_vid_frame(t) {
                    mix_into(&mut mix, f, &cb, vol, vol);
                }
            }
        }
    }

    // 5. End screen applause sound
    if opts.play_applause {
        if let Some(app) = cache.load_sample_by_name("applause", false).map(|s| s.to_vec()) {
            if let Some(f) = map_to_vid_frame(end_screen_start_ms) {
                let vol = opts.hitsound_volume * 0.7;
                mix_into(&mut mix, f, &app, vol, vol);
            }
        }
    }

    // Soft limiter / tanh saturation to prevent clipping, then write 16-bit PCM WAV
    write_wav_i16(out_wav_path, &mix)?;
    Ok(())
}

fn write_wav_i16(path: &Path, stereo_f32: &[f32]) -> Result<()> {
    let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let data_bytes = (stereo_f32.len() * 2) as u32;
    let byte_rate = SAMPLE_RATE * (CHANNELS as u32) * 2;
    let block_align = (CHANNELS as u16) * 2;

    file.write_all(b"RIFF")?;
    file.write_all(&(36 + data_bytes).to_le_bytes())?;
    file.write_all(b"WAVE")?;
    file.write_all(b"fmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?; // PCM
    file.write_all(&(CHANNELS as u16).to_le_bytes())?;
    file.write_all(&SAMPLE_RATE.to_le_bytes())?;
    file.write_all(&byte_rate.to_le_bytes())?;
    file.write_all(&block_align.to_le_bytes())?;
    file.write_all(&16u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&data_bytes.to_le_bytes())?;

    let mut chunk_buf = Vec::with_capacity(8192);
    for &sample in stereo_f32 {
        // Soft clip above 0.95
        let s = if sample.abs() > 0.95 {
            sample.signum() * (0.95 + 0.05 * ((sample.abs() - 0.95) * 10.0).tanh())
        } else {
            sample
        };
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        chunk_buf.extend_from_slice(&v.to_le_bytes());
        if chunk_buf.len() >= 8192 {
            file.write_all(&chunk_buf)?;
            chunk_buf.clear();
        }
    }
    if !chunk_buf.is_empty() {
        file.write_all(&chunk_buf)?;
    }
    file.flush()?;
    Ok(())
}
