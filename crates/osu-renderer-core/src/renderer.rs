use crate::audio::{AudioRenderOptions, mix_replay_audio_to_wav};
use crate::beatmap::{
    ManiaBeatmapData, ManiaObjectKind, OsuHitObject, OsuObjectKind, ProcessedBeatmap,
    resolve_asset_path,
};
use crate::encoder::{FrameChannelClosed, VideoEncoderKind, VideoEncoderPipe};
use crate::gpu::{
    AtlasRegion, GpuContext, SliderUniform, SliderVertex, SpriteInstance, build_slider_mesh,
    copy_tight_rgba, extract_tight_rgba,
};
use crate::replay::ParsedReplay;
use crate::simulation::{
    ComboBadge, HudSnapshot, JudgementEvent, JudgementKind, ManiaObjectOutcome, ObjectOutcome,
    SimulationResult, hud_state_at,
};
use crate::skin::{
    ManiaSkinConfig, STABLE_MAGIC_SCALE_FACTOR, SerialisedDrawableInfo, SkinPackage,
    VIRTUAL_HEIGHT, anchor_fractions, argon_mania_column_colour,
};
use crate::storyboard::{StoryboardDraw, StoryboardTextures};
use anyhow::{Result, bail};
use glam::Vec2;
use rosu_map::section::general::CountdownType;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

fn default_true() -> bool {
    true
}

fn default_ssaa() -> u32 {
    2
}

fn default_mania_scroll_speed() -> f32 {
    24.0
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManiaScrollDirection {
    #[default]
    SkinDefault,
    Down,
    Up,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManiaJudgementVisibility {
    #[default]
    SkinDefault,
    ShowAll,
    HideMaxOnly,
    #[serde(rename = "hide_max_and_300")]
    HideMaxAnd300,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    #[serde(default = "default_ssaa")]
    pub ssaa_scale: u32,
    pub show_pp_counter: bool,
    pub show_hit_error_meter: bool,
    pub show_key_counter: bool,
    pub show_combo_burst: bool,
    #[serde(default = "default_true")]
    pub show_slider_break_cross: bool,
    #[serde(default = "default_true")]
    pub show_beatmap_video: bool,
    pub background_dim: f32,
    pub cursor_size: f32,
    pub snaking_sliders: bool,
    pub hit_lighting: bool,
    pub ignore_beatmap_combo_colours: bool,
    pub ignore_beatmap_hitsounds: bool,
    pub music_volume: f32,
    pub hitsound_volume: f32,
    pub end_screen_seconds: f64,
    pub encoder: VideoEncoderKind,
    pub video_cq: u32,
    #[serde(default = "default_mania_scroll_speed")]
    pub mania_scroll_speed: f32,
    #[serde(default = "default_true")]
    pub mania_auto_scroll_speed: bool,
    #[serde(default)]
    pub mania_scroll_direction: ManiaScrollDirection,
    #[serde(default)]
    pub mania_constant_speed: bool,
    #[serde(default = "default_true")]
    pub mania_show_barlines: bool,
    #[serde(default)]
    pub mania_judgement_visibility: ManiaJudgementVisibility,
    #[serde(default)]
    pub mania_timing_based_note_colouring: bool,
    #[serde(default)]
    pub mania_stage_offset_x: f32,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            ssaa_scale: 2,
            show_pp_counter: true,
            show_hit_error_meter: true,
            show_key_counter: true,
            show_combo_burst: true,
            show_slider_break_cross: true,
            show_beatmap_video: true,
            background_dim: 0.80,
            cursor_size: 1.0,
            snaking_sliders: true,
            hit_lighting: true,
            ignore_beatmap_combo_colours: false,
            ignore_beatmap_hitsounds: false,
            music_volume: 0.65,
            hitsound_volume: 0.85,
            end_screen_seconds: 5.0,
            encoder: VideoEncoderKind::Auto,
            video_cq: 16,
            mania_scroll_speed: 24.0,
            mania_auto_scroll_speed: true,
            mania_scroll_direction: ManiaScrollDirection::SkinDefault,
            mania_constant_speed: false,
            mania_show_barlines: true,
            mania_judgement_visibility: ManiaJudgementVisibility::SkinDefault,
            mania_timing_based_note_colouring: false,
            mania_stage_offset_x: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderProgress {
    pub phase: String,
    pub current_frame: u64,
    pub total_frames: u64,
    pub percent: f64,
    pub fps: f64,
    pub elapsed_secs: f64,
    pub eta_secs: f64,
    pub adapter_name: String,
}

struct AnimRegion {
    frames: Vec<AtlasRegion>,
    frame_duration_ms: f64,
}

impl AnimRegion {
    fn frame_at(&self, elapsed_ms: f64, loop_anim: bool) -> AtlasRegion {
        if self.frames.len() <= 1 || self.frame_duration_ms <= 0.0 {
            return self.frames[0];
        }
        let idx = (elapsed_ms.max(0.0) / self.frame_duration_ms).floor() as usize;
        if loop_anim {
            self.frames[idx % self.frames.len()]
        } else {
            self.frames[idx.min(self.frames.len() - 1)]
        }
    }
}

struct FontAtlasSet {
    digits: [Option<AtlasRegion>; 10],
    comma: Option<AtlasRegion>,
    dot: Option<AtlasRegion>,
    percent: Option<AtlasRegion>,
    x_char: Option<AtlasRegion>,
    pp_suffix: Option<AtlasRegion>,
    overlap: f32,
}

impl FontAtlasSet {
    fn has_digits(&self) -> bool {
        self.digits[0].is_some() && self.digits[1].is_some()
    }

    fn glyph(&self, ch: char) -> Option<AtlasRegion> {
        match ch {
            '0'..='9' => self.digits[(ch as usize) - ('0' as usize)],
            ',' => self.comma,
            '.' => self.dot,
            '%' => self.percent,
            'x' => self.x_char,
            'p' => self.pp_suffix,
            _ => None,
        }
    }

    fn measure(&self, text: &str, max_height: Option<f32>) -> (f32, f32) {
        let mut w = 0.0_f32;
        let mut h = 0.0_f32;
        let chars: Vec<char> = text.chars().collect();
        for (i, &ch) in chars.iter().enumerate() {
            let Some(reg) = self.glyph(ch) else { continue };
            let mut gw = reg.display_width();
            let mut gh = reg.display_height();
            if let Some(mh) = max_height {
                if gh > mh {
                    let s = mh / gh;
                    gw *= s;
                    gh *= s;
                }
            }
            h = h.max(gh);
            w += gw;
            if i + 1 < chars.len() {
                w -= self.overlap;
            }
        }
        (w.max(0.0), h)
    }
}

struct ManiaColumnGpuAssets {
    key_up: Option<AnimRegion>,
    key_down: Option<AnimRegion>,
    note: Option<AnimRegion>,
    hold_head: Option<AnimRegion>,
    hold_body: Option<AnimRegion>,
    hold_tail: Option<AnimRegion>,
    lighting_n: Option<AnimRegion>,
    lighting_l: Option<AnimRegion>,
}

struct ManiaGpuAssets {
    columns: Vec<ManiaColumnGpuAssets>,
    stage_left: Option<AtlasRegion>,
    stage_right: Option<AtlasRegion>,
    stage_bottom: Option<AtlasRegion>,
    stage_hint: Option<AtlasRegion>,
    stage_light: Option<AnimRegion>,
    hit300g: Option<AnimRegion>,
    hit300: Option<AnimRegion>,
    hit200: Option<AnimRegion>,
    hit100: Option<AnimRegion>,
    hit50: Option<AnimRegion>,
    hit0: Option<AnimRegion>,
    default_hit300g: Option<AnimRegion>,
    default_hit300: Option<AnimRegion>,
    hit300g_visually_empty: bool,
    hit300_visually_empty: bool,
}

struct SkinGpuAssets {
    background: Option<AtlasRegion>,
    hitcircle: Option<AtlasRegion>,
    hitcircle_overlay: Option<AtlasRegion>,
    sliderstartcircle: Option<AtlasRegion>,
    sliderstartcircle_overlay: Option<AtlasRegion>,
    sliderendcircle: Option<AtlasRegion>,
    sliderendcircle_overlay: Option<AtlasRegion>,
    approachcircle: Option<AtlasRegion>,
    sliderb: Option<AnimRegion>,
    sliderb_nd: Option<AtlasRegion>,
    sliderb_spec: Option<AtlasRegion>,
    sliderfollowcircle: Option<AnimRegion>,
    sliderscorepoint: Option<AnimRegion>,
    reversearrow: Option<AtlasRegion>,
    followpoint: Option<AnimRegion>,

    spinner_top: Option<AtlasRegion>,
    spinner_bottom: Option<AtlasRegion>,
    spinner_middle: Option<AtlasRegion>,
    spinner_middle2: Option<AtlasRegion>,
    spinner_glow: Option<AtlasRegion>,
    spinner_approachcircle: Option<AtlasRegion>,
    spinner_bg: Option<AtlasRegion>,
    spinner_circle: Option<AtlasRegion>,
    spinner_metre: Option<AtlasRegion>,
    spinner_clear: Option<AtlasRegion>,
    spinner_spin: Option<AtlasRegion>,

    hit300: Option<AnimRegion>,
    hit300g: Option<AnimRegion>,
    hit300k: Option<AnimRegion>,
    hit100: Option<AnimRegion>,
    hit100k: Option<AnimRegion>,
    hit50: Option<AnimRegion>,
    hit0: Option<AnimRegion>,
    slidertickmiss: Option<AnimRegion>,
    sliderendmiss: Option<AnimRegion>,
    particle300: Option<AtlasRegion>,
    particle100: Option<AtlasRegion>,
    particle50: Option<AtlasRegion>,
    lighting: Option<AtlasRegion>,

    cursor: Option<AtlasRegion>,
    cursormiddle: Option<AtlasRegion>,
    cursortrail: Option<AtlasRegion>,
    cursor_ripple: Option<AtlasRegion>,
    cursor_smoke: Option<AtlasRegion>,
    star2: Option<AtlasRegion>,

    scorebar_bg: Option<AtlasRegion>,
    scorebar_colour: Option<AnimRegion>,
    scorebar_marker: Option<AtlasRegion>,
    scorebar_ki: Option<AtlasRegion>,
    scorebar_kidanger: Option<AtlasRegion>,
    scorebar_kidanger2: Option<AtlasRegion>,

    inputoverlay_bg: Option<AtlasRegion>,
    inputoverlay_key: Option<AtlasRegion>,
    comboburst: Option<AnimRegion>,
    play_warningarrow: Option<AtlasRegion>,
    ready: Option<AtlasRegion>,
    count3: Option<AtlasRegion>,
    count2: Option<AtlasRegion>,
    count1: Option<AtlasRegion>,
    go: Option<AtlasRegion>,
    section_pass: Option<AtlasRegion>,
    section_fail: Option<AtlasRegion>,

    ranking_panel: Option<AtlasRegion>,
    ranking_title: Option<AtlasRegion>,
    ranking_maxcombo: Option<AtlasRegion>,
    ranking_accuracy: Option<AtlasRegion>,
    ranking_graph: Option<AtlasRegion>,
    ranking_perfect: Option<AtlasRegion>,
    ranking_bg_overlay: Option<AtlasRegion>,
    grades: HashMap<String, AtlasRegion>,
    grades_small: HashMap<String, AtlasRegion>,
    mod_icons: HashMap<String, AtlasRegion>,
    custom_sprites: HashMap<String, AtlasRegion>,

    font_hitcircle: FontAtlasSet,
    font_score: FontAtlasSet,
    font_combo: FontAtlasSet,
    font_scoreentry: FontAtlasSet,
    mania: Option<ManiaGpuAssets>,
    is_argon: bool,
}

fn upload_tex(
    gpu: &mut GpuContext,
    skin: &SkinPackage,
    name: &str,
    max_disp: Option<(f32, f32)>,
) -> Option<AtlasRegion> {
    let dt = skin.get_texture_with_max_size(name, max_disp)?;
    gpu.atlas
        .upload_rgba(&gpu.queue, dt.width, dt.height, dt.scale_adjust, &dt.rgba)
        .ok()
}

fn upload_anim(
    gpu: &mut GpuContext,
    skin: &SkinPackage,
    name: &str,
    sep: &str,
    apply_cfg_fps: bool,
    max_disp: Option<(f32, f32)>,
) -> Option<AnimRegion> {
    let seq = skin.get_animation(name, sep, apply_cfg_fps, max_disp)?;
    let mut frames = Vec::with_capacity(seq.frames.len());
    for f in seq.frames {
        if let Ok(reg) = gpu
            .atlas
            .upload_rgba(&gpu.queue, f.width, f.height, f.scale_adjust, &f.rgba)
        {
            frames.push(reg);
        }
    }
    if frames.is_empty() {
        None
    } else {
        Some(AnimRegion {
            frames,
            frame_duration_ms: seq.frame_duration_ms,
        })
    }
}

fn upload_anim_with_fallback<F>(
    gpu: &mut GpuContext,
    skin: &SkinPackage,
    name: &str,
    sep: &str,
    apply_cfg_fps: bool,
    max_disp: Option<(f32, f32)>,
    fallback_fn: F,
) -> Option<AnimRegion>
where
    F: FnOnce() -> (u32, u32, f32, Vec<u8>),
{
    if let Some(seq) = upload_anim(gpu, skin, name, sep, apply_cfg_fps, max_disp) {
        return Some(seq);
    }
    if skin.has_texture(name) {
        return None;
    }
    let (w, h, sa, rgba) = fallback_fn();
    let reg = gpu.atlas.upload_rgba(&gpu.queue, w, h, sa, &rgba).ok()?;
    Some(AnimRegion {
        frames: vec![reg],
        frame_duration_ms: 1000.0 / 60.0,
    })
}

fn upload_tex_with_fallback<F>(
    gpu: &mut GpuContext,
    skin: &SkinPackage,
    name: &str,
    max_disp: Option<(f32, f32)>,
    fallback_fn: F,
) -> Option<AtlasRegion>
where
    F: FnOnce() -> (u32, u32, f32, Vec<u8>),
{
    if let Some(reg) = upload_tex(gpu, skin, name, max_disp) {
        return Some(reg);
    }
    if skin.has_texture(name) {
        return None;
    }
    let (w, h, sa, rgba) = fallback_fn();
    gpu.atlas.upload_rgba(&gpu.queue, w, h, sa, &rgba).ok()
}

fn raster_circle_sprite(size: u32, r_inner: f32, r_outer: f32, fill_center_alpha: f32) -> (u32, u32, f32, Vec<u8>) {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - c;
            let dy = y as f32 + 0.5 - c;
            let d = (dx * dx + dy * dy).sqrt();
            let ring_a = ((d - (r_inner - 1.5)).clamp(0.0, 1.0)) * (1.0 - (d - r_outer).clamp(0.0, 1.0));
            let center_a = if d < r_inner { fill_center_alpha } else { 0.0 };
            let a = ring_a.max(center_a).clamp(0.0, 1.0);
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = (a * 255.0).round() as u8;
        }
    }
    (size, size, 2.0, rgba)
}

fn raster_approach_circle() -> (u32, u32, f32, Vec<u8>) {
    // Default osu! 256x256 @2x crisp white ring (128x128 @1x display size)
    raster_circle_sprite(256, 114.0, 123.0, 0.0)
}

fn raster_hitcircle() -> (u32, u32, f32, Vec<u8>) {
    raster_circle_sprite(256, 108.0, 116.0, 0.85)
}

fn raster_hitcircle_overlay() -> (u32, u32, f32, Vec<u8>) {
    raster_circle_sprite(256, 108.0, 120.0, 0.0)
}

fn raster_argon_hitcircle() -> (u32, u32, f32, Vec<u8>) {
    // Mirrors osu!lazer ArgonMainCirclePiece rings (inner fill, inner gradient, bright outer gradient, edge backing)
    let size = 256u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 * 0.5;
    for y in 0..size {
        let ny = ((y as f32 + 0.5) / size as f32).clamp(0.0, 1.0);
        for x in 0..size {
            let dx = x as f32 + 0.5 - c;
            let dy = y as f32 + 0.5 - c;
            let d = (dx * dx + dy * dy).sqrt();
            let edge_a = (1.0 - (d - 122.0).clamp(0.0, 2.0) * 0.5).clamp(0.0, 1.0);
            if edge_a <= 0.0 {
                continue;
            }
            let lum = if d < 54.0 {
                0.18
            } else if d < 82.0 {
                0.56 - 0.10 * ny
            } else if d < 114.0 {
                1.0 - 0.14 * ny
            } else {
                0.16
            };
            let v = (lum * 255.0).round().clamp(0.0, 255.0) as u8;
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = v;
            rgba[idx + 1] = v;
            rgba[idx + 2] = v;
            rgba[idx + 3] = (edge_a * 255.0).round() as u8;
        }
    }
    (size, size, 2.0, rgba)
}

fn raster_argon_hitcircle_overlay() -> (u32, u32, f32, Vec<u8>) {
    raster_circle_sprite(256, 114.5, 123.5, 0.0)
}

fn raster_argon_sliderball() -> (u32, u32, f32, Vec<u8>) {
    let size = 256u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 * 0.5;
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5 - c;
            let py = y as f32 + 0.5 - c;
            let d = (px * px + py * py).sqrt();
            let ring_a = ((d - 98.0).clamp(0.0, 1.5) / 1.5) * (1.0 - (d - 115.0).clamp(0.0, 1.5) / 1.5);
            let inner_a = if d < 98.0 { 0.34 } else { 0.0 };
            let tip_dist = ((px - 18.0) + py.abs()).abs();
            let arrow_a = if tip_dist <= 5.5 && px >= -10.0 && px <= 22.0 && py.abs() <= 28.0 {
                1.0
            } else {
                0.0
            };
            let a = ring_a.max(inner_a).max(arrow_a).clamp(0.0, 1.0);
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = (a * 255.0).round() as u8;
        }
    }
    (size, size, 2.0, rgba)
}

fn raster_argon_cursor() -> (u32, u32, f32, Vec<u8>) {
    let size = 96u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - c;
            let dy = y as f32 + 0.5 - c;
            let d = (dx * dx + dy * dy).sqrt();
            let fill: f32 = if d <= 20.0 { 0.95 } else { 0.0 };
            let ring = ((d - 18.0).clamp(0.0, 1.5) / 1.5) * (1.0 - (d - 24.0).clamp(0.0, 2.0) * 0.5);
            let glow = (1.0 - (d / 34.0)).clamp(0.0, 1.0) * 0.25;
            let a = fill.max(ring).max(glow).clamp(0.0, 1.0);
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = (a * 255.0).round() as u8;
        }
    }
    (size, size, 2.0, rgba)
}

fn raster_reverse_arrow() -> (u32, u32, f32, Vec<u8>) {
    let size = 128u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 * 0.5;
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5 - c;
            let py = (y as f32 + 0.5 - c).abs();
            // Right-pointing chevron arrow (>-)
            let on_shaft = py <= 5.5 && px >= -30.0 && px <= 24.0;
            let tip_dist = ((px - 26.0) + py).abs();
            let on_tip = tip_dist <= 6.5 && px >= 4.0 && px <= 30.0 && py <= 26.0;
            let a = if on_shaft || on_tip { 1.0_f32 } else { 0.0 };
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = (a * 255.0).round() as u8;
        }
    }
    (size, size, 2.0, rgba)
}

fn raster_slider_tick() -> (u32, u32, f32, Vec<u8>) {
    raster_circle_sprite(32, 0.0, 11.0, 1.0)
}

fn raster_follow_circle() -> (u32, u32, f32, Vec<u8>) {
    raster_circle_sprite(256, 112.0, 122.0, 0.10)
}

fn raster_cursor() -> (u32, u32, f32, Vec<u8>) {
    let size = 96u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - c;
            let dy = y as f32 + 0.5 - c;
            let d = (dx * dx + dy * dy).sqrt();
            let a = (1.0 - (d / 32.0)).clamp(0.0, 1.0);
            let core = if d <= 16.0 { 1.0 } else { a * 0.7 };
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = 220;
            rgba[idx + 1] = 245;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = (core * 255.0).round() as u8;
        }
    }
    (size, size, 2.0, rgba)
}

fn raster_red_cross(size: u32, thickness: f32) -> (u32, u32, f32, Vec<u8>) {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 * 0.5;
    let arm = size as f32 * 0.34;
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5 - c;
            let py = y as f32 + 0.5 - c;
            let d1 = ((px - py).abs()) * std::f32::consts::FRAC_1_SQRT_2;
            let d2 = ((px + py).abs()) * std::f32::consts::FRAC_1_SQRT_2;
            let d_diag = d1.min(d2);
            let within = px.abs() <= arm && py.abs() <= arm;
            if within && d_diag <= thickness + 2.5 {
                let edge = (1.0 - (d_diag - thickness).max(0.0) / 2.2).clamp(0.0, 1.0);
                let is_outline = d_diag > thickness - 0.8;
                let idx = ((y * size + x) * 4) as usize;
                if is_outline {
                    rgba[idx] = 40;
                    rgba[idx + 1] = 8;
                    rgba[idx + 2] = 8;
                    rgba[idx + 3] = (edge * 220.0).round() as u8;
                } else {
                    rgba[idx] = 255;
                    rgba[idx + 1] = 52;
                    rgba[idx + 2] = 52;
                    rgba[idx + 3] = (edge * 255.0).round() as u8;
                }
            }
        }
    }
    (size, size, 2.0, rgba)
}

fn load_font_set(
    gpu: &mut GpuContext,
    skin: &SkinPackage,
    prefix: &str,
    overlap: f32,
    max_disp: Option<(f32, f32)>,
) -> FontAtlasSet {
    let mut digits: [Option<AtlasRegion>; 10] = [None; 10];
    for d in 0..10 {
        digits[d] = upload_tex(gpu, skin, &format!("{prefix}-{d}"), max_disp);
    }
    FontAtlasSet {
        digits,
        comma: upload_tex(gpu, skin, &format!("{prefix}-comma"), max_disp),
        dot: upload_tex(gpu, skin, &format!("{prefix}-dot"), max_disp),
        percent: upload_tex(gpu, skin, &format!("{prefix}-percent"), max_disp),
        x_char: upload_tex(gpu, skin, &format!("{prefix}-x"), max_disp),
        pp_suffix: upload_tex(gpu, skin, &format!("{prefix}-pp"), max_disp),
        overlap,
    }
}

fn seq_is_visually_empty(seq: &crate::skin::TextureSequence) -> bool {
    seq.frames
        .iter()
        .all(|f| f.rgba.chunks_exact(4).all(|px| px[3] <= 2))
}

fn upload_seq_frames(
    gpu: &mut GpuContext,
    seq: crate::skin::TextureSequence,
    override_frame_ms: Option<f64>,
) -> Option<AnimRegion> {
    let mut frames = Vec::with_capacity(seq.frames.len());
    let n = seq.frames.len();
    for f in seq.frames {
        if let Ok(reg) = gpu
            .atlas
            .upload_rgba(&gpu.queue, f.width, f.height, f.scale_adjust, &f.rgba)
        {
            frames.push(reg);
        }
    }
    if frames.is_empty() {
        return None;
    }
    let frame_duration_ms = override_frame_ms.unwrap_or(seq.frame_duration_ms);
    let _ = n;
    Some(AnimRegion {
        frames,
        frame_duration_ms,
    })
}

impl ManiaGpuAssets {
    fn load(gpu: &mut GpuContext, skin: &SkinPackage, mania: &ManiaBeatmapData) -> Self {
        let total_cols = mania.total_columns.max(1);
        let mcfg = skin.mania_config(total_cols);
        let mania_max = Some((512.0, 1024.0));
        let hit_max = Some((480.0, 360.0));

        let upload_mania_anim =
            |gpu: &mut GpuContext, name: &str, max_disp: Option<(f32, f32)>, frame_ms: Option<f64>| {
                let seq = skin.get_animation(name, "-", true, max_disp)?;
                upload_seq_frames(gpu, seq, frame_ms)
            };

        let upload_explosion_anim = |gpu: &mut GpuContext, name: &str| -> Option<AnimRegion> {
            let seq = skin.get_animation(name, "-", false, mania_max)?;
            let f_ms = if seq.frames.len() > 1 {
                (170.0 / seq.frames.len() as f64).max(1000.0 / 60.0)
            } else {
                1000.0 / 60.0
            };
            upload_seq_frames(gpu, seq, Some(f_ms))
        };

        let mut columns = Vec::with_capacity(total_cols);
        let mut global_col = 0usize;
        for stage in &mania.stages {
            let scols = stage.columns.max(1);
            let scfg = if mania.stages.len() > 1 {
                skin.mania_config(scols)
            } else {
                mcfg.clone()
            };
            for c_in_stage in 0..scols {
                if global_col >= total_cols {
                    break;
                }
                let suffix = ManiaSkinConfig::fallback_column_suffix(c_in_stage, scols);
                let key_up_name = scfg
                    .image_lookups
                    .get(&format!("KeyImage{c_in_stage}"))
                    .cloned()
                    .unwrap_or_else(|| format!("mania-key{suffix}"));
                let key_down_name = scfg
                    .image_lookups
                    .get(&format!("KeyImage{c_in_stage}D"))
                    .cloned()
                    .unwrap_or_else(|| format!("mania-key{suffix}D"));
                let note_name = scfg
                    .image_lookups
                    .get(&format!("NoteImage{c_in_stage}"))
                    .cloned()
                    .unwrap_or_else(|| format!("mania-note{suffix}"));
                let head_name = scfg
                    .image_lookups
                    .get(&format!("NoteImage{c_in_stage}H"))
                    .cloned()
                    .unwrap_or_else(|| format!("mania-note{suffix}H"));
                let body_name = scfg
                    .image_lookups
                    .get(&format!("NoteImage{c_in_stage}L"))
                    .cloned()
                    .unwrap_or_else(|| format!("mania-note{suffix}L"));
                let tail_explicit = scfg
                    .image_lookups
                    .get(&format!("NoteImage{c_in_stage}T"))
                    .cloned();

                let light_n_name = scfg
                    .image_lookups
                    .get("LightingN")
                    .cloned()
                    .unwrap_or_else(|| "lightingN".to_string());
                let light_l_name = scfg
                    .image_lookups
                    .get("LightingL")
                    .cloned()
                    .unwrap_or_else(|| "lightingL".to_string());

                let key_up = upload_mania_anim(gpu, &key_up_name, mania_max, None);
                let key_down = upload_mania_anim(gpu, &key_down_name, mania_max, None);
                let note = upload_mania_anim(gpu, &note_name, mania_max, None);
                let hold_head = upload_mania_anim(gpu, &head_name, mania_max, None)
                    .or_else(|| upload_mania_anim(gpu, &note_name, mania_max, None));
                // Do not crop hold_body (`None` max_disp) so vertical stretch stays crisp
                let hold_body = upload_mania_anim(gpu, &body_name, None, Some(30.0));
                let hold_tail = tail_explicit
                    .as_deref()
                    .and_then(|tn| upload_mania_anim(gpu, tn, mania_max, None))
                    .or_else(|| upload_mania_anim(gpu, &format!("mania-note{suffix}T"), mania_max, None))
                    .or_else(|| upload_mania_anim(gpu, &head_name, mania_max, None))
                    .or_else(|| upload_mania_anim(gpu, &note_name, mania_max, None));

                let lighting_n = upload_explosion_anim(gpu, &light_n_name);
                let lighting_l = upload_explosion_anim(gpu, &light_l_name);

                columns.push(ManiaColumnGpuAssets {
                    key_up,
                    key_down,
                    note,
                    hold_head,
                    hold_body,
                    hold_tail,
                    lighting_n,
                    lighting_l,
                });
                global_col += 1;
            }
        }

        let stage_left = upload_tex(
            gpu,
            skin,
            mcfg.image_or("StageLeft", "mania-stage-left"),
            Some((256.0, 1024.0)),
        );
        let stage_right = upload_tex(
            gpu,
            skin,
            mcfg.image_or("StageRight", "mania-stage-right"),
            Some((256.0, 1024.0)),
        );
        let stage_bottom = mcfg
            .image_lookups
            .get("StageBottom")
            .and_then(|s| upload_tex(gpu, skin, s, Some((1024.0, 256.0))))
            .or_else(|| upload_tex(gpu, skin, "mania-stage-bottom", Some((1024.0, 256.0))));
        let stage_hint = upload_tex(
            gpu,
            skin,
            mcfg.image_or("StageHint", "mania-stage-hint"),
            Some((1024.0, 256.0)),
        );
        let stage_light_fps_ms = 1000.0 / (mcfg.light_frame_per_second.max(1) as f64);
        let stage_light = upload_mania_anim(
            gpu,
            mcfg.image_or("StageLight", "mania-stage-light"),
            Some((256.0, 1024.0)),
            Some(stage_light_fps_ms),
        );

        let hit_frame_ms = Some(1000.0 / 20.0);
        let load_hit_with_empty_flag = |gpu: &mut GpuContext, key: &str, def: &str| {
            let name = mcfg.image_or(key, def);
            if let Some(seq) = skin.get_animation(name, "-", true, hit_max) {
                let empty = seq_is_visually_empty(&seq);
                (upload_seq_frames(gpu, seq, hit_frame_ms), empty)
            } else {
                (None, true)
            }
        };

        let (hit300g, hit300g_visually_empty) =
            load_hit_with_empty_flag(gpu, "Hit300g", "mania-hit300g");
        let (hit300, hit300_visually_empty) =
            load_hit_with_empty_flag(gpu, "Hit300", "mania-hit300");
        let (hit200, _) = load_hit_with_empty_flag(gpu, "Hit200", "mania-hit200");
        let (hit100, _) = load_hit_with_empty_flag(gpu, "Hit100", "mania-hit100");
        let (hit50, _) = load_hit_with_empty_flag(gpu, "Hit50", "mania-hit50");
        let (hit0, _) = load_hit_with_empty_flag(gpu, "Hit0", "mania-hit0");

        let (default_hit300g, default_hit300) = if hit300g_visually_empty || hit300_visually_empty {
            let classic = SkinPackage::builtin_classic();
            let d300g = classic
                .get_animation("mania-hit300g", "-", true, hit_max)
                .and_then(|s| upload_seq_frames(gpu, s, hit_frame_ms));
            let d300 = classic
                .get_animation("mania-hit300", "-", true, hit_max)
                .and_then(|s| upload_seq_frames(gpu, s, hit_frame_ms));
            (d300g, d300)
        } else {
            (None, None)
        };

        Self {
            columns,
            stage_left,
            stage_right,
            stage_bottom,
            stage_hint,
            stage_light,
            hit300g,
            hit300,
            hit200,
            hit100,
            hit50,
            hit0,
            default_hit300g,
            default_hit300,
            hit300g_visually_empty,
            hit300_visually_empty,
        }
    }
}

impl SkinGpuAssets {
    fn load(
        gpu: &mut GpuContext,
        skin: &SkinPackage,
        beatmap_bg_path: Option<&Path>,
        mania_map: Option<&ManiaBeatmapData>,
    ) -> Self {
        let background = beatmap_bg_path.and_then(|p| {
            let bytes = std::fs::read(p).ok()?;
            let img = image::load_from_memory(&bytes).ok()?;
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            gpu.atlas.upload_rgba(&gpu.queue, w, h, 1.0, &rgba).ok()
        });

        let hc_max = Some((320.0, 320.0));
        let fc_max = Some((400.0, 400.0));
        let fp_max = Some((128.0, 64.0));
        let tick_max = Some((128.0, 128.0));
        let hit_max = Some((360.0, 360.0));
        let ui_max = Some((1280.0, 1280.0));

        let mut grades = HashMap::new();
        let mut grades_small = HashMap::new();
        for r in ["X", "XH", "S", "SH", "A", "B", "C", "D"] {
            if let Some(reg) = upload_tex(gpu, skin, &format!("ranking-{r}"), ui_max) {
                grades.insert(r.to_string(), reg);
            }
            if let Some(reg) = upload_tex(gpu, skin, &format!("ranking-{r}-small"), Some((128.0, 128.0))) {
                grades_small.insert(r.to_string(), reg);
            }
        }

        let mut mod_icons = HashMap::new();
        let mod_map = [
            ("DT", "selection-mod-doubletime"),
            ("NC", "selection-mod-nightcore"),
            ("HD", "selection-mod-hidden"),
            ("HR", "selection-mod-hardrock"),
            ("EZ", "selection-mod-easy"),
            ("HT", "selection-mod-halftime"),
            ("NF", "selection-mod-nofail"),
            ("FL", "selection-mod-flashlight"),
            ("SD", "selection-mod-suddendeath"),
            ("PF", "selection-mod-perfect"),
            ("SO", "selection-mod-spunout"),
            ("RX", "selection-mod-relax"),
            ("AP", "selection-mod-relax2"),
            ("SV2", "selection-mod-scorev2"),
            ("FI", "selection-mod-fadein"),
            ("MR", "selection-mod-mirror"),
            ("RD", "selection-mod-random"),
            ("DS", "selection-mod-keycoop"),
            ("1K", "selection-mod-key1"),
            ("2K", "selection-mod-key2"),
            ("3K", "selection-mod-key3"),
            ("4K", "selection-mod-key4"),
            ("5K", "selection-mod-key5"),
            ("6K", "selection-mod-key6"),
            ("7K", "selection-mod-key7"),
            ("8K", "selection-mod-key8"),
            ("9K", "selection-mod-key9"),
        ];
        for (acr, spr) in mod_map {
            if let Some(reg) = upload_tex(gpu, skin, spr, Some((160.0, 160.0))) {
                mod_icons.insert(acr.to_string(), reg);
            }
        }

        let mut custom_sprites = HashMap::new();
        for comp in skin
            .main_hud_components
            .iter()
            .chain(skin.mania_hud_components.iter().flatten())
        {
            if comp.short_type() == "SkinnableSprite" {
                if let Some(sname) = comp.settings.get("sprite_name").and_then(|v| v.as_str()) {
                    if !custom_sprites.contains_key(sname) {
                        if let Some(reg) = upload_tex(gpu, skin, sname, ui_max) {
                            custom_sprites.insert(sname.to_string(), reg);
                        }
                    }
                }
            }
        }

        let font_hitcircle = load_font_set(
            gpu,
            skin,
            &skin.ini.hit_circle_prefix,
            skin.ini.hit_circle_overlap,
            Some((320.0, 320.0)),
        );
        let font_score = load_font_set(gpu, skin, &skin.ini.score_prefix, skin.ini.score_overlap, Some((160.0, 160.0)));
        let font_combo = load_font_set(gpu, skin, &skin.ini.combo_prefix, skin.ini.combo_overlap, Some((160.0, 160.0)));
        let font_scoreentry = load_font_set(gpu, skin, "scoreentry", 1.0, Some((128.0, 128.0)));

        let hitcircle = upload_tex_with_fallback(
            gpu,
            skin,
            "hitcircle",
            hc_max,
            if skin.is_argon { raster_argon_hitcircle } else { raster_hitcircle },
        );
        let hitcircle_overlay = upload_tex_with_fallback(
            gpu,
            skin,
            "hitcircleoverlay",
            hc_max,
            if skin.is_argon { raster_argon_hitcircle_overlay } else { raster_hitcircle_overlay },
        );
        let sliderb = if skin.is_argon {
            upload_anim_with_fallback(gpu, skin, "sliderb", "", false, fc_max, raster_argon_sliderball)
        } else {
            upload_anim(gpu, skin, "sliderb", "", false, fc_max)
        };
        let cursor = upload_tex_with_fallback(
            gpu,
            skin,
            "cursor",
            Some((256.0, 256.0)),
            if skin.is_argon { raster_argon_cursor } else { raster_cursor },
        );

        Self {
            background,
            hitcircle,
            hitcircle_overlay,
            sliderstartcircle: upload_tex(gpu, skin, "sliderstartcircle", hc_max),
            sliderstartcircle_overlay: upload_tex(gpu, skin, "sliderstartcircleoverlay", hc_max),
            sliderendcircle: upload_tex(gpu, skin, "sliderendcircle", hc_max),
            sliderendcircle_overlay: upload_tex(gpu, skin, "sliderendcircleoverlay", hc_max),
            approachcircle: upload_tex_with_fallback(gpu, skin, "approachcircle", hc_max, raster_approach_circle),
            sliderb,
            sliderb_nd: upload_tex(gpu, skin, "sliderb-nd", fc_max),
            sliderb_spec: upload_tex(gpu, skin, "sliderb-spec", fc_max),
            sliderfollowcircle: upload_anim_with_fallback(gpu, skin, "sliderfollowcircle", "-", true, fc_max, raster_follow_circle),
            sliderscorepoint: upload_anim_with_fallback(gpu, skin, "sliderscorepoint", "-", false, tick_max, raster_slider_tick),
            reversearrow: upload_tex_with_fallback(gpu, skin, "reversearrow", hc_max, raster_reverse_arrow),
            followpoint: upload_anim(gpu, skin, "followpoint", "-", true, fp_max),

            spinner_top: upload_tex(gpu, skin, "spinner-top", ui_max),
            spinner_bottom: upload_tex(gpu, skin, "spinner-bottom", ui_max),
            spinner_middle: upload_tex(gpu, skin, "spinner-middle", ui_max),
            spinner_middle2: upload_tex(gpu, skin, "spinner-middle2", ui_max),
            spinner_glow: upload_tex(gpu, skin, "spinner-glow", ui_max),
            spinner_approachcircle: upload_tex(gpu, skin, "spinner-approachcircle", ui_max),
            spinner_bg: upload_tex(gpu, skin, "spinner-background", ui_max),
            spinner_circle: upload_tex(gpu, skin, "spinner-circle", ui_max),
            spinner_metre: upload_tex(gpu, skin, "spinner-metre", ui_max),
            spinner_clear: upload_tex(gpu, skin, "spinner-clear", ui_max),
            spinner_spin: upload_tex(gpu, skin, "spinner-spin", ui_max),

            hit300: upload_anim(gpu, skin, "hit300", "-", false, hit_max),
            hit300g: upload_anim(gpu, skin, "hit300g", "-", false, hit_max),
            hit300k: upload_anim(gpu, skin, "hit300k", "-", false, hit_max),
            hit100: upload_anim(gpu, skin, "hit100", "-", false, hit_max),
            hit100k: upload_anim(gpu, skin, "hit100k", "-", false, hit_max),
            hit50: upload_anim(gpu, skin, "hit50", "-", false, hit_max),
            hit0: upload_anim_with_fallback(gpu, skin, "hit0", "-", false, hit_max, || raster_red_cross(160, 10.0)),
            slidertickmiss: upload_anim_with_fallback(gpu, skin, "slidertickmiss", "-", false, tick_max, || raster_red_cross(88, 6.5)),
            sliderendmiss: upload_anim(gpu, skin, "sliderendmiss", "-", false, tick_max),
            particle300: upload_tex(gpu, skin, "particle300", tick_max),
            particle100: upload_tex(gpu, skin, "particle100", tick_max),
            particle50: upload_tex(gpu, skin, "particle50", tick_max),
            lighting: upload_tex(gpu, skin, "lighting", fc_max),

            cursor,
            cursormiddle: upload_tex(gpu, skin, "cursormiddle", Some((256.0, 256.0))),
            cursortrail: upload_tex(gpu, skin, "cursortrail", Some((256.0, 256.0))),
            cursor_ripple: upload_tex(gpu, skin, "cursor-ripple", Some((256.0, 256.0))),
            cursor_smoke: upload_tex(gpu, skin, "cursor-smoke", Some((256.0, 256.0))),
            star2: upload_tex(gpu, skin, "star2", Some((128.0, 128.0))),

            scorebar_bg: upload_tex(gpu, skin, "scorebar-bg", ui_max),
            scorebar_colour: upload_anim(gpu, skin, "scorebar-colour", "-", true, Some((1024.0, 256.0))),
            scorebar_marker: upload_tex(gpu, skin, "scorebar-marker", Some((128.0, 128.0))),
            scorebar_ki: upload_tex(gpu, skin, "scorebar-ki", Some((160.0, 160.0))),
            scorebar_kidanger: upload_tex(gpu, skin, "scorebar-kidanger", Some((160.0, 160.0))),
            scorebar_kidanger2: upload_tex(gpu, skin, "scorebar-kidanger2", Some((160.0, 160.0))),

            inputoverlay_bg: upload_tex(gpu, skin, "inputoverlay-background", Some((512.0, 512.0))),
            inputoverlay_key: upload_tex(gpu, skin, "inputoverlay-key", Some((160.0, 160.0))),
            comboburst: upload_anim(gpu, skin, "comboburst", "-", false, ui_max),
            play_warningarrow: upload_tex(gpu, skin, "play-warningarrow", Some((256.0, 256.0))),
            ready: upload_tex(gpu, skin, "ready", ui_max),
            count3: upload_tex(gpu, skin, "count3", ui_max),
            count2: upload_tex(gpu, skin, "count2", ui_max),
            count1: upload_tex(gpu, skin, "count1", ui_max),
            go: upload_tex(gpu, skin, "Go", ui_max),
            section_pass: upload_tex(gpu, skin, "section-pass", ui_max),
            section_fail: upload_tex(gpu, skin, "section-fail", ui_max),

            ranking_panel: upload_tex(gpu, skin, "ranking-panel", ui_max),
            ranking_title: upload_tex(gpu, skin, "ranking-title", ui_max),
            ranking_maxcombo: upload_tex(gpu, skin, "ranking-maxcombo", Some((512.0, 256.0))),
            ranking_accuracy: upload_tex(gpu, skin, "ranking-accuracy", Some((512.0, 256.0))),
            ranking_graph: upload_tex(gpu, skin, "ranking-graph", ui_max),
            ranking_perfect: upload_tex(gpu, skin, "ranking-perfect", ui_max),
            ranking_bg_overlay: upload_tex(gpu, skin, "ranking-background-overlay", ui_max),
            grades,
            grades_small,
            mod_icons,
            custom_sprites,

            font_hitcircle,
            font_score,
            font_combo,
            font_scoreentry,
            mania: mania_map.map(|m| ManiaGpuAssets::load(gpu, skin, m)),
            is_argon: skin.is_argon,
        }
    }
}

fn ease_out_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

fn ease_out_quint(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(5)
}

fn ease_in_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t
}

fn ease_out_elastic_half(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t == 0.0 || t == 1.0 {
        return t;
    }
    2.0_f32.powf(-10.0 * t) * ((t * 10.0 - 0.75) * (std::f32::consts::TAU / 3.0)).sin() * 0.5 + 1.0
}

fn rgba_to_f32(c: [u8; 4], alpha_mul: f32) -> [f32; 4] {
    [
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
        (c[3] as f32 / 255.0) * alpha_mul,
    ]
}

fn darken(c: [f32; 4], amt: f32) -> [f32; 4] {
    let factor = 1.0 / (1.0 + amt);
    [c[0] * factor, c[1] * factor, c[2] * factor, c[3]]
}

fn lighten(c: [f32; 4], amt: f32) -> [f32; 4] {
    let a = amt * 0.5;
    [
        (c[0] * (1.0 + 0.5 * a) + a).min(1.0),
        (c[1] * (1.0 + 0.5 * a) + a).min(1.0),
        (c[2] * (1.0 + 0.5 * a) + a).min(1.0),
        c[3],
    ]
}

fn deterministic_hash(seed: usize, idx: usize) -> f32 {
    let mut x = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (idx as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    ((x & 0xFFFF) as f32) / 65535.0
}

struct TrailPart {
    pos_px: Vec2,
    spawn_time_ms: f64,
}

struct SmokePart {
    pos_px: Vec2,
    spawn_time_ms: f64,
}

struct FrameStateTracker {
    trail_parts: VecDeque<TrailPart>,
    smoke_parts: VecDeque<SmokePart>,
    last_trail_pos: Option<Vec2>,
    last_trail_time: f64,
    last_smoke_time: f64,
    displayed_score: f64,
    displayed_health: f64,
    displayed_pp: f64,
    last_combo: u32,
    combo_pop_start_ms: f64,
    combo_pop_val: u32,
    combo_prev_val: u32,
    combo_break_start_ms: f64,
    combo_break_val: u32,
    last_comboburst_milestone: u32,
    comboburst_start_ms: f64,
    comboburst_side_right: bool,
    prev_pressed: bool,
    cursor_expand_scale: f32,
}

impl FrameStateTracker {
    fn new() -> Self {
        Self {
            trail_parts: VecDeque::with_capacity(512),
            smoke_parts: VecDeque::with_capacity(256),
            last_trail_pos: None,
            last_trail_time: -1e9,
            last_smoke_time: -1e9,
            displayed_score: 0.0,
            displayed_health: 1.0,
            displayed_pp: 0.0,
            last_combo: 0,
            combo_pop_start_ms: -1e9,
            combo_pop_val: 0,
            combo_prev_val: 0,
            combo_break_start_ms: -1e9,
            combo_break_val: 0,
            last_comboburst_milestone: 0,
            comboburst_start_ms: -1e9,
            comboburst_side_right: false,
            prev_pressed: false,
            cursor_expand_scale: 1.0,
        }
    }

    fn step(
        &mut self,
        time_ms: f64,
        dt_ms: f64,
        cursor_px: Vec2,
        cursor_scale: f32,
        pressed: bool,
        smoke: bool,
        disjoint_trail: bool,
        trail_display_width_px: f32,
        hud: &HudSnapshot,
        enable_expand: bool,
    ) {
        // Trail spawning
        if disjoint_trail {
            if time_ms - self.last_trail_time >= 1000.0 / 60.0 {
                self.last_trail_time = time_ms;
                self.trail_parts.push_back(TrailPart {
                    pos_px: cursor_px,
                    spawn_time_ms: time_ms,
                });
            }
        } else {
            let interval = (trail_display_width_px * cursor_scale / 2.5).max(4.0);
            if let Some(prev) = self.last_trail_pos {
                let diff = cursor_px - prev;
                let dist = diff.length();
                if dist >= interval {
                    let dir = diff / dist;
                    let mut d = interval;
                    let stop_at = (dist - interval).max(0.0);
                    while d <= stop_at {
                        let p = prev + dir * d;
                        self.trail_parts.push_back(TrailPart {
                            pos_px: p,
                            spawn_time_ms: time_ms,
                        });
                        self.last_trail_pos = Some(p);
                        d += interval;
                    }
                }
            } else {
                self.last_trail_pos = Some(cursor_px);
            }
        }
        let trail_life = if disjoint_trail { 150.0 } else { 500.0 };
        while let Some(front) = self.trail_parts.front() {
            if time_ms - front.spawn_time_ms > trail_life {
                self.trail_parts.pop_front();
            } else {
                break;
            }
        }

        // Smoke
        if smoke && time_ms - self.last_smoke_time >= 16.0 {
            self.last_smoke_time = time_ms;
            self.smoke_parts.push_back(SmokePart {
                pos_px: cursor_px,
                spawn_time_ms: time_ms,
            });
        }
        while let Some(front) = self.smoke_parts.front() {
            if time_ms - front.spawn_time_ms > 4000.0 {
                self.smoke_parts.pop_front();
            } else {
                break;
            }
        }

        // Cursor expand
        if enable_expand {
            if pressed && !self.prev_pressed {
                self.cursor_expand_scale = 1.3;
            } else if !pressed {
                let t = (dt_ms / 100.0).clamp(0.0, 1.0) as f32;
                self.cursor_expand_scale += (1.0 - self.cursor_expand_scale) * t;
            }
        } else {
            self.cursor_expand_scale = 1.0;
        }
        self.prev_pressed = pressed;

        // Smooth rolling score, PP, health
        let score_lerp = (dt_ms / 160.0).clamp(0.0, 1.0);
        self.displayed_score += (hud.total_score as f64 - self.displayed_score) * score_lerp;
        self.displayed_pp += (hud.pp - self.displayed_pp) * score_lerp;
        let hp_lerp = (dt_ms / 120.0).clamp(0.0, 1.0);
        self.displayed_health += (hud.health - self.displayed_health) * hp_lerp;

        if hud.combo > self.last_combo && hud.combo > 0 {
            self.combo_pop_start_ms = time_ms;
            self.combo_prev_val = self.last_combo;
            self.combo_pop_val = hud.combo;
        } else if hud.combo == 0 && self.last_combo > 0 {
            self.combo_break_start_ms = time_ms;
            self.combo_break_val = self.last_combo;
        }
        if hud.combo >= 50 && (hud.combo / 50) > self.last_comboburst_milestone {
            self.last_comboburst_milestone = hud.combo / 50;
            self.comboburst_start_ms = time_ms;
            self.comboburst_side_right = self.last_comboburst_milestone % 2 == 1;
        } else if hud.combo == 0 {
            self.last_comboburst_milestone = 0;
        }
        self.last_combo = hud.combo;
    }
}

fn probe_video_duration_ms(video_path: &Path) -> Option<f64> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=duration:format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(video_path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.trim().parse::<f64>().ok())
        .find(|secs| secs.is_finite() && *secs > 0.0)
        .map(|secs| secs * 1000.0)
}

/// Computes osu!lazer `DrawableStoryboardVideo` fade envelope (500ms fade-in at StartTime, 500ms fade-out at end).
pub(crate) fn compute_video_alpha(
    time_ms: f64,
    video_offset_ms: f64,
    video_duration_ms: Option<f64>,
    has_video_frame: bool,
) -> f32 {
    if !has_video_frame || time_ms < video_offset_ms {
        return 0.0;
    }
    let fade_in = ((time_ms - video_offset_ms) / 500.0).clamp(0.0, 1.0);
    let fade_out = match video_duration_ms {
        Some(dur) if dur > 0.0 => ((video_offset_ms + dur - time_ms) / 500.0).clamp(0.0, 1.0),
        _ => 1.0,
    };
    (fade_in * fade_out) as f32
}

struct BeatmapVideoDecoder {
    child: Child,
    stdout: std::process::ChildStdout,
    frame_buf: Vec<u8>,
}

impl BeatmapVideoDecoder {
    fn spawn(
        video_path: &Path,
        seek_sec: f64,
        width: u32,
        height: u32,
        fps: u32,
        clock_rate: f64,
    ) -> Result<Self> {
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-v", "error"]);
        if seek_sec > 0.001 {
            cmd.args(["-ss", &format!("{seek_sec:.3}")]);
        }
        let vf = if (clock_rate - 1.0).abs() > 1e-4 {
            format!(
                "setpts=(PTS-STARTPTS)/{clock_rate:.6},fps={fps},scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height},setsar=1"
            )
        } else {
            format!(
                "setpts=PTS-STARTPTS,fps={fps},scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height},setsar=1"
            )
        };
        cmd.arg("-i")
            .arg(video_path)
            .args(["-map", "0:v:0", "-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("Failed to capture beatmap video decoder stdout"))?;
        Ok(Self {
            child,
            stdout,
            frame_buf: vec![0u8; (width * height * 4) as usize],
        })
    }

    fn read_next_frame(&mut self) -> Option<&[u8]> {
        if self.stdout.read_exact(&mut self.frame_buf).is_ok() {
            Some(&self.frame_buf)
        } else {
            None
        }
    }
}

impl Drop for BeatmapVideoDecoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn decode_single_video_frame(video_path: &Path, seek_sec: f64, width: u32, height: u32) -> Option<Vec<u8>> {
    let vf = format!("scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height},setsar=1");
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-ss", &format!("{:.3}", seek_sec.max(0.0))])
        .arg("-i")
        .arg(video_path)
        .args(["-map", "0:v:0", "-frames:v", "1", "-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"]);
    let out = cmd.output().ok()?;
    let expected = (width * height * 4) as usize;
    if out.status.success() && out.stdout.len() >= expected {
        Some(out.stdout[..expected].to_vec())
    } else {
        None
    }
}

struct PendingFrame {
    slot: usize,
    submission: wgpu::SubmissionIndex,
    ready: Receiver<Result<(), wgpu::BufferAsyncError>>,
}

impl PendingFrame {
    fn wait(&self, device: &wgpu::Device) -> Result<()> {
        match self.ready.try_recv() {
            Ok(result) => result?,
            Err(TryRecvError::Empty) => {
                device.poll(wgpu::Maintain::WaitForSubmissionIndex(
                    self.submission.clone(),
                ));
                self.ready.recv()??;
            }
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    fn send(self, gpu: &GpuContext, pipe: &VideoEncoderPipe) -> Result<()> {
        self.wait(&gpu.device)?;
        let buffer = &gpu.staging_ring[self.slot];
        let mut bytes = pipe.acquire_frame();
        copy_tight_rgba(
            &buffer.slice(..).get_mapped_range(),
            gpu.width,
            gpu.height,
            &mut bytes,
        );
        buffer.unmap();
        pipe.send_frame(bytes)
    }
}

struct VisibilityWindow {
    next_spawn: Vec<f64>,
    last_despawn: Vec<f64>,
}

impl VisibilityWindow {
    fn new(intervals: impl Iterator<Item = (f64, f64)>) -> Self {
        let (mut next_spawn, mut last_despawn): (Vec<_>, Vec<_>) = intervals.unzip();
        let mut earliest = f64::INFINITY;
        for spawn in next_spawn.iter_mut().rev() {
            earliest = earliest.min(*spawn);
            *spawn = earliest;
        }
        let mut latest = f64::NEG_INFINITY;
        for despawn in &mut last_despawn {
            latest = latest.max(*despawn);
            *despawn = latest;
        }
        Self {
            next_spawn,
            last_despawn,
        }
    }

    fn candidates(&self, time: f64) -> Range<usize> {
        self.last_despawn.partition_point(|&end| end < time)
            ..self.next_spawn.partition_point(|&start| start <= time)
    }
}

#[derive(Clone, Copy)]
struct SliderBounds {
    x: u32,
    y: u32,
    right: u32,
    bottom: u32,
}

impl SliderBounds {
    fn from_vertices(
        vertices: &[SliderVertex],
        origin: Vec2,
        scale: f32,
        width: u32,
        height: u32,
    ) -> Option<Self> {
        let mut min = Vec2::splat(f32::INFINITY);
        let mut max = Vec2::splat(f32::NEG_INFINITY);
        for vertex in vertices {
            let pos = Vec2::from_array(vertex.pos);
            min = min.min(pos);
            max = max.max(pos);
        }
        // Cover the MSAA sample locations and the resolve texture's linear filter.
        let min = (origin + min * scale).floor() - Vec2::splat(2.0);
        let max = (origin + max * scale).ceil() + Vec2::splat(2.0);
        let bounds = Self {
            x: (min.x as u32).min(width),
            y: (min.y as u32).min(height),
            right: (max.x as u32).min(width),
            bottom: (max.y as u32).min(height),
        };
        (bounds.x < bounds.right && bounds.y < bounds.bottom).then_some(bounds)
    }

    fn overlaps(self, other: Self) -> bool {
        self.x < other.right
            && other.x < self.right
            && self.y < other.bottom
            && other.y < self.bottom
    }

    fn apply(self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_scissor_rect(self.x, self.y, self.right - self.x, self.bottom - self.y);
    }
}

#[derive(Default)]
struct VertexUpload {
    buffer: Option<wgpu::Buffer>,
}

impl VertexUpload {
    fn write(&mut self, gpu: &GpuContext, bytes: &[u8]) {
        let size = bytes.len() as u64;
        if self
            .buffer
            .as_ref()
            .is_none_or(|buffer| buffer.size() < size)
        {
            self.buffer = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("frame_vertices"),
                size: size.next_power_of_two(),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        gpu.queue.write_buffer(self.buffer(), 0, bytes);
    }

    fn buffer(&self) -> &wgpu::Buffer {
        self.buffer.as_ref().expect("vertex data was uploaded")
    }
}

struct LayerTint {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl LayerTint {
    fn new(gpu: &GpuContext, texture: &wgpu::TextureView) -> Self {
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("layer_tint"),
            size: size_of::<[f32; 4]>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &gpu.blit_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(texture),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: buffer.as_entire_binding(),
                },
            ],
        });
        Self { buffer, bind_group }
    }

    fn write(&self, gpu: &GpuContext, tint: [f32; 4]) {
        gpu.queue
            .write_buffer(&self.buffer, 0, bytemuck::bytes_of(&tint));
    }
}

struct SliderSlot {
    vertices: VertexUpload,
    static_object: Option<usize>,
    uniform: wgpu::Buffer,
    geometry: wgpu::BindGroup,
    tint: LayerTint,
}

impl SliderSlot {
    fn new(gpu: &GpuContext) -> Self {
        let uniform = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("slider_uniform"),
            size: size_of::<SliderUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let geometry = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &gpu.slider_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        Self {
            vertices: VertexUpload::default(),
            static_object: None,
            uniform,
            geometry,
            tint: LayerTint::new(gpu, &gpu.slider_resolve_view),
        }
    }
}

pub struct ReplayRenderer {
    gpu: GpuContext,
    assets: SkinGpuAssets,
    beatmap_dir: PathBuf,
    combo_colours: Vec<[u8; 4]>,
    slider_meshes: HashMap<usize, Vec<SliderVertex>>,
    object_visibility: VisibilityWindow,
    follow_point_visibility: VisibilityWindow,
    first_non_spinner_idx: Option<usize>,
    slider_slots: Vec<SliderSlot>,
    video_tint: LayerTint,
    sprite_upload: VertexUpload,
    sprites: Vec<SpriteInstance>,
    storyboard_textures: StoryboardTextures,
    storyboard_blends: [Vec<bool>; 2],
}

impl ReplayRenderer {
    pub fn new(
        beatmap: &ProcessedBeatmap,
        beatmap_dir: &Path,
        skin: &SkinPackage,
        cfg: &RenderConfig,
    ) -> Result<Self> {
        let mut gpu = GpuContext::new(cfg.width, cfg.height, cfg.ssaa_scale)?;
        let bg_path = resolve_asset_path(beatmap_dir, &beatmap.background_file);
        let assets = SkinGpuAssets::load(&mut gpu, skin, bg_path.as_deref(), beatmap.mania.as_ref());

        let combo_colours =
            if !cfg.ignore_beatmap_combo_colours && !beatmap.custom_combo_colors.is_empty() {
                beatmap.custom_combo_colors.clone()
            } else {
                skin.ini.combo_colours.clone()
            };

        let mut slider_meshes = HashMap::new();
        for (i, obj) in beatmap.objects.iter().enumerate() {
            if let OsuObjectKind::Slider(ref sl) = obj.kind {
                let mesh = build_slider_mesh(
                    obj.stacked_pos(),
                    &sl.curve_points,
                    &sl.curve_lengths,
                    sl.total_distance,
                    59.0 * obj.scale, // LEGACY_CIRCLE_RADIUS * scale
                    0.0,
                    1.0,
                );
                slider_meshes.insert(i, mesh);
            }
        }

        let video_tint = LayerTint::new(&gpu, &gpu.video_bg_view);
        Ok(Self {
            gpu,
            assets,
            beatmap_dir: beatmap_dir.to_path_buf(),
            combo_colours,
            slider_meshes,
            object_visibility: VisibilityWindow::new(
                beatmap
                    .objects
                    .iter()
                    .map(|obj| (obj.start_time - obj.time_preempt, obj.end_time + 800.0)),
            ),
            follow_point_visibility: VisibilityWindow::new(
                beatmap
                    .follow_points
                    .iter()
                    .map(|fp| (fp.fade_in_time, fp.fade_out_time + 400.0)),
            ),
            first_non_spinner_idx: beatmap
                .objects
                .iter()
                .position(|obj| !matches!(obj.kind, OsuObjectKind::Spinner(_))),
            slider_slots: Vec::new(),
            video_tint,
            sprite_upload: VertexUpload::default(),
            sprites: Vec::new(),
            storyboard_textures: StoryboardTextures::default(),
            storyboard_blends: Default::default(),
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.gpu.adapter_name
    }

    fn combo_colour(&self, combo_index_with_offsets: usize) -> [u8; 4] {
        if self.combo_colours.is_empty() {
            [255, 192, 0, 255]
        } else {
            self.combo_colours[combo_index_with_offsets % self.combo_colours.len()]
        }
    }

    pub fn render_single_preview_rgba(
        &mut self,
        beatmap: &ProcessedBeatmap,
        replay: &ParsedReplay,
        sim: &SimulationResult,
        skin: &SkinPackage,
        cfg: &RenderConfig,
        time_ms: f64,
    ) -> Result<Vec<u8>> {
        let mut tracker = FrameStateTracker::new();
        let v_scale = self.gpu.render_height as f32 / VIRTUAL_HEIGHT;
        let v_w = self.gpu.render_width as f32 / v_scale;
        let pf_scale_px = ((VIRTUAL_HEIGHT * 0.8) / 384.0) * v_scale;
        let pf_origin_px = Vec2::new(
            (v_w * 0.5 - 256.0 * 1.6) * v_scale,
            (VIRTUAL_HEIGHT * 0.5 + 8.0 * 1.6 - 192.0 * 1.6) * v_scale,
        );
        let disjoint_trail = self.assets.cursormiddle.is_none();
        let trail_w = self.assets.cursortrail.map(|r| r.display_width()).unwrap_or(32.0) * v_scale;

        let clock_rate = replay.mods.clock_rate.max(0.05);
        let step_real = 1000.0 / 60.0;
        let step_map = step_real * clock_rate;
        let start = (time_ms - 600.0 * clock_rate).max(beatmap.gameplay_start_time() - 500.0);
        let mut t = start;
        while t <= time_ms + 0.1 {
            let (c_pf, btns) = interpolate_cursor_pf(&sim.frames, t);
            let c_px = pf_origin_px + c_pf * pf_scale_px;
            let hud = hud_state_at(&sim.hud_timeline, t);
            tracker.step(
                t / clock_rate,
                step_real,
                c_px,
                cfg.cursor_size,
                (btns.0 & 0b1111) != 0,
                btns.smoke_pressed(),
                disjoint_trail,
                trail_w,
                &hud,
                skin.ini.cursor_expand,
            );
            t += step_map;
        }

        let end_screen_start = beatmap.last_object_end_time + 1000.0;
        let mut video_alpha = 0.0_f32;
        if cfg.show_beatmap_video && time_ms >= beatmap.video_offset_ms {
            if let Some(vp) = resolve_asset_path(&self.beatmap_dir, &beatmap.video_file) {
                let video_dur_ms = probe_video_duration_ms(&vp);
                let in_range = video_dur_ms.is_none_or(|d| time_ms <= beatmap.video_offset_ms + d);
                if in_range {
                    let seek_sec = (time_ms - beatmap.video_offset_ms) / 1000.0;
                    if let Some(rgba) = decode_single_video_frame(&vp, seek_sec, cfg.width, cfg.height) {
                        self.gpu.upload_video_frame(&rgba);
                        video_alpha = compute_video_alpha(
                            time_ms,
                            beatmap.video_offset_ms,
                            video_dur_ms,
                            true,
                        );
                    }
                }
            }
        }

        let encoder = self.render_frame_internal(
            beatmap,
            replay,
            sim,
            skin,
            cfg,
            &mut tracker,
            time_ms,
            end_screen_start,
            video_alpha,
        );

        self.submit_frame(encoder, 0).wait(&self.gpu.device)?;
        let buffer = &self.gpu.staging_ring[0];
        let data = {
            let view = buffer.slice(..).get_mapped_range();
            extract_tight_rgba(&view, cfg.width, cfg.height)
        };
        buffer.unmap();
        Ok(data)
    }

    fn submit_frame(&self, mut encoder: wgpu::CommandEncoder, slot: usize) -> PendingFrame {
        let buffer = &self.gpu.staging_ring[slot];
        self.gpu.copy_frame_to_buffer(&mut encoder, buffer);
        let submission = self.gpu.queue.submit(Some(encoder.finish()));
        let (tx, ready) = mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        PendingFrame {
            slot,
            submission,
            ready,
        }
    }

    pub fn render_to_video<F>(
        &mut self,
        beatmap: &ProcessedBeatmap,
        beatmap_dir: &Path,
        replay: &ParsedReplay,
        sim: &SimulationResult,
        skin: &SkinPackage,
        cfg: &RenderConfig,
        output_mp4: &Path,
        on_progress: F,
    ) -> Result<()>
    where
        F: FnMut(RenderProgress),
    {
        self.render_to_video_cancellable(
            beatmap,
            beatmap_dir,
            replay,
            sim,
            skin,
            cfg,
            output_mp4,
            None,
            on_progress,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_to_video_cancellable<F>(
        &mut self,
        beatmap: &ProcessedBeatmap,
        beatmap_dir: &Path,
        replay: &ParsedReplay,
        sim: &SimulationResult,
        skin: &SkinPackage,
        cfg: &RenderConfig,
        output_mp4: &Path,
        cancel_flag: Option<&AtomicBool>,
        mut on_progress: F,
    ) -> Result<()>
    where
        F: FnMut(RenderProgress),
    {
        let start_t = std::time::Instant::now();
        let clock_rate = replay.mods.clock_rate;
        let video_start_ms = beatmap.gameplay_start_time().min(0.0);
        let end_screen_start_ms = beatmap.last_object_end_time + 1000.0;
        let video_end_ms = end_screen_start_ms + cfg.end_screen_seconds * 1000.0 * clock_rate;
        let total_real_ms = (video_end_ms - video_start_ms) / clock_rate;
        let total_frames = ((total_real_ms / 1000.0) * cfg.fps as f64).ceil().max(1.0) as u64;

        on_progress(RenderProgress {
            phase: "Микширование аудио и хитсаундов...".to_string(),
            current_frame: 0,
            total_frames,
            percent: 0.0,
            fps: 0.0,
            elapsed_secs: 0.0,
            eta_secs: 0.0,
            adapter_name: self.gpu.adapter_name.clone(),
        });

        let temp_wav = tempfile::Builder::new().suffix(".wav").tempfile()?;
        let audio_opts = AudioRenderOptions {
            music_volume: cfg.music_volume,
            hitsound_volume: cfg.hitsound_volume,
            ignore_beatmap_hitsounds: cfg.ignore_beatmap_hitsounds,
            play_combobreak: true,
            play_applause: true,
        };
        mix_replay_audio_to_wav(
            beatmap,
            beatmap_dir,
            sim,
            skin,
            video_start_ms,
            total_real_ms,
            end_screen_start_ms,
            &replay.mods,
            &audio_opts,
            temp_wav.path(),
        )?;

        let pipe = VideoEncoderPipe::spawn(
            cfg.width,
            cfg.height,
            cfg.fps,
            Some(temp_wav.path()),
            output_mp4,
            cfg.encoder,
            cfg.video_cq,
        )?;

        let mut tracker = FrameStateTracker::new();
        let v_scale = self.gpu.render_height as f32 / VIRTUAL_HEIGHT;
        let v_w = self.gpu.render_width as f32 / v_scale;
        let pf_scale_px = ((VIRTUAL_HEIGHT * 0.8) / 384.0) * v_scale;
        let pf_origin_px = Vec2::new(
            (v_w * 0.5 - 256.0 * 1.6) * v_scale,
            (VIRTUAL_HEIGHT * 0.5 + 8.0 * 1.6 - 192.0 * 1.6) * v_scale,
        );
        let disjoint_trail = self.assets.cursormiddle.is_none();
        let trail_w = self
            .assets
            .cursortrail
            .map(|r| r.display_width())
            .unwrap_or(32.0)
            * v_scale;

        let dt_real_ms = 1000.0 / cfg.fps as f64;
        let dt_map_ms = dt_real_ms * clock_rate;

        let video_path_opt = if cfg.show_beatmap_video {
            resolve_asset_path(beatmap_dir, &beatmap.video_file)
        } else {
            None
        };
        let video_duration_ms = video_path_opt.as_deref().and_then(probe_video_duration_ms);
        let mut video_decoder: Option<BeatmapVideoDecoder> = None;
        let mut video_exhausted = false;

        let ring_size = self.gpu.staging_ring.len();
        let mut in_flight = VecDeque::<PendingFrame>::with_capacity(ring_size);
        let render_result = (|| -> Result<()> {
            for frame_idx in 0..total_frames {
                if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    bail!("Рендер отменён пользователем");
                }

                let time_ms = video_start_ms + (frame_idx as f64) * dt_map_ms;
                let mut has_video_frame = false;
                if let Some(ref vp) = video_path_opt {
                    let past_end =
                        video_duration_ms.is_some_and(|d| time_ms > beatmap.video_offset_ms + d);
                    if !video_exhausted && !past_end && time_ms >= beatmap.video_offset_ms {
                        if video_decoder.is_none() {
                            let seek_sec = ((time_ms - beatmap.video_offset_ms) / 1000.0).max(0.0);
                            match BeatmapVideoDecoder::spawn(
                                vp, seek_sec, cfg.width, cfg.height, cfg.fps, clock_rate,
                            ) {
                                Ok(dec) => video_decoder = Some(dec),
                                Err(_) => video_exhausted = true,
                            }
                        }
                        if let Some(ref mut dec) = video_decoder {
                            if let Some(rgba) = dec.read_next_frame() {
                                self.gpu.upload_video_frame(rgba);
                                has_video_frame = true;
                            } else {
                                video_exhausted = true;
                                video_decoder = None;
                            }
                        }
                    }
                }
                let video_alpha = compute_video_alpha(
                    time_ms,
                    beatmap.video_offset_ms,
                    video_duration_ms,
                    has_video_frame,
                );

                let real_time_ms = time_ms / clock_rate.max(0.05);
                let (c_pf, btns) = interpolate_cursor_pf(&sim.frames, time_ms);
                let c_px = pf_origin_px + c_pf * pf_scale_px;
                let hud = hud_state_at(&sim.hud_timeline, time_ms);
                tracker.step(
                    real_time_ms,
                    dt_real_ms,
                    c_px,
                    cfg.cursor_size,
                    (btns.0 & 0b1111) != 0,
                    btns.smoke_pressed(),
                    disjoint_trail,
                    trail_w,
                    &hud,
                    skin.ini.cursor_expand,
                );

                let encoder = self.render_frame_internal(
                    beatmap,
                    replay,
                    sim,
                    skin,
                    cfg,
                    &mut tracker,
                    time_ms,
                    end_screen_start_ms,
                    video_alpha,
                );

                let slot = (frame_idx as usize) % ring_size;
                in_flight.push_back(self.submit_frame(encoder, slot));
                if in_flight.len() == ring_size {
                    in_flight.pop_front().unwrap().send(&self.gpu, &pipe)?;
                }

                if frame_idx % 30 == 0 || frame_idx + 1 == total_frames {
                    let elapsed = start_t.elapsed().as_secs_f64();
                    let fps = (frame_idx + 1) as f64 / elapsed.max(0.001);
                    let eta = ((total_frames - frame_idx - 1) as f64) / fps.max(0.1);
                    on_progress(RenderProgress {
                        phase: if time_ms >= end_screen_start_ms {
                            "Рендер End Screen...".to_string()
                        } else {
                            "Рендер видео (GPU)...".to_string()
                        },
                        current_frame: frame_idx + 1,
                        total_frames,
                        percent: ((frame_idx + 1) as f64 / total_frames as f64) * 100.0,
                        fps,
                        elapsed_secs: elapsed,
                        eta_secs: eta,
                        adapter_name: self.gpu.adapter_name.clone(),
                    });
                }
            }

            while let Some(frame) = in_flight.pop_front() {
                frame.send(&self.gpu, &pipe)?;
            }
            Ok(())
        })();
        if let Err(error) = render_result {
            for frame in in_flight {
                if frame.wait(&self.gpu.device).is_ok() {
                    self.gpu.staging_ring[frame.slot].unmap();
                }
            }
            return if error.is::<FrameChannelClosed>() {
                pipe.finish().and(Err(error))
            } else {
                pipe.abort();
                Err(error)
            };
        }

        on_progress(RenderProgress {
            phase: "Финализация MP4 (FFmpeg)...".to_string(),
            current_frame: total_frames,
            total_frames,
            percent: 99.5,
            fps: total_frames as f64 / start_t.elapsed().as_secs_f64().max(0.001),
            elapsed_secs: start_t.elapsed().as_secs_f64(),
            eta_secs: 0.0,
            adapter_name: self.gpu.adapter_name.clone(),
        });

        pipe.finish()?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn render_frame_internal(
        &mut self,
        beatmap: &ProcessedBeatmap,
        replay: &ParsedReplay,
        sim: &SimulationResult,
        skin: &SkinPackage,
        cfg: &RenderConfig,
        tracker: &mut FrameStateTracker,
        time_ms: f64,
        end_screen_start_ms: f64,
        video_alpha: f32,
    ) -> wgpu::CommandEncoder {
        let w = self.gpu.render_width as f32;
        let h = self.gpu.render_height as f32;
        let v_scale = h / VIRTUAL_HEIGHT;
        let v_w = w / v_scale;
        let pf_scale_virtual = (VIRTUAL_HEIGHT * 0.8) / 384.0; // 1.6
        let pf_scale_px = pf_scale_virtual * v_scale;
        let pf_origin_px = Vec2::new(
            (v_w * 0.5 - 256.0 * pf_scale_virtual) * v_scale,
            (VIRTUAL_HEIGHT * 0.5 + 8.0 * pf_scale_virtual - 192.0 * pf_scale_virtual) * v_scale,
        );

        let mut bg_image_inst: Option<SpriteInstance> = None;
        let mut normal_bg: Vec<SpriteInstance> = Vec::with_capacity(256);
        let mut normal_fg: Vec<SpriteInstance> = Vec::with_capacity(512);
        let mut add_fg: Vec<SpriteInstance> = Vec::with_capacity(256);

        let clock_rate = replay.mods.clock_rate.max(0.05);
        let real_time_ms = time_ms / clock_rate;
        let end_elapsed_real = (time_ms - end_screen_start_ms) / clock_rate;

        // 1. Background image with dim (smoothly brightens during breaks over ~1s & on end screen)
        let brightness = compute_background_brightness(
            &beatmap.breaks,
            time_ms,
            end_screen_start_ms,
            cfg.background_dim,
        );
        let end_blend = if end_elapsed_real >= 0.0 {
            (end_elapsed_real / 350.0).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let gameplay_alpha = 1.0 - end_blend;
        let effective_video_alpha = (video_alpha * gameplay_alpha).clamp(0.0, 1.0);
        let show_storyboard = cfg.show_beatmap_video && beatmap.has_storyboard() && gameplay_alpha > 0.0;
        let image_alpha = if show_storyboard && beatmap.storyboard.replaces_background {
            end_blend
        } else {
            1.0
        };

        if effective_video_alpha < 0.999 && image_alpha > 0.0 {
            bg_image_inst = Some(if let Some(bg) = self.assets.background {
                let bg_aspect = bg.width as f32 / bg.height.max(1) as f32;
                let scr_aspect = w / h;
                let (dw, dh) = if bg_aspect > scr_aspect {
                    (h * bg_aspect, h)
                } else {
                    (w, w / bg_aspect)
                };
                SpriteInstance {
                    pos: [w * 0.5, h * 0.5],
                    size: [dw, dh],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: bg.uv_rect,
                    color: [brightness, brightness, brightness, image_alpha],
                    atlas_layer: bg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                }
            } else {
                SpriteInstance {
                    pos: [0.0, 0.0],
                    size: [w, h],
                    origin: [0.0, 0.0],
                    rotation: 0.0,
                    uv_rect: self.assets.atlas_white_fallback(),
                    color: [0.05, 0.06, 0.09, image_alpha],
                    atlas_layer: 0,
                    flags: 1,
                    extra: [0.0; 4],
                }
            });
        }

        let is_kiai = beatmap.is_kiai_at(time_ms);

        // 2. Collect visible objects in reverse start_time order (osu! draw order: oldest on top!)
        struct SliderDrawCmd {
            obj_idx: usize,
            alpha: f32,
            snake_start: f64,
            snake_end: f64,
            border: [f32; 4],
            outer: [f32; 4],
            inner: [f32; 4],
        }
        let mut sliders_to_draw: Vec<SliderDrawCmd> = Vec::new();
        let mut approach_to_draw: Vec<SpriteInstance> = Vec::new();

        if gameplay_alpha > 0.005 && beatmap.mode == 3 {
            self.push_mania_gameplay(
                &mut normal_fg,
                &mut add_fg,
                beatmap,
                replay,
                sim,
                skin,
                cfg,
                time_ms,
                clock_rate,
                v_w,
                v_scale,
                gameplay_alpha,
            );
        } else if gameplay_alpha > 0.005 {
            // Follow points
            for idx in self.follow_point_visibility.candidates(time_ms) {
                let fp = &beatmap.follow_points[idx];
                if time_ms >= fp.fade_in_time && time_ms <= fp.fade_out_time + 400.0 {
                    if let Some(ref anim) = self.assets.followpoint {
                        let t_in = ((time_ms - fp.fade_in_time) / 400.0).clamp(0.0, 1.0) as f32;
                        let t_out = if time_ms > fp.fade_out_time {
                            1.0 - ((time_ms - fp.fade_out_time) / 400.0).clamp(0.0, 1.0) as f32
                        } else {
                            1.0
                        };
                        let alpha = t_in * t_out * gameplay_alpha;
                        if alpha > 0.01 {
                            let pos_pf = fp.start_pos.lerp(fp.end_pos, ease_out_quad(t_in));
                            let sc = (1.5 - 0.5 * ease_out_quad(t_in)) * fp.scale;
                            let reg = anim.frame_at(time_ms - fp.fade_in_time, true);
                            normal_bg.push(SpriteInstance {
                                pos: (pf_origin_px + pos_pf * pf_scale_px).to_array(),
                                size: [
                                    reg.display_width() * pf_scale_px * sc,
                                    reg.display_height() * pf_scale_px * sc,
                                ],
                                origin: [0.5, 0.5],
                                rotation: fp.rotation_deg.to_radians(),
                                uv_rect: reg.uv_rect,
                                color: [1.0, 1.0, 1.0, alpha],
                                atlas_layer: reg.layer,
                                flags: 0,
                                extra: [0.0; 4],
                            });
                        }
                    }
                }
            }

            // First-object flag for HD (OsuModHidden.IsFirstAdjustableObject skips Spinners)
            let hd_fades_objects =
                replay.mods.hidden && !replay.mods.hidden_only_fade_approach_circles;
            for idx in self.object_visibility.candidates(time_ms).rev() {
                let obj = &beatmap.objects[idx];
                let spawn_t = obj.start_time - obj.time_preempt;
                let despawn_t = obj.end_time + 800.0;
                if time_ms < spawn_t || time_ms > despawn_t {
                    continue;
                }

                let is_first_hd = replay.mods.hidden && Some(idx) == self.first_non_spinner_idx;
                let combo_col = rgba_to_f32(self.combo_colour(obj.combo_index_with_offsets), 1.0);

                match &obj.kind {
                    OsuObjectKind::Spinner(spn) => {
                        if let ObjectOutcome::Spinner(ref so) = sim.object_outcomes[idx] {
                            let fade_in_start = obj.start_time - obj.time_fade_in;
                            let out_dur = if hd_fades_objects {
                                (obj.time_preempt * 0.3).max(1.0)
                            } else {
                                240.0
                            };
                            let mut sp_alpha = if time_ms < fade_in_start {
                                0.0
                            } else if time_ms < obj.start_time {
                                ((time_ms - fade_in_start) / obj.time_fade_in.max(1.0)).clamp(0.0, 1.0) as f32
                            } else if time_ms > obj.end_time {
                                (1.0 - (time_ms - obj.end_time) / out_dur).clamp(0.0, 1.0) as f32
                            } else {
                                1.0
                            };
                            sp_alpha *= gameplay_alpha;
                            if sp_alpha > 0.01 {
                                self.push_spinner(
                                    &mut normal_fg,
                                    &mut add_fg,
                                    obj,
                                    spn,
                                    so,
                                    time_ms,
                                    sp_alpha,
                                    v_scale,
                                    w,
                                    h,
                                    replay.mods.hidden,
                                );
                            }
                        }
                    }
                    OsuObjectKind::Circle => {
                        if let ObjectOutcome::Circle(ref co) = sim.object_outcomes[idx] {
                            let is_hit = co.kind.is_hit();
                            let hit_t = co.hit_time;

                            let mut alpha = ((time_ms - spawn_t) / obj.time_fade_in.max(1.0)).clamp(0.0, 1.0) as f32;
                            if hd_fades_objects {
                                let hd_start = spawn_t + obj.time_fade_in;
                                let hd_dur = obj.time_preempt * 0.3;
                                if time_ms > hd_start {
                                    alpha *= (1.0 - (time_ms - hd_start) / hd_dur.max(1.0)).clamp(0.0, 1.0) as f32;
                                }
                            }

                            let mut piece_scale = obj.scale;
                            let mut num_alpha = alpha;
                            if time_ms >= hit_t {
                                let dt = (time_ms - hit_t) as f32;
                                if is_hit {
                                    let p = (dt / 240.0).clamp(0.0, 1.0);
                                    alpha *= 1.0 - p;
                                    piece_scale *= 1.0 + 0.4 * ease_out_quad(p);
                                    if skin.ini.version > 1.0 {
                                        num_alpha *= 1.0 - (dt / 60.0).clamp(0.0, 1.0);
                                    } else {
                                        num_alpha = alpha;
                                    }
                                } else {
                                    alpha *= 1.0 - (dt / 100.0).clamp(0.0, 1.0);
                                    num_alpha = alpha;
                                }
                            }

                            alpha *= gameplay_alpha;
                            num_alpha *= gameplay_alpha;

                            if alpha > 0.005 {
                                let shake_dx = shake_offset(&co.shake_times, time_ms);
                                let pos_px = pf_origin_px + (obj.stacked_pos() + Vec2::new(shake_dx, 0.0)) * pf_scale_px;
                                self.push_circle_piece(
                                    &mut normal_fg,
                                    &mut add_fg,
                                    pos_px,
                                    piece_scale * pf_scale_px,
                                    obj.scale * pf_scale_px,
                                    obj.index_in_combo + 1,
                                    combo_col,
                                    alpha,
                                    num_alpha,
                                    false,
                                    is_kiai,
                                    time_ms,
                                    skin.ini.hit_circle_overlay_above_number,
                                    skin.ini.version > 1.0,
                                );
                            }

                            // Approach circle
                            if (!replay.mods.hidden || is_first_hd) && time_ms < hit_t {
                                if let Some(ac_reg) = self.assets.approachcircle {
                                    let prog = ((time_ms - spawn_t) / obj.time_preempt.max(1.0)).clamp(0.0, 1.0) as f32;
                                    let fade_dur = (obj.time_fade_in * 2.0).min(obj.time_preempt);
                                    let mut ac_a = (((time_ms - spawn_t) / fade_dur.max(1.0)).clamp(0.0, 1.0) as f32) * 0.9;
                                    if time_ms > obj.start_time {
                                        ac_a *= (1.0 - (time_ms - obj.start_time) / 50.0).clamp(0.0, 1.0) as f32;
                                    }
                                    ac_a *= gameplay_alpha;
                                    if ac_a > 0.005 {
                                        let sc = (4.0 - 3.0 * prog) * obj.scale * pf_scale_px;
                                        approach_to_draw.push(SpriteInstance {
                                            pos: (pf_origin_px + obj.stacked_pos() * pf_scale_px).to_array(),
                                            size: [ac_reg.display_width() * sc, ac_reg.display_height() * sc],
                                            origin: [0.5, 0.5],
                                            rotation: 0.0,
                                            uv_rect: ac_reg.uv_rect,
                                            color: [combo_col[0], combo_col[1], combo_col[2], ac_a],
                                            atlas_layer: ac_reg.layer,
                                            flags: 0,
                                            extra: [0.0; 4],
                                        });
                                    }
                                }
                            }
                        }
                    }
                    OsuObjectKind::Slider(sl) => {
                        if let ObjectOutcome::Slider(ref so) = sim.object_outcomes[idx] {
                            let head_fade_in = sl.head_time_fade_in.max(1.0);
                            let head_hd_start = spawn_t + head_fade_in;
                            let head_hd_dur = (obj.time_preempt * 0.3).max(1.0);

                            // Slider body retains Slider.TimeFadeIn and fades out with Easing.Out under HD
                            let mut body_alpha = ((time_ms - spawn_t) / obj.time_fade_in.max(1.0)).clamp(0.0, 1.0) as f32;
                            if hd_fades_objects {
                                let hd_start = spawn_t + obj.time_fade_in;
                                let hd_dur = (obj.end_time - hd_start).max(1.0);
                                if time_ms > hd_start {
                                    let hp = ((time_ms - hd_start) / hd_dur).clamp(0.0, 1.0) as f32;
                                    body_alpha *= 1.0 - ease_out_quad(hp);
                                }
                            }
                            if time_ms >= obj.end_time {
                                body_alpha *= (1.0 - (time_ms - obj.end_time) / 240.0).clamp(0.0, 1.0) as f32;
                            }
                            body_alpha *= gameplay_alpha;

                            let snake_end = if cfg.snaking_sliders {
                                ((time_ms - spawn_t) / (obj.time_preempt / 3.0).max(1.0)).clamp(0.0, 1.0)
                            } else {
                                1.0
                            };

                            if body_alpha > 0.005 && snake_end > 0.001 {
                                let is_argon_body = self.assets.is_argon
                                    && skin.ini.slider_track_override.is_none()
                                    && !skin.has_own_texture("hitcircle");
                                let (border, outer, inner) = if is_argon_body {
                                    let b = [combo_col[0], combo_col[1], combo_col[2], 1.0];
                                    let fill = [combo_col[0], combo_col[1], combo_col[2], 0.9];
                                    (b, darken(fill, 0.72), darken(fill, 0.86))
                                } else {
                                    let track_accent = skin
                                        .ini
                                        .slider_track_override
                                        .map(|c| rgba_to_f32(c, 0.7))
                                        .unwrap_or([combo_col[0], combo_col[1], combo_col[2], 0.7]);
                                    let b = rgba_to_f32(skin.ini.slider_border, 1.0);
                                    (b, darken(track_accent, 0.1), lighten(track_accent, 0.5))
                                };
                                sliders_to_draw.push(SliderDrawCmd {
                                    obj_idx: idx,
                                    alpha: body_alpha,
                                    snake_start: 0.0,
                                    snake_end,
                                    border,
                                    outer,
                                    inner,
                                });
                            }

                            // Slider ticks (ANIM_DURATION = 150ms fade, ANIM_DURATION*4 = 600ms scale)
                            for (ti, tk) in sl.ticks.iter().enumerate() {
                                let tk_spawn = tk.start_time - tk.time_preempt;
                                let (hit_t, was_hit) = so.tick_hits.get(ti).copied().unwrap_or((tk.start_time, false));
                                let tk_end = if was_hit { hit_t + 150.0 } else { tk.start_time + 150.0 };
                                if time_ms >= tk_spawn && time_ms <= tk_end {
                                    if let Some(ref seq) = self.assets.sliderscorepoint {
                                        let reg = seq.frame_at(time_ms - tk_spawn, false);
                                        let in_a = ((time_ms - tk_spawn) / 150.0).clamp(0.0, 1.0) as f32;
                                        let scale_t = ((time_ms - tk_spawn) / 600.0).clamp(0.0, 1.0) as f32;
                                        let mut sc = (0.5 + 0.5 * ease_out_elastic_half(scale_t)) * obj.scale;
                                        let mut a = in_a * gameplay_alpha;
                                        if hd_fades_objects {
                                            let hd_d = (tk.time_preempt - 150.0).min(1000.0).max(1.0);
                                            if time_ms > tk.start_time - hd_d {
                                                a *= (1.0 - (time_ms - (tk.start_time - hd_d)) / hd_d).clamp(0.0, 1.0) as f32;
                                            }
                                        }
                                        if time_ms >= tk.start_time {
                                            let p = ((time_ms - tk.start_time) / 150.0).clamp(0.0, 1.0) as f32;
                                            a *= 1.0 - ease_out_quint(p);
                                            if was_hit {
                                                sc *= 1.0 + 0.5 * ease_out_quad(p);
                                            }
                                        }
                                        if a > 0.005 {
                                            let p_px = pf_origin_px + (obj.stacked_pos() + tk.pos) * pf_scale_px;
                                            normal_fg.push(SpriteInstance {
                                                pos: p_px.to_array(),
                                                size: [
                                                    reg.display_width() * sc * pf_scale_px,
                                                    reg.display_height() * sc * pf_scale_px,
                                                ],
                                                origin: [0.5, 0.5],
                                                rotation: 0.0,
                                                uv_rect: reg.uv_rect,
                                                color: [1.0, 1.0, 1.0, a],
                                                atlas_layer: reg.layer,
                                                flags: 0,
                                                extra: [0.0; 4],
                                            });
                                        }
                                    }
                                }
                            }

                            // Slider end circle (skin-provided sliderendcircle) - uses HeadCircle fade params under HD
                            if let Some(end_c) = self.assets.sliderendcircle {
                                let end_delay = if cfg.snaking_sliders { obj.time_preempt / 3.0 } else { 0.0 };
                                let end_fade_start = spawn_t + end_delay;
                                if time_ms >= end_fade_start && time_ms <= obj.end_time + 150.0 {
                                    let mut ea = ((time_ms - end_fade_start) / head_fade_in).clamp(0.0, 1.0) as f32;
                                    if hd_fades_objects && time_ms > head_hd_start {
                                        ea *= (1.0 - (time_ms - head_hd_start) / head_hd_dur).clamp(0.0, 1.0) as f32;
                                    }
                                    if time_ms >= obj.end_time {
                                        ea *= (1.0 - (time_ms - obj.end_time) / 100.0).clamp(0.0, 1.0) as f32;
                                    }
                                    ea *= gameplay_alpha;
                                    if ea > 0.005 {
                                        let end_pos_px = pf_origin_px + (obj.stacked_pos() + sl.tail_pos) * pf_scale_px;
                                        let sc = obj.scale * pf_scale_px;
                                        normal_fg.push(SpriteInstance {
                                            pos: end_pos_px.to_array(),
                                            size: [end_c.display_width() * sc, end_c.display_height() * sc],
                                            origin: [0.5, 0.5],
                                            rotation: 0.0,
                                            uv_rect: end_c.uv_rect,
                                            color: [combo_col[0], combo_col[1], combo_col[2], ea],
                                            atlas_layer: end_c.layer,
                                            flags: 0,
                                            extra: [0.0; 4],
                                        });
                                        if let Some(end_ov) = self.assets.sliderendcircle_overlay {
                                            normal_fg.push(SpriteInstance {
                                                pos: end_pos_px.to_array(),
                                                size: [end_ov.display_width() * sc, end_ov.display_height() * sc],
                                                origin: [0.5, 0.5],
                                                rotation: 0.0,
                                                uv_rect: end_ov.uv_rect,
                                                color: [1.0, 1.0, 1.0, ea],
                                                atlas_layer: end_ov.layer,
                                                flags: 0,
                                                extra: [0.0; 4],
                                            });
                                        }
                                    }
                                }
                            }

                            // Slider repeats: CirclePiece (sliderendcircle, fades under HD) + ReverseArrow (unaffected by HD)
                            for (ri, rp) in sl.repeats.iter().enumerate() {
                                if hd_fades_objects && time_ms >= rp.start_time {
                                    continue;
                                }
                                let appear_t = if ri == 0 {
                                    spawn_t + if cfg.snaking_sliders { obj.time_preempt / 3.0 } else { 0.0 }
                                } else {
                                    obj.start_time + (ri as f64 - 1.0) * sl.span_duration
                                };
                                let anim_dur = sl.span_duration.min(300.0);
                                if time_ms >= appear_t && time_ms <= rp.start_time + anim_dur {
                                    let is_end = rp.repeat_index % 2 == 0;
                                    let p_cur = if is_end {
                                        sl.position_at_progress(snake_end)
                                    } else {
                                        rp.pos
                                    };
                                    let p_pos = (pf_origin_px + (obj.stacked_pos() + p_cur) * pf_scale_px).to_array();

                                    // CirclePiece under repeat (matches DrawableSliderRepeat.CirclePiece + HD)
                                    if let Some(end_c) = self.assets.sliderendcircle {
                                        let mut cp_a = ((time_ms - appear_t) / head_fade_in).clamp(0.0, 1.0) as f32;
                                        if hd_fades_objects && time_ms > head_hd_start {
                                            cp_a *= (1.0 - (time_ms - head_hd_start) / head_hd_dur).clamp(0.0, 1.0) as f32;
                                        }
                                        if time_ms >= rp.start_time {
                                            let p = ((time_ms - rp.start_time) / anim_dur.max(1.0)).clamp(0.0, 1.0) as f32;
                                            cp_a *= 1.0 - ease_out_quad(p);
                                        }
                                        cp_a *= gameplay_alpha;
                                        if cp_a > 0.005 {
                                            let sc = obj.scale * pf_scale_px;
                                            normal_fg.push(SpriteInstance {
                                                pos: p_pos,
                                                size: [end_c.display_width() * sc, end_c.display_height() * sc],
                                                origin: [0.5, 0.5],
                                                rotation: 0.0,
                                                uv_rect: end_c.uv_rect,
                                                color: [combo_col[0], combo_col[1], combo_col[2], cp_a],
                                                atlas_layer: end_c.layer,
                                                flags: 0,
                                                extra: [0.0; 4],
                                            });
                                            if let Some(end_ov) = self.assets.sliderendcircle_overlay {
                                                normal_fg.push(SpriteInstance {
                                                    pos: p_pos,
                                                    size: [end_ov.display_width() * sc, end_ov.display_height() * sc],
                                                    origin: [0.5, 0.5],
                                                    rotation: 0.0,
                                                    uv_rect: end_ov.uv_rect,
                                                    color: [1.0, 1.0, 1.0, cp_a],
                                                    atlas_layer: end_ov.layer,
                                                    flags: 0,
                                                    extra: [0.0; 4],
                                                });
                                            }
                                        }
                                    }

                                    // Reverse arrow (unaffected by Hidden fade-out)
                                    if let Some(rev_reg) = self.assets.reversearrow {
                                        let mut ra = ((time_ms - appear_t) / 150.0).clamp(0.0, 1.0) as f32;
                                        let mut sc = obj.scale;
                                        let mut rot_add = 0.0_f32;
                                        if time_ms >= rp.start_time {
                                            let p = ((time_ms - rp.start_time) / anim_dur.max(1.0)).clamp(0.0, 1.0) as f32;
                                            ra *= 1.0 - ease_out_quad(p);
                                            sc *= 1.0 + 0.4 * ease_out_quad(p);
                                        } else {
                                            let loop_t = ((time_ms - appear_t) % 300.0) / 300.0;
                                            if skin.ini.version <= 1.0 {
                                                sc *= 1.3 - 0.3 * loop_t as f32;
                                                rot_add = (5.625_f32 - 11.25 * loop_t as f32).to_radians();
                                            } else {
                                                sc *= 1.3 - 0.3 * ease_out_quad(loop_t as f32);
                                            }
                                        }
                                        ra *= gameplay_alpha;
                                        if ra > 0.005 {
                                            let p_next = if is_end {
                                                sl.position_at_progress((snake_end - 0.02).max(0.0))
                                            } else {
                                                sl.position_at_progress(0.02)
                                            };
                                            let dir = p_next - p_cur;
                                            let base_ang = dir.y.atan2(dir.x);
                                            normal_fg.push(SpriteInstance {
                                                pos: p_pos,
                                                size: [
                                                    rev_reg.display_width() * sc * pf_scale_px,
                                                    rev_reg.display_height() * sc * pf_scale_px,
                                                ],
                                                origin: [0.5, 0.5],
                                                rotation: base_ang + rot_add,
                                                uv_rect: rev_reg.uv_rect,
                                                color: [1.0, 1.0, 1.0, ra],
                                                atlas_layer: rev_reg.layer,
                                                flags: 0,
                                                extra: [0.0; 4],
                                            });
                                        }
                                    }
                                }
                            }

                            // Slider Head Circle (uses head_time_fade_in = 0.4 * preempt under HD)
                            {
                                let hit_t = so.head_hit_time;
                                let is_hit = so.head_kind.is_hit();
                                let mut ha = ((time_ms - spawn_t) / head_fade_in).clamp(0.0, 1.0) as f32;
                                if hd_fades_objects && time_ms > head_hd_start {
                                    ha *= (1.0 - (time_ms - head_hd_start) / head_hd_dur).clamp(0.0, 1.0) as f32;
                                }
                                let mut piece_sc = obj.scale;
                                let mut num_a = ha;
                                if time_ms >= hit_t {
                                    let dt = (time_ms - hit_t) as f32;
                                    if is_hit {
                                        let p = (dt / 240.0).clamp(0.0, 1.0);
                                        ha *= 1.0 - p;
                                        piece_sc *= 1.0 + 0.4 * ease_out_quad(p);
                                        if skin.ini.version > 1.0 {
                                            num_a *= 1.0 - (dt / 60.0).clamp(0.0, 1.0);
                                        } else {
                                            num_a = ha;
                                        }
                                    } else {
                                        ha *= 1.0 - (dt / 100.0).clamp(0.0, 1.0);
                                        num_a = ha;
                                    }
                                }
                                ha *= gameplay_alpha;
                                num_a *= gameplay_alpha;
                                if ha > 0.005 {
                                    let shake_dx = shake_offset(&so.shake_times, time_ms);
                                    let pos_px = pf_origin_px + (obj.stacked_pos() + Vec2::new(shake_dx, 0.0)) * pf_scale_px;
                                    self.push_circle_piece(
                                        &mut normal_fg,
                                        &mut add_fg,
                                        pos_px,
                                        piece_sc * pf_scale_px,
                                        obj.scale * pf_scale_px,
                                        obj.index_in_combo + 1,
                                        combo_col,
                                        ha,
                                        num_a,
                                        true,
                                        is_kiai,
                                        time_ms,
                                        skin.ini.hit_circle_overlay_above_number,
                                        skin.ini.version > 1.0,
                                    );
                                }
                            }

                            // Slider Head Approach Circle
                            if (!replay.mods.hidden || is_first_hd) && time_ms < so.head_hit_time {
                                if let Some(ac_reg) = self.assets.approachcircle {
                                    let prog = ((time_ms - spawn_t) / obj.time_preempt.max(1.0)).clamp(0.0, 1.0) as f32;
                                    let fade_dur = (head_fade_in * 2.0).min(obj.time_preempt);
                                    let mut ac_a = (((time_ms - spawn_t) / fade_dur.max(1.0)).clamp(0.0, 1.0) as f32) * 0.9;
                                    if time_ms > obj.start_time {
                                        ac_a *= (1.0 - (time_ms - obj.start_time) / 50.0).clamp(0.0, 1.0) as f32;
                                    }
                                    ac_a *= gameplay_alpha;
                                    if ac_a > 0.005 {
                                        let sc = (4.0 - 3.0 * prog) * obj.scale * pf_scale_px;
                                        approach_to_draw.push(SpriteInstance {
                                            pos: (pf_origin_px + obj.stacked_pos() * pf_scale_px).to_array(),
                                            size: [ac_reg.display_width() * sc, ac_reg.display_height() * sc],
                                            origin: [0.5, 0.5],
                                            rotation: 0.0,
                                            uv_rect: ac_reg.uv_rect,
                                            color: [combo_col[0], combo_col[1], combo_col[2], ac_a],
                                            atlas_layer: ac_reg.layer,
                                            flags: 0,
                                            extra: [0.0; 4],
                                        });
                                    }
                                }
                            }

                            // Slider Ball + Follow Circle
                            if time_ms >= obj.start_time && time_ms <= obj.end_time + 220.0 {
                                let dur = (obj.end_time - obj.start_time).max(1.0);
                                let comp = ((time_ms - obj.start_time) / dur).clamp(0.0, 1.0);
                                let ball_rel = sl.position_at_completion(comp);
                                let ball_pos_px = pf_origin_px + (obj.stacked_pos() + ball_rel) * pf_scale_px;

                                // Tangent angle
                                let span_f = comp * sl.span_count() as f64;
                                let span_idx = (span_f.floor() as i32).min(sl.span_count() - 1);
                                let check_d = (0.1 / sl.total_distance.max(1.0)).min(0.05);
                                let p_a = sl.position_at_completion((comp - check_d).max(0.0));
                                let p_b = sl.position_at_completion((comp + check_d).min(1.0));
                                let tangent = p_b - p_a;
                                let mut ball_rot = if tangent.length_squared() > 1e-4 {
                                    tangent.y.atan2(tangent.x)
                                } else {
                                    0.0
                                };
                                let flip_y = if skin.ini.slider_ball_flip && span_idx % 2 == 1 {
                                    -1.0
                                } else {
                                    1.0
                                };
                                if time_ms <= obj.end_time {
                                    // Follow circle first (behind ball)
                                    if let Some(ref fc_seq) = self.assets.sliderfollowcircle {
                                        let active_iv = so
                                            .tracking_intervals
                                            .iter()
                                            .find(|&&(s, e)| time_ms >= s && time_ms <= e);
                                        let fc_state = if let Some(&(ts, _)) = active_iv {
                                            let p = ((time_ms - ts) / 180.0).clamp(0.0, 1.0) as f32;
                                            let mut sc = 1.0 + 1.0 * ease_out_quad(p);
                                            // Pulse on recent tick
                                            for &(tk_t, tk_h) in &so.tick_hits {
                                                if tk_h && time_ms >= tk_t && time_ms <= tk_t + 200.0 {
                                                    let tp = ((time_ms - tk_t) / 200.0) as f32;
                                                    sc = sc.max(2.2 - 0.2 * tp);
                                                }
                                            }
                                            let fa = ((time_ms - ts) / 60.0).clamp(0.0, 1.0) as f32;
                                            Some((sc, fa))
                                        } else {
                                            // Check recent break
                                            so.tracking_intervals
                                                .iter()
                                                .filter(|&&(_, e)| time_ms > e && time_ms <= e + 120.0)
                                                .last()
                                                .map(|&(_, e)| {
                                                    let p = ((time_ms - e) / 120.0).clamp(0.0, 1.0) as f32;
                                                    (2.0 + 1.5 * p, 1.0 - p)
                                                })
                                        };
                                        if let Some((fc_sc, fc_a)) = fc_state {
                                            let reg = fc_seq.frame_at(time_ms - obj.start_time, true);
                                            let s = fc_sc * 0.5 * obj.scale * pf_scale_px;
                                            normal_fg.push(SpriteInstance {
                                                pos: ball_pos_px.to_array(),
                                                size: [reg.display_width() * s, reg.display_height() * s],
                                                origin: [0.5, 0.5],
                                                rotation: 0.0,
                                                uv_rect: reg.uv_rect,
                                                color: [1.0, 1.0, 1.0, fc_a * gameplay_alpha],
                                                atlas_layer: reg.layer,
                                                flags: 0,
                                                extra: [0.0; 4],
                                            });
                                        }
                                    }

                                    // Slider ball layers: sliderb-nd, sliderb[i], sliderb-spec
                                    let b_sc = obj.scale * pf_scale_px;
                                    if let Some(nd) = self.assets.sliderb_nd {
                                        normal_fg.push(SpriteInstance {
                                            pos: ball_pos_px.to_array(),
                                            size: [nd.display_width() * b_sc, nd.display_height() * b_sc],
                                            origin: [0.5, 0.5],
                                            rotation: 0.0,
                                            uv_rect: nd.uv_rect,
                                            color: [0.02, 0.02, 0.02, gameplay_alpha],
                                            atlas_layer: nd.layer,
                                            flags: 0,
                                            extra: [0.0; 4],
                                        });
                                    }
                                    if let Some(ref sb_seq) = self.assets.sliderb {
                                        let delay = ((0.15 / sl.velocity.max(0.01)) * (1000.0 / 60.0)).max(1000.0 / 60.0);
                                        let fidx = (((time_ms - obj.start_time).max(0.0) / delay).floor() as usize) % sb_seq.frames.len();
                                        let reg = sb_seq.frames[fidx];
                                        let b_col = if skin.ini.allow_slider_ball_tint {
                                            combo_col
                                        } else {
                                            rgba_to_f32(skin.ini.slider_ball_colour, 1.0)
                                        };
                                        let _ = &mut ball_rot;
                                        normal_fg.push(SpriteInstance {
                                            pos: ball_pos_px.to_array(),
                                            size: [reg.display_width() * b_sc, reg.display_height() * b_sc * flip_y],
                                            origin: [0.5, 0.5],
                                            rotation: ball_rot,
                                            uv_rect: reg.uv_rect,
                                            color: [b_col[0], b_col[1], b_col[2], gameplay_alpha],
                                            atlas_layer: reg.layer,
                                            flags: 0,
                                            extra: [0.0; 4],
                                        });
                                    }
                                    if let Some(spec) = self.assets.sliderb_spec {
                                        add_fg.push(SpriteInstance {
                                            pos: ball_pos_px.to_array(),
                                            size: [spec.display_width() * b_sc, spec.display_height() * b_sc],
                                            origin: [0.5, 0.5],
                                            rotation: 0.0,
                                            uv_rect: spec.uv_rect,
                                            color: [1.0, 1.0, 1.0, gameplay_alpha],
                                            atlas_layer: spec.layer,
                                            flags: 0,
                                            extra: [0.0; 4],
                                        });
                                    }
                                } else if let Some(ref fc_seq) = self.assets.sliderfollowcircle {
                                    // Follow circle fade-out after slider end
                                    if so.tail_hit {
                                        let p = ((time_ms - obj.end_time) / 200.0).clamp(0.0, 1.0) as f32;
                                        let s = (2.0 - 0.4 * ease_out_quad(p)) * 0.5 * obj.scale * pf_scale_px;
                                        let a = (1.0 - ease_in_quad(p)) * gameplay_alpha;
                                        let reg = fc_seq.frame_at(time_ms - obj.start_time, true);
                                        if a > 0.005 {
                                            normal_fg.push(SpriteInstance {
                                                pos: ball_pos_px.to_array(),
                                                size: [reg.display_width() * s, reg.display_height() * s],
                                                origin: [0.5, 0.5],
                                                rotation: 0.0,
                                                uv_rect: reg.uv_rect,
                                                color: [1.0, 1.0, 1.0, a],
                                                atlas_layer: reg.layer,
                                                flags: 0,
                                                extra: [0.0; 4],
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // 3. Judgements & Hit Lighting & Particles
            let events = &sim.judgement_events;
            let first_event = events.partition_point(|event| event.time + 1400.0 < time_ms);
            let last_event = events.partition_point(|event| event.time <= time_ms);
            for ji in first_event..last_event {
                let jev = &events[ji];
                let dt = time_ms - jev.time;
                let pos_px = pf_origin_px + jev.pos * pf_scale_px;
                let combo_col = rgba_to_f32(self.combo_colour(jev.combo_index), 1.0);

                if cfg.hit_lighting && jev.show_judgement_sprite && jev.kind.is_hit() && dt <= 1400.0 {
                    if let Some(l_reg) = self.assets.lighting {
                        let sc = 0.8 + 0.4 * ease_out_quad((dt / 600.0).clamp(0.0, 1.0) as f32);
                        let la = if dt < 200.0 {
                            (dt / 200.0) as f32
                        } else if dt < 400.0 {
                            1.0
                        } else {
                            1.0 - ((dt - 400.0) / 1000.0).clamp(0.0, 1.0) as f32
                        };
                        add_fg.push(SpriteInstance {
                            pos: pos_px.to_array(),
                            size: [
                                l_reg.display_width() * sc * jev.scale * pf_scale_px,
                                l_reg.display_height() * sc * jev.scale * pf_scale_px,
                            ],
                            origin: [0.5, 0.5],
                            rotation: 0.0,
                            uv_rect: l_reg.uv_rect,
                            color: [combo_col[0], combo_col[1], combo_col[2], la * gameplay_alpha],
                            atlas_layer: l_reg.layer,
                            flags: 0,
                            extra: [0.0; 4],
                        });
                    }
                }

                if jev.show_judgement_sprite && dt <= 1100.0 {
                    let badge = sim
                        .combo_badges
                        .get(ji)
                        .copied()
                        .unwrap_or(ComboBadge::None);
                    let is_sb = sim.slider_break_events.get(ji).copied().unwrap_or(false);
                    self.push_judgement(
                        &mut normal_fg,
                        &mut add_fg,
                        ji,
                        jev,
                        badge,
                        is_sb,
                        cfg.show_slider_break_cross,
                        pos_px,
                        dt,
                        jev.scale * pf_scale_px,
                        gameplay_alpha,
                        skin.ini.version > 1.0,
                    );
                }
            }
        }

        // Approach circles sit on top of hit objects/judgements
        normal_fg.extend(approach_to_draw);

        // 4. Countdown & Break Overlays (ready/3/2/1/go, section-pass/fail, play-warningarrow)
        let hud_now = hud_state_at(&sim.hud_timeline, time_ms);
        if gameplay_alpha > 0.005 {
            if beatmap.countdown != CountdownType::None {
                let raw_beat = beatmap.timing_points.first().map(|t| t.beat_len).unwrap_or(500.0).max(50.0);
                let step = match beatmap.countdown {
                    CountdownType::Normal => raw_beat,
                    CountdownType::HalfSpeed => raw_beat * 2.0,
                    CountdownType::DoubleSpeed => raw_beat * 0.5,
                    CountdownType::None => raw_beat,
                };
                let t_go = (beatmap.first_object_time - beatmap.countdown_offset as f64 * step).min(beatmap.first_object_time - step);
                let phases = [
                    (t_go - 5.0 * step, step * 1.6, self.assets.ready),
                    (t_go - 3.0 * step, step * 0.95, self.assets.count3),
                    (t_go - 2.0 * step, step * 0.95, self.assets.count2),
                    (t_go - 1.0 * step, step * 0.95, self.assets.count1),
                    (t_go, step * 0.95, self.assets.go),
                ];
                for (st, dur, reg_opt) in phases {
                    if let Some(reg) = reg_opt {
                        if time_ms >= st && time_ms <= st + dur {
                            let p = ((time_ms - st) / dur).clamp(0.0, 1.0) as f32;
                            let a = if p < 0.15 { p / 0.15 } else if p > 0.75 { (1.0 - p) / 0.25 } else { 1.0 };
                            let sc = (1.15 - 0.15 * ease_out_quad(p)) * 1.6 * v_scale;
                            normal_fg.push(SpriteInstance {
                                pos: [w * 0.5, h * 0.5],
                                size: [reg.display_width() * sc, reg.display_height() * sc],
                                origin: [0.5, 0.5],
                                rotation: 0.0,
                                uv_rect: reg.uv_rect,
                                color: [1.0, 1.0, 1.0, a * gameplay_alpha],
                                atlas_layer: reg.layer,
                                flags: 0,
                                extra: [0.0; 4],
                            });
                        }
                    }
                }
            }

            for brk in &beatmap.breaks {
                if !brk.has_effect() {
                    continue;
                }
                let mid = (brk.start_time + brk.end_time) * 0.5;
                if time_ms >= mid - 500.0 && time_ms <= mid + 800.0 {
                    let sec_opt = if hud_now.health >= 0.5 {
                        self.assets.section_pass
                    } else {
                        self.assets.section_fail
                    };
                    if let Some(reg) = sec_opt {
                        let dt = time_ms - (mid - 500.0);
                        let a = if dt < 160.0 {
                            (dt / 160.0) as f32
                        } else if dt > 900.0 {
                            (1.0 - (dt - 900.0) / 400.0).clamp(0.0, 1.0) as f32
                        } else {
                            1.0
                        };
                        let sc = 1.6 * v_scale;
                        normal_fg.push(SpriteInstance {
                            pos: [w * 0.5, h * 0.5],
                            size: [reg.display_width() * sc, reg.display_height() * sc],
                            origin: [0.5, 0.5],
                            rotation: 0.0,
                            uv_rect: reg.uv_rect,
                            color: [1.0, 1.0, 1.0, a * gameplay_alpha],
                            atlas_layer: reg.layer,
                            flags: 0,
                            extra: [0.0; 4],
                        });
                    }
                }
                if time_ms >= brk.end_time - 900.0 && time_ms <= brk.end_time {
                    if let Some(arr) = self.assets.play_warningarrow {
                        let dt = time_ms - (brk.end_time - 900.0);
                        let flash = if ((dt / 150.0) as i32) % 2 == 0 { 1.0 } else { 0.25 };
                        let sc = 1.6 * v_scale;
                        for (ax, flip_x) in [(w * 0.14, 1.0_f32), (w * 0.86, -1.0_f32)] {
                            normal_fg.push(SpriteInstance {
                                pos: [ax, h * 0.5],
                                size: [arr.display_width() * sc * flip_x, arr.display_height() * sc],
                                origin: [0.5, 0.5],
                                rotation: 0.0,
                                uv_rect: arr.uv_rect,
                                color: [1.0, 1.0, 1.0, flash * gameplay_alpha],
                                atlas_layer: arr.layer,
                                flags: 0,
                                extra: [0.0; 4],
                            });
                        }
                    }
                }
            }
        }

        // 5. HUD Components (using MainHUDComponents.json or legacy defaults)
        if gameplay_alpha > 0.005 {
            self.push_hud(
                &mut normal_fg,
                &mut add_fg,
                beatmap,
                sim,
                skin,
                cfg,
                tracker,
                &hud_now,
                time_ms,
                real_time_ms,
                clock_rate,
                v_w,
                v_scale,
                gameplay_alpha,
            );
        }

        // 5. End Screen (5-second skin-accurate results overlay!)
        if end_blend > 0.005 {
            self.push_end_screen(
                &mut normal_fg,
                &mut add_fg,
                beatmap,
                replay,
                sim,
                skin,
                cfg,
                end_elapsed_real,
                v_w,
                v_scale,
                end_blend,
            );
        }

        // 6. Gameplay Cursor + Trail + Ripples + Smoke (hide softly during end screen; standard mode only)
        if gameplay_alpha > 0.005 && beatmap.mode == 0 {
            let (cur_pf, cur_btns) = interpolate_cursor_pf(&sim.frames, time_ms);
            let cur_px = pf_origin_px + cur_pf * pf_scale_px;
            let c_scale = cfg.cursor_size * v_scale * tracker.cursor_expand_scale;
            let disjoint_trail = self.assets.cursormiddle.is_none();

            // Cursor smoke
            if let Some(sm_reg) = self.assets.cursor_smoke {
                for sm in &tracker.smoke_parts {
                    let age = (real_time_ms - sm.spawn_time_ms) as f32;
                    let a = (1.0 - age / 4000.0).clamp(0.0, 1.0) * 0.55 * gameplay_alpha;
                    if a > 0.005 {
                        let s = cfg.cursor_size * v_scale;
                        normal_fg.push(SpriteInstance {
                            pos: sm.pos_px.to_array(),
                            size: [sm_reg.display_width() * s, sm_reg.display_height() * s],
                            origin: [0.5, 0.5],
                            rotation: 0.0,
                            uv_rect: sm_reg.uv_rect,
                            color: [1.0, 1.0, 1.0, a],
                            atlas_layer: sm_reg.layer,
                            flags: 0,
                            extra: [0.0; 4],
                        });
                    }
                }
            }

            // Cursor trail
            if let Some(tr_reg) = self.assets.cursortrail {
                let trail_life = if disjoint_trail { 150.0 } else { 500.0 };
                let tr_rot = if skin.ini.cursor_trail_rotate {
                    (real_time_ms / 10000.0 * std::f64::consts::TAU) as f32
                } else {
                    0.0
                };
                let tr_origin = if !disjoint_trail || skin.ini.cursor_centre {
                    [0.5, 0.5]
                } else {
                    [0.0, 0.0]
                };
                let target = if disjoint_trail { &mut normal_fg } else { &mut add_fg };
                let tr_scale = cfg.cursor_size * v_scale;
                for tp in &tracker.trail_parts {
                    let age = real_time_ms - tp.spawn_time_ms;
                    let a = (1.0 - (age / trail_life)).clamp(0.0, 1.0) as f32 * gameplay_alpha;
                    if a > 0.005 {
                        target.push(SpriteInstance {
                            pos: tp.pos_px.to_array(),
                            size: [tr_reg.display_width() * tr_scale, tr_reg.display_height() * tr_scale],
                            origin: tr_origin,
                            rotation: tr_rot,
                            uv_rect: tr_reg.uv_rect,
                            color: [1.0, 1.0, 1.0, a],
                            atlas_layer: tr_reg.layer,
                            flags: 0,
                            extra: [0.0; 4],
                        });
                    }
                }
            }

            // Cursor ripples
            if let Some(rip) = self.assets.cursor_ripple {
                let ripples = &sim.cursor_ripple_times;
                let first = ripples.partition_point(|&(time, _)| time + 400.0 < time_ms);
                let last = ripples.partition_point(|&(time, _)| time <= time_ms);
                for &(rt, rp) in &ripples[first..last] {
                    if time_ms >= rt && time_ms <= rt + 400.0 {
                        let p = ((time_ms - rt) / 400.0) as f32;
                        let r_px = pf_origin_px + rp * pf_scale_px;
                        let s = (0.3 + 0.7 * ease_out_quad(p)) * cfg.cursor_size * v_scale;
                        add_fg.push(SpriteInstance {
                            pos: r_px.to_array(),
                            size: [rip.display_width() * s, rip.display_height() * s],
                            origin: [0.5, 0.5],
                            rotation: 0.0,
                            uv_rect: rip.uv_rect,
                            color: [1.0, 1.0, 1.0, (1.0 - p) * 0.35 * gameplay_alpha],
                            atlas_layer: rip.layer,
                            flags: 0,
                            extra: [0.0; 4],
                        });
                    }
                }
            }

            // Cursor & cursormiddle
            let c_origin = if skin.ini.cursor_centre { [0.5, 0.5] } else { [0.0, 0.0] };
            let c_rot = if skin.ini.cursor_rotate {
                (real_time_ms / 10000.0 * std::f64::consts::TAU) as f32
            } else {
                0.0
            };
            if let Some(c_reg) = self.assets.cursor {
                normal_fg.push(SpriteInstance {
                    pos: cur_px.to_array(),
                    size: [c_reg.display_width() * c_scale, c_reg.display_height() * c_scale],
                    origin: c_origin,
                    rotation: c_rot,
                    uv_rect: c_reg.uv_rect,
                    color: [1.0, 1.0, 1.0, gameplay_alpha],
                    atlas_layer: c_reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
            if let Some(cm_reg) = self.assets.cursormiddle {
                let cm_scale = cfg.cursor_size * v_scale;
                normal_fg.push(SpriteInstance {
                    pos: cur_px.to_array(),
                    size: [cm_reg.display_width() * cm_scale, cm_reg.display_height() * cm_scale],
                    origin: c_origin,
                    rotation: 0.0,
                    uv_rect: cm_reg.uv_rect,
                    color: [1.0, 1.0, 1.0, gameplay_alpha],
                    atlas_layer: cm_reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
            if let Some(st_reg) = self.assets.star2 {
                if is_kiai && (cur_btns.0 & 0b1111) != 0 {
                    for s_i in 0..4 {
                        let phase = ((time_ms * 0.008) + s_i as f64 * 0.25).fract() as f32;
                        let ang = deterministic_hash(s_i + ((time_ms / 120.0) as usize), s_i) * std::f32::consts::TAU;
                        let dist = phase * 36.0 * c_scale;
                        let sp = cur_px + Vec2::new(ang.cos(), ang.sin()) * dist;
                        let sa = (1.0 - phase) * 0.65 * gameplay_alpha;
                        let sc = (0.3 + 0.3 * (1.0 - phase)) * c_scale;
                        add_fg.push(SpriteInstance {
                            pos: sp.to_array(),
                            size: [st_reg.display_width() * sc, st_reg.display_height() * sc],
                            origin: [0.5, 0.5],
                            rotation: phase * 2.0,
                            uv_rect: st_reg.uv_rect,
                            color: [1.0, 1.0, 1.0, sa],
                            atlas_layer: st_reg.layer,
                            flags: 0,
                            extra: [0.0; 4],
                        });
                    }
                }
            }
        }

        self.sprites.clear();
        self.sprites.extend(bg_image_inst);
        let image_end = self.sprites.len() as u32;
        for blends in &mut self.storyboard_blends {
            blends.clear();
        }
        let mut storyboard_draw = show_storyboard.then(|| StoryboardDraw {
            gpu: &mut self.gpu,
            textures: &mut self.storyboard_textures,
            dir: &self.beatmap_dir,
            time: time_ms,
            passing: hud_state_at(&sim.hud_timeline, time_ms).health >= 0.5,
            brightness,
            alpha: gameplay_alpha,
        });
        if let Some(draw) = &mut storyboard_draw {
            beatmap.storyboard.draw(draw, &mut self.sprites, &mut self.storyboard_blends[0], false);
        }
        let storyboard_end = self.sprites.len() as u32;
        self.sprites.extend(normal_bg);
        let background_end = self.sprites.len() as u32;
        self.sprites.extend(normal_fg);
        let normal_end = self.sprites.len() as u32;
        self.sprites.extend(add_fg);
        let additive_end = self.sprites.len() as u32;
        if let Some(draw) = &mut storyboard_draw {
            beatmap.storyboard.draw(draw, &mut self.sprites, &mut self.storyboard_blends[1], true);
        }
        if !self.sprites.is_empty() {
            self.sprite_upload
                .write(&self.gpu, bytemuck::cast_slice(&self.sprites));
        }

        let has_video = effective_video_alpha > 0.001;
        if has_video {
            self.video_tint.write(
                &self.gpu,
                [brightness, brightness, brightness, effective_video_alpha],
            );
        }

        let mut slider_draws = Vec::with_capacity(sliders_to_draw.len());
        for command in sliders_to_draw {
            let obj = &beatmap.objects[command.obj_idx];
            let dynamic_vertices;
            let static_object;
            let vertices = if command.snake_end < 0.9999 {
                let OsuObjectKind::Slider(ref slider) = obj.kind else {
                    continue;
                };
                dynamic_vertices = build_slider_mesh(
                    obj.stacked_pos(),
                    &slider.curve_points,
                    &slider.curve_lengths,
                    slider.total_distance,
                    59.0 * obj.scale,
                    command.snake_start,
                    command.snake_end,
                );
                static_object = None;
                &dynamic_vertices
            } else if let Some(cached) = self.slider_meshes.get(&command.obj_idx) {
                static_object = Some(command.obj_idx);
                cached
            } else {
                continue;
            };
            let Some(bounds) = SliderBounds::from_vertices(
                vertices,
                pf_origin_px,
                pf_scale_px,
                self.gpu.render_width,
                self.gpu.render_height,
            ) else {
                continue;
            };

            let slot_index = slider_draws.len();
            if slot_index == self.slider_slots.len() {
                self.slider_slots.push(SliderSlot::new(&self.gpu));
            }
            let slot = &mut self.slider_slots[slot_index];
            if static_object.is_none() || slot.static_object != static_object {
                slot.vertices
                    .write(&self.gpu, bytemuck::cast_slice(vertices));
                slot.static_object = static_object;
            }
            let uniform = SliderUniform {
                screen_size: [w, h],
                playfield_origin: pf_origin_px.to_array(),
                playfield_scale: pf_scale_px,
                _pad0: 0.0,
                _pad1: [0.0; 2],
                border_color: command.border,
                outer_color: command.outer,
                inner_color: command.inner,
            };
            self.gpu
                .queue
                .write_buffer(&slot.uniform, 0, bytemuck::bytes_of(&uniform));
            slot.tint.write(&self.gpu, [1.0, 1.0, 1.0, command.alpha]);
            slider_draws.push((bounds, vertices.len() as u32));
        }

        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("replay_frame"),
            });
        let draw_sprites =
            |pass: &mut wgpu::RenderPass<'_>, instances: Range<u32>, additive: bool| {
                if !instances.is_empty() {
                    let pipeline = if additive {
                        &self.gpu.additive_pipeline
                    } else {
                        &self.gpu.normal_pipeline
                    };
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &self.gpu.sprite_bind_group, &[]);
                    pass.set_vertex_buffer(0, self.sprite_upload.buffer().slice(..));
                    pass.draw(0..6, instances);
                }
            };
        let draw_storyboard = |pass: &mut wgpu::RenderPass<'_>, mut start: u32, blends: &[bool]| {
            for run in blends.chunk_by(|a, b| a == b) {
                let end = start + run.len() as u32;
                draw_sprites(pass, start..end, run[0]);
                start = end;
            }
        };
        {
            let last = slider_draws.is_empty();
            let mut pass = self.gpu.begin_main_pass(&mut encoder, true, last);
            draw_sprites(&mut pass, 0..image_end, false);
            if has_video {
                pass.set_pipeline(&self.gpu.blit_pipeline);
                pass.set_bind_group(0, &self.video_tint.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            draw_storyboard(&mut pass, image_end, &self.storyboard_blends[0]);
            draw_sprites(&mut pass, storyboard_end..background_end, false);
            if last {
                draw_sprites(&mut pass, background_end..normal_end, false);
                draw_sprites(&mut pass, normal_end..additive_end, true);
                draw_storyboard(&mut pass, additive_end, &self.storyboard_blends[1]);
            }
        }

        let mut batch_start = 0;
        while batch_start < slider_draws.len() {
            // Disjoint sliders share one MSAA resolve. Overlapping sliders still
            // resolve separately and composite in their original draw order.
            let mut batch_end = batch_start + 1;
            while let Some(&(next, _)) = slider_draws.get(batch_end) {
                if slider_draws[batch_start..batch_end]
                    .iter()
                    .any(|&(bounds, _)| bounds.overlaps(next))
                {
                    break;
                }
                batch_end += 1;
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("slider_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.gpu.slider_msaa,
                        resolve_target: Some(&self.gpu.slider_resolve_view),
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Discard,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.gpu.slider_depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&self.gpu.slider_pipeline);
                for (index, &(_, num_vertices)) in slider_draws
                    .iter()
                    .enumerate()
                    .take(batch_end)
                    .skip(batch_start)
                {
                    let slot = &self.slider_slots[index];
                    pass.set_bind_group(0, &slot.geometry, &[]);
                    pass.set_vertex_buffer(0, slot.vertices.buffer().slice(..));
                    pass.draw(0..num_vertices, 0..1);
                }
            }
            let last = batch_end == slider_draws.len();
            let mut pass = self.gpu.begin_main_pass(&mut encoder, false, last);
            pass.set_pipeline(&self.gpu.slider_blit_pipeline);
            for (index, &(bounds, _)) in slider_draws
                .iter()
                .enumerate()
                .take(batch_end)
                .skip(batch_start)
            {
                bounds.apply(&mut pass);
                pass.set_bind_group(0, &self.slider_slots[index].tint.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            if last {
                pass.set_scissor_rect(0, 0, self.gpu.render_width, self.gpu.render_height);
                draw_sprites(&mut pass, background_end..normal_end, false);
                draw_sprites(&mut pass, normal_end..additive_end, true);
                draw_storyboard(&mut pass, additive_end, &self.storyboard_blends[1]);
            }
            batch_start = batch_end;
        }

        self.gpu.run_downsample_if_needed(&mut encoder);
        encoder
    }

    fn push_circle_piece(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        add: &mut Vec<SpriteInstance>,
        pos_px: Vec2,
        piece_scale_px: f32,
        base_scale_px: f32,
        combo_num: usize,
        combo_col: [f32; 4],
        alpha: f32,
        num_alpha: f32,
        is_slider_head: bool,
        is_kiai: bool,
        time_ms: f64,
        overlay_above_num: bool,
        modern_skin: bool,
    ) {
        let (circle_reg, overlay_reg) = if is_slider_head && self.assets.sliderstartcircle.is_some() {
            (self.assets.sliderstartcircle, self.assets.sliderstartcircle_overlay)
        } else {
            (self.assets.hitcircle, self.assets.hitcircle_overlay)
        };

        if let Some(c_reg) = circle_reg {
            normal.push(SpriteInstance {
                pos: pos_px.to_array(),
                size: [
                    c_reg.display_width() * piece_scale_px,
                    c_reg.display_height() * piece_scale_px,
                ],
                origin: [0.5, 0.5],
                rotation: 0.0,
                uv_rect: c_reg.uv_rect,
                color: [combo_col[0], combo_col[1], combo_col[2], alpha],
                atlas_layer: c_reg.layer,
                flags: 0,
                extra: [0.0; 4],
            });

            if is_kiai {
                // Subtle kiai flash on circle
                let kiai_pulse = (((time_ms % 500.0) / 500.0) as f32 - 0.5).abs() * 0.25;
                if kiai_pulse > 0.01 {
                    add.push(SpriteInstance {
                        pos: pos_px.to_array(),
                        size: [
                            c_reg.display_width() * piece_scale_px,
                            c_reg.display_height() * piece_scale_px,
                        ],
                        origin: [0.5, 0.5],
                        rotation: 0.0,
                        uv_rect: c_reg.uv_rect,
                        color: [1.0, 1.0, 1.0, kiai_pulse * alpha],
                        atlas_layer: c_reg.layer,
                        flags: 0,
                        extra: [0.0; 4],
                    });
                }
            }
        }

        let draw_overlay_to = |dst: &mut Vec<SpriteInstance>| {
            if let Some(ov) = overlay_reg {
                dst.push(SpriteInstance {
                    pos: pos_px.to_array(),
                    size: [
                        ov.display_width() * piece_scale_px,
                        ov.display_height() * piece_scale_px,
                    ],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: ov.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: ov.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        };

        if !overlay_above_num {
            draw_overlay_to(normal);
        }

        let num_str = combo_num.to_string();
        let num_scale = if modern_skin { base_scale_px } else { piece_scale_px } * 0.8;
        if num_alpha > 0.005 {
            if self.assets.font_hitcircle.has_digits() {
                push_font_string(
                    normal,
                    &self.assets.font_hitcircle,
                    &num_str,
                    pos_px,
                    num_scale,
                    [0.5, 0.5],
                    0.0,
                    [1.0, 1.0, 1.0, num_alpha],
                    None,
                );
            } else {
                // Argon / skinless combo numbers fallback via font atlas
                let font_px = 50.0 * (num_scale / 0.8);
                self.gpu.atlas.push_text_instances(
                    &self.gpu.queue,
                    normal,
                    &num_str,
                    pos_px.to_array(),
                    font_px,
                    0.5,
                    0.5,
                    [1.0, 1.0, 1.0, num_alpha],
                );
            }
        }

        if overlay_above_num {
            draw_overlay_to(normal);
        }
    }

    fn push_spinner(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        add: &mut Vec<SpriteInstance>,
        obj: &OsuHitObject,
        _spn: &crate::beatmap::SpinnerData,
        so: &crate::simulation::SpinnerOutcome,
        time_ms: f64,
        alpha: f32,
        v_scale: f32,
        screen_w: f32,
        screen_h: f32,
        hidden: bool,
    ) {
        let centre = Vec2::new(screen_w * 0.5, (VIRTUAL_HEIGHT * 0.5 + 8.0 * 1.6) * v_scale);
        let base_sc = (VIRTUAL_HEIGHT / 1080.0) * v_scale * 1.0;

        // Interpolate spinner sample point
        let idx = so.timeline.partition_point(|p| p.time <= time_ms);
        let (rot_deg, progress) = if idx == 0 {
            (0.0, 0.0)
        } else if idx >= so.timeline.len() {
            let last = so.timeline.last().unwrap();
            (last.total_rotation_deg, last.progress)
        } else {
            let a = &so.timeline[idx - 1];
            let b = &so.timeline[idx];
            let dt = (b.time - a.time).max(1e-4);
            let w = ((time_ms - a.time) / dt).clamp(0.0, 1.0) as f32;
            (
                a.total_rotation_deg + (b.total_rotation_deg - a.total_rotation_deg) * w,
                a.progress + (b.progress - a.progress) * w,
            )
        };
        let rot_rad = rot_deg.to_radians();

        let is_new_style = self.assets.spinner_top.is_some() && self.assets.spinner_bg.is_none();
        if is_new_style {
            let sc = base_sc * (0.8 + 0.2 * ease_out_quad(progress));
            if let Some(glow) = self.assets.spinner_glow {
                add.push(SpriteInstance {
                    pos: centre.to_array(),
                    size: [glow.display_width() * sc, glow.display_height() * sc],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: glow.uv_rect,
                    color: [3.0 / 255.0, 151.0 / 255.0, 1.0, progress * alpha],
                    atlas_layer: glow.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
            if let Some(bot) = self.assets.spinner_bottom {
                let turn_ratio = if self.assets.spinner_middle2.is_some() { 0.5 } else { 1.0 };
                normal.push(SpriteInstance {
                    pos: centre.to_array(),
                    size: [bot.display_width() * sc, bot.display_height() * sc],
                    origin: [0.5, 0.5],
                    rotation: rot_rad * turn_ratio / 3.0,
                    uv_rect: bot.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: bot.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
            if let Some(top) = self.assets.spinner_top {
                let turn_ratio = if self.assets.spinner_middle2.is_some() { 0.5 } else { 1.0 };
                normal.push(SpriteInstance {
                    pos: centre.to_array(),
                    size: [top.display_width() * sc, top.display_height() * sc],
                    origin: [0.5, 0.5],
                    rotation: rot_rad * turn_ratio,
                    uv_rect: top.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: top.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
            if let Some(m2) = self.assets.spinner_middle2 {
                normal.push(SpriteInstance {
                    pos: centre.to_array(),
                    size: [m2.display_width() * sc, m2.display_height() * sc],
                    origin: [0.5, 0.5],
                    rotation: rot_rad,
                    uv_rect: m2.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: m2.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
            if let Some(mid) = self.assets.spinner_middle {
                let dur = (obj.end_time - obj.start_time).max(1.0);
                let red_t = ((time_ms - obj.start_time) / dur).clamp(0.0, 1.0) as f32;
                normal.push(SpriteInstance {
                    pos: centre.to_array(),
                    size: [mid.display_width() * sc, mid.display_height() * sc],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: mid.uv_rect,
                    color: [1.0, 1.0 - red_t, 1.0 - red_t, alpha],
                    atlas_layer: mid.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        } else {
            if let Some(bg) = self.assets.spinner_bg {
                normal.push(SpriteInstance {
                    pos: centre.to_array(),
                    size: [bg.display_width() * base_sc, bg.display_height() * base_sc],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: bg.uv_rect,
                    color: [0.4, 0.4, 0.4, alpha],
                    atlas_layer: bg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
            if let Some(circ) = self.assets.spinner_circle {
                normal.push(SpriteInstance {
                    pos: centre.to_array(),
                    size: [circ.display_width() * base_sc, circ.display_height() * base_sc],
                    origin: [0.5, 0.5],
                    rotation: rot_rad,
                    uv_rect: circ.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: circ.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
            if let Some(metre) = self.assets.spinner_metre {
                let p = progress.clamp(0.0, 1.0);
                if p > 0.001 {
                    let mw = metre.display_width() * base_sc;
                    let mh = metre.display_height() * base_sc;
                    let u0 = metre.uv_rect[0];
                    let v0 = metre.uv_rect[1];
                    let u1 = metre.uv_rect[2];
                    let v1 = metre.uv_rect[3];
                    let v_top = v0 + (v1 - v0) * (1.0 - p);
                    normal.push(SpriteInstance {
                        pos: [centre.x, screen_h],
                        size: [mw, mh * p],
                        origin: [0.5, 1.0],
                        rotation: 0.0,
                        uv_rect: [u0, v_top, u1, v1],
                        color: [1.0, 1.0, 1.0, alpha],
                        atlas_layer: metre.layer,
                        flags: 0,
                        extra: [0.0; 4],
                    });
                }
            }
        }

        if progress < 0.05 && time_ms >= obj.start_time {
            if let Some(spin) = self.assets.spinner_spin {
                let fade = ((1.0 - progress / 0.05).clamp(0.0, 1.0)) * alpha;
                normal.push(SpriteInstance {
                    pos: [centre.x, screen_h * 0.65],
                    size: [spin.display_width() * v_scale * 0.65, spin.display_height() * v_scale * 0.65],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: spin.uv_rect,
                    color: [1.0, 1.0, 1.0, fade],
                    atlas_layer: spin.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        }

        if !hidden {
            if let Some(ac) = self.assets.spinner_approachcircle {
                let dur = (obj.end_time - obj.start_time).max(1.0);
                let p = ((time_ms - obj.start_time) / dur).clamp(0.0, 1.0) as f32;
                let sc = base_sc * 1.86 * (1.0 - 0.9 * p);
                normal.push(SpriteInstance {
                    pos: centre.to_array(),
                    size: [ac.display_width() * sc, ac.display_height() * sc],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: ac.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha * 0.9],
                    atlas_layer: ac.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        }

        if progress >= 1.0 {
            if let Some(cl) = self.assets.spinner_clear {
                normal.push(SpriteInstance {
                    pos: [centre.x, screen_h * 0.3],
                    size: [cl.display_width() * v_scale * 0.7, cl.display_height() * v_scale * 0.7],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: cl.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: cl.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        }
    }

    fn push_judgement(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        add: &mut Vec<SpriteInstance>,
        seed: usize,
        jev: &JudgementEvent,
        combo_badge: ComboBadge,
        is_slider_break: bool,
        show_slider_break_cross: bool,
        pos_px: Vec2,
        dt: f64,
        scale_px: f32,
        gameplay_alpha: f32,
        modern_skin: bool,
    ) {
        if (jev.kind == JudgementKind::LargeTickMiss
            || matches!(jev.kind, JudgementKind::IgnoreMiss | JudgementKind::SmallTickMiss))
            && !show_slider_break_cross
        {
            return;
        }
        let anim_data = {
            let pair = match jev.kind {
                JudgementKind::Great => match combo_badge {
                    ComboBadge::Geki => self.assets.hit300g.as_ref().or(self.assets.hit300.as_ref()),
                    ComboBadge::Katu => self.assets.hit300k.as_ref().or(self.assets.hit300.as_ref()),
                    ComboBadge::None => self.assets.hit300.as_ref(),
                }
                .map(|a| (a, self.assets.particle300)),
                JudgementKind::Ok => match combo_badge {
                    ComboBadge::Katu => self.assets.hit100k.as_ref().or(self.assets.hit100.as_ref()),
                    _ => self.assets.hit100.as_ref(),
                }
                .map(|a| (a, self.assets.particle100)),
                JudgementKind::Meh => self.assets.hit50.as_ref().map(|a| (a, self.assets.particle50)),
                JudgementKind::Miss => {
                    if is_slider_break && show_slider_break_cross {
                        self.assets.slidertickmiss.as_ref().or(self.assets.hit0.as_ref()).map(|a| (a, None))
                    } else {
                        self.assets.hit0.as_ref().map(|a| (a, None))
                    }
                }
                JudgementKind::LargeTickMiss => self.assets.slidertickmiss.as_ref().map(|a| (a, None)),
                JudgementKind::IgnoreMiss | JudgementKind::SmallTickMiss => {
                    self.assets.sliderendmiss.as_ref().map(|a| (a, None))
                }
                _ => None,
            };
            pair.map(|(anim, part)| (anim.frames.len() > 1, anim.frame_at(dt, false), part))
        };
        let Some((is_anim, reg, particle_opt)) = anim_data else {
            if self.assets.is_argon && matches!(jev.kind, JudgementKind::Great | JudgementKind::Ok | JudgementKind::Meh) {
                let fade_in = (dt / 120.0).clamp(0.0, 1.0) as f32;
                let fade_out = (1.0 - (dt / 800.0).clamp(0.0, 1.0)) as f32;
                let alpha = fade_in * fade_out * gameplay_alpha;
                if alpha > 0.01 {
                    let (label, col) = match jev.kind {
                        JudgementKind::Great => ("GREAT", [0.40, 0.80, 1.0, alpha]),
                        JudgementKind::Ok => ("OK", [0.55, 0.90, 0.40, alpha]),
                        _ => ("MEH", [1.0, 0.80, 0.25, alpha]),
                    };
                    let grow = 1.0 + 0.18 * ease_out_quint((dt / 800.0) as f32);
                    self.gpu.atlas.push_text_instances(
                        &self.gpu.queue,
                        add,
                        label,
                        pos_px.to_array(),
                        20.0 * grow * scale_px,
                        0.5,
                        0.5,
                        col,
                    );
                }
            }
            return;
        };

        let fade_in = (dt / 120.0).clamp(0.0, 1.0) as f32;
        let fade_out = if dt > 500.0 {
            1.0 - ((dt - 500.0) / 600.0).clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        let alpha = fade_in * fade_out * gameplay_alpha;
        if alpha <= 0.005 {
            return;
        }

        if let Some(part) = particle_opt {
            // New-style judgement with particles + additive ghost!
            for p_i in 0..28 {
                let ang = deterministic_hash(seed, p_i * 3) * std::f32::consts::TAU;
                let speed = 35.0 + deterministic_hash(seed, p_i * 3 + 1) * 115.0;
                let life = 450.0 + deterministic_hash(seed, p_i * 3 + 2) * 350.0;
                let t = (dt as f32 / life).clamp(0.0, 1.0);
                if t < 1.0 {
                    let dist = ease_out_quad(t) * speed * scale_px;
                    let p_pos = pos_px + Vec2::new(ang.cos(), ang.sin()) * dist;
                    let pa = (1.0 - t) * 0.85 * gameplay_alpha;
                    let ps = (0.45 + 0.3 * (1.0 - t)) * scale_px;
                    add.push(SpriteInstance {
                        pos: p_pos.to_array(),
                        size: [part.display_width() * ps, part.display_height() * ps],
                        origin: [0.5, 0.5],
                        rotation: ang,
                        uv_rect: part.uv_rect,
                        color: [1.0, 1.0, 1.0, pa],
                        atlas_layer: part.layer,
                        flags: 0,
                        extra: [0.0; 4],
                    });
                }
            }

            let main_sc = if is_anim {
                scale_px
            } else {
                (0.9 + 0.15 * ((dt / 1100.0).clamp(0.0, 1.0) as f32)) * scale_px
            };
            normal.push(SpriteInstance {
                pos: pos_px.to_array(),
                size: [reg.display_width() * main_sc, reg.display_height() * main_sc],
                origin: [0.5, 0.5],
                rotation: 0.0,
                uv_rect: reg.uv_rect,
                color: [1.0, 1.0, 1.0, alpha],
                atlas_layer: reg.layer,
                flags: 0,
                extra: [0.0; 4],
            });

            // Additive ghost bounce
            if dt <= 356.0 {
                let ghost_a = if dt < 56.0 {
                    (dt / 56.0) as f32 * 0.5
                } else {
                    0.5 * (1.0 - ((dt - 56.0) / 300.0).clamp(0.0, 1.0) as f32)
                };
                let ghost_sc = legacy_bounce_scale(dt, 1.05) * scale_px;
                add.push(SpriteInstance {
                    pos: pos_px.to_array(),
                    size: [reg.display_width() * ghost_sc, reg.display_height() * ghost_sc],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: reg.uv_rect,
                    color: [1.0, 1.0, 1.0, ghost_a * gameplay_alpha],
                    atlas_layer: reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        } else if jev.kind.is_miss() {
            if is_anim {
                normal.push(SpriteInstance {
                    pos: pos_px.to_array(),
                    size: [reg.display_width() * scale_px, reg.display_height() * scale_px],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: reg.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            } else if jev.kind == JudgementKind::Miss {
                let sc = if dt < 100.0 {
                    1.6 - 0.6 * ease_in_quad(dt as f32 / 100.0)
                } else {
                    1.0
                } * scale_px;
                let y_off = if modern_skin {
                    (-5.0 + 80.0 * ease_in_quad((dt / 1100.0) as f32)) * scale_px
                } else {
                    0.0
                };
                let tilt = (deterministic_hash(seed, 99) * 17.2 - 8.6).to_radians();
                let rot = if dt < 120.0 {
                    tilt * (dt as f32 / 120.0)
                } else {
                    tilt * (1.0 + ease_in_quad(((dt - 120.0) / 980.0) as f32))
                };
                normal.push(SpriteInstance {
                    pos: [pos_px.x, pos_px.y + y_off],
                    size: [reg.display_width() * sc, reg.display_height() * sc],
                    origin: [0.5, 0.5],
                    rotation: rot,
                    uv_rect: reg.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            } else {
                // Missed tick / slider end
                let a_tick = if dt > 250.0 {
                    (1.0 - ((dt - 250.0) / 600.0).clamp(0.0, 1.0) as f32) * fade_in * gameplay_alpha
                } else {
                    fade_in * gameplay_alpha
                };
                let sc = if dt < 100.0 {
                    1.2 - 0.2 * ease_in_quad(dt as f32 / 100.0)
                } else {
                    1.0
                } * scale_px;
                normal.push(SpriteInstance {
                    pos: pos_px.to_array(),
                    size: [reg.display_width() * sc, reg.display_height() * sc],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: reg.uv_rect,
                    color: [1.0, 1.0, 1.0, a_tick],
                    atlas_layer: reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        } else {
            let sc = if is_anim {
                scale_px
            } else {
                legacy_bounce_scale(dt, 1.0) * scale_px
            };
            normal.push(SpriteInstance {
                pos: pos_px.to_array(),
                size: [reg.display_width() * sc, reg.display_height() * sc],
                origin: [0.5, 0.5],
                rotation: 0.0,
                uv_rect: reg.uv_rect,
                color: [1.0, 1.0, 1.0, alpha],
                atlas_layer: reg.layer,
                flags: 0,
                extra: [0.0; 4],
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_hud(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        add: &mut Vec<SpriteInstance>,
        beatmap: &ProcessedBeatmap,
        sim: &SimulationResult,
        skin: &SkinPackage,
        cfg: &RenderConfig,
        tracker: &mut FrameStateTracker,
        hud: &HudSnapshot,
        time_ms: f64,
        real_time_ms: f64,
        clock_rate: f64,
        v_w: f32,
        v_scale: f32,
        alpha: f32,
    ) {
        let mut has_skin_pp = false;
        let mut score_bounds: Option<(f32, f32, f32, f32)> = None;

        // Combo burst behind HUD (runs on real-time clock)
        if cfg.show_combo_burst && real_time_ms >= tracker.comboburst_start_ms && real_time_ms <= tracker.comboburst_start_ms + 1100.0 {
            if let Some(ref cb_seq) = self.assets.comboburst {
                let dt = real_time_ms - tracker.comboburst_start_ms;
                let reg = cb_seq.frame_at(dt, false);
                let bw = reg.display_width() * v_scale;
                let bh = reg.display_height() * v_scale;
                let slide_x = if dt < 220.0 {
                    ease_out_quad((dt / 220.0) as f32)
                } else if dt > 700.0 {
                    1.0 - ease_in_quad(((dt - 700.0) / 400.0) as f32)
                } else {
                    1.0
                };
                let (px, sx) = if tracker.comboburst_side_right {
                    (self.gpu.render_width as f32 - bw * slide_x, -bw)
                } else {
                    (bw * slide_x, bw)
                };
                normal.push(SpriteInstance {
                    pos: [px, self.gpu.render_height as f32],
                    size: [sx, bh],
                    origin: [1.0, 1.0],
                    rotation: 0.0,
                    uv_rect: reg.uv_rect,
                    color: [1.0, 1.0, 1.0, 0.9 * alpha],
                    atlas_layer: reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        }

        let mania_hud_list = if beatmap.mode == 3 {
            let cols = beatmap.mania.as_ref().map(|m| m.total_columns).unwrap_or(4);
            Some(skin.effective_mania_hud_components(cols))
        } else {
            None
        };
        let hud_components: &[SerialisedDrawableInfo] = mania_hud_list
            .as_deref()
            .unwrap_or(&skin.main_hud_components);

        for comp in hud_components {
            if comp.scale.x.abs() < 1e-4 || comp.scale.y.abs() < 1e-4 {
                continue;
            }
            let stype = comp.short_type();
            if matches!(
                stype,
                "LegacyPerformancePointsCounter"
                    | "TrianglesPerformancePointsCounter"
                    | "ArgonPerformancePointsCounter"
            ) {
                has_skin_pp = true;
                if !cfg.show_pp_counter {
                    continue;
                }
            }
            if (stype == "BarHitErrorMeter" || stype == "LegacyBarHitErrorMeter" || stype == "ColourHitErrorMeter")
                && !cfg.show_hit_error_meter
            {
                continue;
            }
            if matches!(
                stype,
                "LegacyKeyCounterDisplay" | "ArgonKeyCounterDisplay" | "DefaultKeyCounterDisplay"
            ) && !cfg.show_key_counter
            {
                continue;
            }
            if stype == "SpectatorList" || stype == "DrawableGameplayLeaderboard" {
                continue; // Not applicable in offline replay export
            }

            let mut anchor_pos = comp_anchor_px(comp, v_w, v_scale);
            // In default Legacy Mania HUD (without custom JSON), LegacyManiaComboCounter flips vertically on Upscroll
            if stype == "LegacyManiaComboCounter" && beatmap.mode == 3 && !skin.has_custom_hud_json {
                let cols = beatmap.mania.as_ref().map(|m| m.total_columns).unwrap_or(4);
                let mcfg = skin.mania_config(cols);
                let upscroll = match cfg.mania_scroll_direction {
                    ManiaScrollDirection::SkinDefault => mcfg.upside_down,
                    ManiaScrollDirection::Down => false,
                    ManiaScrollDirection::Up => true,
                };
                if upscroll {
                    anchor_pos.y = (VIRTUAL_HEIGHT - comp.position.y) * v_scale;
                }
            }
            // Shift default centered combo/judgements with mania_stage_offset_x when no custom JSON is used
            if beatmap.mode == 3
                && !skin.has_custom_hud_json
                && matches!(stype, "LegacyManiaComboCounter" | "ArgonManiaComboCounter")
            {
                anchor_pos.x += cfg.mania_stage_offset_x * v_scale;
            }
            let (ox, oy) = anchor_fractions(comp.origin);
            let rot = comp.rotation.to_radians();
            let sx = comp.scale.x * v_scale;
            let sy = comp.scale.y * v_scale;

            match stype {
                "LegacyScoreCounter" => {
                    let digits = if skin.ini.version >= 2.0 { 7 } else { 8 };
                    let score_i = tracker.displayed_score.round().max(0.0) as i64;
                    let text = format!("{score_i:0width$}", width = digits);
                    let margin_x = if ox >= 0.75 {
                        -10.0 * sx
                    } else if ox <= 0.25 {
                        10.0 * sx
                    } else {
                        0.0
                    };
                    let pos = Vec2::new(anchor_pos.x + margin_x, anchor_pos.y);
                    let (sw, sh) = self.assets.font_score.measure(&text, None);
                    if sw > 0.0 && sh > 0.0 {
                        score_bounds = Some((
                            pos.x - ox * sw * sx,
                            pos.x + (1.0 - ox) * sw * sx,
                            pos.y - oy * sh * sx,
                            pos.y + (1.0 - oy) * sh * sx,
                        ));
                    }
                    push_font_string(
                        normal,
                        &self.assets.font_score,
                        &text,
                        pos,
                        sx,
                        [ox, oy],
                        rot,
                        [1.0, 1.0, 1.0, alpha],
                        None,
                    );
                }
                "LegacyAccuracyCounter" => {
                    let text = format!("{:.2}%", hud.accuracy);
                    let margin_x = if ox >= 0.75 {
                        -17.0 * sx
                    } else if ox <= 0.25 {
                        17.0 * sx
                    } else {
                        0.0
                    };
                    let margin_y = if oy <= 0.25 {
                        9.0 * sy
                    } else if oy >= 0.75 {
                        -9.0 * sy
                    } else {
                        0.0
                    };
                    let pos = Vec2::new(anchor_pos.x + margin_x, anchor_pos.y + margin_y);
                    push_font_string(
                        normal,
                        &self.assets.font_score,
                        &text,
                        pos,
                        sx,
                        [ox, oy],
                        rot,
                        [1.0, 1.0, 1.0, alpha],
                        None,
                    );
                }
                "LegacyDefaultComboCounter" => {
                    let c = hud.combo;
                    if c > 0 {
                        let base_pos = Vec2::new(anchor_pos.x + 10.0 * v_scale, anchor_pos.y - 10.0 * v_scale);
                        let pop_dt = real_time_ms - tracker.combo_pop_start_ms;
                        // Match osu!lazer LegacyDefaultComboCounter: hold previous value for 160ms while new value pops in
                        let shown_c = if pop_dt >= 0.0 && pop_dt < 160.0 && tracker.combo_prev_val > 0 && c == tracker.combo_pop_val {
                            tracker.combo_prev_val
                        } else {
                            c
                        };
                        let small_sc = if pop_dt >= 160.0 && pop_dt <= 260.0 {
                            let sp = ((pop_dt - 160.0) / 100.0) as f32;
                            if sp < 0.5 {
                                1.0 + 0.1 * (sp * 2.0)
                            } else {
                                1.1 - 0.1 * ((sp - 0.5) * 2.0)
                            }
                        } else {
                            1.0
                        };
                        let text = format!("{shown_c}x");
                        push_font_string(
                            normal,
                            &self.assets.font_combo,
                            &text,
                            base_pos,
                            sx * small_sc,
                            [ox, oy],
                            rot,
                            [1.0, 1.0, 1.0, alpha],
                            None,
                        );
                        // Additive pop-out when combo increments (300ms)
                        if pop_dt >= 0.0 && pop_dt <= 300.0 {
                            let p = (pop_dt / 300.0) as f32;
                            let pop_sc = 1.56 - 0.56 * p;
                            let pop_a = 0.45 * (1.0 - p) * alpha;
                            let pop_txt = format!("{}x", tracker.combo_pop_val);
                            push_font_string(
                                add,
                                &self.assets.font_combo,
                                &pop_txt,
                                base_pos,
                                sx * pop_sc,
                                [ox, oy],
                                rot,
                                [1.0, 1.0, 1.0, pop_a],
                                None,
                            );
                        }
                    }
                }
                "LegacySongProgress" => {
                    let first_t = beatmap.first_object_time;
                    let last_t = beatmap.last_object_end_time.max(first_t + 1.0);
                    let (prog, col) = if time_ms < first_t {
                        let start_t = beatmap.gameplay_start_time();
                        let p = ((time_ms - start_t) / (first_t - start_t).max(1.0)).clamp(0.0, 1.0) as f32;
                        (-(1.0 - p), [199.0 / 255.0, 1.0, 47.0 / 255.0, 0.6 * alpha])
                    } else {
                        let p = ((time_ms - first_t) / (last_t - first_t)).clamp(0.0, 1.0) as f32;
                        (p, [1.0, 1.0, 1.0, 0.6 * alpha])
                    };
                    let ring_sz = 33.0 * v_scale * comp.scale.x;
                    // Anchor center adjusted from Origin
                    let center = Vec2::new(
                        anchor_pos.x + (0.5 - ox) * ring_sz,
                        anchor_pos.y + (0.5 - oy) * ring_sz,
                    );
                    normal.push(SpriteInstance {
                        pos: center.to_array(),
                        size: [ring_sz * 0.92, ring_sz * 0.92],
                        origin: [0.5, 0.5],
                        rotation: 0.0,
                        uv_rect: [0.0; 4],
                        color: col,
                        atlas_layer: 0,
                        flags: 2,
                        extra: [prog, 0.0, 0.45, 0.0],
                    });
                    // White border ring + center dot
                    normal.push(SpriteInstance {
                        pos: center.to_array(),
                        size: [ring_sz, ring_sz],
                        origin: [0.5, 0.5],
                        rotation: 0.0,
                        uv_rect: [0.0; 4],
                        color: [1.0, 1.0, 1.0, alpha],
                        atlas_layer: 0,
                        flags: 2,
                        extra: [1.0, 0.44, 0.50, 0.0],
                    });
                    normal.push(SpriteInstance {
                        pos: center.to_array(),
                        size: [4.0 * v_scale, 4.0 * v_scale],
                        origin: [0.5, 0.5],
                        rotation: 0.0,
                        uv_rect: [0.0; 4],
                        color: [1.0, 1.0, 1.0, alpha],
                        atlas_layer: 0,
                        flags: 3,
                        extra: [0.0; 4],
                    });
                }
                "LegacyHealthDisplay" => {
                    self.push_health_bar(normal, add, anchor_pos, sx, sy, tracker.displayed_health as f32, time_ms, alpha);
                }
                "LegacyKeyCounterDisplay" => {
                    self.push_key_counter(normal, anchor_pos, [ox, oy], rot, sx, sy, time_ms, sim, hud, skin, alpha);
                }
                "BarHitErrorMeter" => {
                    self.push_hit_error_meter(
                        normal,
                        add,
                        anchor_pos,
                        [ox, oy],
                        rot,
                        sx,
                        sy,
                        true,
                        beatmap,
                        sim,
                        tracker,
                        time_ms,
                        alpha,
                    );
                }
                "LegacyBarHitErrorMeter" => {
                    self.push_hit_error_meter(
                        normal,
                        add,
                        anchor_pos,
                        [ox, oy],
                        rot,
                        sx,
                        sy,
                        false,
                        beatmap,
                        sim,
                        tracker,
                        time_ms,
                        alpha,
                    );
                }
                "LegacyPerformancePointsCounter"
                | "TrianglesPerformancePointsCounter"
                | "ArgonPerformancePointsCounter" => {
                    let mut pp_pos = anchor_pos;
                    if ox >= 0.75 {
                        if let Some((sl, sr, st, sb)) = score_bounds {
                            if pp_pos.y >= st - 12.0 * v_scale
                                && pp_pos.y <= sb + 12.0 * v_scale
                                && pp_pos.x > sl - 8.0 * v_scale
                                && pp_pos.x <= sr
                            {
                                pp_pos.x = sl - 8.0 * v_scale;
                            }
                        }
                    }
                    if stype == "ArgonPerformancePointsCounter" {
                        let pp_i = tracker.displayed_pp.round() as i64;
                        let txt = format!("{pp_i} pp");
                        self.gpu.atlas.push_text_instances(
                            &self.gpu.queue,
                            normal,
                            &txt,
                            pp_pos.to_array(),
                            26.0 * sy.abs(),
                            ox,
                            oy,
                            [0.86, 0.93, 1.0, alpha],
                        );
                    } else {
                        self.push_pp_value(normal, tracker.displayed_pp.round() as i64, pp_pos, [ox, oy], rot, sx, alpha);
                    }
                }
                "ArgonScoreCounter" | "TrianglesScoreCounter" => {
                    let score_i = tracker.displayed_score.round().max(0.0) as i64;
                    let text = format!("{score_i:07}");
                    let font_px = 42.0 * sy.abs();
                    self.gpu.atlas.push_text_instances(
                        &self.gpu.queue,
                        normal,
                        &text,
                        anchor_pos.to_array(),
                        font_px,
                        ox,
                        oy,
                        [1.0, 1.0, 1.0, alpha],
                    );
                }
                "ArgonAccuracyCounter" | "TrianglesAccuracyCounter" => {
                    let text = format!("{:.2}%", hud.accuracy);
                    let font_px = 30.0 * sy.abs();
                    self.gpu.atlas.push_text_instances(
                        &self.gpu.queue,
                        normal,
                        &text,
                        anchor_pos.to_array(),
                        font_px,
                        ox,
                        oy,
                        [1.0, 1.0, 1.0, alpha],
                    );
                }
                "ArgonComboCounter" | "TrianglesComboCounter" => {
                    let c = hud.combo;
                    if c > 0 {
                        let text = format!("{c}x");
                        let font_px = 38.0 * sy.abs();
                        self.gpu.atlas.push_text_instances(
                            &self.gpu.queue,
                            normal,
                            &text,
                            anchor_pos.to_array(),
                            font_px,
                            ox,
                            oy,
                            [1.0, 1.0, 1.0, alpha],
                        );
                    }
                }
                "ArgonHealthDisplay" => {
                    let use_rel = comp.settings.get("use_relative_size").and_then(|v| v.as_bool()).unwrap_or(false);
                    let raw_w = comp.width.unwrap_or(if use_rel { 0.35 } else { 300.0 });
                    let bar_w = if use_rel { raw_w * v_w * sx.abs() } else { raw_w * sx.abs() };
                    let bar_h = comp.settings.get("bar_height").and_then(|v| v.as_f64()).unwrap_or(24.0) as f32 * sy.abs();
                    let cx = anchor_pos.x + (0.5 - ox) * bar_w;
                    let cy = anchor_pos.y + (0.5 - oy) * bar_h;
                    normal.push(SpriteInstance {
                        pos: [cx, cy],
                        size: [bar_w, bar_h],
                        origin: [0.5, 0.5],
                        rotation: rot,
                        uv_rect: [0.0; 4],
                        color: [0.08, 0.10, 0.14, 0.72 * alpha],
                        atlas_layer: 0,
                        flags: 1,
                        extra: [0.0; 4],
                    });
                    let hp_c = (tracker.displayed_health as f32).clamp(0.0, 1.0);
                    let fill_w = (bar_w - 6.0 * v_scale).max(0.0) * hp_c;
                    let fill_h = (bar_h * 0.48).max(4.0 * v_scale);
                    if fill_w > 0.5 {
                        let left_x = cx - bar_w * 0.5 + 3.0 * v_scale;
                        let fill_col = if hp_c < 0.25 {
                            [1.0, 0.32, 0.32, alpha]
                        } else {
                            [0.95, 0.98, 1.0, alpha]
                        };
                        normal.push(SpriteInstance {
                            pos: [left_x + fill_w * 0.5, cy],
                            size: [fill_w, fill_h],
                            origin: [0.5, 0.5],
                            rotation: rot,
                            uv_rect: [0.0; 4],
                            color: fill_col,
                            atlas_layer: 0,
                            flags: 1,
                            extra: [0.0; 4],
                        });
                    }
                }
                "ArgonWedgePiece" => {
                    let bw = comp.width.unwrap_or(360.0) * sx.abs();
                    let bh = comp.height.unwrap_or(72.0) * sy.abs();
                    normal.push(SpriteInstance {
                        pos: anchor_pos.to_array(),
                        size: [bw, bh],
                        origin: [ox, oy],
                        rotation: rot,
                        uv_rect: [0.0; 4],
                        color: [0.06, 0.07, 0.10, 0.70 * alpha],
                        atlas_layer: 0,
                        flags: 1,
                        extra: [0.0; 4],
                    });
                }
                "BoxElement" => {
                    let bw = comp.width.unwrap_or(45.0) * sx.abs();
                    let bh = comp.height.unwrap_or(3.0) * sy.abs();
                    let col = comp
                        .settings
                        .get("accent_colour")
                        .and_then(|v| v.as_str())
                        .map(|s| parse_hex_rgba(s, alpha))
                        .unwrap_or([1.0, 1.0, 1.0, 0.85 * alpha]);
                    normal.push(SpriteInstance {
                        pos: anchor_pos.to_array(),
                        size: [bw, bh],
                        origin: [ox, oy],
                        rotation: rot,
                        uv_rect: [0.0; 4],
                        color: col,
                        atlas_layer: 0,
                        flags: 1,
                        extra: [0.0; 4],
                    });
                }
                "ArgonSongProgress" | "TrianglesSongProgress" => {
                    let first_t = beatmap.first_object_time;
                    let last_t = beatmap.last_object_end_time.max(first_t + 1.0);
                    let prog = ((time_ms - first_t) / (last_t - first_t)).clamp(0.0, 1.0) as f32;
                    let use_rel = comp.settings.get("use_relative_size").and_then(|v| v.as_bool()).unwrap_or(true);
                    let raw_w = comp.width.unwrap_or(if use_rel { 0.9 } else { 600.0 });
                    let bar_w = if use_rel { raw_w * v_w * sx.abs() } else { raw_w * sx.abs() };
                    let bar_h = 8.0 * sy.abs();
                    let col = comp
                        .settings
                        .get("accent_colour")
                        .and_then(|v| v.as_str())
                        .map(|s| parse_hex_rgba(s, alpha))
                        .unwrap_or([1.0, 1.0, 1.0, alpha]);
                    let cx = anchor_pos.x + (0.5 - ox) * bar_w;
                    let cy = anchor_pos.y + (0.5 - oy) * bar_h;
                    normal.push(SpriteInstance {
                        pos: [cx, cy],
                        size: [bar_w, bar_h],
                        origin: [0.5, 0.5],
                        rotation: rot,
                        uv_rect: [0.0; 4],
                        color: [col[0], col[1], col[2], 0.22 * alpha],
                        atlas_layer: 0,
                        flags: 1,
                        extra: [0.0; 4],
                    });
                    let fw = bar_w * prog;
                    if fw > 0.5 {
                        normal.push(SpriteInstance {
                            pos: [cx - bar_w * 0.5 + fw * 0.5, cy],
                            size: [fw, bar_h],
                            origin: [0.5, 0.5],
                            rotation: rot,
                            uv_rect: [0.0; 4],
                            color: [col[0], col[1], col[2], 0.92 * alpha],
                            atlas_layer: 0,
                            flags: 1,
                            extra: [0.0; 4],
                        });
                    }
                    let show_time = comp.settings.get("show_time").and_then(|v| v.as_bool()).unwrap_or(true);
                    if show_time {
                        let cur_s = ((time_ms - first_t).max(0.0) / 1000.0).floor() as i64;
                        let tot_s = ((last_t - first_t).max(0.0) / 1000.0).ceil() as i64;
                        let left_txt = format!("{}:{:02}", cur_s / 60, cur_s % 60);
                        let right_txt = format!("{}:{:02}", tot_s / 60, tot_s % 60);
                        let text_y = cy - bar_h * 0.5 - 6.0 * v_scale;
                        self.gpu.atlas.push_text_instances(
                            &self.gpu.queue,
                            normal,
                            &left_txt,
                            [cx - bar_w * 0.5, text_y],
                            14.0 * sy.abs(),
                            0.0,
                            1.0,
                            [1.0, 1.0, 1.0, 0.85 * alpha],
                        );
                        self.gpu.atlas.push_text_instances(
                            &self.gpu.queue,
                            normal,
                            &right_txt,
                            [cx + bar_w * 0.5, text_y],
                            14.0 * sy.abs(),
                            1.0,
                            1.0,
                            [1.0, 1.0, 1.0, 0.85 * alpha],
                        );
                    }
                }
                "ArgonKeyCounterDisplay" | "DefaultKeyCounterDisplay" => {
                    self.push_argon_key_counter(
                        normal,
                        anchor_pos,
                        [ox, oy],
                        sx.abs(),
                        sy.abs(),
                        time_ms,
                        beatmap,
                        sim,
                        hud,
                        alpha,
                    );
                }
                "LegacyManiaComboCounter" => {
                    let c = hud.combo;
                    let pop_dt = real_time_ms - tracker.combo_pop_start_ms;
                    let break_dt = real_time_ms - tracker.combo_break_start_ms;
                    if c > 0 {
                        let text = c.to_string();
                        let vert_bounce = if pop_dt >= 0.0 && pop_dt <= 300.0 {
                            let p = ease_out_quad((pop_dt / 300.0) as f32);
                            1.4 - 0.4 * p
                        } else {
                            1.0
                        };
                        if self.assets.font_combo.has_digits() {
                            push_font_string_xy(
                                normal,
                                &self.assets.font_combo,
                                &text,
                                anchor_pos,
                                [sx * 0.96, sy * 0.96 * vert_bounce],
                                [ox, oy],
                                rot,
                                [1.0, 1.0, 1.0, alpha],
                                None,
                            );
                            if pop_dt >= 0.0 && pop_dt <= 100.0 {
                                let p = (pop_dt / 100.0) as f32;
                                let pop_sc = 1.4 - 0.4 * p;
                                push_font_string_xy(
                                    add,
                                    &self.assets.font_combo,
                                    &text,
                                    anchor_pos,
                                    [sx * 0.96 * pop_sc, sy * 0.96 * pop_sc],
                                    [ox, oy],
                                    rot,
                                    [1.0, 1.0, 1.0, 0.5 * (1.0 - p) * alpha],
                                    None,
                                );
                            }
                        } else {
                            self.gpu.atlas.push_text_instances(
                                &self.gpu.queue,
                                normal,
                                &text,
                                anchor_pos.to_array(),
                                44.0 * sy.abs() * vert_bounce,
                                ox,
                                oy,
                                [1.0, 1.0, 1.0, alpha],
                            );
                        }
                    } else if break_dt >= 0.0 && break_dt <= 200.0 && tracker.combo_break_val >= 5 {
                        let p = (break_dt / 200.0) as f32;
                        let sc = 1.0 + 3.0 * p;
                        let brk_col = skin
                            .mania_config(beatmap.mania.as_ref().map(|m| m.total_columns).unwrap_or(4))
                            .colour_break();
                        let col = rgba_to_f32(brk_col, (1.0 - p) * alpha);
                        let text = tracker.combo_break_val.to_string();
                        if self.assets.font_combo.has_digits() {
                            push_font_string_xy(
                                normal,
                                &self.assets.font_combo,
                                &text,
                                anchor_pos,
                                [sx * 0.96 * sc, sy * 0.96 * sc],
                                [ox, oy],
                                rot,
                                col,
                                None,
                            );
                        }
                    }
                }
                "ArgonManiaComboCounter" => {
                    let c = hud.combo;
                    if c > 0 {
                        let pop_dt = real_time_ms - tracker.combo_pop_start_ms;
                        let pop_sc = if pop_dt >= 0.0 && pop_dt <= 220.0 {
                            1.0 + 0.18 * (1.0 - ease_out_quad((pop_dt / 220.0) as f32))
                        } else {
                            1.0
                        };
                        let text = c.to_string();
                        let font_px = 46.0 * sy.abs() * pop_sc;
                        self.gpu.atlas.push_text_instances(
                            &self.gpu.queue,
                            normal,
                            &text,
                            anchor_pos.to_array(),
                            font_px,
                            ox,
                            oy,
                            [1.0, 1.0, 1.0, 0.92 * alpha],
                        );
                        if comp.settings.get("show_label").and_then(|v| v.as_bool()).unwrap_or(false) {
                            self.gpu.atlas.push_text_instances(
                                &self.gpu.queue,
                                normal,
                                "COMBO",
                                [anchor_pos.x, anchor_pos.y - font_px * 0.65],
                                12.0 * sy.abs(),
                                ox,
                                oy,
                                [0.75, 0.85, 1.0, 0.75 * alpha],
                            );
                        }
                    }
                }
                "ColourHitErrorMeter" => {
                    let max_cnt = comp
                        .settings
                        .get("judgement_count")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(20)
                        .clamp(1, 50) as usize;
                    let spacing = comp
                        .settings
                        .get("judgement_spacing")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(2.0) as f32;
                    let shape = comp
                        .settings
                        .get("judgement_shape")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    let dot_sz = 8.0 * sy.abs();
                    let gap_px = spacing * sy.abs();
                    let container_h = max_cnt as f32 * dot_sz + (max_cnt.saturating_sub(1) as f32) * gap_px;
                    let container_w = 16.0 * sx.abs();
                    let top_y = anchor_pos.y - oy * container_h;
                    let cx = anchor_pos.x + (0.5 - ox) * container_w;

                    let end_idx = sim.judgement_events.partition_point(|e| e.time <= time_ms);
                    let mut shown = 0usize;
                    for jev in sim.judgement_events[..end_idx].iter().rev() {
                        if !jev.kind.is_scorable_basic() {
                            continue;
                        }
                        let age = time_ms - jev.time;
                        if age > 8000.0 {
                            break;
                        }
                        let fade = if age > 6000.0 {
                            (1.0 - ((age - 6000.0) / 2000.0) as f32).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        let col = judgement_result_colour(jev.kind, fade * alpha);
                        let y = top_y + shown as f32 * (dot_sz + gap_px) + dot_sz * 0.5;
                        normal.push(SpriteInstance {
                            pos: [cx, y],
                            size: [dot_sz, dot_sz],
                            origin: [0.5, 0.5],
                            rotation: rot,
                            uv_rect: [2.0 * sy.abs(), 0.0, 2.0 * sy.abs(), 0.0],
                            color: col,
                            atlas_layer: 0,
                            flags: if shape == 0 { 3 } else { 5 },
                            extra: [0.0; 4],
                        });
                        shown += 1;
                        if shown >= max_cnt {
                            break;
                        }
                    }
                }
                "DefaultRankDisplay" | "ArgonScoreRankDisplay" => {
                    let bw = comp.width.unwrap_or(70.0) * sx.abs();
                    let bh = comp.height.unwrap_or(40.0) * sy.abs();
                    let cx = anchor_pos.x + (0.5 - ox) * bw;
                    let cy = anchor_pos.y + (0.5 - oy) * bh;
                    let badge_col = match hud.rank.as_str() {
                        "X" | "XH" | "S" | "SH" => [0.22, 0.72, 0.98, 0.90 * alpha],
                        "A" => [0.35, 0.86, 0.42, 0.90 * alpha],
                        "B" => [0.95, 0.72, 0.20, 0.90 * alpha],
                        "C" => [0.78, 0.42, 0.95, 0.90 * alpha],
                        _ => [0.92, 0.30, 0.30, 0.90 * alpha],
                    };
                    normal.push(SpriteInstance {
                        pos: [cx, cy],
                        size: [bw, bh],
                        origin: [0.5, 0.5],
                        rotation: rot,
                        uv_rect: [0.0; 4],
                        color: badge_col,
                        atlas_layer: 0,
                        flags: 1,
                        extra: [0.0; 4],
                    });
                    self.gpu.atlas.push_text_instances(
                        &self.gpu.queue,
                        normal,
                        &hud.rank,
                        [cx, cy],
                        bh * 0.72,
                        0.5,
                        0.5,
                        [0.08, 0.09, 0.12, alpha],
                    );
                }
                "ArgonJudgementCounterDisplay" | "JudgementCounterDisplay" => {
                    let mode_setting = comp.settings.get("mode").and_then(|v| v.as_i64()).unwrap_or(2);
                    let show_names = comp
                        .settings
                        .get("show_judgement_names")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(stype == "JudgementCounterDisplay");
                    let show_max = comp
                        .settings
                        .get("show_max_judgement")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    let flow_dir = comp
                        .settings
                        .get("flow_direction")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    let horizontal = flow_dir == 0;

                    let mut entries: Vec<(&str, u32, [f32; 4])> = Vec::with_capacity(6);
                    if beatmap.mode == 3 {
                        if show_max {
                            entries.push(("PERF", hud.count_geki, judgement_result_colour(JudgementKind::Perfect, alpha)));
                        }
                        entries.push(("GREAT", hud.count_300, judgement_result_colour(JudgementKind::Great, alpha)));
                        if mode_setting >= 1 {
                            entries.push(("GOOD", hud.count_katu, judgement_result_colour(JudgementKind::Good, alpha)));
                            entries.push(("OK", hud.count_100, judgement_result_colour(JudgementKind::Ok, alpha)));
                        }
                        if mode_setting >= 2 {
                            entries.push(("MEH", hud.count_50, judgement_result_colour(JudgementKind::Meh, alpha)));
                        }
                        entries.push(("MISS", hud.count_miss, judgement_result_colour(JudgementKind::Miss, alpha)));
                    } else {
                        if show_max {
                            entries.push(("300", hud.count_300, judgement_result_colour(JudgementKind::Great, alpha)));
                        }
                        entries.push(("100", hud.count_100, judgement_result_colour(JudgementKind::Ok, alpha)));
                        if mode_setting >= 1 {
                            entries.push(("50", hud.count_50, judgement_result_colour(JudgementKind::Meh, alpha)));
                        }
                        entries.push(("MISS", hud.count_miss, judgement_result_colour(JudgementKind::Miss, alpha)));
                    }

                    let n = entries.len().max(1);
                    if horizontal {
                        let cell_w = if show_names { 68.0 } else { 44.0 } * sx.abs();
                        let cell_h = if show_names { 34.0 } else { 22.0 } * sy.abs();
                        let total_w = n as f32 * cell_w;
                        let start_x = anchor_pos.x - ox * total_w;
                        let top_y = anchor_pos.y - oy * cell_h;
                        for (idx, (lbl, val, col)) in entries.iter().enumerate() {
                            let cx = start_x + idx as f32 * cell_w + cell_w * 0.5;
                            if show_names {
                                self.gpu.atlas.push_text_instances(
                                    &self.gpu.queue,
                                    normal,
                                    lbl,
                                    [cx, top_y + cell_h * 0.24],
                                    10.5 * sy.abs(),
                                    0.5,
                                    0.5,
                                    [col[0], col[1], col[2], 0.80 * alpha],
                                );
                                self.gpu.atlas.push_text_instances(
                                    &self.gpu.queue,
                                    normal,
                                    &val.to_string(),
                                    [cx, top_y + cell_h * 0.72],
                                    16.5 * sy.abs(),
                                    0.5,
                                    0.5,
                                    *col,
                                );
                            } else {
                                self.gpu.atlas.push_text_instances(
                                    &self.gpu.queue,
                                    normal,
                                    &val.to_string(),
                                    [cx, top_y + cell_h * 0.5],
                                    17.5 * sy.abs(),
                                    0.5,
                                    0.5,
                                    *col,
                                );
                            }
                        }
                    } else {
                        let row_h = 24.0 * sy.abs();
                        let row_w = if show_names { 104.0 } else { 48.0 } * sx.abs();
                        let total_h = n as f32 * row_h;
                        let left_x = anchor_pos.x - ox * row_w;
                        let top_y = anchor_pos.y - oy * total_h;
                        for (idx, (lbl, val, col)) in entries.iter().enumerate() {
                            let cy = top_y + idx as f32 * row_h + row_h * 0.5;
                            if show_names {
                                self.gpu.atlas.push_text_instances(
                                    &self.gpu.queue,
                                    normal,
                                    lbl,
                                    [left_x + 4.0 * sx.abs(), cy],
                                    11.5 * sy.abs(),
                                    0.0,
                                    0.5,
                                    [col[0], col[1], col[2], 0.85 * alpha],
                                );
                                self.gpu.atlas.push_text_instances(
                                    &self.gpu.queue,
                                    normal,
                                    &val.to_string(),
                                    [left_x + row_w - 4.0 * sx.abs(), cy],
                                    16.0 * sy.abs(),
                                    1.0,
                                    0.5,
                                    [1.0, 1.0, 1.0, 0.95 * alpha],
                                );
                            } else {
                                self.gpu.atlas.push_text_instances(
                                    &self.gpu.queue,
                                    normal,
                                    &val.to_string(),
                                    [left_x + row_w * 0.5, cy],
                                    17.0 * sy.abs(),
                                    0.5,
                                    0.5,
                                    *col,
                                );
                            }
                        }
                    }
                }
                "LegacyRankDisplay" => {
                    if let Some(&reg) = self.assets.grades_small.get(&hud.rank).or_else(|| self.assets.grades.get(&hud.rank)) {
                        normal.push(SpriteInstance {
                            pos: anchor_pos.to_array(),
                            size: [reg.display_width() * sx, reg.display_height() * sy],
                            origin: [ox, oy],
                            rotation: rot,
                            uv_rect: reg.uv_rect,
                            color: [1.0, 1.0, 1.0, alpha],
                            atlas_layer: reg.layer,
                            flags: 0,
                            extra: [0.0; 4],
                        });
                    }
                }
                "SkinnableSprite" => {
                    if let Some(sname) = comp.settings.get("sprite_name").and_then(|v| v.as_str()) {
                        if let Some(&reg) = self.assets.custom_sprites.get(sname) {
                            normal.push(SpriteInstance {
                                pos: anchor_pos.to_array(),
                                size: [reg.display_width() * sx, reg.display_height() * sy],
                                origin: [ox, oy],
                                rotation: rot,
                                uv_rect: reg.uv_rect,
                                color: [1.0, 1.0, 1.0, alpha],
                                atlas_layer: reg.layer,
                                flags: 0,
                                extra: [0.0; 4],
                            });
                        }
                    }
                }
                "BeatmapAttributeText" => {
                    let attr_id = comp
                        .settings
                        .get("attribute")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(4);
                    let tmpl = comp
                        .settings
                        .get("template")
                        .and_then(|v| v.as_str())
                        .unwrap_or("{Label}: {Value}");
                    let txt = format_beatmap_attribute(attr_id, tmpl, beatmap, sim, clock_rate);
                    let col = comp
                        .settings
                        .get("text_colour")
                        .and_then(|v| v.as_str())
                        .map(|s| parse_hex_rgba(s, alpha))
                        .unwrap_or([1.0, 1.0, 1.0, alpha]);
                    self.gpu.atlas.push_text_instances(
                        &self.gpu.queue,
                        normal,
                        &txt,
                        anchor_pos.to_array(),
                        34.0 * sy.abs(),
                        ox,
                        oy,
                        col,
                    );
                }
                "TrianglesUnstableRateCounter" => {
                    let txt = format!("{:.0} UR", hud.unstable_rate);
                    self.gpu.atlas.push_text_instances(
                        &self.gpu.queue,
                        normal,
                        &txt,
                        anchor_pos.to_array(),
                        18.0 * sy.abs(),
                        ox,
                        oy,
                        [1.0, 1.0, 1.0, alpha],
                    );
                }
                _ => {}
            }
        }

        // Default PP counter placement if enabled by user and skin doesn't explicitly place one
        if cfg.show_pp_counter && !has_skin_pp {
            let pp_pos = Vec2::new((v_w - 14.0) * v_scale, 82.0 * v_scale);
            self.push_pp_value(
                normal,
                tracker.displayed_pp.round() as i64,
                pp_pos,
                [1.0, 0.0],
                0.0,
                0.68 * v_scale,
                alpha,
            );
        }
    }

    fn push_pp_value(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        pp_int: i64,
        pos: Vec2,
        origin: [f32; 2],
        rot: f32,
        scale: f32,
        alpha: f32,
    ) {
        if self.assets.font_score.pp_suffix.is_some() {
            let txt = format!("{pp_int}p");
            push_font_string(
                normal,
                &self.assets.font_score,
                &txt,
                pos,
                scale,
                origin,
                rot,
                [1.0, 1.0, 1.0, alpha],
                None,
            );
        } else if self.assets.font_score.digits[0].is_some() {
            let num_str = format!("{pp_int}");
            let (nw, nh) = self.assets.font_score.measure(&num_str, None);
            let gap = (4.0 * scale).max(3.0);
            let pp_font_px = (nh * scale).max(16.0) * 0.72;
            let (pp_w, _) = self.gpu.atlas.measure_text(&self.gpu.queue, "pp", pp_font_px);
            let total_w = nw * scale + gap + pp_w;
            let start_x = pos.x - origin[0] * total_w;
            let num_pos = Vec2::new(start_x, pos.y);
            push_font_string(
                normal,
                &self.assets.font_score,
                &num_str,
                num_pos,
                scale,
                [0.0, origin[1]],
                rot,
                [1.0, 1.0, 1.0, alpha],
                None,
            );
            let num_top_y = pos.y - origin[1] * (nh * scale);
            self.gpu.atlas.push_text_instances(
                &self.gpu.queue,
                normal,
                "pp",
                [start_x + nw * scale + gap, num_top_y + (nh * scale - pp_font_px) * 0.62],
                pp_font_px,
                0.0,
                0.0,
                [0.95, 0.72, 0.90, alpha],
            );
        } else {
            let txt = format!("{pp_int} pp");
            self.gpu.atlas.push_text_instances(
                &self.gpu.queue,
                normal,
                &txt,
                pos.to_array(),
                26.0 * scale,
                origin[0],
                origin[1],
                [1.0, 1.0, 1.0, alpha],
            );
        }
    }

    fn push_health_bar(
        &self,
        normal: &mut Vec<SpriteInstance>,
        add: &mut Vec<SpriteInstance>,
        pos: Vec2,
        sx: f32,
        sy: f32,
        hp: f32,
        time_ms: f64,
        alpha: f32,
    ) {
        if let Some(bg) = self.assets.scorebar_bg {
            normal.push(SpriteInstance {
                pos: pos.to_array(),
                size: [bg.display_width() * sx, bg.display_height() * sy],
                origin: [0.0, 0.0],
                rotation: 0.0,
                uv_rect: bg.uv_rect,
                color: [1.0, 1.0, 1.0, alpha],
                atlas_layer: bg.layer,
                flags: 0,
                extra: [0.0; 4],
            });
        }

        let is_new = self.assets.scorebar_marker.is_some();
        let fill_off = if is_new {
            Vec2::new(7.5 * 1.6 * sx, 7.8 * 1.6 * sy)
        } else {
            Vec2::new(3.0 * 1.6 * sx, 10.0 * 1.6 * sy)
        };

        let hp_c = hp.clamp(0.0, 1.0);
        let fill_col = if is_new {
            if hp_c < 0.2 {
                let t = (0.2 - hp_c) / 0.2;
                [t, 0.0, 0.0, alpha]
            } else if hp_c < 0.5 {
                let t = (0.5 - hp_c) / 0.3;
                [1.0 - t, 1.0 - t, 1.0 - t, alpha]
            } else {
                [1.0, 1.0, 1.0, alpha]
            }
        } else {
            [1.0, 1.0, 1.0, alpha]
        };

        let mut fill_end_x = pos.x + fill_off.x;
        let mut fill_mid_y = pos.y + fill_off.y;
        if let Some(ref seq) = self.assets.scorebar_colour {
            let reg = seq.frame_at(time_ms, true);
            let full_w = reg.display_width() * sx;
            let full_h = reg.display_height() * sy;
            let cur_w = full_w * hp_c;
            let fill_pos = pos + fill_off;
            let mut uv = reg.uv_rect;
            uv[2] = uv[0] + (uv[2] - uv[0]) * hp_c;
            normal.push(SpriteInstance {
                pos: fill_pos.to_array(),
                size: [cur_w, full_h],
                origin: [0.0, 0.0],
                rotation: 0.0,
                uv_rect: uv,
                color: fill_col,
                atlas_layer: reg.layer,
                flags: 0,
                extra: [0.0; 4],
            });
            fill_end_x = fill_pos.x + cur_w;
            fill_mid_y = if is_new { fill_pos.y + full_h * 0.5 } else { fill_pos.y };
        }

        if is_new {
            if let Some(mk) = self.assets.scorebar_marker {
                let dst = if hp_c >= 0.5 { add } else { normal };
                dst.push(SpriteInstance {
                    pos: [fill_end_x, fill_mid_y],
                    size: [mk.display_width() * sx, mk.display_height() * sy],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: mk.uv_rect,
                    color: fill_col,
                    atlas_layer: mk.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        } else {
            let ki = if hp_c < 0.2 {
                self.assets.scorebar_kidanger2.or(self.assets.scorebar_ki)
            } else if hp_c < 0.5 {
                self.assets.scorebar_kidanger.or(self.assets.scorebar_ki)
            } else {
                self.assets.scorebar_ki
            };
            if let Some(ki_reg) = ki {
                normal.push(SpriteInstance {
                    pos: [fill_end_x, fill_mid_y],
                    size: [ki_reg.display_width() * sx, ki_reg.display_height() * sy],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: ki_reg.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: ki_reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        }
    }

    fn push_key_counter(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        anchor_pos: Vec2,
        origin: [f32; 2],
        rot: f32,
        sx: f32,
        sy: f32,
        time_ms: f64,
        sim: &SimulationResult,
        hud: &HudSnapshot,
        skin: &SkinPackage,
        alpha: f32,
    ) {
        let (_, btns) = interpolate_cursor_pf(&sim.frames, time_ms);
        let key_sz = 46.0;
        let spacing = 1.2;
        let total_w = key_sz;
        let total_h = key_sz * 4.0 + spacing * 3.0 + 14.0;

        // Compute top-left of key counter in rotated local frame
        let cos_r = rot.cos();
        let sin_r = rot.sin();
        let to_world = |lx: f32, ly: f32| -> Vec2 {
            let dx = (lx - origin[0] * total_w) * sx;
            let dy = (ly - origin[1] * total_h) * sy;
            Vec2::new(
                anchor_pos.x + dx * cos_r - dy * sin_r,
                anchor_pos.y + dx * sin_r + dy * cos_r,
            )
        };

        if let Some(bg) = self.assets.inputoverlay_bg {
            let bg_pos = to_world(total_w, 0.0);
            normal.push(SpriteInstance {
                pos: bg_pos.to_array(),
                size: [bg.display_width() * 1.05 * sx, bg.display_height() * sy],
                origin: [0.0, 0.0],
                rotation: rot + std::f32::consts::FRAC_PI_2,
                uv_rect: bg.uv_rect,
                color: [1.0, 1.0, 1.0, alpha],
                atlas_layer: bg.layer,
                flags: 0,
                extra: [0.0; 4],
            });
        }

        let keys = [
            ("K1", hud.k1_count, btns.k1_pressed(), [1.0, 0.87, 0.0, alpha]),
            ("K2", hud.k2_count, btns.k2_pressed(), [1.0, 0.87, 0.0, alpha]),
            ("M1", hud.m1_count, btns.m1_pressed(), [0.97, 0.0, 0.62, alpha]),
            ("M2", hud.m2_count, btns.m2_pressed(), [0.97, 0.0, 0.62, alpha]),
        ];
        let txt_col = rgba_to_f32(skin.ini.input_overlay_text, alpha);

        for (i, (label, count, active, act_col)) in keys.iter().enumerate() {
            let cy = 7.35 + (i as f32) * (key_sz + spacing) + key_sz * 0.5;
            let cx = total_w * 0.5;
            let k_pos = to_world(cx, cy);
            let press_sc = if *active { 0.8 } else { 1.0 };

            if let Some(kreg) = self.assets.inputoverlay_key {
                normal.push(SpriteInstance {
                    pos: k_pos.to_array(),
                    size: [
                        kreg.display_width() * sx * press_sc,
                        kreg.display_height() * sy * press_sc,
                    ],
                    origin: [0.5, 0.5],
                    rotation: rot,
                    uv_rect: kreg.uv_rect,
                    color: if *active { *act_col } else { [1.0, 1.0, 1.0, alpha] },
                    atlas_layer: kreg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }

            let disp = if *count > 0 {
                count.to_string()
            } else {
                (*label).to_string()
            };
            if *count > 0 && self.assets.font_scoreentry.digits[0].is_some() {
                push_font_string(
                    normal,
                    &self.assets.font_scoreentry,
                    &disp,
                    k_pos,
                    sx.abs().min(sy.abs()) * press_sc,
                    [0.5, 0.5],
                    0.0,
                    txt_col,
                    None,
                );
            } else {
                self.gpu.atlas.push_text_instances(
                    &self.gpu.queue,
                    normal,
                    &disp,
                    k_pos.to_array(),
                    13.0 * sx.abs().min(sy.abs()) * press_sc,
                    0.5,
                    0.5,
                    txt_col,
                );
            }
        }
    }

    fn push_argon_key_counter(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        anchor_pos: Vec2,
        origin: [f32; 2],
        sx: f32,
        sy: f32,
        time_ms: f64,
        beatmap: &ProcessedBeatmap,
        sim: &SimulationResult,
        hud: &HudSnapshot,
        alpha: f32,
    ) {
        let mut keys_vec: Vec<(String, u32, bool, [f32; 4])> = Vec::new();
        if beatmap.mode == 3 {
            let n_cols = beatmap.mania.as_ref().map(|m| m.total_columns).unwrap_or(4).max(1);
            for col in 0..n_cols {
                let cnt = hud.mania_key_counts.get(col).copied().unwrap_or(0);
                let pressed = sim
                    .mania_column_presses
                    .get(col)
                    .is_some_and(|ivs| mania_col_held_at(ivs, time_ms));
                let ac = argon_mania_column_colour(col, n_cols);
                keys_vec.push((
                    format!("K{}", col + 1),
                    cnt,
                    pressed,
                    rgba_to_f32(ac, alpha),
                ));
            }
        } else {
            let (_, btns) = interpolate_cursor_pf(&sim.frames, time_ms);
            keys_vec.extend([
                ("K1".to_string(), hud.k1_count, btns.k1_pressed(), [0.35, 0.78, 1.0, alpha]),
                ("K2".to_string(), hud.k2_count, btns.k2_pressed(), [0.35, 0.78, 1.0, alpha]),
                ("M1".to_string(), hud.m1_count, btns.m1_pressed(), [0.95, 0.45, 0.78, alpha]),
                ("M2".to_string(), hud.m2_count, btns.m2_pressed(), [0.95, 0.45, 0.78, alpha]),
            ]);
        }

        let n = keys_vec.len().max(1);
        let bw = 38.0 * sx;
        let bh = 42.0 * sy;
        let gap = 4.0 * sx;
        let total_w = bw * n as f32 + gap * (n.saturating_sub(1)) as f32;
        let start_x = anchor_pos.x - origin[0] * total_w;
        let top_y = anchor_pos.y - origin[1] * bh;

        for (i, (label, cnt, pressed, col)) in keys_vec.iter().enumerate() {
            let cx = start_x + i as f32 * (bw + gap) + bw * 0.5;
            let cy = top_y + bh * 0.5;
            let bg = if *pressed {
                [col[0], col[1], col[2], 0.85 * alpha]
            } else {
                [0.08, 0.09, 0.13, 0.72 * alpha]
            };
            let fg = if *pressed {
                [0.06, 0.07, 0.10, alpha]
            } else {
                [1.0, 1.0, 1.0, 0.90 * alpha]
            };
            normal.push(SpriteInstance {
                pos: [cx, cy],
                size: [bw, bh],
                origin: [0.5, 0.5],
                rotation: 0.0,
                uv_rect: [6.0 * sy, 0.0, 6.0 * sy, 0.0],
                color: bg,
                atlas_layer: 0,
                flags: 5,
                extra: [0.0; 4],
            });
            self.gpu.atlas.push_text_instances(
                &self.gpu.queue,
                normal,
                label,
                [cx, cy - bh * 0.18],
                12.0 * sy,
                0.5,
                0.5,
                fg,
            );
            self.gpu.atlas.push_text_instances(
                &self.gpu.queue,
                normal,
                &cnt.to_string(),
                [cx, cy + bh * 0.22],
                12.0 * sy,
                0.5,
                0.5,
                fg,
            );
        }
    }

    fn push_hit_error_meter(
        &self,
        normal: &mut Vec<SpriteInstance>,
        add: &mut Vec<SpriteInstance>,
        anchor_pos: Vec2,
        origin: [f32; 2],
        rot: f32,
        sx: f32,
        sy: f32,
        vertical_native: bool,
        beatmap: &ProcessedBeatmap,
        sim: &SimulationResult,
        _tracker: &FrameStateTracker,
        time_ms: f64,
        alpha: f32,
    ) {
        let max_w = if let Some(ref mania) = beatmap.mania {
            mania.hit_windows.meh.max(1.0) as f32
        } else {
            beatmap.difficulty.hit_windows.meh.max(1.0) as f32
        };
        let bar_len = max_w * 1.6;
        let bar_thick = 3.0 * 4.0 * 1.6;

        // Native component size before Rotation is vertical [bar_thick, bar_len] for BarHitErrorMeter,
        // and horizontal [bar_len, bar_thick] for LegacyBarHitErrorMeter.
        let (native_w, native_h) = if vertical_native {
            (bar_thick, bar_len)
        } else {
            (bar_len, bar_thick)
        };
        let cos_r = rot.cos();
        let sin_r = rot.sin();
        let center_local_x = (0.5 - origin[0]) * native_w * sx;
        let center_local_y = (0.5 - origin[1]) * native_h * sy;
        let center = Vec2::new(
            anchor_pos.x + center_local_x * cos_r - center_local_y * sin_r,
            anchor_pos.y + center_local_x * sin_r + center_local_y * cos_r,
        );

        // Rotate internal horizontal axis onto vertical local axis (+90 deg) for BarHitErrorMeter
        let axis_rot = if vertical_native {
            rot + std::f32::consts::FRAC_PI_2
        } else {
            rot
        };
        let a_cos = axis_rot.cos();
        let a_sin = axis_rot.sin();
        let len_sc = if vertical_native { sy.abs() } else { sx.abs() };
        let thick_sc = if vertical_native { sx.abs() } else { sy.abs() };

        // Background box
        normal.push(SpriteInstance {
            pos: center.to_array(),
            size: [bar_len * len_sc, bar_thick * thick_sc],
            origin: [0.5, 0.5],
            rotation: axis_rot,
            uv_rect: [0.0; 4],
            color: [0.0, 0.0, 0.0, 0.6 * alpha],
            atlas_layer: 0,
            flags: 1,
            extra: [0.0; 4],
        });

        let mut windows: Vec<(f32, [f32; 4])> = Vec::with_capacity(5);
        if let Some(ref mania) = beatmap.mania {
            let mhw = mania.hit_windows;
            windows.push((mhw.meh as f32, judgement_result_colour(JudgementKind::Meh, alpha)));
            windows.push((mhw.ok as f32, judgement_result_colour(JudgementKind::Ok, alpha)));
            windows.push((mhw.good as f32, judgement_result_colour(JudgementKind::Good, alpha)));
            windows.push((mhw.great as f32, judgement_result_colour(JudgementKind::Great, alpha)));
            windows.push((mhw.perfect as f32, judgement_result_colour(JudgementKind::Perfect, alpha)));
        } else {
            let hw = beatmap.difficulty.hit_windows;
            windows.push((hw.meh as f32, [0.85, 0.68, 0.25, alpha]));
            windows.push((hw.ok as f32, [0.35, 0.89, 0.45, alpha]));
            windows.push((hw.great as f32, [0.20, 0.74, 1.0, alpha]));
        }
        for (win, col) in windows {
            normal.push(SpriteInstance {
                pos: center.to_array(),
                size: [win * 1.6 * len_sc, 3.0 * 1.6 * thick_sc],
                origin: [0.5, 0.5],
                rotation: axis_rot,
                uv_rect: [0.0; 4],
                color: col,
                atlas_layer: 0,
                flags: 1,
                extra: [0.0; 4],
            });
        }

        // Centre line
        normal.push(SpriteInstance {
            pos: center.to_array(),
            size: [1.5 * 1.6 * len_sc, bar_thick * thick_sc],
            origin: [0.5, 0.5],
            rotation: axis_rot,
            uv_rect: [0.0; 4],
            color: [1.0, 1.0, 1.0, alpha],
            atlas_layer: 0,
            flags: 1,
            extra: [0.0; 4],
        });

        // Recent judgement lines
        let mut avg = 0.0_f32;
        for jev in sim.judgement_events.iter() {
            if jev.time > time_ms {
                break;
            }
            if !jev.show_hit_error || !jev.kind.is_hit() {
                continue;
            }
            let rel = ((jev.time_offset as f32 / max_w) * 0.5).clamp(-0.5, 0.5);
            avg = avg * 0.8 + rel * 0.2;
            let age = time_ms - jev.time;
            if age <= 10000.0 {
                let la = 0.45 * (1.0 - (age / 10000.0) as f32) * alpha;
                let off = rel * bar_len * len_sc;
                let p = Vec2::new(center.x + off * a_cos, center.y + off * a_sin);
                let col = judgement_result_colour(jev.kind, la);
                add.push(SpriteInstance {
                    pos: p.to_array(),
                    size: [3.0 * len_sc, bar_thick * thick_sc],
                    origin: [0.5, 0.5],
                    rotation: axis_rot,
                    uv_rect: [0.0; 4],
                    color: col,
                    atlas_layer: 0,
                    flags: 1,
                    extra: [0.0; 4],
                });
            }
        }

        // Moving average dot
        let avg_off = avg * bar_len * len_sc;
        let perp_sign = if vertical_native { sx.signum() } else { sy.signum() };
        let perp_dist = bar_thick * 0.45 * thick_sc * perp_sign;
        let avg_p = Vec2::new(
            center.x + avg_off * a_cos + perp_dist * a_sin,
            center.y + avg_off * a_sin - perp_dist * a_cos,
        );
        normal.push(SpriteInstance {
            pos: avg_p.to_array(),
            size: [6.0 * sx.abs(), 6.0 * sy.abs()],
            origin: [0.5, 0.5],
            rotation: 0.0,
            uv_rect: [0.0; 4],
            color: [1.0, 1.0, 1.0, alpha],
            atlas_layer: 0,
            flags: 3,
            extra: [0.0; 4],
        });
    }

    fn push_end_screen(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        add: &mut Vec<SpriteInstance>,
        beatmap: &ProcessedBeatmap,
        replay: &ParsedReplay,
        sim: &SimulationResult,
        skin: &SkinPackage,
        cfg: &RenderConfig,
        elapsed_ms: f64,
        v_w: f32,
        v_scale: f32,
        alpha: f32,
    ) {
        let w = self.gpu.render_width as f32;
        let magic = 1.6 * v_scale;
        let new_layout = skin.ini.version > 1.0;

        // Top black header bar
        normal.push(SpriteInstance {
            pos: [0.0, 0.0],
            size: [w, 60.0 * magic],
            origin: [0.0, 0.0],
            rotation: 0.0,
            uv_rect: [0.0; 4],
            color: [0.0, 0.0, 0.0, 0.88 * alpha],
            atlas_layer: 0,
            flags: 1,
            extra: [0.0; 4],
        });

        let title_line = format!("{} - {} [{}]", beatmap.artist, beatmap.title, beatmap.version);
        let creator_line = format!("Beatmap by {}", beatmap.creator);
        let played_line = format!("Played by {} on {}", replay.player_name, replay.played_at_iso);

        self.gpu.atlas.push_text_instances(
            &self.gpu.queue,
            normal,
            &title_line,
            [12.0 * v_scale, 8.0 * v_scale],
            22.0 * magic,
            0.0,
            0.0,
            [1.0, 1.0, 1.0, alpha],
        );
        self.gpu.atlas.push_text_instances(
            &self.gpu.queue,
            normal,
            &creator_line,
            [12.0 * v_scale, 22.0 * magic],
            15.5 * magic,
            0.0,
            0.0,
            [0.85, 0.85, 0.85, alpha],
        );
        self.gpu.atlas.push_text_instances(
            &self.gpu.queue,
            normal,
            &played_line,
            [12.0 * v_scale, 38.0 * magic],
            15.5 * magic,
            0.0,
            0.0,
            [0.85, 0.85, 0.85, alpha],
        );

        // Ranking Title (TopRight)
        if let Some(rt) = self.assets.ranking_title {
            normal.push(SpriteInstance {
                pos: [(v_w - 20.0 * 1.6) * v_scale, 0.0],
                size: [rt.display_width() * v_scale, rt.display_height() * v_scale],
                origin: [1.0, 0.0],
                rotation: 0.0,
                uv_rect: rt.uv_rect,
                color: [1.0, 1.0, 1.0, alpha],
                atlas_layer: rt.layer,
                flags: 0,
                extra: [0.0; 4],
            });
        }

        // Ranking Panel
        let panel_y = (if new_layout { 64.0 } else { 46.0 }) * magic;
        if let Some(rp) = self.assets.ranking_panel {
            normal.push(SpriteInstance {
                pos: [0.0, panel_y],
                size: [rp.display_width() * v_scale, rp.display_height() * v_scale],
                origin: [0.0, 0.0],
                rotation: 0.0,
                uv_rect: rp.uv_rect,
                color: [1.0, 1.0, 1.0, alpha],
                atlas_layer: rp.layer,
                flags: 0,
                extra: [0.0; 4],
            });
        }

        // Score text inside ranking-panel
        let st = &sim.final_stats;
        let digits = if replay.is_legacy_score { 8 } else { 7 };
        let score_str = format!("{:0width$}", st.total_score.max(0), width = digits);
        let score_sc = (if new_layout { 1.3 } else { 1.05 }) * v_scale;
        self.push_result_number(
            normal,
            &score_str,
            [220.0 * magic, 94.0 * magic],
            score_sc,
            [0.5, 0.5],
            alpha,
        );

        // Hit counts: standard (4 rows) vs mania (6 rows in 2 columns, matching LegacyRankingPanel case 3!)
        let count_rows: Vec<(Option<AtlasRegion>, String, f32, f32, f64, &str, [f32; 4])> =
            if beatmap.mode == 3 {
                let ma = self.assets.mania.as_ref();
                let icon_300 = ma.and_then(|m| {
                    if m.hit300_visually_empty {
                        m.default_hit300.as_ref().or(m.hit300.as_ref())
                    } else {
                        m.hit300.as_ref()
                    }
                }).map(|a| a.frames[0]);
                let icon_300g = ma.and_then(|m| {
                    if m.hit300g_visually_empty {
                        m.default_hit300g.as_ref().or(m.hit300g.as_ref())
                    } else {
                        m.hit300g.as_ref()
                    }
                }).map(|a| a.frames[0]);
                let icon_200 = ma.and_then(|m| m.hit200.as_ref()).map(|a| a.frames[0]);
                let icon_100 = ma.and_then(|m| m.hit100.as_ref()).map(|a| a.frames[0]);
                let icon_50 = ma.and_then(|m| m.hit50.as_ref()).map(|a| a.frames[0]);
                let icon_0 = ma.and_then(|m| m.hit0.as_ref()).map(|a| a.frames[0]);
                vec![
                    (icon_300, format!("{}x", st.count_300), 40.0, 160.0, 0.0, "GREAT", [1.0, 1.0, 1.0, 1.0]),
                    (icon_200, format!("{}x", st.count_katu), 40.0, 220.0, 160.0, "GOOD", [1.0, 1.0, 1.0, 1.0]),
                    (icon_50, format!("{}x", st.count_50), 40.0, 280.0, 320.0, "MEH", [0.68, 0.85, 0.90, 1.0]),
                    (icon_300g, format!("{}x", st.count_geki), 240.0, 160.0, 480.0, "PERFECT", [1.0, 1.0, 1.0, 1.0]),
                    (icon_100, format!("{}x", st.count_100), 240.0, 220.0, 640.0, "OK", [1.0, 1.0, 1.0, 1.0]),
                    (icon_0, format!("{}x", st.count_miss), 240.0, 280.0, 800.0, "MISS", [1.0, 1.0, 1.0, 1.0]),
                ]
            } else {
                vec![
                    (self.assets.hit300.as_ref().map(|a| a.frames[0]), format!("{}x", st.count_300), 40.0, 160.0, 0.0, "300", [1.0, 1.0, 1.0, 1.0]),
                    (self.assets.hit100.as_ref().map(|a| a.frames[0]), format!("{}x", st.count_100), 40.0, 220.0, 220.0, "100", [1.0, 1.0, 1.0, 1.0]),
                    (self.assets.hit50.as_ref().map(|a| a.frames[0]), format!("{}x", st.count_50), 40.0, 280.0, 440.0, "50", [1.0, 1.0, 1.0, 1.0]),
                    (self.assets.hit0.as_ref().map(|a| a.frames[0]), format!("{}x", st.count_miss), 240.0, 280.0, 660.0, "Miss", [1.0, 1.0, 1.0, 1.0]),
                ]
            };
        for (icon_opt, txt, ix, iy, delay, label, tint) in count_rows {
            let elem_t = ((elapsed_ms - delay) / 300.0).clamp(0.0, 1.0) as f32;
            let elem_a = elem_t * alpha;
            if elem_a <= 0.005 {
                continue;
            }
            if let Some(icon) = icon_opt {
                let mut sc = (1.0 - 0.5 * elem_t) * v_scale;
                // Keep wide mania judgement banners fitting neatly in the ranking column
                let max_icon_w = 72.0 * magic;
                if icon.display_width() * sc > max_icon_w && icon.display_width() > 0.0 {
                    sc = max_icon_w / icon.display_width();
                }
                normal.push(SpriteInstance {
                    pos: [ix * magic, iy * magic],
                    size: [icon.display_width() * sc, icon.display_height() * sc],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: icon.uv_rect,
                    color: [tint[0], tint[1], tint[2], elem_a],
                    atlas_layer: icon.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            } else {
                self.gpu.atlas.push_text_instances(
                    &self.gpu.queue, normal, label, [ix * magic, iy * magic],
                    16.0 * magic, 0.5, 0.5, [0.85, 0.85, 0.85, elem_a],
                );
            }
            let txt_t = ((elapsed_ms - delay - 150.0) / 280.0).clamp(0.0, 1.0) as f32;
            if txt_t > 0.005 {
                let y_off = if new_layout { -16.0 } else { -25.0 };
                let x_slide = -40.0 * (1.0 - ease_out_quad(txt_t));
                self.push_result_number(
                    normal,
                    &txt,
                    [(ix + 40.0 + x_slide) * magic, (iy + y_off) * magic],
                    1.12 * v_scale,
                    [0.0, 0.0],
                    txt_t * alpha,
                );
            }
        }

        // Max Combo & Accuracy
        let row4_off = if new_layout { 20.0 } else { 8.0 };
        if let Some(mc_reg) = self.assets.ranking_maxcombo {
            normal.push(SpriteInstance {
                pos: [(40.0 - 35.0) * magic, (320.0 - row4_off) * magic],
                size: [mc_reg.display_width() * v_scale, mc_reg.display_height() * v_scale],
                origin: [0.0, 0.0],
                rotation: 0.0,
                uv_rect: mc_reg.uv_rect,
                color: [1.0, 1.0, 1.0, alpha],
                atlas_layer: mc_reg.layer,
                flags: 0,
                extra: [0.0; 4],
            });
        } else {
            self.gpu.atlas.push_text_instances(
                &self.gpu.queue, normal, "Max combo", [15.0 * magic, (320.0 - row4_off) * magic],
                15.0 * magic, 0.0, 0.0, [0.85, 0.85, 0.85, alpha],
            );
        }
        self.push_result_number(
            normal,
            &format!("{}x", st.max_combo),
            [15.0 * magic, 330.0 * magic],
            1.12 * v_scale,
            [0.0, 0.0],
            alpha,
        );

        if let Some(acc_reg) = self.assets.ranking_accuracy {
            normal.push(SpriteInstance {
                pos: [(240.0 - 58.0) * magic, (320.0 - row4_off) * magic],
                size: [acc_reg.display_width() * v_scale, acc_reg.display_height() * v_scale],
                origin: [0.0, 0.0],
                rotation: 0.0,
                uv_rect: acc_reg.uv_rect,
                color: [1.0, 1.0, 1.0, alpha],
                atlas_layer: acc_reg.layer,
                flags: 0,
                extra: [0.0; 4],
            });
        } else {
            self.gpu.atlas.push_text_instances(
                &self.gpu.queue, normal, "Accuracy", [194.0 * magic, (320.0 - row4_off) * magic],
                15.0 * magic, 0.0, 0.0, [0.85, 0.85, 0.85, alpha],
            );
        }
        self.push_result_number(
            normal,
            &format!("{:.2}%", st.accuracy),
            [194.0 * magic, 330.0 * magic],
            1.12 * v_scale,
            [0.0, 0.0],
            alpha,
        );

        // Health Graph (ranking-graph + real health curve)
        let graph_pos = Vec2::new(160.0 * magic, (if new_layout { 380.0 } else { 360.0 }) * magic);
        if let Some(gr_reg) = self.assets.ranking_graph {
            normal.push(SpriteInstance {
                pos: graph_pos.to_array(),
                size: [gr_reg.display_width() * v_scale, gr_reg.display_height() * v_scale],
                origin: [0.0, 0.0],
                rotation: 0.0,
                uv_rect: gr_reg.uv_rect,
                color: [1.0, 1.0, 1.0, alpha],
                atlas_layer: gr_reg.layer,
                flags: 0,
                extra: [0.0; 4],
            });
        }
        if !replay.life_bar.is_empty() {
            let g_off = Vec2::new(
                (if new_layout { 5.0 } else { 10.0 }) * magic,
                (if new_layout { 5.0 } else { 10.0 }) * magic,
            );
            let gw = 186.0 * magic;
            let gh = 86.0 * magic;
            let reveal_frac = (elapsed_ms / 3200.0).clamp(0.0, 1.0);
            let t0 = replay.life_bar[0].time;
            let t1 = replay.life_bar.last().unwrap().time;
            let tr = (t1 - t0).max(1.0);
            let max_idx = ((replay.life_bar.len() as f64) * reveal_frac) as usize;
            let stride = (replay.life_bar.len() / 90).max(1);
            let mut prev_pt: Option<(Vec2, f32)> = None;
            for i in (0..max_idx.min(replay.life_bar.len())).step_by(stride) {
                let hp_pt = &replay.life_bar[i];
                let x = ((hp_pt.time - t0) / tr) as f32 * gw;
                let y = (1.0 - hp_pt.health.clamp(0.0, 1.0)) * gh;
                let cur = graph_pos + g_off + Vec2::new(x, y);
                if let Some((pp, ph)) = prev_pt {
                    let seg = cur - pp;
                    let len = seg.length();
                    if len > 0.5 {
                        let col = if (ph + hp_pt.health) * 0.5 >= 0.5 {
                            [0.6, 0.85, 0.2, alpha]
                        } else {
                            [0.95, 0.22, 0.22, alpha]
                        };
                        normal.push(SpriteInstance {
                            pos: ((pp + cur) * 0.5).to_array(),
                            size: [len + 1.5 * v_scale, 2.5 * v_scale],
                            origin: [0.5, 0.5],
                            rotation: seg.y.atan2(seg.x),
                            uv_rect: [0.0; 4],
                            color: col,
                            atlas_layer: 0,
                            flags: 1,
                            extra: [0.0; 4],
                        });
                    }
                }
                prev_pt = Some((cur, hp_pt.health));
            }
        }

        // Perfect badge
        if st.is_perfect {
            if let Some(pf) = self.assets.ranking_perfect {
                let p = ((elapsed_ms - 500.0) / 300.0).clamp(0.0, 1.0) as f32;
                if p > 0.0 {
                    let sc = (1.1 - 0.1 * ease_out_quad(p)) * v_scale;
                    normal.push(SpriteInstance {
                        pos: [(if new_layout { 260.0 } else { 200.0 }) * magic, 430.0 * magic],
                        size: [pf.display_width() * sc, pf.display_height() * sc],
                        origin: [0.5, 0.5],
                        rotation: 0.0,
                        uv_rect: pf.uv_rect,
                        color: [1.0, 1.0, 1.0, p * alpha],
                        atlas_layer: pf.layer,
                        flags: 0,
                        extra: [0.0; 4],
                    });
                }
            }
        }

        // Right-side Grade + Background Glow + Mod icons + PP Summary
        let grade_y = (if new_layout { 200.0 } else { 170.0 }) * magic;
        if let Some(rbo) = self.assets.ranking_bg_overlay {
            let rot = ((elapsed_ms / 20000.0) * std::f64::consts::TAU) as f32;
            add.push(SpriteInstance {
                pos: [(v_w - 180.0 * 1.6) * v_scale, grade_y],
                size: [rbo.display_width() * v_scale, rbo.display_height() * v_scale],
                origin: [0.5, 0.5],
                rotation: rot,
                uv_rect: rbo.uv_rect,
                color: [1.0, 1.0, 1.0, 0.8 * alpha],
                atlas_layer: rbo.layer,
                flags: 0,
                extra: [0.0; 4],
            });
        }

        let g_pos = [(v_w - 120.0 * 1.6) * v_scale, grade_y];
        let g_t = (elapsed_ms / 900.0).clamp(0.0, 1.0) as f32;
        if let Some(&g_reg) = self.assets.grades.get(&st.rank) {
            let g_sc = (2.0 - ease_in_quad(g_t)) * v_scale;
            normal.push(SpriteInstance {
                pos: g_pos,
                size: [g_reg.display_width() * g_sc, g_reg.display_height() * g_sc],
                origin: [0.5, 0.5],
                rotation: 0.0,
                uv_rect: g_reg.uv_rect,
                color: [1.0, 1.0, 1.0, ease_in_quad(g_t) * alpha],
                atlas_layer: g_reg.layer,
                flags: 0,
                extra: [0.0; 4],
            });
            if elapsed_ms >= 900.0 && elapsed_ms <= 3300.0 {
                let ft = ((elapsed_ms - 900.0) / 2400.0) as f32;
                let fsc = (1.0 + 0.05 * ease_out_quad(ft)) * v_scale;
                let fa = (1.0 - ease_out_quad(ft)) * alpha;
                add.push(SpriteInstance {
                    pos: g_pos,
                    size: [g_reg.display_width() * fsc, g_reg.display_height() * fsc],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: g_reg.uv_rect,
                    color: [1.0, 1.0, 1.0, fa],
                    atlas_layer: g_reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
            }
        } else {
            self.gpu.atlas.push_text_instances(
                &self.gpu.queue, normal, &st.rank, g_pos,
                64.0 * magic, 0.5, 0.5, [1.0, 1.0, 1.0, ease_in_quad(g_t) * alpha],
            );
        }

        // Mod icons
        let mut mx = (v_w - 20.0 * 1.6) * v_scale;
        let my = 260.0 * magic;
        for acr in replay.mods.acronyms.iter().rev() {
            if let Some(&m_reg) = self.assets.mod_icons.get(acr.as_str()) {
                let sc = 1.15 * v_scale;
                normal.push(SpriteInstance {
                    pos: [mx, my],
                    size: [m_reg.display_width() * sc, m_reg.display_height() * sc],
                    origin: [1.0, 0.5],
                    rotation: 0.0,
                    uv_rect: m_reg.uv_rect,
                    color: [1.0, 1.0, 1.0, alpha],
                    atlas_layer: m_reg.layer,
                    flags: 0,
                    extra: [0.0; 4],
                });
                mx -= m_reg.display_width() * sc * 0.85;
            } else {
                let size = 20.0 * magic;
                let (width, _) = self.gpu.atlas.measure_text(&self.gpu.queue, acr, size);
                self.gpu.atlas.push_text_instances(
                    &self.gpu.queue, normal, acr, [mx, my],
                    size, 1.0, 0.5, [0.85, 0.85, 0.85, alpha],
                );
                mx -= width + 12.0 * v_scale;
            }
        }

        // Performance & Statistics Card (bottom right)
        let card_x = (v_w - 30.0) * v_scale;
        let card_y = 610.0 * v_scale;
        let summary_txt = if cfg.show_pp_counter {
            format!("{:.2} pp  •  {:.2}*  •  {:.1} UR", st.pp, st.star_rating, st.unstable_rate)
        } else {
            format!("{:.2}*  •  {:.1} UR", st.star_rating, st.unstable_rate)
        };
        let (tw, _) = self.gpu.atlas.measure_text(&self.gpu.queue, &summary_txt, 24.0 * v_scale);
        normal.push(SpriteInstance {
            pos: [card_x + 12.0 * v_scale, card_y],
            size: [tw + 32.0 * v_scale, 46.0 * v_scale],
            origin: [1.0, 0.5],
            rotation: 0.0,
            uv_rect: [0.0; 4],
            color: [0.05, 0.07, 0.12, 0.78 * alpha],
            atlas_layer: 0,
            flags: 1,
            extra: [0.0; 4],
        });
        self.gpu.atlas.push_text_instances(
            &self.gpu.queue,
            normal,
            &summary_txt,
            [card_x - 4.0 * v_scale, card_y],
            24.0 * v_scale,
            1.0,
            0.5,
            [0.98, 0.78, 0.94, alpha],
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_mania_gameplay(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        add: &mut Vec<SpriteInstance>,
        beatmap: &ProcessedBeatmap,
        replay: &ParsedReplay,
        sim: &SimulationResult,
        skin: &SkinPackage,
        cfg: &RenderConfig,
        time_ms: f64,
        clock_rate: f64,
        v_w: f32,
        v_scale: f32,
        gameplay_alpha: f32,
    ) {
        let Some(ref mania) = beatmap.mania else {
            return;
        };
        let total_cols = mania.total_columns.max(1);
        let mcfg = skin.mania_config(total_cols);
        let is_argon = skin.is_argon;

        let upscroll = match cfg.mania_scroll_direction {
            ManiaScrollDirection::SkinDefault => mcfg.upside_down,
            ManiaScrollDirection::Down => false,
            ManiaScrollDirection::Up => true,
        };
        let eff_scroll_speed = if cfg.mania_auto_scroll_speed {
            replay
                .mods
                .mania_scroll_speed
                .unwrap_or(cfg.mania_scroll_speed)
        } else {
            cfg.mania_scroll_speed
        }
        .clamp(1.0, 40.0);
        let constant_speed = cfg.mania_constant_speed || replay.mods.constant_speed;

        let stage_top_v = if is_argon { 30.0 } else { 0.0 };
        let stage_bot_v = if is_argon { VIRTUAL_HEIGHT - 30.0 } else { VIRTUAL_HEIGHT };
        let stage_h_v = stage_bot_v - stage_top_v;
        let hit_inset_v = if is_argon { 110.0 } else { mcfg.hit_position };
        let scroll_len_v = (stage_h_v - hit_inset_v).max(60.0);

        let target_time_range = 11485.0 / (eff_scroll_speed as f64);
        let eff_time_range = target_time_range
            * clock_rate
            * ((VIRTUAL_HEIGHT - hit_inset_v) as f64
                / (VIRTUAL_HEIGHT - ManiaSkinConfig::DEFAULT_HIT_POSITION) as f64);

        let hit_y_v = if upscroll {
            stage_top_v + hit_inset_v
        } else {
            stage_bot_v - hit_inset_v
        };
        let scroll_top_v = if upscroll { hit_y_v } else { stage_top_v };
        let scroll_bot_v = if upscroll { stage_bot_v } else { hit_y_v };

        let y_at_time_v = |t: f64| -> f32 {
            let off_v =
                mania.scroll_position_at(t, time_ms, eff_time_range, scroll_len_v, constant_speed);
            if upscroll {
                hit_y_v + off_v
            } else {
                hit_y_v - off_v
            }
        };

        #[derive(Clone, Copy)]
        struct ColGeom {
            col_in_stage: usize,
            stage_cols: usize,
            x_left_v: f32,
            width_v: f32,
        }
        #[derive(Clone, Copy)]
        struct StageGeom {
            x_left_v: f32,
            width_v: f32,
            first_col: usize,
            cols: usize,
        }

        let stage_gap_v = if mania.stages.len() > 1 {
            mcfg.stage_separation.max(48.0)
        } else {
            0.0
        };
        let mut stage_widths = Vec::with_capacity(mania.stages.len());
        for st in &mania.stages {
            let scols = st.columns.max(1);
            let scfg = if mania.stages.len() > 1 {
                skin.mania_config(scols)
            } else {
                mcfg.clone()
            };
            let mut sw = 0.0_f32;
            for c in 0..scols {
                let cw = if is_argon {
                    if scols % 2 == 1 && c == scols / 2 {
                        120.0
                    } else {
                        60.0
                    }
                } else {
                    scfg.column_width
                        .get(c)
                        .copied()
                        .unwrap_or(ManiaSkinConfig::DEFAULT_COLUMN_SIZE)
                };
                sw += cw;
                if c + 1 < scols {
                    sw += if is_argon {
                        2.0
                    } else {
                        scfg.column_spacing.get(c).copied().unwrap_or(0.0)
                    };
                }
            }
            stage_widths.push((sw, scfg));
        }

        let total_stages_w_v: f32 = stage_widths.iter().map(|(w, _)| *w).sum::<f32>()
            + stage_gap_v * (mania.stages.len().saturating_sub(1) as f32);
        let mut cur_stage_x_v = v_w * 0.5 + cfg.mania_stage_offset_x - total_stages_w_v * 0.5;

        let mut stages_geom = Vec::with_capacity(mania.stages.len());
        let mut cols_geom = Vec::with_capacity(total_cols);
        let mut g_col = 0usize;
        for (si, st) in mania.stages.iter().enumerate() {
            let scols = st.columns.max(1);
            let (sw, ref scfg) = stage_widths[si];
            stages_geom.push(StageGeom {
                x_left_v: cur_stage_x_v,
                width_v: sw,
                first_col: g_col,
                cols: scols,
            });
            let mut cx_v = cur_stage_x_v;
            for c in 0..scols {
                let cw = if is_argon {
                    if scols % 2 == 1 && c == scols / 2 {
                        120.0
                    } else {
                        60.0
                    }
                } else {
                    scfg.column_width
                        .get(c)
                        .copied()
                        .unwrap_or(ManiaSkinConfig::DEFAULT_COLUMN_SIZE)
                };
                cols_geom.push(ColGeom {
                    col_in_stage: c,
                    stage_cols: scols,
                    x_left_v: cx_v,
                    width_v: cw,
                });
                cx_v += cw;
                if c + 1 < scols {
                    cx_v += if is_argon {
                        2.0
                    } else {
                        scfg.column_spacing.get(c).copied().unwrap_or(0.0)
                    };
                }
                g_col += 1;
            }
            cur_stage_x_v += sw + stage_gap_v;
        }

        let stage_top_px = stage_top_v * v_scale;
        let stage_bot_px = stage_bot_v * v_scale;
        let stage_h_px = stage_h_v * v_scale;
        let hit_y_px = hit_y_v * v_scale;
        let scroll_top_px = scroll_top_v * v_scale;
        let scroll_bot_px = scroll_bot_v * v_scale;

        // 1. Stage Background, Column Backgrounds, Separator Lines & HitTarget
        for sg in &stages_geom {
            let sx_px = sg.x_left_v * v_scale;
            let sw_px = sg.width_v * v_scale;
            if is_argon {
                // Argon dark rounded stage container
                normal.push(SpriteInstance {
                    pos: [sx_px + sw_px * 0.5, (stage_top_px + stage_bot_px) * 0.5],
                    size: [sw_px + 8.0 * v_scale, stage_h_px],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: [10.0 * v_scale, 0.0, 10.0 * v_scale, 0.0],
                    color: [0.03, 0.035, 0.05, 0.90 * gameplay_alpha],
                    atlas_layer: 0,
                    flags: 5,
                    extra: [0.0; 4],
                });
            } else if let Some(ref ma) = self.assets.mania {
                if let Some(sl) = ma.stage_left {
                    normal.push(SpriteInstance {
                        pos: [sx_px + 0.05 * v_scale, stage_top_px],
                        size: [sl.display_width() * v_scale, stage_h_px],
                        origin: [1.0, 0.0],
                        rotation: 0.0,
                        uv_rect: sl.uv_rect,
                        color: [1.0, 1.0, 1.0, gameplay_alpha],
                        atlas_layer: sl.layer,
                        flags: 0,
                        extra: [0.0; 4],
                    });
                }
                if let Some(sr) = ma.stage_right {
                    normal.push(SpriteInstance {
                        pos: [sx_px + sw_px - 0.05 * v_scale, stage_top_px],
                        size: [sr.display_width() * v_scale, stage_h_px],
                        origin: [0.0, 0.0],
                        rotation: 0.0,
                        uv_rect: sr.uv_rect,
                        color: [1.0, 1.0, 1.0, gameplay_alpha],
                        atlas_layer: sr.layer,
                        flags: 0,
                        extra: [0.0; 4],
                    });
                }
            }
        }

        for (col_idx, cg) in cols_geom.iter().enumerate() {
            let cl_px = cg.x_left_v * v_scale;
            let cw_px = cg.width_v * v_scale;
            if is_argon {
                normal.push(SpriteInstance {
                    pos: [cl_px + cw_px * 0.5, (stage_top_px + stage_bot_px) * 0.5],
                    size: [cw_px, stage_h_px],
                    origin: [0.5, 0.5],
                    rotation: 0.0,
                    uv_rect: [6.8 * v_scale, 0.0, 6.8 * v_scale, 0.0],
                    color: [0.06, 0.065, 0.09, 0.78 * gameplay_alpha],
                    atlas_layer: 0,
                    flags: 5,
                    extra: [0.0; 4],
                });
            } else {
                let bg_col = legacy_doubled_alpha_rgba(
                    mcfg.column_colour(cg.col_in_stage),
                    gameplay_alpha,
                );
                if bg_col[3] > 0.002 {
                    normal.push(SpriteInstance {
                        pos: [cl_px, stage_top_px],
                        size: [cw_px, stage_h_px],
                        origin: [0.0, 0.0],
                        rotation: 0.0,
                        uv_rect: [0.0; 4],
                        color: bg_col,
                        atlas_layer: 0,
                        flags: 1,
                        extra: [0.0; 4],
                    });
                }

                // Column separator lines inside HitTargetInsetContainer
                let line_col =
                    legacy_doubled_alpha_rgba(mcfg.colour_column_line(), gameplay_alpha);
                if line_col[3] > 0.002 {
                    let left_lw = mcfg.column_line_width.get(cg.col_in_stage).copied().unwrap_or(2.0);
                    if left_lw > 0.0 {
                        normal.push(SpriteInstance {
                            pos: [cl_px, scroll_top_px],
                            size: [left_lw * 0.740 * v_scale, scroll_bot_px - scroll_top_px],
                            origin: [0.0, 0.0],
                            rotation: 0.0,
                            uv_rect: [0.0; 4],
                            color: line_col,
                            atlas_layer: 0,
                            flags: 1,
                            extra: [0.0; 4],
                        });
                    }
                    let is_last = cg.col_in_stage + 1 == cg.stage_cols;
                    let right_lw = mcfg
                        .column_line_width
                        .get(cg.col_in_stage + 1)
                        .copied()
                        .unwrap_or(2.0);
                    if right_lw > 0.0 && (skin.ini.version >= 2.4 || is_last) {
                        let off_x = if is_last { -0.16 * v_scale } else { 0.0 };
                        normal.push(SpriteInstance {
                            pos: [cl_px + cw_px + off_x, scroll_top_px],
                            size: [right_lw * 0.740 * v_scale, scroll_bot_px - scroll_top_px],
                            origin: [1.0, 0.0],
                            rotation: 0.0,
                            uv_rect: [0.0; 4],
                            color: line_col,
                            atlas_layer: 0,
                            flags: 1,
                            extra: [0.0; 4],
                        });
                    }
                }
            }

            // 2. Column StageLight (Legacy) or Argon Column Background Press Glow
            if let Some(ivs) = sim.mania_column_presses.get(col_idx) {
                if let Some((ps, pe)) = mania_col_last_interval(ivs, time_ms) {
                    if is_argon {
                        let ac = argon_mania_column_colour(cg.col_in_stage, cg.stage_cols);
                        let glow_a = if time_ms <= pe {
                            ((time_ms - ps) / 70.0).clamp(0.0, 1.0) as f32 * 0.28
                        } else if time_ms <= pe + 500.0 {
                            (1.0 - ease_out_quint(((time_ms - pe) / 500.0) as f32)) * 0.22
                        } else {
                            0.0
                        };
                        if glow_a > 0.003 {
                            add.push(SpriteInstance {
                                pos: [cl_px + cw_px * 0.5, hit_y_px],
                                size: [cw_px, 240.0 * v_scale * if upscroll { -1.0 } else { 1.0 }],
                                origin: [0.5, 1.0],
                                rotation: 0.0,
                                uv_rect: [4.0 * v_scale, 0.0, 4.0 * v_scale, 0.0],
                                color: rgba_to_f32(ac, glow_a * gameplay_alpha),
                                atlas_layer: 0,
                                flags: 5 | 16,
                                extra: [cl_px, stage_top_px, cl_px + cw_px, stage_bot_px],
                            });
                        }
                    } else if let Some(ref ma) = self.assets.mania {
                        if let Some(ref sl_seq) = ma.stage_light {
                            let (la, lsy) = if time_ms <= pe {
                                (1.0_f32, 1.0_f32)
                            } else if time_ms <= pe + 250.0 {
                                let p = ((time_ms - pe) / 250.0) as f32;
                                (1.0 - p, 1.0 - p)
                            } else {
                                (0.0, 0.0)
                            };
                            if la > 0.005 && lsy > 0.005 {
                                let reg = sl_seq.frame_at(time_ms - ps, true);
                                let light_y_v = if upscroll {
                                    stage_top_v + mcfg.light_position
                                } else {
                                    stage_bot_v - mcfg.light_position
                                };
                                let lh_v = reg.display_height()
                                    * (cg.width_v / reg.display_width().max(1.0))
                                    * lsy;
                                let dir_s = if upscroll { -1.0 } else { 1.0 };
                                let lcol = legacy_disallow_zero_alpha_rgba(
                                    mcfg.column_light_colour(cg.col_in_stage),
                                    la * gameplay_alpha,
                                );
                                add.push(SpriteInstance {
                                    pos: [cl_px + cw_px * 0.5, light_y_v * v_scale],
                                    size: [cw_px, lh_v * v_scale * dir_s],
                                    origin: [0.5, 1.0],
                                    rotation: 0.0,
                                    uv_rect: reg.uv_rect,
                                    color: lcol,
                                    atlas_layer: reg.layer,
                                    flags: 16,
                                    extra: [cl_px, stage_top_px, cl_px + cw_px, stage_bot_px],
                                });
                            }
                        }
                    }
                }
            }
        }

        // Legacy HitTarget (StageHint + JudgementLine) across each stage
        if !is_argon {
            for sg in &stages_geom {
                let sx_px = sg.x_left_v * v_scale;
                let sw_px = sg.width_v * v_scale;
                if let Some(ref ma) = self.assets.mania {
                    if let Some(hint) = ma.stage_hint {
                        let dir_s = if upscroll { -1.0 } else { 1.0 };
                        normal.push(SpriteInstance {
                            pos: [sx_px, hit_y_px],
                            size: [
                                sw_px,
                                hint.display_height() * 0.9 * 1.6025 * v_scale * dir_s,
                            ],
                            origin: [0.0, 0.5],
                            rotation: 0.0,
                            uv_rect: hint.uv_rect,
                            color: [1.0, 1.0, 1.0, gameplay_alpha],
                            atlas_layer: hint.layer,
                            flags: 0,
                            extra: [0.0; 4],
                        });
                    }
                }
                if mcfg.show_judgement_line {
                    let jl_col = legacy_disallow_zero_alpha_rgba(
                        mcfg.colour_judgement_line(),
                        0.9 * gameplay_alpha,
                    );
                    normal.push(SpriteInstance {
                        pos: [sx_px, hit_y_px],
                        size: [sw_px, (1.5 * v_scale).max(1.0)],
                        origin: [0.0, 0.5],
                        rotation: 0.0,
                        uv_rect: [0.0; 4],
                        color: jl_col,
                        atlas_layer: 0,
                        flags: 1,
                        extra: [0.0; 4],
                    });
                }
            }
        }

        // Helper to draw KeyArea (either underlay when KeysUnderNotes=true, or overlay above notes)
        let draw_key_area = |normal: &mut Vec<SpriteInstance>,
                             add: &mut Vec<SpriteInstance>,
                             mania_assets: Option<&ManiaGpuAssets>| {
            for (col_idx, cg) in cols_geom.iter().enumerate() {
                let cl_px = cg.x_left_v * v_scale;
                let cw_px = cg.width_v * v_scale;
                let cx_px = cl_px + cw_px * 0.5;
                let ivs = sim.mania_column_presses.get(col_idx);

                if is_argon {
                    let ac = argon_mania_column_colour(cg.col_in_stage, cg.stage_cols);
                    let last_iv = ivs.and_then(|v| mania_col_last_interval(v, time_ms));
                    let is_down = last_iv.is_some_and(|(_, pe)| time_ms <= pe);
                    let release_glow = last_iv
                        .map(|(_, pe)| {
                            if time_ms <= pe {
                                1.0_f32
                            } else if time_ms <= pe + 800.0 {
                                1.0 - ease_out_quint(((time_ms - pe) / 800.0) as f32)
                            } else {
                                0.0
                            }
                        })
                        .unwrap_or(0.0);

                    let area_h_v = hit_inset_v + 6.8;
                    let area_h_px = area_h_v * v_scale;
                    let key_edge_y = if upscroll { stage_top_px } else { stage_bot_px };
                    let dir_s = if upscroll { -1.0 } else { 1.0 };

                    // Argon receptor background capsule
                    let bg_alpha = if is_down {
                        0.85
                    } else {
                        0.30 * release_glow + 0.14
                    };
                    let mut bg_col = rgba_to_f32(ac, bg_alpha * gameplay_alpha);
                    if !is_down {
                        bg_col = darken(bg_col, 0.8);
                    }
                    normal.push(SpriteInstance {
                        pos: [cx_px, key_edge_y],
                        size: [cw_px, area_h_px * dir_s],
                        origin: [0.5, 1.0],
                        rotation: 0.0,
                        uv_rect: [6.8 * v_scale, 0.0, 6.8 * v_scale, 0.0],
                        color: bg_col,
                        atlas_layer: 0,
                        flags: 5,
                        extra: [0.0; 4],
                    });

                    // Argon hit target line capsule at hit_y_px
                    let line_gray = 0.77 + 0.23 * release_glow;
                    normal.push(SpriteInstance {
                        pos: [cx_px, hit_y_px],
                        size: [cw_px, 6.8 * v_scale],
                        origin: [0.5, 0.5],
                        rotation: 0.0,
                        uv_rect: [3.4 * v_scale, 0.0, 3.4 * v_scale, 0.0],
                        color: [line_gray, line_gray, line_gray, gameplay_alpha],
                        atlas_layer: 0,
                        flags: 5,
                        extra: [0.0; 4],
                    });

                    // Top hollow pill icon + bottom 3 dots inside ArgonKeyArea
                    let pill_y = hit_y_px + dir_s * 30.0 * v_scale;
                    let pill_sc = if is_down { 0.9 } else { 1.0 };
                    normal.push(SpriteInstance {
                        pos: [cx_px, pill_y],
                        size: [22.0 * v_scale * pill_sc, 14.0 * v_scale * pill_sc],
                        origin: [0.5, 0.5],
                        rotation: 0.0,
                        uv_rect: [7.0 * v_scale * pill_sc, 3.5 * v_scale, 7.0 * v_scale * pill_sc, 3.5 * v_scale],
                        color: [1.0, 1.0, 1.0, 0.92 * gameplay_alpha],
                        atlas_layer: 0,
                        flags: 5,
                        extra: [0.0; 4],
                    });

                    let dots_base_y = key_edge_y - dir_s * 30.0 * v_scale;
                    let dot_col = if is_down {
                        [1.0, 1.0, 1.0, gameplay_alpha]
                    } else {
                        rgba_to_f32(ac, 0.90 * gameplay_alpha)
                    };
                    for (dx, dy) in [(0.0_f32, 0.0_f32), (-7.0, 8.4), (7.0, 8.4)] {
                        add.push(SpriteInstance {
                            pos: [cx_px + dx * v_scale, dots_base_y + dir_s * dy * v_scale],
                            size: [8.0 * v_scale, 8.0 * v_scale],
                            origin: [0.5, 0.5],
                            rotation: 0.0,
                            uv_rect: [0.0; 4],
                            color: dot_col,
                            atlas_layer: 0,
                            flags: 3,
                            extra: [0.0; 4],
                        });
                    }
                } else if let Some(ma) = mania_assets {
                    if let Some(ca) = ma.columns.get(col_idx) {
                        // LegacyKeyArea holds KeyImageD for FADE_IN_DURATION (80ms) after release!
                        let show_down = ivs
                            .and_then(|v| mania_col_last_interval(v, time_ms))
                            .is_some_and(|(_, pe)| time_ms <= pe + 80.0);
                        let seq_opt = if show_down {
                            ca.key_down.as_ref().or(ca.key_up.as_ref())
                        } else {
                            ca.key_up.as_ref()
                        };
                        if let Some(seq) = seq_opt {
                            let reg = seq.frame_at(time_ms, true);
                            let kh_v =
                                reg.display_height() * (cg.width_v / reg.display_width().max(1.0));
                            let flip_when_up = mcfg
                                .flip_settings
                                .get(&format!("KeyFlipWhenUpsideDown{}", cg.col_in_stage))
                                .or_else(|| mcfg.flip_settings.get("KeyFlipWhenUpsideDown"))
                                .copied()
                                .unwrap_or(true);
                            let key_edge_y = if upscroll { stage_top_px } else { stage_bot_px };
                            if upscroll {
                                if flip_when_up {
                                    normal.push(SpriteInstance {
                                        pos: [cx_px, key_edge_y],
                                        size: [cw_px, -kh_v * v_scale],
                                        origin: [0.5, 1.0],
                                        rotation: 0.0,
                                        uv_rect: reg.uv_rect,
                                        color: [1.0, 1.0, 1.0, gameplay_alpha],
                                        atlas_layer: reg.layer,
                                        flags: 0,
                                        extra: [0.0; 4],
                                    });
                                } else {
                                    normal.push(SpriteInstance {
                                        pos: [cx_px, key_edge_y],
                                        size: [cw_px, kh_v * v_scale],
                                        origin: [0.5, 0.0],
                                        rotation: 0.0,
                                        uv_rect: reg.uv_rect,
                                        color: [1.0, 1.0, 1.0, gameplay_alpha],
                                        atlas_layer: reg.layer,
                                        flags: 0,
                                        extra: [0.0; 4],
                                    });
                                }
                            } else {
                                normal.push(SpriteInstance {
                                    pos: [cx_px, key_edge_y],
                                    size: [cw_px, kh_v * v_scale],
                                    origin: [0.5, 1.0],
                                    rotation: 0.0,
                                    uv_rect: reg.uv_rect,
                                    color: [1.0, 1.0, 1.0, gameplay_alpha],
                                    atlas_layer: reg.layer,
                                    flags: 0,
                                    extra: [0.0; 4],
                                });
                            }
                        }
                    }
                }
            }
        };

        // 3. Underlay KeyArea when KeysUnderNotes is true
        if !is_argon && mcfg.keys_under_notes {
            draw_key_area(normal, add, self.assets.mania.as_ref());
        }

        // 4. Barlines (clipped vertically to scroll area)
        if cfg.mania_show_barlines && mcfg.bar_line_height > 0.0 {
            let bl_col = if is_argon {
                [1.0, 1.0, 1.0, 0.30 * gameplay_alpha]
            } else {
                let c = mcfg.colour_barline();
                rgba_to_f32(c, 0.85 * gameplay_alpha)
            };
            let bl_h_px = (1.5 * mcfg.bar_line_height * v_scale).max(1.0);
            for bl in &mania.bar_lines {
                let y_v = y_at_time_v(bl.time);
                if y_v < scroll_top_v - 4.0 || y_v > scroll_bot_v + 4.0 {
                    continue;
                }
                let y_px = y_v * v_scale;
                for sg in &stages_geom {
                    let sx_px = sg.x_left_v * v_scale;
                    let sw_px = sg.width_v * v_scale;
                    normal.push(SpriteInstance {
                        pos: [sx_px, y_px],
                        size: [sw_px, bl_h_px],
                        origin: [0.0, 0.5],
                        rotation: 0.0,
                        uv_rect: [0.0; 4],
                        color: bl_col,
                        atlas_layer: 0,
                        flags: 1 | 16,
                        extra: [sx_px, scroll_top_px, sx_px + sw_px, scroll_bot_px],
                    });
                }
            }
        }

        // 5. Notes & Hold Notes (reverse order so earlier notes sit on top)
        let note_h_scale_w = mcfg.effective_note_height_scale_width();
        for idx in (0..mania.objects.len()).rev() {
            let obj = &mania.objects[idx];
            let Some(cg) = cols_geom.get(obj.column) else {
                continue;
            };
            let cl_px = cg.x_left_v * v_scale;
            let cw_px = cg.width_v * v_scale;
            let cx_px = cl_px + cw_px * 0.5;
            let stage_clip = [cl_px, stage_top_px, cl_px + cw_px, stage_bot_px];

            let base_rgb = if cfg.mania_timing_based_note_colouring {
                mania_timing_snap_colour(&beatmap.timing_points, obj.start_time)
            } else if is_argon {
                let ac = argon_mania_column_colour(cg.col_in_stage, cg.stage_cols);
                [ac[0] as f32 / 255.0, ac[1] as f32 / 255.0, ac[2] as f32 / 255.0]
            } else {
                [1.0, 1.0, 1.0]
            };

            match (&obj.kind, sim.mania_outcomes.get(idx)) {
                (ManiaObjectKind::Note, Some(ManiaObjectOutcome::Note(no))) => {
                    if no.kind.is_hit() && time_ms >= no.hit_time {
                        continue;
                    }
                    let mut obj_alpha = gameplay_alpha;
                    if !no.kind.is_hit() && time_ms >= no.hit_time {
                        let dt = time_ms - no.hit_time;
                        if dt >= 150.0 {
                            continue;
                        }
                        obj_alpha *= 1.0 - ease_in_quad((dt / 150.0) as f32);
                    }
                    let y_v = y_at_time_v(obj.start_time);
                    if y_v < stage_top_v - 160.0 || y_v > stage_bot_v + 160.0 {
                        continue;
                    }
                    let y_px = y_v * v_scale;

                    if is_argon {
                        let nh_px = 42.0 * v_scale;
                        let dir_s = if upscroll { -1.0 } else { 1.0 };
                        // Outer dark bevel + accent capsule + white chevron bar
                        normal.push(SpriteInstance {
                            pos: [cx_px, y_px],
                            size: [cw_px, nh_px * dir_s],
                            origin: [0.5, 1.0],
                            rotation: 0.0,
                            uv_rect: [6.8 * v_scale, 0.0, 6.8 * v_scale, 0.0],
                            color: [base_rgb[0] * 0.45, base_rgb[1] * 0.45, base_rgb[2] * 0.45, obj_alpha],
                            atlas_layer: 0,
                            flags: 5 | 16,
                            extra: stage_clip,
                        });
                        normal.push(SpriteInstance {
                            pos: [cx_px, y_px],
                            size: [cw_px, nh_px * 0.82 * dir_s],
                            origin: [0.5, 1.0],
                            rotation: 0.0,
                            uv_rect: [6.8 * v_scale, 0.0, 6.8 * v_scale, 0.0],
                            color: [base_rgb[0], base_rgb[1], base_rgb[2], obj_alpha],
                            atlas_layer: 0,
                            flags: 5 | 16,
                            extra: stage_clip,
                        });
                        // Crisp Argon chevron indicator inside note
                        let chev_y = y_px - dir_s * nh_px * 0.36;
                        for (dx, ang) in [(-4.8_f32, 0.55_f32 * dir_s), (4.8, -0.55 * dir_s)] {
                            normal.push(SpriteInstance {
                                pos: [cx_px + dx * v_scale, chev_y],
                                size: [12.5 * v_scale, 3.8 * v_scale],
                                origin: [0.5, 0.5],
                                rotation: ang,
                                uv_rect: [1.9 * v_scale, 0.0, 1.9 * v_scale, 0.0],
                                color: [1.0, 1.0, 1.0, 0.95 * obj_alpha],
                                atlas_layer: 0,
                                flags: 5 | 16,
                                extra: stage_clip,
                            });
                        }
                    } else if let Some(ref ma) = self.assets.mania {
                        if let Some(ref seq) = ma.columns.get(obj.column).and_then(|c| c.note.as_ref()) {
                            let reg = seq.frame_at(time_ms - (obj.start_time - 2000.0), true);
                            let nh_v = reg.display_height()
                                * (note_h_scale_w / reg.display_width().max(1.0));
                            let flip_up = mcfg
                                .flip_settings
                                .get(&format!("NoteFlipWhenUpsideDown{}", cg.col_in_stage))
                                .or_else(|| mcfg.flip_settings.get("NoteFlipWhenUpsideDown"))
                                .copied()
                                .unwrap_or(true);
                            if upscroll && !flip_up {
                                normal.push(SpriteInstance {
                                    pos: [cx_px, y_px],
                                    size: [cw_px, nh_v * v_scale],
                                    origin: [0.5, 0.0],
                                    rotation: 0.0,
                                    uv_rect: reg.uv_rect,
                                    color: [base_rgb[0], base_rgb[1], base_rgb[2], obj_alpha],
                                    atlas_layer: reg.layer,
                                    flags: 16,
                                    extra: stage_clip,
                                });
                            } else {
                                let dir_s = if upscroll { -1.0 } else { 1.0 };
                                normal.push(SpriteInstance {
                                    pos: [cx_px, y_px],
                                    size: [cw_px, nh_v * v_scale * dir_s],
                                    origin: [0.5, 1.0],
                                    rotation: 0.0,
                                    uv_rect: reg.uv_rect,
                                    color: [base_rgb[0], base_rgb[1], base_rgb[2], obj_alpha],
                                    atlas_layer: reg.layer,
                                    flags: 16,
                                    extra: stage_clip,
                                });
                            }
                        }
                    }
                }
                (ManiaObjectKind::Hold { .. }, Some(ManiaObjectOutcome::Hold(ho))) => {
                    if ho.tail_kind.is_hit() && time_ms >= ho.tail_hit_time {
                        continue;
                    }
                    let mut obj_alpha = gameplay_alpha;
                    if !ho.tail_kind.is_hit() && time_ms >= ho.tail_hit_time {
                        let dt = time_ms - ho.tail_hit_time;
                        if dt >= 150.0 {
                            continue;
                        }
                        obj_alpha *= 1.0 - ease_in_quad((dt / 150.0) as f32);
                    }

                    let eff_head_t = if time_ms < obj.start_time {
                        obj.start_time
                    } else if let Some(clamp_end) = ho.hold_clamp_until {
                        time_ms.min(clamp_end).clamp(obj.start_time, obj.end_time)
                    } else {
                        obj.start_time
                    };

                    let head_y_v = y_at_time_v(eff_head_t);
                    let tail_y_v = y_at_time_v(obj.end_time);
                    let min_y_v = head_y_v.min(tail_y_v) - 160.0;
                    let max_y_v = head_y_v.max(tail_y_v) + 160.0;
                    if max_y_v < stage_top_v || min_y_v > stage_bot_v {
                        continue;
                    }

                    let is_holding_now = mania_col_held_at(&ho.holding_intervals, time_ms);
                    let dim_mul = if let Some(mt) = ho.missing_start_time {
                        if time_ms >= mt {
                            let p = ((time_ms - mt) / 60.0).clamp(0.0, 1.0) as f32;
                            1.0 - 0.58 * p
                        } else {
                            1.0
                        }
                    } else {
                        1.0
                    };
                    let tint_col = [
                        base_rgb[0] * dim_mul,
                        base_rgb[1] * dim_mul,
                        base_rgb[2] * dim_mul,
                        obj_alpha,
                    ];

                    if is_argon {
                        let nh_px = 42.0 * v_scale;
                        let head_y_px = head_y_v * v_scale;
                        let tail_y_px = tail_y_v * v_scale;
                        let dir_s = if upscroll { -1.0 } else { 1.0 };

                        let (body_top_px, body_bot_px, mask_clip) = if upscroll {
                            let hc = head_y_px + nh_px * 0.5;
                            let tc = tail_y_px + nh_px * 0.5;
                            (
                                hc,
                                tc.max(hc),
                                [cl_px, stage_top_px.max(hc - nh_px * 0.5), cl_px + cw_px, stage_bot_px],
                            )
                        } else {
                            let hc = head_y_px - nh_px * 0.5;
                            let tc = tail_y_px - nh_px * 0.5;
                            (
                                tc.min(hc),
                                hc,
                                [cl_px, stage_top_px, cl_px + cw_px, stage_bot_px.min(hc + nh_px * 0.5)],
                            )
                        };

                        let body_h_px = (body_bot_px - body_top_px).max(0.0);
                        if body_h_px > 0.5 {
                            normal.push(SpriteInstance {
                                pos: [cx_px, (body_top_px + body_bot_px) * 0.5],
                                size: [cw_px, body_h_px + nh_px],
                                origin: [0.5, 0.5],
                                rotation: 0.0,
                                uv_rect: [6.8 * v_scale, 0.0, 6.8 * v_scale, 0.0],
                                color: [tint_col[0] * 0.68, tint_col[1] * 0.68, tint_col[2] * 0.68, obj_alpha * 0.88],
                                atlas_layer: 0,
                                flags: 5 | 16,
                                extra: stage_clip,
                            });
                        }
                        // Tail cap
                        normal.push(SpriteInstance {
                            pos: [cx_px, tail_y_px],
                            size: [cw_px, nh_px * 0.82 * dir_s],
                            origin: [0.5, 1.0],
                            rotation: 0.0,
                            uv_rect: [6.8 * v_scale, 0.0, 6.8 * v_scale, 0.0],
                            color: [tint_col[0] * 0.85, tint_col[1] * 0.85, tint_col[2] * 0.85, obj_alpha],
                            atlas_layer: 0,
                            flags: 5 | 16,
                            extra: mask_clip,
                        });
                        // Head cap + chevron
                        normal.push(SpriteInstance {
                            pos: [cx_px, head_y_px],
                            size: [cw_px, nh_px * 0.82 * dir_s],
                            origin: [0.5, 1.0],
                            rotation: 0.0,
                            uv_rect: [6.8 * v_scale, 0.0, 6.8 * v_scale, 0.0],
                            color: tint_col,
                            atlas_layer: 0,
                            flags: 5 | 16,
                            extra: stage_clip,
                        });
                        let chev_y = head_y_px - dir_s * nh_px * 0.36;
                        for (dx, ang) in [(-4.8_f32, 0.55_f32 * dir_s), (4.8, -0.55 * dir_s)] {
                            normal.push(SpriteInstance {
                                pos: [cx_px + dx * v_scale, chev_y],
                                size: [12.5 * v_scale, 3.8 * v_scale],
                                origin: [0.5, 0.5],
                                rotation: ang,
                                uv_rect: [1.9 * v_scale, 0.0, 1.9 * v_scale, 0.0],
                                color: [1.0, 1.0, 1.0, 0.95 * obj_alpha],
                                atlas_layer: 0,
                                flags: 5 | 16,
                                extra: stage_clip,
                            });
                        }
                    } else if let Some(ref ma) = self.assets.mania {
                        if let Some(ca) = ma.columns.get(obj.column) {
                            let head_reg_opt = ca
                                .hold_head
                                .as_ref()
                                .map(|s| s.frame_at(time_ms - (obj.start_time - 2000.0), true));
                            let tail_reg_opt = ca
                                .hold_tail
                                .as_ref()
                                .map(|s| s.frame_at(time_ms - (obj.start_time - 2000.0), true));
                            let body_reg_opt = ca.hold_body.as_ref().map(|s| {
                                if is_holding_now {
                                    s.frame_at(time_ms - obj.start_time, true)
                                } else {
                                    s.frames[0]
                                }
                            });

                            let head_h_v = head_reg_opt
                                .map(|r| r.display_height() * (note_h_scale_w / r.display_width().max(1.0)))
                                .unwrap_or(16.0);
                            let tail_h_v = tail_reg_opt
                                .map(|r| r.display_height() * (note_h_scale_w / r.display_width().max(1.0)))
                                .unwrap_or(head_h_v);

                            let head_y_px = head_y_v * v_scale;
                            let tail_y_px = tail_y_v * v_scale;
                            let head_h_px = head_h_v * v_scale;
                            let tail_h_px = tail_h_v * v_scale;

                            // Exact DrawableHoldNote maskingContainer & bodyPiece bounds:
                            let (body_top_px, body_bot_px, body_tail_clip) = if upscroll {
                                let hc = head_y_px + head_h_px * 0.5;
                                let tc = tail_y_px + tail_h_px * 0.5;
                                (
                                    hc,
                                    tc.max(hc),
                                    [cl_px, stage_top_px.max(hc), cl_px + cw_px, stage_bot_px],
                                )
                            } else {
                                let hc = head_y_px - head_h_px * 0.5;
                                let tc = tail_y_px - tail_h_px * 0.5;
                                (
                                    tc.min(hc),
                                    hc,
                                    [cl_px, stage_top_px, cl_px + cw_px, stage_bot_px.min(hc)],
                                )
                            };

                            // 5a. Hold Body (stretched from center of tail to center of head, inset UVs to prevent atlas bleed)
                            if let Some(b_reg) = body_reg_opt {
                                let bh_px = body_bot_px - body_top_px;
                                if bh_px > 0.5 {
                                    let mut uv = b_reg.uv_rect;
                                    let dv = (uv[3] - uv[1]) * (0.5 / (b_reg.height.max(2) as f32));
                                    uv[1] += dv;
                                    uv[3] -= dv;
                                    if upscroll {
                                        uv.swap(1, 3);
                                    }
                                    normal.push(SpriteInstance {
                                        pos: [cx_px, body_top_px],
                                        size: [cw_px, bh_px],
                                        origin: [0.5, 0.0],
                                        rotation: 0.0,
                                        uv_rect: uv,
                                        color: tint_col,
                                        atlas_layer: b_reg.layer,
                                        flags: 16,
                                        extra: body_tail_clip,
                                    });
                                }
                            }

                            // 5b. Hold Tail (vertically inverted relative to Head, masked at head center)
                            if let Some(t_reg) = tail_reg_opt {
                                let mut uv = t_reg.uv_rect;
                                if !upscroll {
                                    // Downscroll tail is inverted (`LegacyHoldNoteTailPiece.OnDirectionChanged`)
                                    uv.swap(1, 3);
                                    normal.push(SpriteInstance {
                                        pos: [cx_px, tail_y_px],
                                        size: [cw_px, tail_h_px],
                                        origin: [0.5, 1.0],
                                        rotation: 0.0,
                                        uv_rect: uv,
                                        color: tint_col,
                                        atlas_layer: t_reg.layer,
                                        flags: 16,
                                        extra: body_tail_clip,
                                    });
                                } else {
                                    normal.push(SpriteInstance {
                                        pos: [cx_px, tail_y_px],
                                        size: [cw_px, tail_h_px],
                                        origin: [0.5, 0.0],
                                        rotation: 0.0,
                                        uv_rect: uv,
                                        color: tint_col,
                                        atlas_layer: t_reg.layer,
                                        flags: 16,
                                        extra: body_tail_clip,
                                    });
                                }
                            }

                            // 5c. Hold Head (stays frozen at receptor while held, sits above body)
                            if let Some(h_reg) = head_reg_opt {
                                let dir_s = if upscroll { -1.0 } else { 1.0 };
                                normal.push(SpriteInstance {
                                    pos: [cx_px, head_y_px],
                                    size: [cw_px, head_h_px * dir_s],
                                    origin: [0.5, 1.0],
                                    rotation: 0.0,
                                    uv_rect: h_reg.uv_rect,
                                    color: tint_col,
                                    atlas_layer: h_reg.layer,
                                    flags: 16,
                                    extra: stage_clip,
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        // 6. Mania Hidden (HD) / FadeIn (FI) / Cover (CO) Playfield Cover
        if replay.mods.hidden || replay.mods.fade_in || replay.mods.cover {
            let cover_frac = if replay.mods.cover {
                replay.mods.cover_amount.clamp(0.1, 0.85)
            } else {
                0.45
            };
            let cover_receptor_side = replay.mods.hidden && !replay.mods.fade_in;
            let solid_len = scroll_len_v * cover_frac * 0.65 * v_scale;
            let grad_steps = 12usize;
            let grad_len = scroll_len_v * cover_frac * 0.35 * v_scale;
            for sg in &stages_geom {
                let sx_px = sg.x_left_v * v_scale;
                let sw_px = sg.width_v * v_scale;
                let from_receptor = cover_receptor_side;
                let cover_from_top = (from_receptor && upscroll) || (!from_receptor && !upscroll);
                if cover_from_top {
                    normal.push(SpriteInstance {
                        pos: [sx_px, scroll_top_px],
                        size: [sw_px, solid_len],
                        origin: [0.0, 0.0],
                        rotation: 0.0,
                        uv_rect: [0.0; 4],
                        color: [0.0, 0.0, 0.0, gameplay_alpha],
                        atlas_layer: 0,
                        flags: 1,
                        extra: [0.0; 4],
                    });
                    let step_h = grad_len / grad_steps as f32;
                    for si in 0..grad_steps {
                        let a = 1.0 - (si as f32 + 0.5) / grad_steps as f32;
                        normal.push(SpriteInstance {
                            pos: [sx_px, scroll_top_px + solid_len + si as f32 * step_h],
                            size: [sw_px, step_h + 0.5],
                            origin: [0.0, 0.0],
                            rotation: 0.0,
                            uv_rect: [0.0; 4],
                            color: [0.0, 0.0, 0.0, a * gameplay_alpha],
                            atlas_layer: 0,
                            flags: 1,
                            extra: [0.0; 4],
                        });
                    }
                } else {
                    normal.push(SpriteInstance {
                        pos: [sx_px, scroll_bot_px],
                        size: [sw_px, solid_len],
                        origin: [0.0, 1.0],
                        rotation: 0.0,
                        uv_rect: [0.0; 4],
                        color: [0.0, 0.0, 0.0, gameplay_alpha],
                        atlas_layer: 0,
                        flags: 1,
                        extra: [0.0; 4],
                    });
                    let step_h = grad_len / grad_steps as f32;
                    for si in 0..grad_steps {
                        let a = 1.0 - (si as f32 + 0.5) / grad_steps as f32;
                        normal.push(SpriteInstance {
                            pos: [sx_px, scroll_bot_px - solid_len - si as f32 * step_h],
                            size: [sw_px, step_h + 0.5],
                            origin: [0.0, 1.0],
                            rotation: 0.0,
                            uv_rect: [0.0; 4],
                            color: [0.0, 0.0, 0.0, a * gameplay_alpha],
                            atlas_layer: 0,
                            flags: 1,
                            extra: [0.0; 4],
                        });
                    }
                }
            }
        }

        // 7. Overlay KeyArea (when KeysUnderNotes is false or Argon) + StageBottom
        if is_argon || !mcfg.keys_under_notes {
            draw_key_area(normal, add, self.assets.mania.as_ref());
        }
        if !is_argon {
            if let Some(sb) = self.assets.mania.as_ref().and_then(|m| m.stage_bottom) {
                for sg in &stages_geom {
                    let sx_px = sg.x_left_v * v_scale;
                    let sw_px = sg.width_v * v_scale;
                    normal.push(SpriteInstance {
                        pos: [sx_px + sw_px * 0.5, stage_bot_px],
                        size: [sb.display_width() * v_scale, sb.display_height() * v_scale],
                        origin: [0.5, 1.0],
                        rotation: 0.0,
                        uv_rect: sb.uv_rect,
                        color: [1.0, 1.0, 1.0, gameplay_alpha],
                        atlas_layer: sb.layer,
                        flags: 0,
                        extra: [0.0; 4],
                    });
                }
            }
        }

        // 8. Single Active Stage Judgement (`LegacyManiaJudgementPiece` / `ArgonJudgementPiece`)
        let max_j_life = if is_argon { 360.0 } else { 220.0 };
        let j_end = sim.judgement_events.partition_point(|e| e.time <= time_ms);
        for sg in &stages_geom {
            let col_start = sg.first_col;
            let col_end = sg.first_col + sg.cols;
            let latest_j = sim.judgement_events[..j_end]
                .iter()
                .enumerate()
                .rev()
                .take_while(|(_, e)| time_ms - e.time <= max_j_life)
                .find(|(_, e)| {
                    let c = e.pos.x.round().max(0.0) as usize;
                    e.show_judgement_sprite && e.kind.is_scorable_basic() && c >= col_start && c < col_end
                });

            if let Some((j_seed, jev)) = latest_j {
                let vis = cfg.mania_judgement_visibility;
                let skip_judgement = match vis {
                    ManiaJudgementVisibility::HideMaxOnly => jev.kind == JudgementKind::Perfect,
                    ManiaJudgementVisibility::HideMaxAnd300 => {
                        matches!(jev.kind, JudgementKind::Perfect | JudgementKind::Great)
                    }
                    ManiaJudgementVisibility::SkinDefault => {
                        skin.is_argon_pro
                            && matches!(jev.kind, JudgementKind::Perfect | JudgementKind::Great)
                    }
                    ManiaJudgementVisibility::ShowAll => false,
                };

                if !skip_judgement {
                    let dt = time_ms - jev.time;
                    let stage_cx_px = (sg.x_left_v + sg.width_v * 0.5) * v_scale;
                    let score_y_v = if is_argon {
                        if upscroll { VIRTUAL_HEIGHT - 490.0 } else { 490.0 }
                    } else if upscroll {
                        VIRTUAL_HEIGHT - mcfg.score_position
                    } else {
                        mcfg.score_position
                    };
                    let score_y_px = score_y_v * v_scale;

                    if is_argon {
                        let fade_in = (dt / 30.0).clamp(0.0, 1.0) as f32;
                        let fade_out = if dt > 180.0 {
                            1.0 - ((dt - 180.0) / 180.0).clamp(0.0, 1.0) as f32
                        } else {
                            1.0
                        };
                        let ja = fade_in * fade_out * gameplay_alpha;
                        if ja > 0.005 {
                            let (lbl, col) = match jev.kind {
                                JudgementKind::Perfect => ("PERFECT", judgement_result_colour(JudgementKind::Perfect, ja)),
                                JudgementKind::Great => ("GREAT", judgement_result_colour(JudgementKind::Great, ja)),
                                JudgementKind::Good => ("GOOD", judgement_result_colour(JudgementKind::Good, ja)),
                                JudgementKind::Ok => ("OK", judgement_result_colour(JudgementKind::Ok, ja)),
                                JudgementKind::Meh => ("MEH", judgement_result_colour(JudgementKind::Meh, ja)),
                                _ => ("MISS", judgement_result_colour(JudgementKind::Miss, ja)),
                            };
                            let sc = 1.0 + 0.14 * ease_out_quint((dt / 360.0) as f32);
                            self.gpu.atlas.push_text_instances(
                                &self.gpu.queue,
                                normal,
                                lbl,
                                [stage_cx_px, score_y_px],
                                24.0 * sc * v_scale,
                                0.5,
                                0.5,
                                col,
                            );
                        }
                    } else if let Some(ref ma) = self.assets.mania {
                        let seq_opt = match jev.kind {
                            JudgementKind::Perfect => {
                                if vis == ManiaJudgementVisibility::ShowAll && ma.hit300g_visually_empty {
                                    ma.default_hit300g.as_ref().or(ma.hit300g.as_ref())
                                } else {
                                    ma.hit300g.as_ref()
                                }
                            }
                            JudgementKind::Great => {
                                if vis == ManiaJudgementVisibility::ShowAll && ma.hit300_visually_empty {
                                    ma.default_hit300.as_ref().or(ma.hit300.as_ref())
                                } else {
                                    ma.hit300.as_ref()
                                }
                            }
                            JudgementKind::Good => ma.hit200.as_ref(),
                            JudgementKind::Ok => ma.hit100.as_ref(),
                            JudgementKind::Meh => ma.hit50.as_ref(),
                            _ => ma.hit0.as_ref(),
                        };

                        if let Some(seq) = seq_opt {
                            let reg = seq.frame_at(dt, true);
                            let ja = if dt < 20.0 {
                                ease_out_quad((dt / 20.0) as f32)
                            } else if dt <= 180.0 {
                                1.0
                            } else {
                                1.0 - ease_in_quad(((dt - 180.0) / 40.0).clamp(0.0, 1.0) as f32)
                            } * gameplay_alpha;
                            if ja > 0.005 {
                                let is_miss = jev.kind == JudgementKind::Miss;
                                let j_sc = mania_judgement_bounce_scale(dt, is_miss) * v_scale;
                                let rot = if is_miss {
                                    let max_ang =
                                        (deterministic_hash(j_seed, 77) * 11.46 - 5.73).to_radians();
                                    max_ang * ease_out_quad((dt / 100.0).clamp(0.0, 1.0) as f32)
                                } else {
                                    0.0
                                };
                                normal.push(SpriteInstance {
                                    pos: [stage_cx_px, score_y_px],
                                    size: [reg.display_width() * j_sc, reg.display_height() * j_sc],
                                    origin: [0.5, 0.5],
                                    rotation: rot,
                                    uv_rect: reg.uv_rect,
                                    color: [1.0, 1.0, 1.0, ja],
                                    atlas_layer: reg.layer,
                                    flags: 0,
                                    extra: [0.0; 4],
                                });
                            }
                        }
                    }
                }
            }
        }

        // 9. Additive Hit Explosions (`LightingN` + `LightingL`)
        if cfg.hit_lighting {
            let exp_start = sim
                .mania_explosions
                .partition_point(|e| e.time + 200.0 < time_ms);
            let exp_end = sim.mania_explosions.partition_point(|e| e.time <= time_ms);
            for exp in &sim.mania_explosions[exp_start..exp_end] {
                let Some(cg) = cols_geom.get(exp.column) else {
                    continue;
                };
                let cx_px = (cg.x_left_v + cg.width_v * 0.5) * v_scale;
                let dt = time_ms - exp.time;
                if is_argon {
                    let p = (dt / 200.0).clamp(0.0, 1.0) as f32;
                    let ea = (1.0 - ease_out_quint(p)) * 0.75 * gameplay_alpha;
                    let ac = argon_mania_column_colour(cg.col_in_stage, cg.stage_cols);
                    let col = lighten(rgba_to_f32(ac, ea), 0.5);
                    let w_px = cg.width_v * (1.0 + 0.6 * ease_out_quint(p)) * v_scale;
                    let h_px = (24.0 + 28.0 * ease_out_quint(p)) * v_scale;
                    add.push(SpriteInstance {
                        pos: [cx_px, hit_y_px],
                        size: [w_px, h_px],
                        origin: [0.5, 0.5],
                        rotation: 0.0,
                        uv_rect: [h_px * 0.5, 0.0, h_px * 0.5, 0.0],
                        color: col,
                        atlas_layer: 0,
                        flags: 5,
                        extra: [0.0; 4],
                    });
                } else if let Some(ref ma) = self.assets.mania {
                    if let Some(ref ln_seq) = ma.columns.get(exp.column).and_then(|c| c.lighting_n.as_ref()) {
                        let reg = ln_seq.frame_at(dt, false);
                        let ea = if dt < 80.0 {
                            (dt / 80.0) as f32
                        } else {
                            1.0 - ((dt - 80.0) / 120.0).clamp(0.0, 1.0) as f32
                        } * gameplay_alpha;
                        if ea > 0.005 {
                            let exp_sc = if skin.ini.version < 2.5 {
                                1.0
                            } else {
                                let w_cfg = mcfg.explosion_width.get(cg.col_in_stage).copied().unwrap_or(0.0);
                                let ref_w = if w_cfg > 0.0 { w_cfg } else { cg.width_v };
                                ref_w / ManiaSkinConfig::DEFAULT_COLUMN_SIZE
                            } * v_scale;
                            add.push(SpriteInstance {
                                pos: [cx_px, hit_y_px],
                                size: [reg.display_width() * exp_sc, reg.display_height() * exp_sc],
                                origin: [0.5, 0.5],
                                rotation: 0.0,
                                uv_rect: reg.uv_rect,
                                color: [1.0, 1.0, 1.0, ea],
                                atlas_layer: reg.layer,
                                flags: 0,
                                extra: [0.0; 4],
                            });
                        }
                    }
                }
            }

            // Hold lighting (`LightingL`) for active or just-released hold notes
            for (idx, obj) in mania.objects.iter().enumerate() {
                let ManiaObjectKind::Hold { .. } = obj.kind else {
                    continue;
                };
                let Some(ManiaObjectOutcome::Hold(ho)) = sim.mania_outcomes.get(idx) else {
                    continue;
                };
                if time_ms < obj.start_time - 200.0 || time_ms > obj.end_time + 350.0 {
                    continue;
                }
                let Some((hs, he)) = mania_col_last_interval(&ho.holding_intervals, time_ms) else {
                    continue;
                };
                let la = if time_ms <= he {
                    ((time_ms - hs) / 80.0).clamp(0.0, 1.0) as f32
                } else if time_ms <= he + 120.0 {
                    1.0 - ((time_ms - he) / 120.0).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                } * gameplay_alpha;

                if la <= 0.005 {
                    continue;
                }
                let Some(cg) = cols_geom.get(obj.column) else {
                    continue;
                };
                let cx_px = (cg.x_left_v + cg.width_v * 0.5) * v_scale;

                if is_argon {
                    let pulse = 1.0 + 0.12 * ((time_ms * 0.025).sin() as f32);
                    let ac = argon_mania_column_colour(cg.col_in_stage, cg.stage_cols);
                    let col = lighten(rgba_to_f32(ac, la * 0.72), 0.45);
                    let w_px = cg.width_v * 1.25 * pulse * v_scale;
                    let h_px = 34.0 * pulse * v_scale;
                    add.push(SpriteInstance {
                        pos: [cx_px, hit_y_px],
                        size: [w_px, h_px],
                        origin: [0.5, 0.5],
                        rotation: 0.0,
                        uv_rect: [h_px * 0.5, 0.0, h_px * 0.5, 0.0],
                        color: col,
                        atlas_layer: 0,
                        flags: 5,
                        extra: [0.0; 4],
                    });
                } else if let Some(ref ma) = self.assets.mania {
                    if let Some(ref ll_seq) = ma.columns.get(obj.column).and_then(|c| c.lighting_l.as_ref()) {
                        let reg = ll_seq.frame_at(time_ms - hs, true);
                        let ll_sc = if skin.ini.version < 2.5 {
                            1.0
                        } else {
                            let w_cfg = mcfg
                                .hold_note_light_width
                                .get(cg.col_in_stage)
                                .copied()
                                .unwrap_or(0.0);
                            let ref_w = if w_cfg > 0.0 { w_cfg } else { cg.width_v };
                            ref_w / ManiaSkinConfig::DEFAULT_COLUMN_SIZE
                        } * v_scale;
                        add.push(SpriteInstance {
                            pos: [cx_px, hit_y_px],
                            size: [reg.display_width() * ll_sc, reg.display_height() * ll_sc],
                            origin: [0.5, 0.5],
                            rotation: 0.0,
                            uv_rect: reg.uv_rect,
                            color: [1.0, 1.0, 1.0, la],
                            atlas_layer: reg.layer,
                            flags: 0,
                            extra: [0.0; 4],
                        });
                    }
                }
            }
        }
        let _ = STABLE_MAGIC_SCALE_FACTOR;
    }

    fn push_result_number(
        &mut self,
        normal: &mut Vec<SpriteInstance>,
        value: &str,
        position: [f32; 2],
        scale: f32,
        origin: [f32; 2],
        alpha: f32,
    ) {
        let color = [1.0, 1.0, 1.0, alpha];
        let font = &self.assets.font_score;
        if value.chars().all(|c| font.glyph(c).is_some()) {
            push_font_string(
                normal, font, value, Vec2::from_array(position), scale, origin, 0.0, color, None,
            );
        } else {
            self.gpu.atlas.push_text_instances(
                &self.gpu.queue, normal, value, position, 38.0 * scale, origin[0], origin[1], color,
            );
        }
    }
}

impl SkinGpuAssets {
    fn atlas_white_fallback(&self) -> [f32; 4] {
        [0.0; 4]
    }
}

/// Computes background brightness with smooth ~1s fade-in/out over beatmap break periods.
pub(crate) fn compute_background_brightness(
    breaks: &[rosu_map::section::events::BreakPeriod],
    time_ms: f64,
    end_screen_start_ms: f64,
    background_dim: f32,
) -> f32 {
    const BREAK_FADE_MS: f64 = 1000.0;
    let mut break_blend = 0.0_f32;
    for b in breaks {
        if !b.has_effect() {
            continue;
        }
        let span = b.end_time - b.start_time;
        if span <= 1.0 {
            continue;
        }
        let fade_ms = BREAK_FADE_MS.min(span * 0.45);
        if time_ms >= b.start_time && time_ms <= b.end_time {
            let enter = ((time_ms - b.start_time) / fade_ms).clamp(0.0, 1.0);
            let leave = ((b.end_time - time_ms) / fade_ms).clamp(0.0, 1.0);
            let t = enter.min(leave) as f32;
            let smooth = t * t * (3.0 - 2.0 * t);
            break_blend = break_blend.max(smooth);
        }
    }
    let end_blend = if time_ms >= end_screen_start_ms {
        ((time_ms - end_screen_start_ms) / 350.0).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let base_brightness = 1.0 - background_dim.clamp(0.0, 1.0);
    let break_brightness = base_brightness.max(0.45);
    let mut brightness = base_brightness + (break_brightness - base_brightness) * break_blend;
    if end_blend > 0.0 {
        brightness = brightness * (1.0 - end_blend) + 0.40 * end_blend;
    }
    brightness
}

fn comp_anchor_px(comp: &SerialisedDrawableInfo, v_w: f32, v_scale: f32) -> Vec2 {
    let (ax, ay) = anchor_fractions(comp.anchor);
    Vec2::new(
        (ax * v_w + comp.position.x) * v_scale,
        (ay * VIRTUAL_HEIGHT + comp.position.y) * v_scale,
    )
}

fn fmt_attr_num(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Formats osu!lazer `BeatmapAttributeText` templates according to `ppy/osu` `OsuRuleset.GetAdjustedDisplayDifficulty`.
fn format_beatmap_attribute(
    attr_id: i64,
    tmpl: &str,
    beatmap: &ProcessedBeatmap,
    sim: &SimulationResult,
    clock_rate: f64,
) -> String {
    let rate = clock_rate.max(0.05);
    let bpm_raw = beatmap
        .timing_points
        .iter()
        .find(|t| t.beat_len > 0.0)
        .map(|t| (60_000.0 / t.beat_len) * rate)
        .unwrap_or(120.0 * rate);
    let len_secs = ((beatmap.last_object_end_time - beatmap.first_object_time.min(0.0)).max(0.0) / rate / 1000.0).round() as u64;
    let ranked = if beatmap.beatmap_id > 0 { "Ranked" } else { "Local" };

    let (eff_ar, eff_od) = beatmap.difficulty.display_ar_od(rate);
    let cs_label = if beatmap.mode == 3 { "Keys" } else { "CS" };

    let attrs: [(&str, &str, String); 14] = [
        ("{CircleSize}", cs_label, fmt_attr_num(beatmap.difficulty.cs as f64)),
        ("{HPDrain}", "HP", fmt_attr_num(beatmap.difficulty.hp as f64)),
        ("{Accuracy}", "OD", fmt_attr_num(eff_od)),
        ("{ApproachRate}", "AR", fmt_attr_num(eff_ar)),
        ("{StarRating}", "Stars", format!("{:.2}*", sim.final_stats.star_rating)),
        ("{Title}", "Title", beatmap.title.clone()),
        ("{Artist}", "Artist", beatmap.artist.clone()),
        ("{DifficultyName}", "Difficulty", beatmap.version.clone()),
        ("{Creator}", "Creator", beatmap.creator.clone()),
        ("{Length}", "Length", format!("{}:{:02}", len_secs / 60, len_secs % 60)),
        ("{RankedStatus}", "Status", ranked.to_string()),
        ("{BPM}", "BPM", fmt_attr_num(bpm_raw.round())),
        ("{Source}", "Source", String::new()),
        ("{MaxPP}", "Max PP", format!("{}pp", sim.final_stats.pp.round() as i64)),
    ];

    let idx = usize::try_from(attr_id).ok().filter(|&i| i < attrs.len()).unwrap_or(4);
    let mut out = tmpl
        .replace("{Label}", attrs[idx].1)
        .replace("{Value}", &attrs[idx].2);
    for (token, _, val) in &attrs {
        if out.contains(token) {
            out = out.replace(token, val);
        }
    }
    out
}

fn parse_hex_rgba(hex: &str, alpha_mul: f32) -> [f32; 4] {
    let s = hex.trim().trim_start_matches('#');
    let byte = |i: usize| u8::from_str_radix(s.get(i..i + 2)?, 16).ok();
    match (s.len(), byte(0), byte(2), byte(4)) {
        (6, Some(r), Some(g), Some(b)) => [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, alpha_mul],
        (8, Some(r), Some(g), Some(b)) => {
            let a = byte(6).unwrap_or(255) as f32 / 255.0;
            [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, alpha_mul * a]
        }
        _ => [1.0, 1.0, 1.0, alpha_mul],
    }
}

fn push_font_string(
    out: &mut Vec<SpriteInstance>,
    font: &FontAtlasSet,
    text: &str,
    pos: Vec2,
    scale: f32,
    origin: [f32; 2],
    rotation: f32,
    color: [f32; 4],
    max_height: Option<f32>,
) {
    push_font_string_xy(
        out,
        font,
        text,
        pos,
        [scale, scale],
        origin,
        rotation,
        color,
        max_height,
    );
}

fn push_font_string_xy(
    out: &mut Vec<SpriteInstance>,
    font: &FontAtlasSet,
    text: &str,
    pos: Vec2,
    scale: [f32; 2],
    origin: [f32; 2],
    rotation: f32,
    color: [f32; 4],
    max_height: Option<f32>,
) {
    let (total_w, total_h) = font.measure(text, max_height);
    if total_w <= 0.0 || total_h <= 0.0 {
        return;
    }

    let cos_r = rotation.cos();
    let sin_r = rotation.sin();
    let mut pen_x = 0.0_f32;
    let chars: Vec<char> = text.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        let Some(reg) = font.glyph(ch) else { continue };
        let mut gw = reg.display_width();
        let mut gh = reg.display_height();
        if let Some(mh) = max_height {
            if gh > mh {
                let s = mh / gh;
                gw *= s;
                gh *= s;
            }
        }
        // Center of glyph in local unscaled space relative to string origin
        let lx = (pen_x + gw * 0.5 - origin[0] * total_w) * scale[0];
        let ly = (total_h * 0.5 - origin[1] * total_h) * scale[1];
        let wx = pos.x + lx * cos_r - ly * sin_r;
        let wy = pos.y + lx * sin_r + ly * cos_r;

        out.push(SpriteInstance {
            pos: [wx, wy],
            size: [gw * scale[0], gh * scale[1]],
            origin: [0.5, 0.5],
            rotation,
            uv_rect: reg.uv_rect,
            color,
            atlas_layer: reg.layer,
            flags: 0,
            extra: [0.0; 4],
        });

        pen_x += gw;
        if i + 1 < chars.len() {
            pen_x -= font.overlap;
        }
    }
}

fn judgement_result_colour(kind: JudgementKind, alpha: f32) -> [f32; 4] {
    match kind {
        JudgementKind::Perfect => [0.55, 0.92, 1.0, alpha],
        JudgementKind::Great => [0.40, 0.80, 1.0, alpha],
        JudgementKind::Good => [0.49, 0.90, 0.25, alpha],
        JudgementKind::Ok => [0.95, 0.82, 0.22, alpha],
        JudgementKind::Meh => [0.95, 0.55, 0.20, alpha],
        JudgementKind::Miss | JudgementKind::HoldBreak => [0.93, 0.22, 0.22, alpha],
        _ => [0.85, 0.85, 0.85, alpha],
    }
}

fn mania_col_held_at(intervals: &[(f64, f64)], time_ms: f64) -> bool {
    let idx = intervals.partition_point(|&(s, _)| s <= time_ms);
    if idx == 0 {
        false
    } else {
        time_ms <= intervals[idx - 1].1
    }
}

fn mania_col_last_interval(intervals: &[(f64, f64)], time_ms: f64) -> Option<(f64, f64)> {
    let idx = intervals.partition_point(|&(s, _)| s <= time_ms);
    if idx == 0 {
        None
    } else {
        Some(intervals[idx - 1])
    }
}

fn legacy_doubled_alpha_rgba(c: [u8; 4], alpha_mul: f32) -> [f32; 4] {
    let a = c[3] as f32 / 255.0;
    [
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
        a * a * alpha_mul,
    ]
}

fn legacy_disallow_zero_alpha_rgba(c: [u8; 4], alpha_mul: f32) -> [f32; 4] {
    let a = if c[3] == 0 { 1.0 } else { c[3] as f32 / 255.0 };
    [
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
        a * alpha_mul,
    ]
}

fn mania_judgement_bounce_scale(dt: f64, is_miss: bool) -> f32 {
    if is_miss {
        let p = (dt / 100.0).clamp(0.0, 1.0) as f32;
        1.2 - 0.2 * ease_out_quad(p)
    } else if dt < 40.0 {
        0.8 + 0.2 * (dt / 40.0) as f32
    } else if dt < 80.0 {
        0.85 - 0.15 * ((dt - 40.0) / 40.0) as f32
    } else if dt < 180.0 {
        0.70
    } else {
        let p = ((dt - 180.0) / 40.0).clamp(0.0, 1.0) as f32;
        0.70 - 0.30 * ease_in_quad(p)
    }
}

fn mania_timing_snap_colour(timing_points: &[rosu_map::section::timing_points::TimingPoint], time_ms: f64) -> [f32; 3] {
    if timing_points.is_empty() {
        return [1.0, 1.0, 1.0];
    }
    let idx = timing_points.partition_point(|tp| tp.time <= time_ms);
    let tp = if idx == 0 { &timing_points[0] } else { &timing_points[idx - 1] };
    let beat_len = tp.beat_len.max(1.0);
    let rel = ((time_ms - tp.time) / beat_len).rem_euclid(1.0);
    let check_div = |div: u32| -> bool {
        let step = 1.0 / div as f64;
        let rem = (rel / step).round() * step - rel;
        rem.abs() * beat_len <= 5.0
    };
    if check_div(1) {
        [0.98, 0.26, 0.26] // 1/1 Red
    } else if check_div(2) {
        [0.24, 0.62, 1.0] // 1/2 Blue
    } else if check_div(3) {
        [0.72, 0.32, 0.96] // 1/3 Purple
    } else if check_div(4) {
        [0.98, 0.84, 0.20] // 1/4 Yellow
    } else if check_div(6) {
        [0.96, 0.45, 0.80] // 1/6 Pink
    } else if check_div(8) {
        [0.98, 0.56, 0.18] // 1/8 Orange
    } else if check_div(12) || check_div(16) {
        [0.25, 0.92, 0.88] // 1/12, 1/16 Cyan
    } else {
        [0.52, 0.92, 0.38] // Other Green
    }
}

fn legacy_bounce_scale(dt: f64, final_scale: f32) -> f32 {
    const FADE_IN: f64 = 120.0;
    if dt < FADE_IN * 0.8 {
        let t = (dt / (FADE_IN * 0.8)) as f32;
        0.6 + 0.5 * t
    } else if dt < FADE_IN {
        1.1
    } else if dt < FADE_IN * 1.2 {
        let t = ((dt - FADE_IN) / (FADE_IN * 0.2)) as f32;
        1.1 - 0.2 * t
    } else if dt < FADE_IN * 1.4 {
        let t = ((dt - FADE_IN * 1.2) / (FADE_IN * 0.2)) as f32;
        0.95 + (final_scale - 0.95) * t
    } else {
        final_scale
    }
}

fn shake_offset(shake_times: &[f64], time_ms: f64) -> f32 {
    for &st in shake_times {
        if time_ms >= st && time_ms <= st + 120.0 {
            let p = ((time_ms - st) / 30.0) * std::f64::consts::PI;
            return (p.sin() as f32) * 8.0 * (1.0 - ((time_ms - st) / 120.0) as f32);
        }
    }
    0.0
}

fn interpolate_cursor_pf(frames: &[crate::replay::ReplayFrame], time: f64) -> (Vec2, crate::replay::ReplayButtonState) {
    if frames.is_empty() {
        return (Vec2::new(256.0, 192.0), crate::replay::ReplayButtonState(0));
    }
    let idx = frames.partition_point(|f| f.time <= time);
    if idx == 0 {
        return (Vec2::new(frames[0].x, frames[0].y), frames[0].buttons);
    }
    if idx >= frames.len() {
        let last = frames.last().unwrap();
        return (Vec2::new(last.x, last.y), last.buttons);
    }
    let a = &frames[idx - 1];
    let b = &frames[idx];
    let dt = b.time - a.time;
    let pos = if dt > 1e-4 {
        let w = ((time - a.time) / dt).clamp(0.0, 1.0) as f32;
        Vec2::new(a.x + (b.x - a.x) * w, a.y + (b.y - a.y) * w)
    } else {
        Vec2::new(a.x, a.y)
    };
    (pos, a.buttons)
}
