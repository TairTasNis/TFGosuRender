use crate::replay::ParsedMods;
use crate::storyboard::Storyboard;
use anyhow::{Result, bail};
use glam::Vec2;
use rosu_map::section::events::BreakPeriod;
use rosu_map::section::general::CountdownType;
use rosu_map::section::hit_objects::hit_samples::HitSampleInfo;
use rosu_map::section::hit_objects::{
    Curve, CurveBuffers, HitObjectKind, SliderEventType, SliderEventsIter,
};
use rosu_map::section::timing_points::{DifficultyPoint, EffectPoint, SamplePoint, TimingPoint};
use std::path::Path;

pub const PLAYFIELD_WIDTH: f32 = 512.0;
pub const PLAYFIELD_HEIGHT: f32 = 384.0;
pub const OBJECT_RADIUS: f32 = 64.0;
pub const BASE_SCORING_DISTANCE: f64 = 100.0;
pub const PREEMPT_MAX: f64 = 1800.0;
pub const PREEMPT_MID: f64 = 1200.0;
pub const PREEMPT_MIN: f64 = 450.0;
pub const STACK_DISTANCE: f32 = 3.0;
pub const MISS_WINDOW: f64 = 400.0;
pub const VIDEO_EXTENSIONS: &[&str] = &[".mp4", ".mov", ".avi", ".flv", ".mpg", ".wmv", ".m4v"];

pub fn is_supported_video_extension(filename: &str) -> bool {
    let lower = filename.trim().to_ascii_lowercase();
    VIDEO_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

/// Resolves a beatmap-relative asset path with case-insensitive filename fallback.
pub fn resolve_asset_path(beatmap_dir: &Path, rel: &str) -> Option<std::path::PathBuf> {
    if rel.is_empty() {
        return None;
    }
    let clean = rel.replace('\\', "/");
    let relative = Path::new(&clean);
    if relative.components().any(|component| {
        !matches!(component, std::path::Component::Normal(_) | std::path::Component::CurDir)
    }) {
        return None;
    }
    let direct = beatmap_dir.join(relative);
    if direct.is_file() {
        return Some(direct);
    }
    let nested = relative.components().try_fold(beatmap_dir.to_path_buf(), |dir, part| {
        let name = part.as_os_str();
        let exact = dir.join(name);
        if exact.exists() {
            return Some(exact);
        }
        std::fs::read_dir(dir).ok()?.flatten()
            .find(|entry| entry.file_name().eq_ignore_ascii_case(name))
            .map(|entry| entry.path())
    });
    nested.filter(|path| path.is_file()).or_else(|| {
        let filename = relative.file_name()?;
        std::fs::read_dir(beatmap_dir).ok()?.flatten()
            .find(|entry| entry.file_name().eq_ignore_ascii_case(filename) && entry.path().is_file())
            .map(|entry| entry.path())
    })
}

pub fn inverse_difficulty_range(val: f64, min: f64, mid: f64, max: f64) -> f64 {
    if min > max {
        if val < mid {
            5.0 + (mid - val) * 5.0 / (mid - max)
        } else if val > mid {
            5.0 - (val - mid) * 5.0 / (min - mid)
        } else {
            5.0
        }
    } else if val > mid {
        5.0 + (val - mid) * 5.0 / (max - mid)
    } else if val < mid {
        5.0 - (mid - val) * 5.0 / (mid - min)
    } else {
        5.0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct HitWindows {
    pub great: f64,
    pub ok: f64,
    pub meh: f64,
    pub miss: f64,
}

impl HitWindows {
    pub fn from_od(od: f64) -> Self {
        let great = difficulty_range(od, 80.0, 50.0, 20.0).floor() - 0.5;
        let ok = difficulty_range(od, 140.0, 100.0, 60.0).floor() - 0.5;
        let meh = difficulty_range(od, 200.0, 150.0, 100.0).floor() - 0.5;
        Self {
            great,
            ok,
            meh,
            miss: MISS_WINDOW,
        }
    }
}

pub fn difficulty_range(diff: f64, min: f64, mid: f64, max: f64) -> f64 {
    if diff > 5.0 {
        mid + (max - mid) * (diff - 5.0) / 5.0
    } else if diff < 5.0 {
        mid + (mid - min) * (diff - 5.0) / 5.0
    } else {
        mid
    }
}

pub fn difficulty_range_int(diff: f64, min: f64, mid: f64, max: f64) -> f64 {
    difficulty_range(diff, min, mid, max) as i32 as f64
}

pub fn calculate_scale_from_cs(cs: f32) -> f32 {
    const BROKEN_GAMEFIELD_ROUNDING_ALLOWANCE: f32 = 1.00041;
    let r = difficulty_range(cs as f64, -1.0, 0.0, 1.0) as f32;
    (1.0 - 0.7 * r) / 2.0 * BROKEN_GAMEFIELD_ROUNDING_ALLOWANCE
}

#[derive(Debug, Clone)]
pub struct EffectiveDifficulty {
    pub ar: f32,
    pub cs: f32,
    pub od: f32,
    pub hp: f32,
    pub slider_multiplier: f64,
    pub slider_tick_rate: f64,
    pub time_preempt: f64,
    pub time_fade_in: f64,
    pub scale: f32,
    pub radius: f32,
    pub hit_windows: HitWindows,
}

impl EffectiveDifficulty {
    /// Returns `(ar, od)` adjusted for `clock_rate` matching `OsuRuleset.GetAdjustedDisplayDifficulty`.
    pub fn display_ar_od(&self, clock_rate: f64) -> (f64, f64) {
        let rate = clock_rate.max(0.05);
        if (rate - 1.0).abs() <= 1e-4 {
            return (self.ar as f64, self.od as f64);
        }
        let preempt = difficulty_range(self.ar as f64, PREEMPT_MAX, PREEMPT_MID, PREEMPT_MIN) / rate;
        let eff_ar = inverse_difficulty_range(preempt, PREEMPT_MAX, PREEMPT_MID, PREEMPT_MIN);
        let great = difficulty_range(self.od as f64, 80.0, 50.0, 20.0) / rate;
        let eff_od = inverse_difficulty_range(great, 80.0, 50.0, 20.0);
        (eff_ar, eff_od)
    }
}

#[derive(Debug, Clone)]
pub struct SliderTickData {
    pub start_time: f64,
    pub span_index: i32,
    pub span_start_time: f64,
    pub path_progress: f64,
    pub pos: Vec2,
    pub time_preempt: f64,
    pub samples: Vec<HitSampleInfo>,
}

#[derive(Debug, Clone)]
pub struct SliderRepeatData {
    pub start_time: f64,
    pub repeat_index: i32,
    pub path_progress: f64,
    pub pos: Vec2,
    pub samples: Vec<HitSampleInfo>,
}

#[derive(Debug, Clone)]
pub struct SliderData {
    pub curve_points: Vec<Vec2>,
    pub curve_lengths: Vec<f64>,
    pub total_distance: f64,
    pub repeat_count: i32,
    pub span_duration: f64,
    pub velocity: f64,
    pub ticks: Vec<SliderTickData>,
    pub repeats: Vec<SliderRepeatData>,
    pub tail_time: f64,
    pub tail_pos: Vec2,
    pub head_time_fade_in: f64,
    pub head_samples: Vec<HitSampleInfo>,
    pub tail_samples: Vec<HitSampleInfo>,
    pub sliding_samples: Vec<HitSampleInfo>,
}

impl SliderData {
    pub fn span_count(&self) -> i32 {
        self.repeat_count + 1
    }

    pub fn position_at_progress(&self, progress: f64) -> Vec2 {
        if self.curve_points.is_empty() {
            return Vec2::ZERO;
        }
        let d = progress.clamp(0.0, 1.0) * self.total_distance;
        interpolate_curve(&self.curve_points, &self.curve_lengths, d)
    }

    pub fn curve_progress_at_completion(&self, completion: f64) -> f64 {
        let spans = self.span_count() as f64;
        let mut p = completion.clamp(0.0, 1.0) * spans;
        let mut span_idx = p.floor() as i32;
        if span_idx >= self.span_count() {
            span_idx = self.span_count() - 1;
        }
        p -= span_idx as f64;
        if span_idx % 2 == 1 {
            1.0 - p
        } else {
            p
        }
    }

    pub fn position_at_completion(&self, completion: f64) -> Vec2 {
        self.position_at_progress(self.curve_progress_at_completion(completion))
    }
}

fn interpolate_curve(points: &[Vec2], lengths: &[f64], d: f64) -> Vec2 {
    if points.is_empty() {
        return Vec2::ZERO;
    }
    if points.len() == 1 || lengths.len() != points.len() {
        return points[0];
    }
    let idx = match lengths.binary_search_by(|l| l.partial_cmp(&d).unwrap_or(std::cmp::Ordering::Equal)) {
        Ok(i) => i,
        Err(i) => i,
    };
    if idx == 0 {
        return points[0];
    }
    if idx >= points.len() {
        return *points.last().unwrap();
    }
    let d0 = lengths[idx - 1];
    let d1 = lengths[idx];
    if (d1 - d0).abs() < 1e-6 {
        return points[idx - 1];
    }
    let w = ((d - d0) / (d1 - d0)) as f32;
    points[idx - 1].lerp(points[idx], w)
}

#[derive(Debug, Clone)]
pub struct SpinnerData {
    pub spins_required: u32,
    pub max_bonus_spins: u32,
    pub spins_required_for_bonus: u32,
    pub samples: Vec<HitSampleInfo>,
}

#[derive(Debug, Clone)]
pub enum OsuObjectKind {
    Circle,
    Slider(SliderData),
    Spinner(SpinnerData),
}

#[derive(Debug, Clone)]
pub struct OsuHitObject {
    pub index: usize,
    pub start_time: f64,
    pub end_time: f64,
    pub pos: Vec2,
    pub end_pos: Vec2,
    pub stack_height: i32,
    pub new_combo: bool,
    pub combo_offset: i32,
    pub combo_index: usize,
    pub combo_index_with_offsets: usize,
    pub index_in_combo: usize,
    pub last_in_combo: bool,
    pub time_preempt: f64,
    pub time_fade_in: f64,
    pub scale: f32,
    pub radius: f32,
    pub samples: Vec<HitSampleInfo>,
    pub kind: OsuObjectKind,
}

impl OsuHitObject {
    pub fn stack_offset(&self) -> Vec2 {
        match self.kind {
            OsuObjectKind::Spinner(_) => Vec2::ZERO,
            _ => Vec2::splat(self.stack_height as f32 * self.scale * -6.4),
        }
    }

    pub fn stacked_pos(&self) -> Vec2 {
        self.pos + self.stack_offset()
    }

    pub fn stacked_end_pos(&self) -> Vec2 {
        self.end_pos + self.stack_offset()
    }
}

#[derive(Debug, Clone)]
pub struct FollowPointItem {
    pub start_pos: Vec2,
    pub end_pos: Vec2,
    pub rotation_deg: f32,
    pub fade_in_time: f64,
    pub fade_out_time: f64,
    pub scale: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct ManiaHitWindows {
    pub perfect: f64,
    pub great: f64,
    pub good: f64,
    pub ok: f64,
    pub meh: f64,
    pub miss: f64,
}

impl ManiaHitWindows {
    pub fn from_od_and_mods(od: f64, mods: &ParsedMods, is_convert: bool) -> Self {
        let diff_mult = if mods.hard_rock {
            1.4
        } else if mods.easy {
            1.0 / 1.4
        } else {
            1.0
        };
        let total_mult = mods.clock_rate.max(0.05) / diff_mult;

        if mods.classic && !mods.score_v2 {
            if is_convert {
                let r_od = od.round();
                Self {
                    perfect: (16.0 * total_mult).floor() + 0.5,
                    great: ((if r_od > 4.0 { 34.0 } else { 47.0 }) * total_mult).floor() + 0.5,
                    good: ((if r_od > 4.0 { 67.0 } else { 77.0 }) * total_mult).floor() + 0.5,
                    ok: (97.0 * total_mult).floor() + 0.5,
                    meh: (121.0 * total_mult).floor() + 0.5,
                    miss: (158.0 * total_mult).floor() + 0.5,
                }
            } else {
                let inv_od = (10.0 - od).clamp(0.0, 10.0);
                Self {
                    perfect: (16.0 * total_mult).floor() + 0.5,
                    great: ((34.0 + 3.0 * inv_od) * total_mult).floor() + 0.5,
                    good: ((67.0 + 3.0 * inv_od) * total_mult).floor() + 0.5,
                    ok: ((97.0 + 3.0 * inv_od) * total_mult).floor() + 0.5,
                    meh: (121.0 * total_mult).floor() + 0.5,
                    miss: (158.0 * total_mult).floor() + 0.5,
                }
            }
        } else {
            Self {
                perfect: (difficulty_range(od, 22.4, 19.4, 13.9) * total_mult).floor() + 0.5,
                great: (difficulty_range(od, 64.0, 49.0, 34.0) * total_mult).floor() + 0.5,
                good: (difficulty_range(od, 97.0, 82.0, 67.0) * total_mult).floor() + 0.5,
                ok: (difficulty_range(od, 127.0, 112.0, 97.0) * total_mult).floor() + 0.5,
                meh: (difficulty_range(od, 151.0, 136.0, 121.0) * total_mult).floor() + 0.5,
                miss: (difficulty_range(od, 188.0, 173.0, 158.0) * total_mult).floor() + 0.5,
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ManiaStageDef {
    pub columns: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct ManiaBarLine {
    pub time: f64,
    pub is_major: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ManiaScrollPoint {
    pub time: f64,
    pub multiplier: f64,
    pub cumulative_ms: f64,
}

#[derive(Debug, Clone)]
pub enum ManiaObjectKind {
    Note,
    Hold {
        end_time: f64,
        tail_samples: Vec<HitSampleInfo>,
        sliding_samples: Vec<HitSampleInfo>,
        play_sliding_samples: bool,
    },
}

#[derive(Debug, Clone)]
pub struct ManiaHitObject {
    pub index: usize,
    pub column: usize,
    pub start_time: f64,
    pub end_time: f64,
    pub samples: Vec<HitSampleInfo>,
    pub kind: ManiaObjectKind,
}

#[derive(Debug, Clone)]
pub struct ManiaBeatmapData {
    pub stages: Vec<ManiaStageDef>,
    pub total_columns: usize,
    pub objects: Vec<ManiaHitObject>,
    pub bar_lines: Vec<ManiaBarLine>,
    pub scroll_points: Vec<ManiaScrollPoint>,
    pub most_common_beat_length: f64,
    pub hit_windows: ManiaHitWindows,
}

impl ManiaBeatmapData {
    /// Returns integrated scroll milliseconds at `time` matching osu!lazer `SequentialScrollAlgorithm`.
    pub fn unscaled_scroll_ms_at(&self, time: f64, constant_speed: bool) -> f64 {
        if constant_speed || self.scroll_points.is_empty() {
            return time;
        }
        let idx = self.scroll_points.partition_point(|p| p.time <= time);
        let sp = if idx == 0 {
            &self.scroll_points[0]
        } else {
            &self.scroll_points[idx - 1]
        };
        sp.cumulative_ms + (time - sp.time) * sp.multiplier
    }

    /// Computes relative scroll offset in pixels at `time` relative to `current_time`.
    pub fn scroll_position_at(
        &self,
        time: f64,
        current_time: f64,
        time_range: f64,
        scroll_length: f32,
        constant_speed: bool,
    ) -> f32 {
        let tr = time_range.max(1.0);
        let rel = (self.unscaled_scroll_ms_at(time, constant_speed)
            - self.unscaled_scroll_ms_at(current_time, constant_speed))
            / tr;
        (rel * scroll_length as f64) as f32
    }

    pub fn scroll_length_between(
        &self,
        start_time: f64,
        end_time: f64,
        time_range: f64,
        scroll_length: f32,
        constant_speed: bool,
    ) -> f32 {
        let tr = time_range.max(1.0);
        let rel = (self.unscaled_scroll_ms_at(end_time, constant_speed)
            - self.unscaled_scroll_ms_at(start_time, constant_speed))
            / tr;
        (rel * scroll_length as f64) as f32
    }
}

#[derive(Debug, Clone)]
pub struct ProcessedBeatmap {
    pub mode: u8,
    pub is_mania_convert: bool,
    pub format_version: i32,
    pub title: String,
    pub title_unicode: String,
    pub artist: String,
    pub artist_unicode: String,
    pub creator: String,
    pub version: String,
    pub beatmap_id: i32,
    pub beatmap_set_id: i32,
    pub audio_file: String,
    pub audio_lead_in: f64,
    pub samples_match_playback_rate: bool,
    pub background_file: String,
    pub video_file: String,
    pub video_offset_ms: f64,
    pub(crate) storyboard: Storyboard,
    pub stack_leniency: f32,
    pub countdown: CountdownType,
    pub countdown_offset: i32,
    pub breaks: Vec<BreakPeriod>,
    pub kiai_intervals: Vec<(f64, f64)>,
    pub timing_points: Vec<TimingPoint>,
    pub sample_points: Vec<SamplePoint>,
    pub custom_combo_colors: Vec<[u8; 4]>,
    pub difficulty: EffectiveDifficulty,
    pub objects: Vec<OsuHitObject>,
    pub follow_points: Vec<FollowPointItem>,
    pub mania: Option<ManiaBeatmapData>,
    pub first_object_time: f64,
    pub last_object_end_time: f64,
    pub raw_rosu_pp_map: rosu_pp::Beatmap,
}

fn timing_point_at<'a>(points: &'a [TimingPoint], time: f64) -> TimingPoint {
    if points.is_empty() {
        return TimingPoint::default();
    }
    let idx = points.partition_point(|p| p.time <= time);
    if idx == 0 {
        points[0].clone()
    } else {
        points[idx - 1].clone()
    }
}

fn difficulty_point_at(points: &[DifficultyPoint], time: f64) -> DifficultyPoint {
    if points.is_empty() {
        return DifficultyPoint::default();
    }
    let idx = points.partition_point(|p| p.time <= time);
    if idx == 0 {
        DifficultyPoint::default()
    } else {
        points[idx - 1].clone()
    }
}

fn sample_point_at(points: &[SamplePoint], time: f64) -> SamplePoint {
    if points.is_empty() {
        return SamplePoint::default();
    }
    let idx = points.partition_point(|p| p.time <= time);
    if idx == 0 {
        points[0].clone()
    } else {
        points[idx - 1].clone()
    }
}

fn get_precision_adjusted_beat_length(slider_velocity: f64, timing_beat_len: f64) -> f64 {
    let slider_velocity_as_beat_length = -100.0 / slider_velocity;
    let bpm_multiplier = if slider_velocity_as_beat_length < 0.0 {
        ((-slider_velocity_as_beat_length as f32).clamp(10.0, 10000.0) as f64) / 100.0
    } else {
        1.0
    };
    timing_beat_len * bpm_multiplier
}

fn apply_stacking(version: i32, stack_leniency: f32, objects: &mut [OsuHitObject]) {
    if objects.is_empty() {
        return;
    }
    for obj in objects.iter_mut() {
        obj.stack_height = 0;
    }
    if version >= 6 {
        apply_stacking_new(stack_leniency, objects);
    } else {
        apply_stacking_old(stack_leniency, objects);
    }
}

fn apply_stacking_new(stack_leniency: f32, hit_objects: &mut [OsuHitObject]) {
    let end_index = hit_objects.len() - 1;
    let mut extended_start_index = 0usize;

    for i in (1..=end_index).rev() {
        let mut n = i;
        if hit_objects[i].stack_height != 0 || matches!(hit_objects[i].kind, OsuObjectKind::Spinner(_)) {
            continue;
        }
        let stack_threshold = (hit_objects[i].time_preempt as i32 as f32) * stack_leniency;

        if matches!(hit_objects[i].kind, OsuObjectKind::Circle) {
            let mut obj_i_idx = i;
            while n > 0 {
                n -= 1;
                if matches!(hit_objects[n].kind, OsuObjectKind::Spinner(_)) {
                    continue;
                }
                let end_time = hit_objects[n].end_time;
                if (hit_objects[obj_i_idx].start_time as i32 - end_time as i32) as f32 > stack_threshold {
                    break;
                }
                if n < extended_start_index {
                    hit_objects[n].stack_height = 0;
                    extended_start_index = n;
                }

                if matches!(hit_objects[n].kind, OsuObjectKind::Slider(_))
                    && hit_objects[n].end_pos.distance(hit_objects[obj_i_idx].pos) < STACK_DISTANCE
                {
                    let offset = hit_objects[obj_i_idx].stack_height - hit_objects[n].stack_height + 1;
                    let n_end_pos = hit_objects[n].end_pos;
                    for j in (n + 1)..=i {
                        if n_end_pos.distance(hit_objects[j].pos) < STACK_DISTANCE {
                            hit_objects[j].stack_height -= offset;
                        }
                    }
                    break;
                }

                if hit_objects[n].pos.distance(hit_objects[obj_i_idx].pos) < STACK_DISTANCE {
                    hit_objects[n].stack_height = hit_objects[obj_i_idx].stack_height + 1;
                    obj_i_idx = n;
                }
            }
        } else if matches!(hit_objects[i].kind, OsuObjectKind::Slider(_)) {
            let mut obj_i_idx = i;
            while n > 0 {
                n -= 1;
                if matches!(hit_objects[n].kind, OsuObjectKind::Spinner(_)) {
                    continue;
                }
                if (hit_objects[obj_i_idx].start_time - hit_objects[n].start_time) as f32 > stack_threshold {
                    break;
                }
                if hit_objects[n].end_pos.distance(hit_objects[obj_i_idx].pos) < STACK_DISTANCE {
                    hit_objects[n].stack_height = hit_objects[obj_i_idx].stack_height + 1;
                    obj_i_idx = n;
                }
            }
        }
    }
}

fn apply_stacking_old(stack_leniency: f32, hit_objects: &mut [OsuHitObject]) {
    for i in 0..hit_objects.len() {
        if hit_objects[i].stack_height != 0 && !matches!(hit_objects[i].kind, OsuObjectKind::Slider(_)) {
            continue;
        }
        let mut start_time = hit_objects[i].end_time;
        let mut slider_stack = 0;
        let stack_threshold = (hit_objects[i].time_preempt as i32 as f32) * stack_leniency;

        for j in (i + 1)..hit_objects.len() {
            if (hit_objects[j].start_time - start_time) as f32 > stack_threshold {
                break;
            }
            let pos2 = hit_objects[i].end_pos;
            if hit_objects[j].pos.distance(hit_objects[i].pos) < STACK_DISTANCE {
                hit_objects[i].stack_height += 1;
                start_time = hit_objects[j].start_time;
            } else if hit_objects[j].pos.distance(pos2) < STACK_DISTANCE {
                slider_stack += 1;
                hit_objects[j].stack_height -= slider_stack;
                start_time = hit_objects[j].start_time;
            }
        }
    }
}

fn build_kiai_intervals(effect_points: &[EffectPoint], end_time: f64) -> Vec<(f64, f64)> {
    let mut intervals = Vec::new();
    let mut active_start: Option<f64> = None;
    for ep in effect_points {
        if ep.kiai && active_start.is_none() {
            active_start = Some(ep.time);
        } else if !ep.kiai {
            if let Some(s) = active_start.take() {
                intervals.push((s, ep.time));
            }
        }
    }
    if let Some(s) = active_start {
        intervals.push((s, end_time + 10000.0));
    }
    intervals
}

pub(crate) fn parse_csv_event_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if !in_quotes && ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            break;
        } else if !in_quotes && ch == ',' {
            out.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
        i += 1;
    }
    out.push(cur.trim().to_string());
    out
}

pub(crate) fn parse_beatmap_video_event(bytes: &[u8]) -> (String, f64) {
    let text = String::from_utf8_lossy(bytes);
    let mut in_events = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_events = line.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        let parts = parse_csv_event_fields(line);
        if parts.len() >= 3 {
            let kind = parts[0].trim();
            if kind.eq_ignore_ascii_case("Video") || kind == "1" {
                let Ok(offset) = parts[1].parse::<i32>() else {
                    continue;
                };
                let file = parts[2]
                    .trim()
                    .trim_matches('"')
                    .replace("\\\\", "/")
                    .replace('\\', "/");
                if !file.is_empty() && is_supported_video_extension(&file) {
                    return (file, f64::from(offset));
                }
            }
        }
    }
    (String::new(), 0.0)
}

pub(crate) fn parse_storyboard_video_event(dir: &Path) -> (String, f64) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (String::new(), 0.0);
    };
    let mut osb_files: Vec<std::path::PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("osb"))
        })
        .collect();
    osb_files.sort();
    let mut first_declared = (String::new(), 0.0);
    for osb_path in osb_files {
        if let Ok(bytes) = std::fs::read(&osb_path) {
            let (file, offset) = parse_beatmap_video_event(&bytes);
            if resolve_asset_path(dir, &file).is_some() {
                return (file, offset);
            }
            if first_declared.0.is_empty() && !file.is_empty() {
                first_declared = (file, offset);
            }
        }
    }
    first_declared
}

pub(crate) fn prefer_available_video(dir: &Path, declared: (String, f64)) -> (String, f64) {
    if resolve_asset_path(dir, &declared.0).is_none() {
        let storyboard = parse_storyboard_video_event(dir);
        if declared.0.is_empty() || resolve_asset_path(dir, &storyboard.0).is_some() {
            return storyboard;
        }
    }
    declared
}

fn compute_most_common_beat_length(timing_points: &[TimingPoint], last_object_time: f64) -> f64 {
    if timing_points.is_empty() {
        return TimingPoint::DEFAULT_BEAT_LEN;
    }
    let mut buckets: Vec<(f64, f64)> = Vec::new();
    for (i, tp) in timing_points.iter().enumerate() {
        if tp.time > last_object_time && i > 0 {
            break;
        }
        let next_t = if i + 1 < timing_points.len() {
            timing_points[i + 1].time.min(last_object_time.max(tp.time))
        } else {
            last_object_time.max(tp.time)
        };
        let dur = (next_t - tp.time).max(0.0);
        if let Some(entry) = buckets.iter_mut().find(|(bl, _)| (*bl - tp.beat_len).abs() < 1e-3) {
            entry.1 += dur;
        } else {
            buckets.push((tp.beat_len, dur));
        }
    }
    buckets
        .into_iter()
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(bl, _)| bl)
        .unwrap_or(timing_points[0].beat_len)
        .max(1.0)
}

fn build_mania_scroll_points(
    timing_points: &[TimingPoint],
    effect_points: &[EffectPoint],
    last_object_time: f64,
    most_common_beat_length: f64,
    is_convert: bool,
) -> Vec<ManiaScrollPoint> {
    #[derive(Clone, Copy)]
    enum Ev {
        Timing(f64, f64),
        Effect(f64, f64),
    }
    impl Ev {
        fn time(&self) -> f64 {
            match *self {
                Ev::Timing(t, _) | Ev::Effect(t, _) => t,
            }
        }
    }

    let mut events = Vec::with_capacity(timing_points.len() + effect_points.len());
    for tp in timing_points {
        events.push(Ev::Timing(tp.time, tp.beat_len));
    }
    if !is_convert {
        for ep in effect_points {
            events.push(Ev::Effect(ep.time, ep.scroll_speed));
        }
    }
    events.sort_by(|a, b| a.time().partial_cmp(&b.time()).unwrap_or(std::cmp::Ordering::Equal));

    let mut cur_beat_len = timing_points
        .first()
        .map(|tp| tp.beat_len)
        .unwrap_or(TimingPoint::DEFAULT_BEAT_LEN)
        .max(1.0);
    let mut cur_scroll_speed = 1.0_f64;

    let mut raw: Vec<(f64, f64)> = Vec::new();
    for ev in events {
        let t = ev.time();
        if t > last_object_time && !raw.is_empty() {
            break;
        }
        match ev {
            Ev::Timing(_, bl) => cur_beat_len = bl.max(1.0),
            Ev::Effect(_, ss) => cur_scroll_speed = ss,
        }
        let mult = cur_scroll_speed * (most_common_beat_length / cur_beat_len);
        if let Some(last) = raw.last_mut() {
            if (last.0 - t).abs() < 1e-6 {
                last.1 = mult;
                continue;
            }
        }
        raw.push((t, mult));
    }

    if raw.is_empty() {
        raw.push((0.0, 1.0));
    }

    let mut out = Vec::with_capacity(raw.len());
    let mut cum = 0.0_f64;
    out.push(ManiaScrollPoint {
        time: raw[0].0,
        multiplier: raw[0].1,
        cumulative_ms: 0.0,
    });
    for i in 0..raw.len() - 1 {
        let (t0, m0) = raw[i];
        let (t1, m1) = raw[i + 1];
        cum += (t1 - t0) * m0;
        out.push(ManiaScrollPoint {
            time: t1,
            multiplier: m1,
            cumulative_ms: cum,
        });
    }
    out
}

fn build_mania_bar_lines(timing_points: &[TimingPoint], last_object_end_time: f64) -> Vec<ManiaBarLine> {
    const MAX_BAR_LINES: usize = 20_000;
    let mut out = Vec::new();
    for (i, tp) in timing_points.iter().enumerate() {
        if tp.time > last_object_end_time + 1.0 {
            break;
        }
        let end_time = if i + 1 < timing_points.len() {
            timing_points[i + 1].time.min(last_object_end_time + 1.0)
        } else {
            last_object_end_time + 1.0
        };
        let bar_len = (tp.beat_len * tp.time_signature.numerator.get() as f64).max(10.0);
        let mut t = tp.time + if tp.omit_first_bar_line { bar_len } else { 0.0 };
        while t <= end_time - 1e-4 && out.len() < MAX_BAR_LINES {
            // Match osu!lazer BarLineGenerator: round barline time to integer ms for legacy maps
            out.push(ManiaBarLine {
                time: t.round(),
                is_major: true,
            });
            t += bar_len;
        }
    }
    out
}

impl ProcessedBeatmap {
    pub fn from_osu_file(path: impl AsRef<Path>, mods: &ParsedMods) -> Result<Self> {
        Self::from_osu_file_for_mode(path, mods, None)
    }

    pub fn from_osu_file_for_mode(
        path: impl AsRef<Path>,
        mods: &ParsedMods,
        target_mode: Option<u8>,
    ) -> Result<Self> {
        let path_ref = path.as_ref();
        let bytes = std::fs::read(path_ref)?;
        let mut parsed = Self::from_osu_bytes_for_mode(&bytes, mods, target_mode)?;
        if let Some(dir) = path_ref.parent() {
            (parsed.video_file, parsed.video_offset_ms) =
                prefer_available_video(dir, (parsed.video_file, parsed.video_offset_ms));
            let name = format!("{} - {} ({}).osb", parsed.artist, parsed.title, parsed.creator);
            let storyboard_path = resolve_asset_path(dir, &name).or_else(|| {
                let mut files = std::fs::read_dir(dir).ok()?.flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file() && path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("osb")));
                let path = files.next()?;
                files.next().is_none().then_some(path)
            });
            if let Some(bytes) = storyboard_path.and_then(|path| std::fs::read(path).ok()) {
                parsed.storyboard.read_events(&bytes, &parsed.background_file);
            }
        }
        Ok(parsed)
    }

    pub fn from_osu_bytes(bytes: &[u8], mods: &ParsedMods) -> Result<Self> {
        Self::from_osu_bytes_for_mode(bytes, mods, None)
    }

    pub fn from_osu_bytes_for_mode(
        bytes: &[u8],
        mods: &ParsedMods,
        target_mode: Option<u8>,
    ) -> Result<Self> {
        let map = rosu_map::from_bytes::<rosu_map::Beatmap>(bytes)?;
        let raw_rosu_pp_map = rosu_pp::Beatmap::from_bytes(bytes)?;
        let (video_file, video_offset_ms) = parse_beatmap_video_event(bytes);
        let mut storyboard = Storyboard::default();
        storyboard.widescreen = map.widescreen_storyboard;
        storyboard.read_events(bytes, &map.background_file);

        let native_mode_u8 = match map.mode {
            rosu_map::section::general::GameMode::Osu => 0,
            rosu_map::section::general::GameMode::Taiko => 1,
            rosu_map::section::general::GameMode::Catch => 2,
            rosu_map::section::general::GameMode::Mania => 3,
        };
        let effective_mode = target_mode.unwrap_or(native_mode_u8);
        if effective_mode != 0 && effective_mode != 3 {
            bail!("Only osu!standard (mode 0) and osu!mania (mode 3) beatmaps are supported");
        }
        if effective_mode == 0 && native_mode_u8 != 0 {
            bail!("Cannot play non-osu!standard beatmap in osu!standard mode");
        }
        if effective_mode == 3 && native_mode_u8 != 3 && native_mode_u8 != 0 {
            bail!("Only osu!mania or osu!standard beatmaps can be played in osu!mania mode");
        }
        let is_mania_convert = effective_mode == 3 && native_mode_u8 == 0;

        let mut ar = map.approach_rate;
        let mut cs = map.circle_size;
        let mut od = map.overall_difficulty;
        let mut hp = map.hp_drain_rate;

        if effective_mode == 0 {
            if mods.easy {
                ar *= 0.5;
                cs *= 0.5;
                od *= 0.5;
                hp *= 0.5;
            }
            if mods.hard_rock {
                ar = (ar * 1.4).min(10.0);
                cs = (cs * 1.3).min(10.0);
                od = (od * 1.4).min(10.0);
                hp = (hp * 1.4).min(10.0);
            }
        }
        if let Some(v) = mods.da_ar {
            ar = v;
        }
        if let Some(v) = mods.da_cs {
            cs = v;
        }
        if let Some(v) = mods.da_od {
            od = v;
        }
        if let Some(v) = mods.da_hp {
            hp = v;
        }

        let time_preempt = difficulty_range_int(ar as f64, PREEMPT_MAX, PREEMPT_MID, PREEMPT_MIN);
        let mut time_fade_in = 400.0 * (time_preempt / PREEMPT_MIN).min(1.0);
        if mods.hidden {
            time_fade_in = time_preempt * 0.4;
        }
        let scale = calculate_scale_from_cs(cs.clamp(0.0, 10.0));
        let radius = OBJECT_RADIUS * scale;
        let hit_windows = HitWindows::from_od(od as f64);

        let eff_diff = EffectiveDifficulty {
            ar,
            cs,
            od,
            hp,
            slider_multiplier: map.slider_multiplier,
            slider_tick_rate: map.slider_tick_rate,
            time_preempt,
            time_fade_in,
            scale,
            radius,
            hit_windows,
        };

        if effective_mode == 3 {
            let base_cols = if let Some(km) = mods.mania_key_mod {
                km.clamp(1, 10) as usize
            } else if is_mania_convert {
                // Standard osu!->mania key count rule when no key mod is active
                let rounded = cs.round().clamp(4.0, 7.0) as usize;
                rounded
            } else {
                cs.round().clamp(1.0, 18.0) as usize
            };
            let stages = if base_cols > 10 {
                let s1 = base_cols / 2;
                let s2 = base_cols - s1;
                vec![ManiaStageDef { columns: s1 }, ManiaStageDef { columns: s2 }]
            } else if mods.dual_stages && base_cols <= 9 {
                vec![
                    ManiaStageDef { columns: base_cols },
                    ManiaStageDef { columns: base_cols },
                ]
            } else {
                vec![ManiaStageDef { columns: base_cols }]
            };
            let total_columns = stages.iter().map(|s| s.columns).sum::<usize>().max(1);

            let map_col = |x: f32| -> usize {
                let mut col = ((x / PLAYFIELD_WIDTH) * total_columns as f32)
                    .floor()
                    .clamp(0.0, (total_columns - 1) as f32) as usize;
                if mods.mirror_horizontal {
                    col = total_columns - 1 - col;
                }
                col
            };

            let mut curve_bufs = CurveBuffers::default();
            let mut mania_objects = Vec::with_capacity(map.hit_objects.len());

            for (idx, ho) in map.hit_objects.iter().enumerate() {
                let sp = sample_point_at(&map.control_points.sample_points, ho.start_time);
                let mut base_samples = ho.samples.clone();
                if !is_mania_convert {
                    base_samples.retain(|s| !s.is_layered);
                }
                for s in &mut base_samples {
                    sp.apply(s);
                }

                match &ho.kind {
                    HitObjectKind::Circle(c) => {
                        let col = map_col(c.pos.x);
                        mania_objects.push(ManiaHitObject {
                            index: idx,
                            column: col,
                            start_time: ho.start_time,
                            end_time: ho.start_time,
                            samples: base_samples,
                            kind: ManiaObjectKind::Note,
                        });
                    }
                    HitObjectKind::Hold(h) => {
                        let col = map_col(h.pos_x);
                        let end_time = ho.start_time + h.duration;
                        if mods.hold_off {
                            mania_objects.push(ManiaHitObject {
                                index: idx,
                                column: col,
                                start_time: ho.start_time,
                                end_time: ho.start_time,
                                samples: base_samples,
                                kind: ManiaObjectKind::Note,
                            });
                        } else {
                            mania_objects.push(ManiaHitObject {
                                index: idx,
                                column: col,
                                start_time: ho.start_time,
                                end_time,
                                samples: base_samples,
                                kind: ManiaObjectKind::Hold {
                                    end_time,
                                    tail_samples: Vec::new(),
                                    sliding_samples: Vec::new(),
                                    play_sliding_samples: false,
                                },
                            });
                        }
                    }
                    HitObjectKind::Slider(sl) => {
                        let col = map_col(sl.pos.x);
                        let tp = timing_point_at(&map.control_points.timing_points, ho.start_time);
                        let dp = difficulty_point_at(&map.control_points.difficulty_points, ho.start_time);
                        let curve = Curve::new(
                            map.mode,
                            sl.path.control_points(),
                            sl.path.expected_dist(),
                            &mut curve_bufs,
                        );
                        let adj_beat_len =
                            get_precision_adjusted_beat_length(dp.slider_velocity, tp.beat_len);
                        let velocity = BASE_SCORING_DISTANCE * map.slider_multiplier / adj_beat_len;
                        let span_duration = curve.dist() / velocity;
                        let duration = (sl.span_count() as f64) * span_duration;
                        let end_time = ho.start_time + duration;

                        let get_node_samples = |node_idx: usize| -> Vec<HitSampleInfo> {
                            if let Some(ns) = sl.node_samples.get(node_idx) {
                                if !ns.is_empty() {
                                    let mut out = ns.clone();
                                    if !is_mania_convert {
                                        out.retain(|s| !s.is_layered);
                                    }
                                    let node_t = ho.start_time + (node_idx as f64) * span_duration;
                                    let node_sp =
                                        sample_point_at(&map.control_points.sample_points, node_t);
                                    for s in &mut out {
                                        node_sp.apply(s);
                                    }
                                    return out;
                                }
                            }
                            base_samples.clone()
                        };

                        let head_samples = get_node_samples(0);
                        let tail_samples = get_node_samples((sl.repeat_count + 1) as usize);
                        let sliding_samples = base_samples
                            .iter()
                            .take(1)
                            .map(|s| {
                                let mut ss = s.clone();
                                ss.name = rosu_map::section::hit_objects::hit_samples::HitSampleInfoName::File(
                                    "sliderslide".to_string(),
                                );
                                ss
                            })
                            .collect();

                        if mods.hold_off {
                            mania_objects.push(ManiaHitObject {
                                index: idx,
                                column: col,
                                start_time: ho.start_time,
                                end_time: ho.start_time,
                                samples: head_samples,
                                kind: ManiaObjectKind::Note,
                            });
                        } else {
                            mania_objects.push(ManiaHitObject {
                                index: idx,
                                column: col,
                                start_time: ho.start_time,
                                end_time,
                                samples: head_samples,
                                kind: ManiaObjectKind::Hold {
                                    end_time,
                                    tail_samples,
                                    sliding_samples,
                                    play_sliding_samples: true,
                                },
                            });
                        }
                    }
                    HitObjectKind::Spinner(spn) => {
                        let col = map_col(PLAYFIELD_WIDTH / 2.0);
                        let end_time = ho.start_time + spn.duration;
                        if mods.hold_off || spn.duration <= 0.0 {
                            mania_objects.push(ManiaHitObject {
                                index: idx,
                                column: col,
                                start_time: ho.start_time,
                                end_time: ho.start_time,
                                samples: base_samples,
                                kind: ManiaObjectKind::Note,
                            });
                        } else {
                            mania_objects.push(ManiaHitObject {
                                index: idx,
                                column: col,
                                start_time: ho.start_time,
                                end_time,
                                samples: Vec::new(),
                                kind: ManiaObjectKind::Hold {
                                    end_time,
                                    tail_samples: base_samples,
                                    sliding_samples: Vec::new(),
                                    play_sliding_samples: false,
                                },
                            });
                        }
                    }
                }
            }

            // Sort by start_time then column, matching ManiaBeatmapConverter
            mania_objects.sort_by(|a, b| {
                a.start_time
                    .partial_cmp(&b.start_time)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.column.cmp(&b.column))
            });
            for (new_idx, obj) in mania_objects.iter_mut().enumerate() {
                obj.index = new_idx;
            }

            let first_object_time = mania_objects.first().map(|o| o.start_time).unwrap_or(0.0);
            let last_object_end_time = mania_objects
                .iter()
                .map(|o| o.end_time)
                .fold(0.0_f64, f64::max);
            let kiai_intervals =
                build_kiai_intervals(&map.control_points.effect_points, last_object_end_time);
            let most_common_beat_length =
                compute_most_common_beat_length(&map.control_points.timing_points, last_object_end_time);
            let scroll_points = build_mania_scroll_points(
                &map.control_points.timing_points,
                &map.control_points.effect_points,
                last_object_end_time,
                most_common_beat_length,
                is_mania_convert,
            );
            let bar_lines =
                build_mania_bar_lines(&map.control_points.timing_points, last_object_end_time);
            let mania_hw = ManiaHitWindows::from_od_and_mods(od as f64, mods, is_mania_convert);

            return Ok(Self {
                mode: 3,
                is_mania_convert,
                format_version: map.format_version,
                title: map.title,
                title_unicode: map.title_unicode,
                artist: map.artist,
                artist_unicode: map.artist_unicode,
                creator: map.creator,
                version: map.version,
                beatmap_id: map.beatmap_id,
                beatmap_set_id: map.beatmap_set_id,
                audio_file: map.audio_file,
                audio_lead_in: map.audio_lead_in,
                samples_match_playback_rate: map.samples_match_playback_rate,
                background_file: map.background_file,
                video_file,
                video_offset_ms,
                storyboard,
                stack_leniency: map.stack_leniency,
                countdown: map.countdown,
                countdown_offset: map.countdown_offset,
                breaks: map.breaks,
                kiai_intervals,
                timing_points: map.control_points.timing_points,
                sample_points: map.control_points.sample_points,
                custom_combo_colors: map.custom_combo_colors.into_iter().map(|c| c.0).collect(),
                difficulty: EffectiveDifficulty {
                    cs: total_columns as f32,
                    ..eff_diff
                },
                objects: Vec::new(),
                follow_points: Vec::new(),
                mania: Some(ManiaBeatmapData {
                    stages,
                    total_columns,
                    objects: mania_objects,
                    bar_lines,
                    scroll_points,
                    most_common_beat_length,
                    hit_windows: mania_hw,
                }),
                first_object_time,
                last_object_end_time,
                raw_rosu_pp_map,
            });
        }

        let reflect_pos = |mut p: Vec2| -> Vec2 {
            if mods.hard_rock || mods.mirror_vertical {
                p.y = PLAYFIELD_HEIGHT - p.y;
            }
            if mods.mirror_horizontal {
                p.x = PLAYFIELD_WIDTH - p.x;
            }
            p
        };

        let mut curve_bufs = CurveBuffers::default();
        let mut ticks_buf = Vec::new();
        let mut objects = Vec::with_capacity(map.hit_objects.len());

        for (idx, ho) in map.hit_objects.iter().enumerate() {
            let sp = sample_point_at(&map.control_points.sample_points, ho.start_time);
            let mut base_samples = ho.samples.clone();
            for s in &mut base_samples {
                sp.apply(s);
            }

            match &ho.kind {
                HitObjectKind::Circle(c) => {
                    let pos = reflect_pos(Vec2::new(c.pos.x, c.pos.y));
                    objects.push(OsuHitObject {
                        index: idx,
                        start_time: ho.start_time,
                        end_time: ho.start_time,
                        pos,
                        end_pos: pos,
                        stack_height: 0,
                        new_combo: c.new_combo,
                        combo_offset: c.combo_offset,
                        combo_index: 0,
                        combo_index_with_offsets: 0,
                        index_in_combo: 0,
                        last_in_combo: false,
                        time_preempt,
                        time_fade_in,
                        scale,
                        radius,
                        samples: base_samples,
                        kind: OsuObjectKind::Circle,
                    });
                }
                HitObjectKind::Slider(sl) => {
                    let tp = timing_point_at(&map.control_points.timing_points, ho.start_time);
                    let dp = difficulty_point_at(&map.control_points.difficulty_points, ho.start_time);

                    let curve = Curve::new(
                        map.mode,
                        sl.path.control_points(),
                        sl.path.expected_dist(),
                        &mut curve_bufs,
                    );
                    let total_distance = curve.dist();
                    let raw_pts = curve.path();
                    let curve_lengths = curve.lengths().to_vec();

                    // Control points in rosu-map are relative to (0,0) of slider start; reflect delta offsets!
                    let slider_start = reflect_pos(Vec2::new(sl.pos.x, sl.pos.y));
                    let mut curve_points = Vec::with_capacity(raw_pts.len());
                    for p in raw_pts {
                        let mut dx = p.x;
                        let mut dy = p.y;
                        if mods.hard_rock || mods.mirror_vertical {
                            dy = -dy;
                        }
                        if mods.mirror_horizontal {
                            dx = -dx;
                        }
                        curve_points.push(Vec2::new(dx, dy));
                    }

                    let adj_beat_len = get_precision_adjusted_beat_length(dp.slider_velocity, tp.beat_len);
                    let velocity = BASE_SCORING_DISTANCE * map.slider_multiplier / adj_beat_len;
                    let scoring_distance = velocity * tp.beat_len;
                    let tick_distance = if dp.generate_ticks {
                        scoring_distance / map.slider_tick_rate
                    } else {
                        f64::INFINITY
                    };

                    let span_count = sl.span_count();
                    let span_duration = total_distance / velocity;
                    let duration = (span_count as f64) * span_duration;

                    let events: Vec<_> = SliderEventsIter::new(
                        ho.start_time,
                        span_duration,
                        velocity,
                        tick_distance,
                        total_distance,
                        span_count,
                        &mut ticks_buf,
                    )
                    .collect();

                    let get_node_samples = |node_idx: usize| -> Vec<HitSampleInfo> {
                        if let Some(ns) = sl.node_samples.get(node_idx) {
                            if !ns.is_empty() {
                                let mut out = ns.clone();
                                let node_t = ho.start_time + (node_idx as f64) * span_duration;
                                let node_sp = sample_point_at(&map.control_points.sample_points, node_t);
                                for s in &mut out {
                                    node_sp.apply(s);
                                }
                                return out;
                            }
                        }
                        base_samples.clone()
                    };

                    let mut ticks = Vec::new();
                    let mut repeats = Vec::new();
                    let mut tail_time = ho.start_time + duration;
                    let mut tail_rel = Vec2::ZERO;

                    let tick_sample = base_samples
                        .iter()
                        .find(|s| matches!(s.name, rosu_map::section::hit_objects::hit_samples::HitSampleInfoName::Default(rosu_map::section::hit_objects::hit_samples::HitSampleDefaultName::Normal)))
                        .or_else(|| base_samples.first())
                        .map(|s| {
                            let mut ts = s.clone();
                            ts.name = rosu_map::section::hit_objects::hit_samples::HitSampleInfoName::File("slidertick".to_string());
                            ts
                        });

                    for ev in events {
                        let rel = interpolate_curve(
                            &curve_points,
                            &curve_lengths,
                            ev.path_progress.clamp(0.0, 1.0) * total_distance,
                        );
                        match ev.kind {
                            SliderEventType::Tick => {
                                let offset = if ev.span_idx > 0 {
                                    200.0
                                } else {
                                    time_preempt * 0.66
                                };
                                let tick_preempt = (ev.time - ev.span_start_time) / 2.0 + offset;
                                let mut tick_samples = Vec::new();
                                if let Some(ref ts) = tick_sample {
                                    let mut cloned = ts.clone();
                                    let tick_sp = sample_point_at(&map.control_points.sample_points, ev.time);
                                    cloned.volume = tick_sp.sample_volume;
                                    tick_samples.push(cloned);
                                }
                                ticks.push(SliderTickData {
                                    start_time: ev.time,
                                    span_index: ev.span_idx,
                                    span_start_time: ev.span_start_time,
                                    path_progress: ev.path_progress,
                                    pos: rel,
                                    time_preempt: tick_preempt,
                                    samples: tick_samples,
                                });
                            }
                            SliderEventType::Repeat => {
                                repeats.push(SliderRepeatData {
                                    start_time: ho.start_time + (ev.span_idx as f64 + 1.0) * span_duration,
                                    repeat_index: ev.span_idx,
                                    path_progress: ev.path_progress,
                                    pos: rel,
                                    samples: get_node_samples((ev.span_idx + 1) as usize),
                                });
                            }
                            SliderEventType::Tail => {
                                tail_time = ev.time;
                                tail_rel = rel;
                            }
                            SliderEventType::Head | SliderEventType::LastTick => {}
                        }
                    }

                    let head_samples = get_node_samples(0);
                    let tail_samples = get_node_samples((sl.repeat_count + 1) as usize);
                    let end_pos = slider_start
                        + interpolate_curve(&curve_points, &curve_lengths, if span_count % 2 == 1 { total_distance } else { 0.0 });

                    // Sliding loop sample from base samples
                    let sliding_samples = base_samples
                        .iter()
                        .take(1)
                        .map(|s| {
                            let mut ss = s.clone();
                            ss.name = rosu_map::section::hit_objects::hit_samples::HitSampleInfoName::File("sliderslide".to_string());
                            ss
                        })
                        .collect();

                    objects.push(OsuHitObject {
                        index: idx,
                        start_time: ho.start_time,
                        end_time: tail_time,
                        pos: slider_start,
                        end_pos,
                        stack_height: 0,
                        new_combo: sl.new_combo,
                        combo_offset: sl.combo_offset,
                        combo_index: 0,
                        combo_index_with_offsets: 0,
                        index_in_combo: 0,
                        last_in_combo: false,
                        time_preempt,
                        time_fade_in: 400.0 * (time_preempt / PREEMPT_MIN).min(1.0), // Sliders retain default fadeIn in HD too!
                        scale,
                        radius,
                        samples: base_samples,
                        kind: OsuObjectKind::Slider(SliderData {
                            curve_points,
                            curve_lengths,
                            total_distance,
                            repeat_count: sl.repeat_count,
                            span_duration,
                            velocity,
                            ticks,
                            repeats,
                            tail_time,
                            tail_pos: tail_rel,
                            head_time_fade_in: time_fade_in,
                            head_samples,
                            tail_samples,
                            sliding_samples,
                        }),
                    });
                }
                HitObjectKind::Spinner(spn) => {
                    let min_rps = difficulty_range(od as f64, 90.0, 150.0, 225.0) / 60.0;
                    let max_rps = difficulty_range(od as f64, 250.0, 380.0, 430.0) / 60.0;
                    let sec = spn.duration / 1000.0;
                    const DUR_ERR: f64 = 0.0001;
                    let spins_required = (min_rps * sec + DUR_ERR).max(0.0) as u32;
                    let max_bonus_spins = ((max_rps * sec + DUR_ERR) as i32 - spins_required as i32 - 2).max(0) as u32;

                    objects.push(OsuHitObject {
                        index: idx,
                        start_time: ho.start_time,
                        end_time: ho.start_time + spn.duration,
                        pos: Vec2::new(PLAYFIELD_WIDTH / 2.0, PLAYFIELD_HEIGHT / 2.0),
                        end_pos: Vec2::new(PLAYFIELD_WIDTH / 2.0, PLAYFIELD_HEIGHT / 2.0),
                        stack_height: 0,
                        new_combo: spn.new_combo,
                        combo_offset: 0,
                        combo_index: 0,
                        combo_index_with_offsets: 0,
                        index_in_combo: 0,
                        last_in_combo: false,
                        time_preempt,
                        time_fade_in,
                        scale,
                        radius,
                        samples: base_samples.clone(),
                        kind: OsuObjectKind::Spinner(SpinnerData {
                            spins_required,
                            max_bonus_spins,
                            spins_required_for_bonus: spins_required + 2,
                            samples: base_samples,
                        }),
                    });
                }
                HitObjectKind::Hold(_) => {}
            }
        }

        // Force NewCombo on first object and first object after spinner, then compute combo indices
        for i in 0..objects.len() {
            let is_spinner = matches!(objects[i].kind, OsuObjectKind::Spinner(_));
            let prev_is_spinner = i > 0 && matches!(objects[i - 1].kind, OsuObjectKind::Spinner(_));
            if !is_spinner && (i == 0 || prev_is_spinner) {
                objects[i].new_combo = true;
            }
        }

        let mut combo_idx = 0usize;
        let mut combo_with_offsets = 0usize;
        let mut in_combo = 0usize;
        for i in 0..objects.len() {
            let is_spinner = matches!(objects[i].kind, OsuObjectKind::Spinner(_));
            if !is_spinner && (objects[i].new_combo || i == 0 || matches!(objects[i - 1].kind, OsuObjectKind::Spinner(_))) {
                in_combo = 0;
                combo_idx += 1;
                combo_with_offsets += (objects[i].combo_offset.max(0) as usize) + 1;
                if i > 0 {
                    objects[i - 1].last_in_combo = true;
                }
            } else if i > 0 {
                in_combo += 1;
            }
            objects[i].combo_index = combo_idx;
            objects[i].combo_index_with_offsets = combo_with_offsets;
            objects[i].index_in_combo = in_combo;
        }
        if let Some(last) = objects.last_mut() {
            last.last_in_combo = true;
        }

        apply_stacking(map.format_version, map.stack_leniency, &mut objects);

        // Build follow points between consecutive non-spinner objects in the same combo
        let mut follow_points = Vec::new();
        for i in 0..objects.len().saturating_sub(1) {
            let a = &objects[i];
            let b = &objects[i + 1];
            if matches!(a.kind, OsuObjectKind::Spinner(_)) || matches!(b.kind, OsuObjectKind::Spinner(_)) || b.new_combo {
                continue;
            }
            let start_pos = a.stacked_end_pos();
            let end_pos = b.stacked_pos();
            let diff = end_pos - start_pos;
            let dist = diff.length() as i32;
            if dist <= 48 {
                continue;
            }
            let rot = diff.y.atan2(diff.x).to_degrees();
            let preempt = 800.0 * (a.time_preempt / PREEMPT_MIN).min(1.0);
            let duration = b.start_time - a.end_time;
            let mut d = 48; // (int)(32 * 1.5)
            while d < dist - 32 {
                let frac = d as f32 / dist as f32;
                let fp_start = start_pos + (frac - 0.1) * diff;
                let fp_end = start_pos + frac * diff;
                let fade_out = a.end_time + (frac as f64) * duration;
                let fade_in = fade_out - preempt;
                follow_points.push(FollowPointItem {
                    start_pos: fp_start,
                    end_pos: fp_end,
                    rotation_deg: rot,
                    fade_in_time: fade_in,
                    fade_out_time: fade_out,
                    scale: b.scale,
                });
                d += 32;
            }
        }

        let first_object_time = objects.first().map(|o| o.start_time).unwrap_or(0.0);
        let last_object_end_time = objects.iter().map(|o| o.end_time).fold(0.0_f64, f64::max);
        let kiai_intervals = build_kiai_intervals(&map.control_points.effect_points, last_object_end_time);

        Ok(Self {
            mode: 0,
            is_mania_convert: false,
            format_version: map.format_version,
            title: map.title,
            title_unicode: map.title_unicode,
            artist: map.artist,
            artist_unicode: map.artist_unicode,
            creator: map.creator,
            version: map.version,
            beatmap_id: map.beatmap_id,
            beatmap_set_id: map.beatmap_set_id,
            audio_file: map.audio_file,
            audio_lead_in: map.audio_lead_in,
            samples_match_playback_rate: map.samples_match_playback_rate,
            background_file: map.background_file,
            video_file,
            video_offset_ms,
            storyboard,
            stack_leniency: map.stack_leniency,
            countdown: map.countdown,
            countdown_offset: map.countdown_offset,
            breaks: map.breaks,
            kiai_intervals,
            timing_points: map.control_points.timing_points,
            sample_points: map.control_points.sample_points,
            custom_combo_colors: map.custom_combo_colors.into_iter().map(|c| c.0).collect(),
            difficulty: eff_diff,
            objects,
            follow_points,
            mania: None,
            first_object_time,
            last_object_end_time,
            raw_rosu_pp_map,
        })
    }

    pub fn has_storyboard(&self) -> bool {
        !self.storyboard.is_empty()
    }

    pub fn is_kiai_at(&self, time: f64) -> bool {
        self.kiai_intervals.iter().any(|&(s, e)| time >= s && time <= e)
    }

    pub fn gameplay_start_time(&self) -> f64 {
        if self.mode == 3 {
            if self.mania.as_ref().is_some_and(|m| !m.objects.is_empty()) {
                self.first_object_time - 2000.0
            } else {
                0.0
            }
        } else if let Some(first) = self.objects.first() {
            first.start_time - first.time_preempt.max(2000.0)
        } else {
            0.0
        }
    }
}
