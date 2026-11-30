use anyhow::{Context, Result, bail};
use image::GenericImageView;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use zip::ZipArchive;

pub const DEFAULT_SKIN_PATH: &str =
    r"d:\Osu\exports\BubbleSkin20-10-09 (chicony edit) (Various).osk";
pub const BUILTIN_ARGON_SKIN_ID: &str = "<builtin-argon>";
pub const BUILTIN_ARGON_PRO_SKIN_ID: &str = "<builtin-argon-pro>";
pub const BUILTIN_CLASSIC_SKIN_ID: &str = "<builtin-classic>";
pub const STABLE_MAGIC_SCALE_FACTOR: f32 = 1.6;
pub const VIRTUAL_HEIGHT: f32 = 768.0;
pub const VIRTUAL_WIDTH_16_9: f32 = 768.0 * 16.0 / 9.0; // 1365.3334

const DEFAULT_LEGACY_OSK_BYTES: &[u8] = include_bytes!("../assets/default_legacy_skin.osk");

struct FallbackSkinAssets {
    files: HashMap<String, Vec<u8>>,
    image_lookup: HashMap<String, String>,
    audio_lookup: HashMap<String, String>,
}

impl FallbackSkinAssets {
    fn load_embedded() -> Self {
        let mut files = HashMap::new();
        if let Ok(mut archive) = ZipArchive::new(std::io::Cursor::new(DEFAULT_LEGACY_OSK_BYTES)) {
            for i in 0..archive.len() {
                let Ok(mut f) = archive.by_index(i) else { continue };
                if f.is_dir() {
                    continue;
                }
                let Some(rel) = f.enclosed_name() else { continue };
                let key = rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
                let mut buf = Vec::with_capacity(f.size() as usize);
                if f.read_to_end(&mut buf).is_ok() {
                    files.insert(key, buf);
                }
            }
        }
        let (image_lookup, audio_lookup) = build_asset_lookups(&files);
        Self {
            files,
            image_lookup,
            audio_lookup,
        }
    }

    fn has_texture(&self, stem: &str) -> bool {
        self.image_lookup.contains_key(&format!("{stem}@2x")) || self.image_lookup.contains_key(stem)
    }

    fn get_texture(&self, stem: &str, max_display_size: Option<(f32, f32)>) -> Option<DecodedTexture> {
        decode_texture_from_map(&self.files, &self.image_lookup, stem, max_display_size)
    }

    fn get_animation(&self, stem: &str, separator: &str, max_display_size: Option<(f32, f32)>) -> Option<TextureSequence> {
        decode_animation_from_map(
            &self.files,
            &self.image_lookup,
            stem,
            separator,
            -1,
            false,
            max_display_size,
        )
    }

    fn get_audio_bytes(&self, stem: &str) -> Option<&[u8]> {
        let key = self.audio_lookup.get(stem)?;
        self.files.get(key).map(|v| v.as_slice())
    }
}

fn default_legacy_fallback() -> &'static FallbackSkinAssets {
    static FALLBACK: OnceLock<FallbackSkinAssets> = OnceLock::new();
    FALLBACK.get_or_init(FallbackSkinAssets::load_embedded)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ManiaNoteBodyStyle {
    Stretch,
    Repeat,
    RepeatTop,
    RepeatBottom,
    RepeatTopAndBottom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManiaSkinConfig {
    pub keys: usize,
    pub column_width: Vec<f32>,
    pub column_spacing: Vec<f32>,
    pub column_line_width: Vec<f32>,
    pub explosion_width: Vec<f32>,
    pub hold_note_light_width: Vec<f32>,
    pub width_for_note_height_scale: f32,
    pub hit_position: f32,
    pub light_position: f32,
    pub combo_position: f32,
    pub score_position: f32,
    pub bar_line_height: f32,
    pub show_judgement_line: bool,
    pub keys_under_notes: bool,
    pub upside_down: bool,
    pub separate_score: bool,
    pub split_stages: bool,
    pub stage_separation: f32,
    pub column_start: f32,
    pub column_right: f32,
    pub light_frame_per_second: i32,
    pub note_body_style: ManiaNoteBodyStyle,
    pub custom_colours: HashMap<String, [u8; 4]>,
    pub image_lookups: HashMap<String, String>,
    pub flip_settings: HashMap<String, bool>,
}

impl ManiaSkinConfig {
    pub const DEFAULT_COLUMN_SIZE: f32 = 30.0 * STABLE_MAGIC_SCALE_FACTOR; // 48.0
    pub const DEFAULT_HIT_POSITION: f32 = (480.0 - 402.0) * STABLE_MAGIC_SCALE_FACTOR; // 124.8

    pub fn new(keys: usize) -> Self {
        let k = keys.clamp(1, 18);
        Self {
            keys: k,
            column_width: vec![Self::DEFAULT_COLUMN_SIZE; k],
            column_spacing: vec![0.0; k.saturating_sub(1)],
            column_line_width: vec![2.0; k + 1],
            explosion_width: vec![0.0; k],
            hold_note_light_width: vec![0.0; k],
            width_for_note_height_scale: 0.0,
            hit_position: Self::DEFAULT_HIT_POSITION,
            light_position: (480.0 - 413.0) * STABLE_MAGIC_SCALE_FACTOR, // 107.2
            combo_position: 111.0 * STABLE_MAGIC_SCALE_FACTOR,           // 177.6
            score_position: 300.0 * STABLE_MAGIC_SCALE_FACTOR,           // 480.0
            bar_line_height: 1.2,
            show_judgement_line: true,
            keys_under_notes: false,
            upside_down: false,
            separate_score: true,
            split_stages: false,
            stage_separation: 40.0 * STABLE_MAGIC_SCALE_FACTOR,
            column_start: 136.0,
            column_right: 19.0,
            light_frame_per_second: 60,
            note_body_style: ManiaNoteBodyStyle::Repeat,
            custom_colours: HashMap::new(),
            image_lookups: HashMap::new(),
            flip_settings: HashMap::new(),
        }
    }

    pub fn minimum_column_width(&self) -> f32 {
        self.column_width
            .iter()
            .copied()
            .fold(Self::DEFAULT_COLUMN_SIZE, f32::min)
            .max(1.0)
    }

    pub fn effective_note_height_scale_width(&self) -> f32 {
        if self.width_for_note_height_scale > 0.0 {
            self.width_for_note_height_scale
        } else {
            self.minimum_column_width()
        }
    }

    /// Matches `LegacyManiaColumnElement.FallbackColumnIndex` (`"S"`, `"1"`, or `"2"`).
    pub fn fallback_column_suffix(col_in_stage: usize, stage_columns: usize) -> &'static str {
        if stage_columns % 2 == 1 && col_in_stage == stage_columns / 2 {
            "S"
        } else {
            let dist = col_in_stage.min(stage_columns.saturating_sub(1 + col_in_stage));
            if dist % 2 == 0 { "1" } else { "2" }
        }
    }

    pub fn column_colour(&self, col: usize) -> [u8; 4] {
        self.custom_colours
            .get(&format!("Colour{}", col + 1))
            .copied()
            .unwrap_or([0, 0, 0, 255])
    }

    pub fn column_light_colour(&self, col: usize) -> [u8; 4] {
        self.custom_colours
            .get(&format!("ColourLight{}", col + 1))
            .copied()
            .unwrap_or([255, 255, 255, 255])
    }

    pub fn colour_column_line(&self) -> [u8; 4] {
        self.custom_colours
            .get("ColourColumnLine")
            .copied()
            .unwrap_or([255, 255, 255, 255])
    }

    pub fn colour_judgement_line(&self) -> [u8; 4] {
        self.custom_colours
            .get("ColourJudgementLine")
            .copied()
            .unwrap_or([255, 255, 255, 255])
    }

    pub fn colour_barline(&self) -> [u8; 4] {
        self.custom_colours
            .get("ColourBarline")
            .copied()
            .unwrap_or([255, 255, 255, 255])
    }

    pub fn colour_hold(&self) -> [u8; 4] {
        self.custom_colours
            .get("ColourHold")
            .copied()
            .unwrap_or([255, 199, 51, 255])
    }

    pub fn colour_break(&self) -> [u8; 4] {
        self.custom_colours
            .get("ColourBreak")
            .copied()
            .unwrap_or([255, 0, 0, 255])
    }

    pub fn image_or<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.image_lookups
            .get(key)
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(default)
    }
}

/// Exact per-column colour layout from `ManiaArgonSkinTransformer.getColourForLayout`.
pub fn argon_mania_column_colour(col_in_stage: usize, stage_columns: usize) -> [u8; 4] {
    const SPECIAL: [u8; 4] = [169, 106, 255, 255];
    const YELLOW: [u8; 4] = [255, 197, 40, 255];
    const ORANGE: [u8; 4] = [252, 109, 1, 255];
    const PINK: [u8; 4] = [213, 35, 90, 255];
    const PURPLE: [u8; 4] = [203, 60, 236, 255];
    const CYAN: [u8; 4] = [72, 198, 255, 255];
    const GREEN: [u8; 4] = [100, 192, 92, 255];

    let k = stage_columns.max(1);
    let c = col_in_stage % k;
    match k {
        1 => YELLOW,
        2 => [GREEN, CYAN][c],
        3 => [GREEN, SPECIAL, CYAN][c],
        4 => [YELLOW, ORANGE, PINK, PURPLE][c],
        5 => [PINK, ORANGE, YELLOW, GREEN, CYAN][c],
        6 => [PINK, ORANGE, GREEN, CYAN, ORANGE, PINK][c],
        7 => [PINK, ORANGE, PINK, SPECIAL, PINK, ORANGE, PINK][c],
        8 => [PURPLE, PINK, ORANGE, GREEN, CYAN, ORANGE, PINK, PURPLE][c],
        9 => [PURPLE, PINK, ORANGE, YELLOW, SPECIAL, YELLOW, ORANGE, PINK, PURPLE][c],
        10 => [PURPLE, PINK, ORANGE, YELLOW, GREEN, CYAN, YELLOW, ORANGE, PINK, PURPLE][c],
        _ => {
            if k % 2 == 1 && c == k / 2 {
                SPECIAL
            } else {
                [YELLOW, ORANGE, PINK, PURPLE, CYAN, GREEN][c % 6]
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkinIniConfig {
    pub name: String,
    pub author: String,
    pub version: f32,
    pub hit_circle_overlay_above_number: bool,
    pub cursor_centre: bool,
    pub cursor_expand: bool,
    pub cursor_rotate: bool,
    pub cursor_trail_rotate: bool,
    pub allow_slider_ball_tint: bool,
    pub slider_ball_flip: bool,
    pub spinner_fade_playfield: bool,
    pub spinner_no_blink: bool,
    pub spinner_frequency_modulate: bool,
    pub layered_hit_sounds: bool,
    pub animation_framerate: i32,
    pub combo_colours: Vec<[u8; 4]>,
    pub slider_border: [u8; 4],
    pub slider_track_override: Option<[u8; 4]>,
    pub slider_ball_colour: [u8; 4],
    pub spinner_background_colour: [u8; 4],
    pub input_overlay_text: [u8; 4],
    pub hit_circle_prefix: String,
    pub hit_circle_overlap: f32,
    pub score_prefix: String,
    pub score_overlap: f32,
    pub combo_prefix: String,
    pub combo_overlap: f32,
    pub raw_dict: HashMap<String, String>,
    #[serde(default)]
    pub mania_configs: HashMap<usize, ManiaSkinConfig>,
}

impl Default for SkinIniConfig {
    fn default() -> Self {
        Self {
            name: "Default Skin".to_string(),
            author: "osu!".to_string(),
            version: 2.7,
            hit_circle_overlay_above_number: true,
            cursor_centre: true,
            cursor_expand: true,
            cursor_rotate: true,
            cursor_trail_rotate: true,
            allow_slider_ball_tint: false,
            slider_ball_flip: false,
            spinner_fade_playfield: true,
            spinner_no_blink: false,
            spinner_frequency_modulate: true,
            layered_hit_sounds: true,
            animation_framerate: -1,
            combo_colours: vec![
                [255, 192, 0, 255],
                [0, 202, 0, 255],
                [18, 124, 255, 255],
                [242, 24, 57, 255],
            ],
            slider_border: [255, 255, 255, 255],
            slider_track_override: None,
            slider_ball_colour: [255, 255, 255, 255],
            spinner_background_colour: [100, 100, 100, 255],
            input_overlay_text: [0, 0, 0, 255],
            hit_circle_prefix: "default".to_string(),
            hit_circle_overlap: -2.0,
            score_prefix: "score".to_string(),
            score_overlap: 0.0,
            combo_prefix: "score".to_string(),
            combo_overlap: 0.0,
            raw_dict: HashMap::new(),
            mania_configs: HashMap::new(),
        }
    }
}

fn parse_bool_str(val: &str) -> Option<bool> {
    let v = val.trim();
    if v.eq_ignore_ascii_case("true") {
        return Some(true);
    }
    if v.eq_ignore_ascii_case("false") {
        return Some(false);
    }
    if let Ok(n) = v.parse::<i32>() {
        return Some(n != 0);
    }
    None
}

fn parse_rgba(val: &str) -> Option<[u8; 4]> {
    let parts: Vec<u8> = val
        .split(',')
        .filter_map(|p| p.trim().parse::<i32>().ok().map(|v| v.clamp(0, 255) as u8))
        .collect();
    match parts.len() {
        3 => Some([parts[0], parts[1], parts[2], 255]),
        4 => Some([parts[0], parts[1], parts[2], parts[3]]),
        _ => None,
    }
}

fn normalize_prefix(p: &str) -> String {
    p.trim().replace('\\', "/").trim_start_matches('/').to_string()
}

fn parse_mania_float_array(val: &str, out: &mut [f32], apply_scale: bool) {
    for (i, part) in val.split(',').enumerate() {
        if i >= out.len() {
            break;
        }
        let mut parsed = part.trim().parse::<f32>().unwrap_or(0.0);
        if apply_scale {
            parsed *= STABLE_MAGIC_SCALE_FACTOR;
        }
        out[i] = parsed;
    }
}

fn apply_mania_kv(mcfg: &mut ManiaSkinConfig, key: &str, val: &str) {
    match key {
        "ColumnLineWidth" => parse_mania_float_array(val, &mut mcfg.column_line_width, false),
        "ColumnSpacing" => parse_mania_float_array(val, &mut mcfg.column_spacing, true),
        "ColumnWidth" => parse_mania_float_array(val, &mut mcfg.column_width, true),
        "BarlineHeight" => {
            if let Ok(v) = val.parse::<f32>() {
                mcfg.bar_line_height = v;
            }
        }
        "HitPosition" => {
            if let Ok(v) = val.parse::<f32>() {
                mcfg.hit_position = (480.0 - v.clamp(240.0, 480.0)) * STABLE_MAGIC_SCALE_FACTOR;
            }
        }
        "LightPosition" => {
            if let Ok(v) = val.parse::<f32>() {
                mcfg.light_position = (480.0 - v) * STABLE_MAGIC_SCALE_FACTOR;
            }
        }
        "ComboPosition" => {
            if let Ok(v) = val.parse::<f32>() {
                mcfg.combo_position = v * STABLE_MAGIC_SCALE_FACTOR;
            }
        }
        "ScorePosition" => {
            if let Ok(v) = val.parse::<f32>() {
                mcfg.score_position = v * STABLE_MAGIC_SCALE_FACTOR;
            }
        }
        "JudgementLine" => {
            if let Some(b) = parse_bool_str(val) {
                mcfg.show_judgement_line = b;
            }
        }
        "KeysUnderNotes" => {
            if let Some(b) = parse_bool_str(val) {
                mcfg.keys_under_notes = b;
            }
        }
        "UpsideDown" => {
            if let Some(b) = parse_bool_str(val) {
                mcfg.upside_down = b;
            }
        }
        "SeparateScore" => {
            if let Some(b) = parse_bool_str(val) {
                mcfg.separate_score = b;
            }
        }
        "SplitStages" => {
            if let Some(b) = parse_bool_str(val) {
                mcfg.split_stages = b;
            }
        }
        "StageSeparation" => {
            if let Ok(v) = val.parse::<f32>() {
                mcfg.stage_separation = v * STABLE_MAGIC_SCALE_FACTOR;
            }
        }
        "ColumnStart" => {
            if let Ok(v) = val.parse::<f32>() {
                mcfg.column_start = v;
            }
        }
        "ColumnRight" => {
            if let Ok(v) = val.parse::<f32>() {
                mcfg.column_right = v;
            }
        }
        "LightingNWidth" => parse_mania_float_array(val, &mut mcfg.explosion_width, true),
        "LightingLWidth" => parse_mania_float_array(val, &mut mcfg.hold_note_light_width, true),
        "WidthForNoteHeightScale" => {
            if let Ok(v) = val.parse::<f32>() {
                mcfg.width_for_note_height_scale = v * STABLE_MAGIC_SCALE_FACTOR;
            }
        }
        "LightFramePerSecond" => {
            if let Ok(fps) = val.parse::<i32>() {
                mcfg.light_frame_per_second = if fps > 0 { fps } else { 24 };
            }
        }
        "NoteBodyStyle" => {
            mcfg.note_body_style = match val {
                "0" | "Stretch" => ManiaNoteBodyStyle::Stretch,
                "2" | "RepeatTop" => ManiaNoteBodyStyle::RepeatTop,
                "3" | "RepeatBottom" => ManiaNoteBodyStyle::RepeatBottom,
                "4" | "RepeatTopAndBottom" => ManiaNoteBodyStyle::RepeatTopAndBottom,
                _ => ManiaNoteBodyStyle::Repeat,
            };
        }
        _ if key.starts_with("Colour") => {
            if let Some(rgba) = parse_rgba(val) {
                mcfg.custom_colours.insert(key.to_string(), rgba);
            }
        }
        _ if key.starts_with("NoteImage")
            || key.starts_with("KeyImage")
            || key.starts_with("Hit")
            || key.starts_with("Stage")
            || key.starts_with("Lighting")
            || key == "WarningArrow" =>
        {
            mcfg.image_lookups.insert(key.to_string(), normalize_prefix(val));
        }
        _ if key.starts_with("KeyFlipWhenUpsideDown")
            || key.starts_with("NoteFlipWhenUpsideDown") =>
        {
            if let Some(b) = parse_bool_str(val) {
                mcfg.flip_settings.insert(key.to_string(), b);
            }
        }
        _ => {}
    }
}

pub fn parse_skin_ini(text: &str) -> SkinIniConfig {
    let mut cfg = SkinIniConfig::default();
    let mut section = String::new();
    let mut parsed_combos: Vec<(usize, [u8; 4])> = Vec::new();
    let mut has_combo_prefix = false;
    let mut pending_mania_lines: Vec<(String, String)> = Vec::new();
    let mut current_mania_cfg: Option<ManiaSkinConfig> = None;

    let flush_mania_cfg = |cur: &mut Option<ManiaSkinConfig>,
                           out: &mut HashMap<usize, ManiaSkinConfig>| {
        if let Some(mc) = cur.take() {
            out.entry(mc.keys).or_insert(mc);
        }
    };

    for raw_line in text.trim_start_matches('\u{feff}').lines() {
        let line = match raw_line.find("//") {
            Some(idx) => raw_line[..idx].trim(),
            None => raw_line.trim(),
        };
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            flush_mania_cfg(&mut current_mania_cfg, &mut cfg.mania_configs);
            pending_mania_lines.clear();
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once(':') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();

        match section.as_str() {
            "mania" => {
                if key == "Keys" {
                    flush_mania_cfg(&mut current_mania_cfg, &mut cfg.mania_configs);
                    if let Ok(k) = val.parse::<usize>() {
                        if (1..=18).contains(&k) {
                            let mut mc = ManiaSkinConfig::new(k);
                            for (pk, pv) in pending_mania_lines.drain(..) {
                                apply_mania_kv(&mut mc, &pk, &pv);
                            }
                            current_mania_cfg = Some(mc);
                        }
                    }
                } else if let Some(ref mut mc) = current_mania_cfg {
                    apply_mania_kv(mc, key, val);
                } else {
                    pending_mania_lines.push((key.to_string(), val.to_string()));
                }
            }
            "general" => {
                cfg.raw_dict.insert(key.to_string(), val.to_string());
                match key.to_ascii_lowercase().as_str() {
                    "name" => cfg.name = val.to_string(),
                    "author" => cfg.author = val.to_string(),
                    "version" => {
                        cfg.version = if val.eq_ignore_ascii_case("latest") {
                            2.7
                        } else {
                            val.parse::<f32>().unwrap_or(1.0)
                        };
                    }
                    "hitcircleoverlayabovenumber" | "hitcircleoverlayabovenumer" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.hit_circle_overlay_above_number = b;
                        }
                    }
                    "cursorcentre" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.cursor_centre = b;
                        }
                    }
                    "cursorexpand" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.cursor_expand = b;
                        }
                    }
                    "cursorrotate" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.cursor_rotate = b;
                        }
                    }
                    "cursortrailrotate" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.cursor_trail_rotate = b;
                        }
                    }
                    "allowsliderballtint" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.allow_slider_ball_tint = b;
                        }
                    }
                    "sliderballflip" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.slider_ball_flip = b;
                        }
                    }
                    "spinnerfadeplayfield" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.spinner_fade_playfield = b;
                        }
                    }
                    "spinnernoblink" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.spinner_no_blink = b;
                        }
                    }
                    "spinnerfrequencymodulate" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.spinner_frequency_modulate = b;
                        }
                    }
                    "layeredhitsounds" => {
                        if let Some(b) = parse_bool_str(val) {
                            cfg.layered_hit_sounds = b;
                        }
                    }
                    "animationframerate" => {
                        if let Ok(fr) = val.parse::<i32>() {
                            cfg.animation_framerate = fr;
                        }
                    }
                    _ => {}
                }
            }
            "colours" | "colors" => {
                let kl = key.to_ascii_lowercase();
                if let Some(idx_str) = kl.strip_prefix("combo") {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if let Some(rgba) = parse_rgba(val) {
                            parsed_combos.push((idx, rgba));
                        }
                    }
                } else if kl == "sliderborder" {
                    if let Some(rgba) = parse_rgba(val) {
                        cfg.slider_border = rgba;
                    }
                } else if kl == "slidertrackoverride" {
                    cfg.slider_track_override = parse_rgba(val);
                } else if kl == "sliderball" {
                    if let Some(rgba) = parse_rgba(val) {
                        cfg.slider_ball_colour = rgba;
                    }
                } else if kl == "spinnerbackground" {
                    if let Some(rgba) = parse_rgba(val) {
                        cfg.spinner_background_colour = rgba;
                    }
                } else if kl == "inputoverlaytext" {
                    if let Some(rgba) = parse_rgba(val) {
                        cfg.input_overlay_text = rgba;
                    }
                }
            }
            "fonts" => match key.to_ascii_lowercase().as_str() {
                "hitcircleprefix" => cfg.hit_circle_prefix = normalize_prefix(val),
                "hitcircleoverlap" => {
                    if let Ok(v) = val.parse::<f32>() {
                        cfg.hit_circle_overlap = v;
                    }
                }
                "scoreprefix" => cfg.score_prefix = normalize_prefix(val),
                "scoreoverlap" => {
                    if let Ok(v) = val.parse::<f32>() {
                        cfg.score_overlap = v;
                    }
                }
                "comboprefix" => {
                    cfg.combo_prefix = normalize_prefix(val);
                    has_combo_prefix = true;
                }
                "combooverlap" => {
                    if let Ok(v) = val.parse::<f32>() {
                        cfg.combo_overlap = v;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    flush_mania_cfg(&mut current_mania_cfg, &mut cfg.mania_configs);
    if !parsed_combos.is_empty() {
        parsed_combos.sort_by_key(|(idx, _)| *idx);
        cfg.combo_colours = parsed_combos.into_iter().map(|(_, c)| c).collect();
    }
    if !has_combo_prefix {
        cfg.combo_prefix = cfg.score_prefix.clone();
    }
    cfg
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Vec2Json {
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerialisedDrawableInfo {
    #[serde(rename = "Type")]
    pub type_name: String,
    #[serde(rename = "Position", default)]
    pub position: Vec2Json,
    #[serde(rename = "Rotation", default)]
    pub rotation: f32,
    #[serde(rename = "Scale", default = "default_scale")]
    pub scale: Vec2Json,
    #[serde(rename = "Width", default)]
    pub width: Option<f32>,
    #[serde(rename = "Height", default)]
    pub height: Option<f32>,
    #[serde(rename = "Anchor", default = "default_anchor")]
    pub anchor: u32,
    #[serde(rename = "Origin", default = "default_anchor")]
    pub origin: u32,
    #[serde(rename = "UsesFixedAnchor", default)]
    pub uses_fixed_anchor: bool,
    #[serde(rename = "Settings", default)]
    pub settings: HashMap<String, serde_json::Value>,
    #[serde(rename = "Children", default)]
    pub children: Vec<SerialisedDrawableInfo>,
}

fn default_scale() -> Vec2Json {
    Vec2Json { x: 1.0, y: 1.0 }
}

fn default_anchor() -> u32 {
    9 // Anchor.TopLeft (y0=1 | x0=8)
}

impl SerialisedDrawableInfo {
    pub fn short_type(&self) -> &str {
        let before_comma = self.type_name.split(',').next().unwrap_or(&self.type_name);
        before_comma.rsplit('.').next().unwrap_or(before_comma)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LazerLayoutFile {
    #[serde(rename = "Version", default)]
    pub version: u32,
    #[serde(rename = "DrawableInfo", default)]
    pub drawable_info: HashMap<String, Vec<SerialisedDrawableInfo>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkinInfoJson {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Creator", default)]
    pub creator: String,
    #[serde(rename = "InstantiationInfo", default)]
    pub instantiation_info: String,
}

/// Decodes osu-framework Anchor bitmask into normalized (x, y) in [0.0, 0.5, 1.0]
pub fn anchor_fractions(anchor: u32) -> (f32, f32) {
    let x = if (anchor & (1 << 3)) != 0 {
        0.0
    } else if (anchor & (1 << 4)) != 0 {
        0.5
    } else if (anchor & (1 << 5)) != 0 {
        1.0
    } else {
        0.0
    };
    let y = if (anchor & 1) != 0 {
        0.0
    } else if (anchor & (1 << 1)) != 0 {
        0.5
    } else if (anchor & (1 << 2)) != 0 {
        1.0
    } else {
        0.0
    };
    (x, y)
}

#[derive(Debug, Clone)]
pub struct DecodedTexture {
    pub width: u32,
    pub height: u32,
    pub scale_adjust: f32,
    pub rgba: Vec<u8>,
}

impl DecodedTexture {
    pub fn display_width(&self) -> f32 {
        self.width as f32 / self.scale_adjust
    }
    pub fn display_height(&self) -> f32 {
        self.height as f32 / self.scale_adjust
    }
}

#[derive(Debug, Clone)]
pub struct TextureSequence {
    pub frames: Vec<DecodedTexture>,
    pub frame_duration_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkinSummary {
    pub path: String,
    pub name: String,
    pub author: String,
    pub version: f32,
    pub total_files: usize,
    pub has_main_hud_json: bool,
    pub has_playfield_json: bool,
    pub hud_components_count: usize,
    pub hitcircle_prefix: String,
    pub score_prefix: String,
    pub combo_prefix: String,
    pub combo_colours: Vec<[u8; 4]>,
    pub detected_features: Vec<String>,
}

pub struct SkinPackage {
    pub source_path: PathBuf,
    pub ini: SkinIniConfig,
    pub skin_info: Option<SkinInfoJson>,
    pub main_hud_components: Vec<SerialisedDrawableInfo>,
    pub mania_hud_components: Option<Vec<SerialisedDrawableInfo>>,
    pub has_custom_hud_json: bool,
    pub has_playfield_json: bool,
    pub is_argon: bool,
    pub is_argon_pro: bool,
    /// Lowercase normalized relative path -> raw file bytes
    pub files: HashMap<String, Vec<u8>>,
    /// Stem without extension (lowercase, normalized slashes) -> exact key in `files`
    /// Prioritizes png > jpg > jpeg > webp for images, wav > ogg > mp3 for audio
    image_lookup: HashMap<String, String>,
    audio_lookup: HashMap<String, String>,
}

fn build_asset_lookups(
    files: &HashMap<String, Vec<u8>>,
) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut image_lookup: HashMap<String, (u8, String)> = HashMap::new();
    let mut audio_lookup: HashMap<String, (u8, String)> = HashMap::new();

    for key in files.keys() {
        let p = Path::new(key);
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let stem = match key.rfind('.') {
            Some(idx) => &key[..idx],
            None => key.as_str(),
        };
        if let Some(prio) = is_image_ext(&ext) {
            let replace = image_lookup
                .get(stem)
                .map(|(old_prio, _)| prio < *old_prio)
                .unwrap_or(true);
            if replace {
                image_lookup.insert(stem.to_string(), (prio, key.clone()));
            }
        }
        if let Some(prio) = is_audio_ext(&ext) {
            let replace = audio_lookup
                .get(stem)
                .map(|(old_prio, _)| prio < *old_prio)
                .unwrap_or(true);
            if replace {
                audio_lookup.insert(stem.to_string(), (prio, key.clone()));
            }
        }
    }

    (
        image_lookup.into_iter().map(|(k, (_, v))| (k, v)).collect(),
        audio_lookup.into_iter().map(|(k, (_, v))| (k, v)).collect(),
    )
}

fn decode_texture_from_map(
    files: &HashMap<String, Vec<u8>>,
    image_lookup: &HashMap<String, String>,
    stem: &str,
    max_display_size: Option<(f32, f32)>,
) -> Option<DecodedTexture> {
    let key_2x = format!("{stem}@2x");
    let (file_key, scale_adjust) = if let Some(k) = image_lookup.get(&key_2x) {
        (k, 2.0_f32)
    } else if let Some(k) = image_lookup.get(stem) {
        (k, 1.0_f32)
    } else {
        return None;
    };

    let bytes = files.get(file_key)?;
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = img.dimensions();
    let mut rgba_img = img.to_rgba8();

    if let Some((max_w, max_h)) = max_display_size {
        let disp_w = w as f32 / scale_adjust;
        let disp_h = h as f32 / scale_adjust;
        if disp_w > max_w || disp_h > max_h {
            let target_w = ((w as f32).min(max_w * scale_adjust)).round().max(1.0) as u32;
            let target_h = ((h as f32).min(max_h * scale_adjust)).round().max(1.0) as u32;
            let x = (w.saturating_sub(target_w)) / 2;
            let y = (h.saturating_sub(target_h)) / 2;
            rgba_img = image::imageops::crop(&mut rgba_img, x, y, target_w, target_h).to_image();
        }
    }

    let (fw, fh) = rgba_img.dimensions();
    Some(DecodedTexture {
        width: fw,
        height: fh,
        scale_adjust,
        rgba: rgba_img.into_raw(),
    })
}

fn decode_animation_from_map(
    files: &HashMap<String, Vec<u8>>,
    image_lookup: &HashMap<String, String>,
    stem: &str,
    separator: &str,
    animation_framerate: i32,
    apply_config_framerate: bool,
    max_display_size: Option<(f32, f32)>,
) -> Option<TextureSequence> {
    let mut frames = Vec::new();
    for i in 0..512 {
        let frame_stem = format!("{stem}{separator}{i}");
        if let Some(tex) = decode_texture_from_map(files, image_lookup, &frame_stem, max_display_size)
        {
            frames.push(tex);
        } else {
            break;
        }
    }
    if frames.is_empty() {
        if let Some(single) = decode_texture_from_map(files, image_lookup, stem, max_display_size) {
            frames.push(single);
        } else {
            return None;
        }
    }
    let frame_duration_ms = if frames.len() <= 1 {
        1000.0 / 60.0
    } else if apply_config_framerate {
        if animation_framerate > 0 {
            1000.0 / (animation_framerate as f64)
        } else {
            1000.0 / (frames.len() as f64)
        }
    } else {
        1000.0 / 60.0
    };
    Some(TextureSequence {
        frames,
        frame_duration_ms,
    })
}

fn is_image_ext(ext: &str) -> Option<u8> {
    match ext {
        "png" => Some(0),
        "webp" => Some(1),
        "jpg" | "jpeg" => Some(2),
        "bmp" => Some(3),
        _ => None,
    }
}

fn is_audio_ext(ext: &str) -> Option<u8> {
    match ext {
        "wav" => Some(0),
        "ogg" => Some(1),
        "mp3" => Some(2),
        _ => None,
    }
}

impl SkinPackage {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path_str = path.as_ref().to_string_lossy();
        if path_str == BUILTIN_ARGON_SKIN_ID {
            return Ok(Self::builtin_argon());
        }
        if path_str == BUILTIN_ARGON_PRO_SKIN_ID {
            return Ok(Self::builtin_argon_pro());
        }
        if path_str == BUILTIN_CLASSIC_SKIN_ID {
            return Ok(Self::builtin_classic());
        }

        let path = path.as_ref().to_path_buf();
        let mut files = HashMap::new();

        if path.is_dir() {
            collect_dir_files(&path, &path, &mut files)?;
        } else if path.is_file() {
            let bytes = std::fs::read(&path)
                .with_context(|| format!("Failed to read skin archive {}", path.display()))?;
            Self::read_osk_bytes(&bytes, &mut files)
                .with_context(|| format!("Invalid .osk zip archive {}", path.display()))?;
        } else {
            bail!("Skin path does not exist: {}", path.display());
        }

        Ok(Self::from_files_map(path, files))
    }

    fn read_osk_bytes(bytes: &[u8], files: &mut HashMap<String, Vec<u8>>) -> Result<()> {
        let mut archive = ZipArchive::new(std::io::Cursor::new(bytes))?;
        for i in 0..archive.len() {
            let mut f = archive.by_index(i)?;
            if f.is_dir() {
                continue;
            }
            let Some(rel) = f.enclosed_name() else {
                continue;
            };
            let key = rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
            let mut buf = Vec::with_capacity(f.size() as usize);
            f.read_to_end(&mut buf)?;
            files.insert(key, buf);
        }
        Ok(())
    }

    fn from_files_map(source_path: PathBuf, files: HashMap<String, Vec<u8>>) -> Self {
        let (image_lookup, audio_lookup) = build_asset_lookups(&files);

        let ini = files
            .get("skin.ini")
            .map(|b| parse_skin_ini(&String::from_utf8_lossy(b)))
            .unwrap_or_default();

        let skin_info: Option<SkinInfoJson> = files
            .get("skininfo.json")
            .and_then(|b| serde_json::from_slice(b).ok());

        let has_playfield_json = files.contains_key("playfield.json");
        let inst_lower = skin_info
            .as_ref()
            .map(|s| s.instantiation_info.to_ascii_lowercase())
            .unwrap_or_default();
        let name_lower = skin_info
            .as_ref()
            .filter(|s| !s.name.is_empty())
            .map(|s| s.name.to_ascii_lowercase())
            .unwrap_or_else(|| ini.name.to_ascii_lowercase());

        let is_argon = inst_lower.contains("argon")
            || (!image_lookup.contains_key("hitcircle")
                && !image_lookup.contains_key("hitcircle@2x")
                && name_lower.contains("argon"));
        let is_argon_pro =
            inst_lower.contains("argonpro") || (is_argon && name_lower.contains("argon") && name_lower.contains("pro"));

        let (main_hud_components, mania_hud_components, has_custom_hud_json) =
            if let Some(hud_bytes) = files.get("mainhudcomponents.json") {
                if let Ok(layout) = serde_json::from_slice::<LazerLayoutFile>(hud_bytes) {
                    let mut osu_list = Vec::new();
                    if let Some(global) = layout.drawable_info.get("global") {
                        osu_list.extend(global.iter().cloned());
                    }
                    if let Some(osu) = layout.drawable_info.get("osu") {
                        osu_list.extend(osu.iter().cloned());
                    }

                    let mut mania_list = Vec::new();
                    if let Some(global) = layout.drawable_info.get("global") {
                        mania_list.extend(global.iter().cloned());
                    }
                    if let Some(mania) = layout.drawable_info.get("mania") {
                        mania_list.extend(mania.iter().cloned());
                    }
                    (osu_list, Some(mania_list), true)
                } else if is_argon {
                    (default_argon_hud_components(), None, false)
                } else {
                    (default_legacy_hud_components(), None, false)
                }
            } else if is_argon {
                (default_argon_hud_components(), None, false)
            } else {
                (default_legacy_hud_components(), None, false)
            };

        Self {
            source_path,
            ini,
            skin_info,
            main_hud_components,
            mania_hud_components,
            has_custom_hud_json,
            has_playfield_json,
            is_argon,
            is_argon_pro,
            files,
            image_lookup,
            audio_lookup,
        }
    }

    /// Creates a self-contained procedural osu! Argon skin when no `.osk` file is available on disk.
    pub fn builtin_argon() -> Self {
        let mut ini = SkinIniConfig::default();
        ini.name = "osu! \"argon\" (built-in)".to_string();
        ini.author = "team osu!".to_string();
        ini.combo_colours = vec![
            [241, 116, 0, 255],
            [0, 241, 53, 255],
            [0, 82, 241, 255],
            [241, 0, 0, 255],
            [232, 235, 0, 255],
            [92, 0, 241, 255],
        ];
        Self {
            source_path: PathBuf::from(BUILTIN_ARGON_SKIN_ID),
            ini,
            skin_info: Some(SkinInfoJson {
                name: "osu! \"argon\" (built-in)".to_string(),
                creator: "team osu!".to_string(),
                instantiation_info: "osu.Game.Skinning.ArgonSkin, osu.Game".to_string(),
            }),
            main_hud_components: default_argon_hud_components(),
            mania_hud_components: None,
            has_custom_hud_json: false,
            has_playfield_json: false,
            is_argon: true,
            is_argon_pro: false,
            files: HashMap::new(),
            image_lookup: HashMap::new(),
            audio_lookup: HashMap::new(),
        }
    }

    pub fn builtin_argon_pro() -> Self {
        let mut s = Self::builtin_argon();
        s.source_path = PathBuf::from(BUILTIN_ARGON_PRO_SKIN_ID);
        s.ini.name = "osu! \"argon\" pro (built-in)".to_string();
        s.is_argon_pro = true;
        if let Some(ref mut info) = s.skin_info {
            info.name = "osu! \"argon\" pro (built-in)".to_string();
            info.instantiation_info = "osu.Game.Skinning.ArgonProSkin, osu.Game".to_string();
        }
        s
    }

    /// Creates the genuine osu!lazer `DefaultLegacySkin` (`osu! "classic"`) from bundled `ppy/osu-resources` assets.
    pub fn builtin_classic() -> Self {
        let mut files = HashMap::new();
        let _ = Self::read_osk_bytes(DEFAULT_LEGACY_OSK_BYTES, &mut files);
        let mut pkg = Self::from_files_map(PathBuf::from(BUILTIN_CLASSIC_SKIN_ID), files);
        pkg.ini.name = "osu! \"classic\" (built-in)".to_string();
        pkg.ini.author = "team osu!".to_string();
        pkg
    }

    pub fn mania_config(&self, keys: usize) -> ManiaSkinConfig {
        let k = keys.clamp(1, 18);
        self.ini
            .mania_configs
            .get(&k)
            .cloned()
            .unwrap_or_else(|| ManiaSkinConfig::new(k))
    }

    pub fn effective_mania_hud_components(&self, keys: usize) -> Vec<SerialisedDrawableInfo> {
        if let Some(ref custom) = self.mania_hud_components {
            return custom.clone();
        }
        if self.is_argon {
            default_argon_mania_hud_components()
        } else {
            let mcfg = self.mania_config(keys);
            default_legacy_mania_hud_components(&mcfg)
        }
    }

    pub fn summary(&self) -> SkinSummary {
        let mut features = Vec::new();
        if self.has_own_texture("cursormiddle") {
            features.push("Smooth Cursor Trail (cursormiddle)".to_string());
        } else if self.has_own_texture("cursortrail") {
            features.push("Disjoint Cursor Trail".to_string());
        }
        if self.has_own_texture("cursor-smoke") {
            features.push("Cursor Smoke".to_string());
        }
        if self.has_own_texture("spinner-top") && !self.has_own_texture("spinner-background") {
            features.push("New-Style Spinner".to_string());
        } else if self.has_own_texture("spinner-background") {
            features.push("Old-Style Spinner".to_string());
        }
        if self.has_own_texture("scorebar-marker") {
            features.push("New-Style Health Bar".to_string());
        } else if self.has_own_texture("scorebar-ki") {
            features.push("Classic Health Bar".to_string());
        }
        if self.has_own_texture("particle300") || self.has_own_texture("particle100") {
            features.push("Judgement Particles".to_string());
        }
        if self.has_own_texture("sliderstartcircle") {
            features.push("Custom Slider Head".to_string());
        }
        if self.has_own_texture("sliderendcircle") {
            features.push("Custom Slider End".to_string());
        }
        if !self.ini.mania_configs.is_empty() {
            let mut ks: Vec<usize> = self.ini.mania_configs.keys().copied().collect();
            ks.sort_unstable();
            let ks_str = ks
                .into_iter()
                .map(|k| format!("{k}K"))
                .collect::<Vec<_>>()
                .join(", ");
            features.push(format!("osu!mania ({ks_str})"));
        } else if self.has_own_texture("mania-note1") || self.has_own_texture("mania-key1") {
            features.push("osu!mania Assets".to_string());
        }
        if self.has_custom_hud_json {
            features.push("Lazer MainHUDComponents.json".to_string());
        }
        if self.is_argon_pro {
            features.push("osu! Argon Pro Skin".to_string());
        } else if self.is_argon {
            features.push("osu! Argon Skin".to_string());
        }
        if self.has_own_texture("comboburst") || self.has_own_texture("comboburst-0") {
            features.push("Combo Bursts".to_string());
        }

        let name = self
            .skin_info
            .as_ref()
            .filter(|s| !s.name.is_empty())
            .map(|s| s.name.clone())
            .unwrap_or_else(|| self.ini.name.clone());
        let author = self
            .skin_info
            .as_ref()
            .filter(|s| !s.creator.is_empty())
            .map(|s| s.creator.clone())
            .unwrap_or_else(|| self.ini.author.clone());

        SkinSummary {
            path: self.source_path.to_string_lossy().into_owned(),
            name,
            author,
            version: self.ini.version,
            total_files: self.files.len(),
            has_main_hud_json: self.has_custom_hud_json,
            has_playfield_json: self.has_playfield_json,
            hud_components_count: self.main_hud_components.len(),
            hitcircle_prefix: self.ini.hit_circle_prefix.clone(),
            score_prefix: self.ini.score_prefix.clone(),
            combo_prefix: self.ini.combo_prefix.clone(),
            combo_colours: self.ini.combo_colours.clone(),
            detected_features: features,
        }
    }

    fn normalize_lookup(name: &str) -> String {
        let mut clean = name.trim().replace('\\', "/").to_ascii_lowercase();
        clean = clean.replace("@2x", "");
        for ext in [".png", ".jpg", ".jpeg", ".webp", ".bmp", ".wav", ".ogg", ".mp3"] {
            if clean.ends_with(ext) {
                clean.truncate(clean.len() - ext.len());
                break;
            }
        }
        clean.trim_start_matches('/').to_string()
    }

    pub fn has_own_texture(&self, name: &str) -> bool {
        let stem = Self::normalize_lookup(name);
        self.image_lookup.contains_key(&format!("{stem}@2x"))
            || self.image_lookup.contains_key(&stem)
    }

    pub fn has_texture(&self, name: &str) -> bool {
        if self.has_own_texture(name) {
            return true;
        }
        if !self.is_argon {
            let stem = Self::normalize_lookup(name);
            return default_legacy_fallback().has_texture(&stem);
        }
        false
    }

    pub fn get_texture(&self, name: &str) -> Option<DecodedTexture> {
        self.get_texture_with_max_size(name, None)
    }

    pub fn get_own_texture_with_max_size(
        &self,
        name: &str,
        max_display_size: Option<(f32, f32)>,
    ) -> Option<DecodedTexture> {
        let stem = Self::normalize_lookup(name);
        decode_texture_from_map(&self.files, &self.image_lookup, &stem, max_display_size)
    }

    pub fn get_texture_with_max_size(
        &self,
        name: &str,
        max_display_size: Option<(f32, f32)>,
    ) -> Option<DecodedTexture> {
        let stem = Self::normalize_lookup(name);
        if let Some(tex) =
            decode_texture_from_map(&self.files, &self.image_lookup, &stem, max_display_size)
        {
            return Some(tex);
        }
        if !self.is_argon {
            return default_legacy_fallback().get_texture(&stem, max_display_size);
        }
        None
    }

    pub fn get_animation(
        &self,
        name: &str,
        separator: &str,
        apply_config_framerate: bool,
        max_display_size: Option<(f32, f32)>,
    ) -> Option<TextureSequence> {
        let stem = Self::normalize_lookup(name);
        // Check primary skin first (both multi-frame `stem-0..N` and single-frame `stem`)
        // before consulting DefaultLegacySkin fallback!
        if let Some(seq) = decode_animation_from_map(
            &self.files,
            &self.image_lookup,
            &stem,
            separator,
            self.ini.animation_framerate,
            apply_config_framerate,
            max_display_size,
        ) {
            return Some(seq);
        }
        if !self.is_argon {
            return default_legacy_fallback().get_animation(&stem, separator, max_display_size);
        }
        None
    }

    pub fn get_audio_bytes(&self, name: &str) -> Option<&[u8]> {
        let stem = Self::normalize_lookup(name);
        if let Some(key) = self.audio_lookup.get(&stem) {
            if let Some(v) = self.files.get(key) {
                return Some(v.as_slice());
            }
        }
        default_legacy_fallback().get_audio_bytes(&stem)
    }
}

fn collect_dir_files(
    root: &Path,
    dir: &Path,
    out: &mut HashMap<String, Vec<u8>>,
) -> Result<()> {
    for ent in std::fs::read_dir(dir)? {
        let ent = ent?;
        let p = ent.path();
        if p.is_dir() {
            collect_dir_files(root, &p, out)?;
        } else if p.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                let key = rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
                if let Ok(bytes) = std::fs::read(&p) {
                    out.insert(key, bytes);
                }
            }
        }
    }
    Ok(())
}

/// Matches osu!lazer `OsuLegacySkinTransformer` + `LegacySkin` default HUD when `MainHUDComponents.json` is absent
pub fn default_legacy_hud_components() -> Vec<SerialisedDrawableInfo> {
    let make = |type_name: &str, x: f32, y: f32, scale: f32, anchor: u32, origin: u32| SerialisedDrawableInfo {
        type_name: type_name.to_string(),
        position: Vec2Json { x, y },
        rotation: 0.0,
        scale: Vec2Json { x: scale, y: scale },
        width: None,
        height: None,
        anchor,
        origin,
        uses_fixed_anchor: true,
        settings: HashMap::new(),
        children: Vec::new(),
    };
    vec![
        make("osu.Game.Skinning.LegacyScoreCounter", 0.0, 0.0, 0.96, 33, 33),
        make("osu.Game.Skinning.LegacyAccuracyCounter", 0.0, 33.6, 0.576, 33, 33),
        make("osu.Game.Skinning.LegacySongProgress", -86.5, 48.9, 1.0, 33, 34),
        SerialisedDrawableInfo {
            rotation: -90.0,
            ..make("osu.Game.Screens.Play.HUD.HitErrorMeters.BarHitErrorMeter", 0.0, 0.0, 1.0, 20, 10)
        },
        make("osu.Game.Skinning.LegacyHealthDisplay", 0.0, 0.0, 1.0, 9, 9),
        make("osu.Game.Skinning.LegacyDefaultComboCounter", 0.0, 0.0, 1.28, 12, 12),
        make("osu.Game.Skinning.LegacyKeyCounterDisplay", 0.0, -64.0, 1.0, 34, 33),
    ]
}

/// Matches osu!lazer `ArgonSkin.GetDrawableComponent(MainHUDComponents)` when `MainHUDComponents.json` is absent
pub fn default_argon_hud_components() -> Vec<SerialisedDrawableInfo> {
    let make = |type_name: &str, x: f32, y: f32, sx: f32, sy: f32, width: Option<f32>, height: Option<f32>, anchor: u32, origin: u32| SerialisedDrawableInfo {
        type_name: type_name.to_string(),
        position: Vec2Json { x, y },
        rotation: 0.0,
        scale: Vec2Json { x: sx, y: sy },
        width,
        height,
        anchor,
        origin,
        uses_fixed_anchor: true,
        settings: HashMap::new(),
        children: Vec::new(),
    };

    let mut progress = make("osu.Game.Screens.Play.HUD.ArgonSongProgress", 0.0, -10.0, 0.9, 1.0, Some(0.9), None, 20, 20);
    progress.settings.insert("use_relative_size".to_string(), serde_json::json!(true));
    progress.settings.insert("show_time".to_string(), serde_json::json!(true));
    progress.settings.insert("show_graph".to_string(), serde_json::json!(true));

    let mut hp = make("osu.Game.Screens.Play.HUD.ArgonHealthDisplay", 50.0, 20.0, 1.0, 1.0, Some(300.0), None, 9, 9);
    hp.settings.insert("use_relative_size".to_string(), serde_json::json!(false));
    hp.settings.insert("bar_height".to_string(), serde_json::json!(30.0));

    let mut score = make("osu.Game.Screens.Play.HUD.ArgonScoreCounter", 250.0, 48.0, 1.0, 1.0, None, None, 9, 33);
    score.settings.insert("show_label".to_string(), serde_json::json!(false));

    vec![
        make("osu.Game.Skinning.Components.ArgonWedgePiece", -4.0, 15.0, 1.0, 1.0, Some(336.0), Some(72.0), 9, 9),
        hp,
        make("osu.Game.Skinning.BoxElement", 0.0, 30.0, 1.0, 1.0, Some(45.0), Some(3.0), 9, 10),
        score,
        make("osu.Game.Screens.Play.HUD.ArgonAccuracyCounter", -20.0, 20.0, 1.0, 1.0, None, None, 33, 33),
        make("osu.Game.Screens.Play.HUD.ArgonPerformancePointsCounter", -20.0, 58.0, 0.8, 0.8, None, None, 33, 33),
        progress,
        make("osu.Game.Screens.Play.ArgonKeyCounterDisplay", -36.0, -66.0, 1.0, 1.0, None, None, 36, 36),
        make("osu.Game.Screens.Play.HUD.ArgonComboCounter", 36.0, -66.0, 1.3, 1.3, None, None, 12, 12),
        make("osu.Game.Screens.Play.HUD.HitErrorMeters.BarHitErrorMeter", 0.0, 0.0, 1.0, 1.0, None, None, 10, 10),
        make("osu.Game.Screens.Play.HUD.HitErrorMeters.BarHitErrorMeter", 0.0, 0.0, -1.0, 1.0, None, None, 34, 10),
    ]
}

/// Matches osu!lazer `LegacySkin` global HUD + `ManiaLegacySkinTransformer` mania HUD when `MainHUDComponents.json` is absent.
pub fn default_legacy_mania_hud_components(mcfg: &ManiaSkinConfig) -> Vec<SerialisedDrawableInfo> {
    let make = |type_name: &str, x: f32, y: f32, scale: f32, anchor: u32, origin: u32| {
        SerialisedDrawableInfo {
            type_name: type_name.to_string(),
            position: Vec2Json { x, y },
            rotation: 0.0,
            scale: Vec2Json { x: scale, y: scale },
            width: None,
            height: None,
            anchor,
            origin,
            uses_fixed_anchor: true,
            settings: HashMap::new(),
            children: Vec::new(),
        }
    };
    vec![
        make("osu.Game.Skinning.LegacyScoreCounter", 0.0, 0.0, 0.96, 33, 33),
        make("osu.Game.Skinning.LegacyAccuracyCounter", 0.0, 33.6, 0.576, 33, 33),
        make("osu.Game.Skinning.LegacySongProgress", -86.5, 48.9, 1.0, 33, 34),
        make("osu.Game.Skinning.LegacyHealthDisplay", 0.0, 0.0, 1.0, 9, 9),
        make(
            "osu.Game.Rulesets.Mania.Skinning.Legacy.LegacyManiaComboCounter",
            0.0,
            mcfg.combo_position,
            1.0,
            17, // TopCentre
            18, // Centre
        ),
        SerialisedDrawableInfo {
            rotation: -90.0,
            ..make(
                "osu.Game.Screens.Play.HUD.HitErrorMeters.BarHitErrorMeter",
                0.0,
                0.0,
                1.0,
                20, // BottomCentre
                10,
            )
        },
        make("osu.Game.Screens.Play.HUD.LegacyPerformancePointsCounter", -8.0, 74.0, 0.85, 33, 33),
    ]
}

/// Matches osu!lazer `ArgonSkin` global HUD + `ManiaArgonSkinTransformer` mania HUD when `MainHUDComponents.json` is absent.
pub fn default_argon_mania_hud_components() -> Vec<SerialisedDrawableInfo> {
    let mut base = default_argon_hud_components();
    // Remove standard bottom-left ArgonComboCounter and replace with centered ArgonManiaComboCounter
    base.retain(|c| c.short_type() != "ArgonComboCounter");
    let mut mania_combo = SerialisedDrawableInfo {
        type_name: "osu.Game.Rulesets.Mania.Skinning.Argon.ArgonManiaComboCounter".to_string(),
        position: Vec2Json { x: 0.0, y: 200.0 },
        rotation: 0.0,
        scale: Vec2Json { x: 1.0, y: 1.0 },
        width: None,
        height: None,
        anchor: 17, // TopCentre
        origin: 18, // Centre
        uses_fixed_anchor: true,
        settings: HashMap::new(),
        children: Vec::new(),
    };
    mania_combo
        .settings
        .insert("show_label".to_string(), serde_json::json!(false));
    base.push(mania_combo);
    base
}
