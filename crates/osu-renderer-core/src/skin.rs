use anyhow::{Context, Result, bail};
use image::GenericImageView;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use zip::ZipArchive;

pub const DEFAULT_SKIN_PATH: &str =
    r"d:\Osu\exports\BubbleSkin20-10-09 (chicony edit) (Various).osk";
pub const VIRTUAL_HEIGHT: f32 = 768.0;
pub const VIRTUAL_WIDTH_16_9: f32 = 768.0 * 16.0 / 9.0; // 1365.3334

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

pub fn parse_skin_ini(text: &str) -> SkinIniConfig {
    let mut cfg = SkinIniConfig::default();
    let mut section = String::new();
    let mut parsed_combos: BTreeMap<usize, [u8; 4]> = BTreeMap::new();
    let mut has_combo_prefix = false;

    for raw_line in text.trim_start_matches('\u{feff}').lines() {
        let line = match raw_line.find("//") {
            Some(idx) => raw_line[..idx].trim(),
            None => raw_line.trim(),
        };
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once(':') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();

        match section.as_str() {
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
                    if let Ok(idx) = idx_str.parse::<usize>()
                        && (1..=8).contains(&idx)
                        && let Some(rgba) = parse_rgba(val)
                    {
                        parsed_combos.insert(idx, rgba);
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

    if !parsed_combos.is_empty() {
        cfg.combo_colours = parsed_combos.into_values().collect();
    }
    if !has_combo_prefix {
        cfg.combo_prefix = cfg.score_prefix.clone();
    }
    cfg
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Vec2Json {
    #[serde(default, alias = "X")]
    pub x: f32,
    #[serde(default, alias = "Y")]
    pub y: f32,
}

fn deserialize_vec2_or_default<'de, D>(deserializer: D) -> std::result::Result<Vec2Json, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec2Json>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_scale_or_default<'de, D>(deserializer: D) -> std::result::Result<Vec2Json, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec2Json>::deserialize(deserializer)?.unwrap_or_else(default_scale))
}

fn deserialize_f32_or_zero<'de, D>(deserializer: D) -> std::result::Result<f32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<f32>::deserialize(deserializer)?.unwrap_or(0.0))
}

fn deserialize_bool_or_false<'de, D>(deserializer: D) -> std::result::Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

fn deserialize_map_or_empty<'de, D>(
    deserializer: D,
) -> std::result::Result<HashMap<String, serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<HashMap<String, serde_json::Value>>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_children_or_empty<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<SerialisedDrawableInfo>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<SerialisedDrawableInfo>>::deserialize(deserializer)?.unwrap_or_default())
}

fn parse_anchor_name(s: &str) -> Option<u32> {
    let mut mask = 0u32;
    for part in s.split([',', '|', ' ']).filter(|p| !p.is_empty()) {
        mask |= match part.trim().to_ascii_lowercase().as_str() {
            "topleft" => 9,
            "centreleft" | "centerleft" => 10,
            "bottomleft" => 12,
            "topcentre" | "topcenter" => 17,
            "centre" | "center" => 18,
            "bottomcentre" | "bottomcenter" => 20,
            "topright" => 33,
            "centreright" | "centerright" => 34,
            "bottomright" => 36,
            "y0" | "top" => 1,
            "y1" | "centrevertical" => 2,
            "y2" | "bottom" => 4,
            "x0" | "left" => 8,
            "x1" | "centrehorizontal" => 16,
            "x2" | "right" => 32,
            other => other.parse::<u32>().ok()?,
        };
    }
    (mask != 0).then_some(mask)
}

fn deserialize_anchor<'de, D>(deserializer: D) -> std::result::Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match val {
        Some(serde_json::Value::Number(n)) => n.as_u64().map(|v| v as u32).unwrap_or(9),
        Some(serde_json::Value::String(s)) => parse_anchor_name(&s).unwrap_or(9),
        _ => 9,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerialisedDrawableInfo {
    #[serde(rename = "Type")]
    pub type_name: String,
    #[serde(rename = "Position", default, deserialize_with = "deserialize_vec2_or_default")]
    pub position: Vec2Json,
    #[serde(rename = "Rotation", default, deserialize_with = "deserialize_f32_or_zero")]
    pub rotation: f32,
    #[serde(rename = "Scale", default = "default_scale", deserialize_with = "deserialize_scale_or_default")]
    pub scale: Vec2Json,
    #[serde(rename = "Width", default)]
    pub width: Option<f32>,
    #[serde(rename = "Height", default)]
    pub height: Option<f32>,
    #[serde(rename = "Anchor", default = "default_anchor", deserialize_with = "deserialize_anchor")]
    pub anchor: u32,
    #[serde(rename = "Origin", default = "default_anchor", deserialize_with = "deserialize_anchor")]
    pub origin: u32,
    #[serde(rename = "UsesFixedAnchor", default, deserialize_with = "deserialize_bool_or_false")]
    pub uses_fixed_anchor: bool,
    #[serde(rename = "Settings", default, deserialize_with = "deserialize_map_or_empty")]
    pub settings: HashMap<String, serde_json::Value>,
    #[serde(rename = "Children", default, deserialize_with = "deserialize_children_or_empty")]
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
    pub has_custom_hud_json: bool,
    pub has_playfield_json: bool,
    pub is_argon: bool,
    /// Lowercase normalized relative path -> raw file bytes
    pub files: HashMap<String, Vec<u8>>,
    /// Stem without extension (lowercase, normalized slashes) -> exact key in `files`
    /// Prioritizes png > jpg > jpeg > webp for images, wav > ogg > mp3 for audio
    image_lookup: HashMap<String, String>,
    audio_lookup: HashMap<String, String>,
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
        let path = path.as_ref().to_path_buf();
        let mut files = HashMap::new();

        if path.is_dir() {
            collect_dir_files(&path, &path, &mut files)?;
        } else if path.is_file() {
            let bytes = std::fs::read(&path)
                .with_context(|| format!("Failed to read skin archive {}", path.display()))?;
            let mut archive = ZipArchive::new(std::io::Cursor::new(&bytes))
                .with_context(|| format!("Invalid .osk zip archive {}", path.display()))?;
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
            // Strip a single wrapping folder if the .osk nests skin files inside one top-level dir.
            unwrap_single_root_folder(&mut files);
        } else {
            bail!("Skin path does not exist: {}", path.display());
        }
        if path.is_dir() {
            unwrap_single_root_folder(&mut files);
        }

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

        let ini = files
            .get("skin.ini")
            .map(|b| parse_skin_ini(&String::from_utf8_lossy(b)))
            .unwrap_or_default();

        let skin_info: Option<SkinInfoJson> = files
            .get("skininfo.json")
            .and_then(|b| serde_json::from_slice(strip_utf8_bom(b)).ok());

        let has_playfield_json = files.contains_key("playfield.json");
        let is_argon = skin_info
            .as_ref()
            .map(|s| s.instantiation_info.to_ascii_lowercase().contains("argon"))
            .unwrap_or(false)
            || (!image_lookup.contains_key("hitcircle")
                && ini.name.to_ascii_lowercase().contains("argon"));

        let (main_hud_components, has_custom_hud_json) =
            if let Some(hud_bytes) = files.get("mainhudcomponents.json") {
                if let Some(list) = parse_main_hud_components(hud_bytes, is_argon) {
                    (list, true)
                } else if is_argon {
                    (default_argon_hud_components(), false)
                } else {
                    (default_legacy_hud_components(), false)
                }
            } else if is_argon {
                (default_argon_hud_components(), false)
            } else {
                (default_legacy_hud_components(), false)
            };

        Ok(Self {
            source_path: path,
            ini,
            skin_info,
            main_hud_components,
            has_custom_hud_json,
            has_playfield_json,
            is_argon,
            files,
            image_lookup: image_lookup.into_iter().map(|(k, (_, v))| (k, v)).collect(),
            audio_lookup: audio_lookup.into_iter().map(|(k, (_, v))| (k, v)).collect(),
        })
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
            source_path: PathBuf::from("<builtin-argon>"),
            ini,
            skin_info: Some(SkinInfoJson {
                name: "osu! \"argon\" (built-in)".to_string(),
                creator: "team osu!".to_string(),
                instantiation_info: "osu.Game.Skinning.ArgonSkin, osu.Game".to_string(),
            }),
            main_hud_components: default_argon_hud_components(),
            has_custom_hud_json: false,
            has_playfield_json: false,
            is_argon: true,
            files: HashMap::new(),
            image_lookup: HashMap::new(),
            audio_lookup: HashMap::new(),
        }
    }

    pub fn summary(&self) -> SkinSummary {
        let mut features = Vec::new();
        if self.has_texture("cursormiddle") {
            features.push("Smooth Cursor Trail (cursormiddle)".to_string());
        } else if self.has_texture("cursortrail") {
            features.push("Disjoint Cursor Trail".to_string());
        }
        if self.has_texture("cursor-smoke") {
            features.push("Cursor Smoke".to_string());
        }
        if self.has_texture("spinner-top") && !self.has_texture("spinner-background") {
            features.push("New-Style Spinner".to_string());
        } else if self.has_texture("spinner-background") {
            features.push("Old-Style Spinner".to_string());
        }
        if self.has_texture("scorebar-marker") {
            features.push("New-Style Health Bar".to_string());
        } else if self.has_texture("scorebar-ki") {
            features.push("Classic Health Bar".to_string());
        }
        if self.has_texture("particle300") || self.has_texture("particle100") {
            features.push("Judgement Particles".to_string());
        }
        if self.has_texture("sliderstartcircle") {
            features.push("Custom Slider Head".to_string());
        }
        if self.has_texture("sliderendcircle") {
            features.push("Custom Slider End".to_string());
        }
        if self.has_custom_hud_json {
            features.push("Lazer MainHUDComponents.json".to_string());
        }
        if self.is_argon {
            features.push("osu! Argon Skin".to_string());
        }
        if self.has_texture("comboburst") || self.has_texture("comboburst-0") {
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

    pub fn has_texture(&self, name: &str) -> bool {
        let stem = Self::normalize_lookup(name);
        self.image_lookup.contains_key(&format!("{stem}@2x"))
            || self.image_lookup.contains_key(&stem)
    }

    pub fn get_texture(&self, name: &str) -> Option<DecodedTexture> {
        self.get_texture_with_max_size(name, None)
    }

    pub fn get_texture_with_max_size(
        &self,
        name: &str,
        max_display_size: Option<(f32, f32)>,
    ) -> Option<DecodedTexture> {
        let stem = Self::normalize_lookup(name);
        let key_2x = format!("{stem}@2x");
        let (file_key, scale_adjust) = if let Some(k) = self.image_lookup.get(&key_2x) {
            (k, 2.0_f32)
        } else if let Some(k) = self.image_lookup.get(&stem) {
            (k, 1.0_f32)
        } else {
            return None;
        };

        let bytes = self.files.get(file_key)?;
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

    pub fn get_animation(
        &self,
        name: &str,
        separator: &str,
        apply_config_framerate: bool,
        max_display_size: Option<(f32, f32)>,
    ) -> Option<TextureSequence> {
        let mut frames = Vec::new();
        for i in 0..512 {
            let frame_name = format!("{name}{separator}{i}");
            if let Some(tex) = self.get_texture_with_max_size(&frame_name, max_display_size) {
                frames.push(tex);
            } else {
                break;
            }
        }
        if frames.is_empty() {
            if let Some(single) = self.get_texture_with_max_size(name, max_display_size) {
                frames.push(single);
            } else {
                return None;
            }
        }
        let frame_duration_ms = if frames.len() <= 1 {
            1000.0 / 60.0
        } else if apply_config_framerate {
            if self.ini.animation_framerate > 0 {
                1000.0 / (self.ini.animation_framerate as f64)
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

    pub fn get_audio_bytes(&self, name: &str) -> Option<&[u8]> {
        let stem = Self::normalize_lookup(name);
        let key = self.audio_lookup.get(&stem)?;
        self.files.get(key).map(|v| v.as_slice())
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

fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
}

fn unwrap_single_root_folder(files: &mut HashMap<String, Vec<u8>>) {
    const MARKERS: [&str; 3] = ["skin.ini", "skininfo.json", "mainhudcomponents.json"];
    if MARKERS.iter().any(|m| files.contains_key(*m)) {
        return;
    }
    let mut root_dirs: Vec<String> = files
        .keys()
        .filter_map(|k| {
            let (dir, rest) = k.split_once('/')?;
            if MARKERS.contains(&rest) {
                Some(format!("{dir}/"))
            } else {
                None
            }
        })
        .collect();
    root_dirs.sort();
    root_dirs.dedup();
    if root_dirs.len() == 1 {
        let prefix = &root_dirs[0];
        if files.keys().all(|k| k.starts_with(prefix)) {
            *files = std::mem::take(files)
                .into_iter()
                .filter_map(|(k, v)| k.strip_prefix(prefix).map(|rest| (rest.to_string(), v)))
                .collect();
        }
    }
}

/// Normalizes legacy osu!lazer HUD type names according to `ppy/osu` `Skin.parseLayoutInfo`.
fn normalize_drawable_types(items: &mut [SerialisedDrawableInfo]) {
    for item in items {
        let mut t = item.type_name.clone();
        t = t.replace("osu.Game.Screens.Play.SongProgress", "osu.Game.Screens.Play.HUD.DefaultSongProgress");
        t = t.replace("osu.Game.Screens.Play.HUD.LegacyComboCounter", "osu.Game.Skinning.LegacyDefaultComboCounter");
        t = t.replace("osu.Game.Skinning.LegacyComboCounter", "osu.Game.Skinning.LegacyDefaultComboCounter");
        t = t.replace("osu.Game.Screens.Play.HUD.PerformancePointsCounter", "osu.Game.Skinning.Triangles.TrianglesPerformancePointsCounter");
        t = t.replace("osu.Game.Screens.Play.HUD.UnstableRateCounter", "osu.Game.Skinning.Triangles.TrianglesUnstableRateCounter");
        item.type_name = t;
        normalize_drawable_types(&mut item.children);
    }
}

/// Parses osu!lazer `MainHUDComponents.json` (both v1 `SkinLayoutInfo` object and v0 naked array),
/// tolerating UTF-8 BOM, case-insensitive ruleset keys, and partial sections (`global`-only or `osu`-only).
pub fn parse_main_hud_components(hud_bytes: &[u8], is_argon: bool) -> Option<Vec<SerialisedDrawableInfo>> {
    let clean = strip_utf8_bom(hud_bytes);
    let trimmed = std::str::from_utf8(clean).ok()?.trim_start();
    if trimmed.starts_with('[') {
        // Legacy Version 0 format: top-level array of SerialisedDrawableInfo
        let mut list: Vec<SerialisedDrawableInfo> = serde_json::from_str(trimmed).ok()?;
        normalize_drawable_types(&mut list);
        return Some(list);
    }

    let layout: LazerLayoutFile = serde_json::from_str(trimmed).ok()?;
    let find_section = |target: &str| -> Option<&Vec<SerialisedDrawableInfo>> {
        layout
            .drawable_info
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(target))
            .map(|(_, v)| v)
    };

    let global_opt = find_section("global");
    let osu_opt = find_section("osu");

    let mut list = Vec::new();
    // Matches HUDOverlay.cs + SkinnableContainer.cs: global and per-ruleset containers resolve independently.
    if let Some(global) = global_opt {
        list.extend(global.iter().cloned());
    } else if is_argon {
        list.extend(default_argon_global_hud_components());
    } else {
        list.extend(default_legacy_global_hud_components());
    }

    if let Some(osu) = osu_opt {
        list.extend(osu.iter().cloned());
    } else if is_argon {
        list.extend(default_argon_osu_hud_components());
    } else {
        list.extend(default_legacy_osu_hud_components());
    }

    normalize_drawable_types(&mut list);
    Some(list)
}

fn make_hud_comp(
    type_name: &str,
    x: f32,
    y: f32,
    sx: f32,
    sy: f32,
    width: Option<f32>,
    height: Option<f32>,
    anchor: u32,
    origin: u32,
) -> SerialisedDrawableInfo {
    SerialisedDrawableInfo {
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
    }
}

fn default_legacy_global_hud_components() -> Vec<SerialisedDrawableInfo> {
    vec![
        make_hud_comp("osu.Game.Skinning.LegacyScoreCounter", 0.0, 0.0, 0.96, 0.96, None, None, 33, 33),
        make_hud_comp("osu.Game.Skinning.LegacyAccuracyCounter", 0.0, 33.6, 0.576, 0.576, None, None, 33, 33),
        make_hud_comp("osu.Game.Skinning.LegacySongProgress", -86.5, 48.9, 1.0, 1.0, None, None, 33, 34),
        SerialisedDrawableInfo {
            rotation: -90.0,
            ..make_hud_comp("osu.Game.Screens.Play.HUD.HitErrorMeters.BarHitErrorMeter", 0.0, 0.0, 1.0, 1.0, None, None, 20, 10)
        },
        make_hud_comp("osu.Game.Skinning.LegacyHealthDisplay", 0.0, 0.0, 1.0, 1.0, None, None, 9, 9),
    ]
}

fn default_legacy_osu_hud_components() -> Vec<SerialisedDrawableInfo> {
    vec![
        make_hud_comp("osu.Game.Skinning.LegacyDefaultComboCounter", 0.0, 0.0, 1.28, 1.28, None, None, 12, 12),
        make_hud_comp("osu.Game.Skinning.LegacyKeyCounterDisplay", 0.0, -64.0, 1.0, 1.0, None, None, 34, 33),
    ]
}

/// Matches osu!lazer `OsuLegacySkinTransformer` + `LegacySkin` default HUD when `MainHUDComponents.json` is absent
pub fn default_legacy_hud_components() -> Vec<SerialisedDrawableInfo> {
    let mut list = default_legacy_global_hud_components();
    list.extend(default_legacy_osu_hud_components());
    list
}

fn default_argon_global_hud_components() -> Vec<SerialisedDrawableInfo> {
    let mut progress = make_hud_comp("osu.Game.Screens.Play.HUD.ArgonSongProgress", 0.0, -10.0, 0.9, 1.0, Some(0.9), None, 20, 20);
    progress.settings.insert("use_relative_size".to_string(), serde_json::json!(true));
    progress.settings.insert("show_time".to_string(), serde_json::json!(true));
    progress.settings.insert("show_graph".to_string(), serde_json::json!(true));

    let mut hp = make_hud_comp("osu.Game.Screens.Play.HUD.ArgonHealthDisplay", 50.0, 20.0, 1.0, 1.0, Some(300.0), None, 9, 9);
    hp.settings.insert("use_relative_size".to_string(), serde_json::json!(false));
    hp.settings.insert("bar_height".to_string(), serde_json::json!(30.0));

    let mut score = make_hud_comp("osu.Game.Screens.Play.HUD.ArgonScoreCounter", 250.0, 48.0, 1.0, 1.0, None, None, 9, 33);
    score.settings.insert("show_label".to_string(), serde_json::json!(false));

    vec![
        make_hud_comp("osu.Game.Skinning.Components.ArgonWedgePiece", -4.0, 15.0, 1.0, 1.0, Some(336.0), Some(72.0), 9, 9),
        hp,
        make_hud_comp("osu.Game.Skinning.BoxElement", 0.0, 30.0, 1.0, 1.0, Some(45.0), Some(3.0), 9, 10),
        score,
        make_hud_comp("osu.Game.Screens.Play.HUD.ArgonAccuracyCounter", -20.0, 20.0, 1.0, 1.0, None, None, 33, 33),
        make_hud_comp("osu.Game.Screens.Play.HUD.ArgonPerformancePointsCounter", -20.0, 58.0, 0.8, 0.8, None, None, 33, 33),
        progress,
        make_hud_comp("osu.Game.Screens.Play.ArgonKeyCounterDisplay", -36.0, -66.0, 1.0, 1.0, None, None, 36, 36),
    ]
}

fn default_argon_osu_hud_components() -> Vec<SerialisedDrawableInfo> {
    vec![
        make_hud_comp("osu.Game.Screens.Play.HUD.ArgonComboCounter", 36.0, -66.0, 1.3, 1.3, None, None, 12, 12),
        make_hud_comp("osu.Game.Screens.Play.HUD.HitErrorMeters.BarHitErrorMeter", 0.0, 0.0, 1.0, 1.0, None, None, 10, 10),
        make_hud_comp("osu.Game.Screens.Play.HUD.HitErrorMeters.BarHitErrorMeter", 0.0, 0.0, -1.0, 1.0, None, None, 34, 10),
    ]
}

/// Matches osu!lazer `ArgonSkin.GetDrawableComponent(MainHUDComponents)` when `MainHUDComponents.json` is absent
pub fn default_argon_hud_components() -> Vec<SerialisedDrawableInfo> {
    let mut list = default_argon_global_hud_components();
    list.extend(default_argon_osu_hud_components());
    list
}
