use crate::beatmap::{ManiaObjectKind, OsuObjectKind, ProcessedBeatmap};
use crate::replay::ParsedMods;
use crate::simulation::{ManiaObjectOutcome, ObjectOutcome, SimulationResult};
use crate::skin::SkinPackage;
use anyhow::{Context, Result};
use rosu_map::section::hit_objects::hit_samples::{HitSampleInfo, HitSampleInfoName, SampleBank};
use rosu_map::section::timing_points::TimingPoint;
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

/// Decodes any audio file to stereo 48kHz f32 PCM via ffmpeg with exact pitch & tempo separation.
pub fn decode_audio_to_f32_ffmpeg(
    input_path: &Path,
    pitch_rate: f64,
    tempo_rate: f64,
) -> Result<Vec<f32>> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i"]);
    cmd.arg(input_path);

    let mut filters: Vec<String> = Vec::new();
    if (pitch_rate - 1.0).abs() > 1e-4 {
        // Resample to SAMPLE_RATE first so 44.1kHz / arbitrary tracks scale by exact pitch_rate
        let pitched_sr = (SAMPLE_RATE as f64 * pitch_rate).round().max(1000.0) as u32;
        filters.push(format!("aresample={SAMPLE_RATE}"));
        filters.push(format!("asetrate={pitched_sr}"));
        filters.push(format!("aresample={SAMPLE_RATE}"));
    }
    if (tempo_rate - 1.0).abs() > 1e-4 {
        let mut r = tempo_rate.max(0.05);
        while r > 2.0 {
            filters.push("atempo=2.0".to_string());
            r /= 2.0;
        }
        while r < 0.5 {
            filters.push("atempo=0.5".to_string());
            r /= 0.5;
        }
        filters.push(format!("atempo={r:.6}"));
    }
    if !filters.is_empty() {
        cmd.args(["-af", &filters.join(",")]);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NightcoreBeatKind {
    Finish,
    Kick,
    Clap,
    Hat,
}

/// Computes exact osu!lazer `ModNightcore.NightcoreBeatContainer` + `BeatSyncedContainer` beat triggers.
pub fn collect_nightcore_beats(beatmap: &ProcessedBeatmap, end_map_ms: f64) -> Vec<(f64, NightcoreBeatKind)> {
    let mut out = Vec::new();
    let rem = beatmap.difficulty.slider_tick_rate % 2.0;
    let play_hats = rem.abs() < 1e-4 || (rem - 2.0).abs() < 1e-4;

    let default_tp = [TimingPoint::default()];
    let tps: &[TimingPoint] = if beatmap.timing_points.is_empty() {
        &default_tp
    } else {
        &beatmap.timing_points
    };

    const DIVISOR: i32 = 2;
    const MIN_BEAT_LENGTH: f64 = 50.0;
    const BARS_PER_SEGMENT: i32 = 4;

    let mut first_beat: Option<i32> = None;
    let mut last_beat: i32 = -1;

    for (idx, tp) in tps.iter().enumerate() {
        let sec_start = if idx == 0 { 0.0 } else { tp.time.max(0.0) };
        let sec_end = tps
            .get(idx + 1)
            .map(|n| n.time)
            .unwrap_or(end_map_ms)
            .min(end_map_ms);
        if sec_end <= sec_start {
            continue;
        }

        let beats_per_bar = tp.time_signature.numerator.get() as i32;
        let segment_length = beats_per_bar * DIVISOR * BARS_PER_SEGMENT;

        let mut beat_len = tp.beat_len / DIVISOR as f64;
        if !beat_len.is_finite() || beat_len <= 0.0 {
            continue;
        }
        while beat_len < MIN_BEAT_LENGTH {
            beat_len *= 2.0;
        }

        let omit = if tp.omit_first_bar_line { 1 } else { 0 };
        let start_beat_idx =
            ((sec_start - tp.time) / beat_len) as i32 - omit - if sec_start < tp.time { 1 } else { 0 };

        let mut beat_idx = start_beat_idx;
        loop {
            let map_t = tp.time + (beat_idx + omit) as f64 * beat_len;
            if map_t >= sec_end {
                break;
            }
            if map_t >= sec_start {
                if first_beat.is_none_or(|fb| beat_idx < fb) {
                    first_beat = Some(if beat_idx < 0 {
                        0
                    } else {
                        (beat_idx / segment_length) * segment_length
                    });
                }
                if first_beat.is_some_and(|fb| beat_idx >= fb) && last_beat != beat_idx {
                    last_beat = beat_idx;
                    let beat_in_seg = beat_idx.rem_euclid(segment_length);

                    if beat_in_seg == 0 && (beat_idx > 0 || !tp.omit_first_bar_line) {
                        out.push((map_t, NightcoreBeatKind::Finish));
                    }
                    match beats_per_bar {
                        3 => match beat_in_seg % 6 {
                            0 => out.push((map_t, NightcoreBeatKind::Kick)),
                            3 => out.push((map_t, NightcoreBeatKind::Clap)),
                            _ if play_hats => out.push((map_t, NightcoreBeatKind::Hat)),
                            _ => {}
                        },
                        4 => match beat_in_seg % 4 {
                            0 => out.push((map_t, NightcoreBeatKind::Kick)),
                            2 => out.push((map_t, NightcoreBeatKind::Clap)),
                            _ if play_hats => out.push((map_t, NightcoreBeatKind::Hat)),
                            _ => {}
                        },
                        _ => {}
                    }
                }
            }
            beat_idx += 1;
        }
    }

    out
}

fn synth_nightcore_drum_fallback(kind: NightcoreBeatKind) -> Vec<f32> {
    let dur_samples = match kind {
        NightcoreBeatKind::Kick => (SAMPLE_RATE as f32 * 0.14) as usize,
        NightcoreBeatKind::Clap => (SAMPLE_RATE as f32 * 0.12) as usize,
        NightcoreBeatKind::Hat => (SAMPLE_RATE as f32 * 0.06) as usize,
        NightcoreBeatKind::Finish => (SAMPLE_RATE as f32 * 0.45) as usize,
    };
    let mut pcm = Vec::with_capacity(dur_samples * 2);
    let mut rng: u32 = 0x1234_5678;
    for i in 0..dur_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = ((rng >> 16) as f32 / 32768.0) - 1.0;
        let s = match kind {
            NightcoreBeatKind::Kick => {
                let freq = 52.0 + 115.0 * (-t * 36.0).exp();
                (std::f32::consts::TAU * freq * t).sin() * (-t * 20.0).exp() * 0.7
            }
            NightcoreBeatKind::Clap => noise * (-t * 32.0).exp() * 0.4,
            NightcoreBeatKind::Hat => noise * (-t * 75.0).exp() * 0.25,
            NightcoreBeatKind::Finish => noise * (-t * 6.5).exp() * 0.35,
        };
        pcm.push(s);
        pcm.push(s);
    }
    pcm
}

pub fn mix_replay_audio_to_wav(
    beatmap: &ProcessedBeatmap,
    beatmap_dir: &Path,
    sim: &SimulationResult,
    skin: &SkinPackage,
    video_start_ms: f64,
    total_video_duration_ms: f64,
    end_screen_start_ms: f64,
    mods: &ParsedMods,
    opts: &AudioRenderOptions,
    out_wav_path: &Path,
) -> Result<()> {
    let clock_rate = mods.clock_rate;
    let (pitch_rate, tempo_rate) = mods.rate_pitch_and_tempo();
    let total_frames = ((total_video_duration_ms / 1000.0) * (SAMPLE_RATE as f64)).ceil() as usize;
    let mut mix = vec![0.0_f32; total_frames * CHANNELS];

    // 1. Decode & mix beatmap music track (aligned with video_start_ms in real video time!)
    let mut track_end_ms = None;
    if let Some(music_path) = crate::beatmap::resolve_asset_path(beatmap_dir, &beatmap.audio_file) {
        if let Ok(music) = decode_audio_to_f32_ffmpeg(&music_path, pitch_rate, tempo_rate) {
            let music_frames = music.len() / 2;
            track_end_ms = Some(music_frames as f64 / SAMPLE_RATE as f64 * 1000.0 * clock_rate);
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

    // 1b. Nightcore beat accompaniment (nightcore-kick / clap / hat / finish)
    if mods.nightcore {
        let nc_finish = cache
            .load_sample_by_name("nightcore-finish", false)
            .map(|s| s.to_vec())
            .unwrap_or_else(|| synth_nightcore_drum_fallback(NightcoreBeatKind::Finish));
        let nc_kick = cache
            .load_sample_by_name("nightcore-kick", false)
            .map(|s| s.to_vec())
            .unwrap_or_else(|| synth_nightcore_drum_fallback(NightcoreBeatKind::Kick));
        let nc_clap = cache
            .load_sample_by_name("nightcore-clap", false)
            .map(|s| s.to_vec())
            .unwrap_or_else(|| synth_nightcore_drum_fallback(NightcoreBeatKind::Clap));
        let nc_hat = cache
            .load_sample_by_name("nightcore-hat", false)
            .map(|s| s.to_vec())
            .unwrap_or_else(|| synth_nightcore_drum_fallback(NightcoreBeatKind::Hat));
        let nc_vol = opts.hitsound_volume * 0.55;
        let beats_end_ms = track_end_ms.unwrap_or(beatmap.last_object_end_time);
        for (map_t, kind) in collect_nightcore_beats(beatmap, beats_end_ms) {
            if let Some(frame) = map_to_vid_frame(map_t) {
                let pcm = match kind {
                    NightcoreBeatKind::Finish => &nc_finish,
                    NightcoreBeatKind::Kick => &nc_kick,
                    NightcoreBeatKind::Clap => &nc_clap,
                    NightcoreBeatKind::Hat => &nc_hat,
                };
                mix_into(&mut mix, frame, pcm, nc_vol, nc_vol);
            }
        }
    }

    // 2. Hit triggers
    let sample_speed = if beatmap.samples_match_playback_rate {
        clock_rate
    } else {
        1.0
    };
    for trig in &sim.audio_triggers {
        let Some(frame) = map_to_vid_frame(trig.time) else {
            continue;
        };
        let pan = (trig.balance_x - 0.5) * 0.5;
        let pan_l = (1.0 - pan).clamp(0.4, 1.0);
        let pan_r = (1.0 + pan).clamp(0.4, 1.0);
        for s in &trig.samples {
            if let Some(mut pcm) = cache.resolve_hit_sample(s) {
                if (sample_speed - 1.0).abs() > 1e-3 && !pcm.is_empty() {
                    let src_frames = pcm.len() / 2;
                    let dst_frames = ((src_frames as f64) / sample_speed).round().max(1.0) as usize;
                    let mut scaled = Vec::with_capacity(dst_frames * 2);
                    for i in 0..dst_frames {
                        let pos = (i as f64) * sample_speed;
                        let idx = (pos.floor() as usize).min(src_frames.saturating_sub(1));
                        let idx1 = (idx + 1).min(src_frames.saturating_sub(1));
                        let f = (pos - idx as f64) as f32;
                        scaled.push(pcm[idx * 2] * (1.0 - f) + pcm[idx1 * 2] * f);
                        scaled.push(pcm[idx * 2 + 1] * (1.0 - f) + pcm[idx1 * 2 + 1] * f);
                    }
                    pcm = scaled;
                }
                let vol = (s.volume as f32 / 100.0).clamp(0.05, 1.0) * opts.hitsound_volume * 0.7;
                mix_into(&mut mix, frame, &pcm, vol * pan_l, vol * pan_r);
            }
        }
    }

    // 3. Slider slide loops & Mania hold sliding loops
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
    if let Some(ref mania) = beatmap.mania {
        for (idx, outcome) in sim.mania_outcomes.iter().enumerate() {
            if let ManiaObjectOutcome::Hold(ho) = outcome {
                if let Some(obj) = mania.objects.get(idx) {
                    if let ManiaObjectKind::Hold {
                        ref sliding_samples,
                        play_sliding_samples: true,
                        ..
                    } = obj.kind
                    {
                        for slide_s in sliding_samples {
                            if let Some(pcm) = cache.resolve_hit_sample(slide_s) {
                                let pcm_frames = pcm.len() / 2;
                                if pcm_frames > 0 {
                                    let vol = (slide_s.volume as f32 / 100.0).clamp(0.1, 1.0)
                                        * opts.hitsound_volume
                                        * 0.45;
                                    for &(s_ms, e_ms) in &ho.holding_intervals {
                                        let Some(f0) = map_to_vid_frame(s_ms) else { continue };
                                        let f1 = map_to_vid_frame(e_ms)
                                            .unwrap_or(total_frames)
                                            .min(total_frames);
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
