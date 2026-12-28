use anyhow::{Context, Result, anyhow, bail};
use clap::{ArgAction, Args, ValueEnum};
use osu_renderer_core::{
    encoder::VideoEncoderKind,
    mirrors::default_cache_root,
    renderer::RenderConfig,
    replay::{LazerModEntry, ParsedMods},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub const RES_PRESETS: &[(&str, u32, u32)] = &[
    ("144p", 256, 144),
    ("360p", 640, 360),
    ("720p HD", 1280, 720),
    ("1080p FHD", 1920, 1080),
    ("2K", 2048, 1152),
    ("1440p QHD", 2560, 1440),
    ("4K UHD", 3840, 2160),
];

pub const FPS_PRESETS: &[u32] = &[30, 60, 120, 144, 240];

pub const ENCODERS: &[VideoEncoderKind] = &[
    VideoEncoderKind::Auto,
    VideoEncoderKind::Nvenc,
    VideoEncoderKind::Qsv,
    VideoEncoderKind::Amf,
    VideoEncoderKind::Libx264,
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SharedAppConfig {
    #[serde(default)]
    pub oauth_client_id: String,
    #[serde(default)]
    pub oauth_client_secret: String,
    #[serde(default)]
    pub oauth_access_token: String,
    #[serde(default)]
    pub oauth_refresh_token: String,
    #[serde(default)]
    pub last_username: String,
    #[serde(default)]
    pub selected_skin_path: String,
    #[serde(default)]
    pub scan_dirs: Vec<String>,
    #[serde(default)]
    pub skin_dirs: Vec<String>,
    #[serde(default)]
    pub output_dir: String,
    #[serde(default)]
    pub mods: Vec<String>,
    #[serde(default)]
    pub render: RenderConfig,
}

pub fn normalize_mods(raw: &[String]) -> Vec<String> {
    let mut hd = false;
    let mut hr = false;
    let mut dt = false;
    let mut nc = false;
    for item in raw {
        match item.trim().to_ascii_uppercase().as_str() {
            "HD" => hd = true,
            "HR" => hr = true,
            "DT" => {
                dt = true;
                nc = false;
            }
            "NC" => {
                nc = true;
                dt = false;
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if hd {
        out.push("HD".into());
    }
    if hr {
        out.push("HR".into());
    }
    if nc {
        out.push("NC".into());
    } else if dt {
        out.push("DT".into());
    }
    out
}

pub fn toggle_mod(mods: &mut Vec<String>, acr: &str) {
    let key = acr.to_ascii_uppercase();
    if mods.iter().any(|m| m.eq_ignore_ascii_case(&key)) {
        mods.retain(|m| !m.eq_ignore_ascii_case(&key));
    } else {
        if key == "DT" {
            mods.retain(|m| !m.eq_ignore_ascii_case("NC"));
        } else if key == "NC" {
            mods.retain(|m| !m.eq_ignore_ascii_case("DT"));
        }
        mods.push(key);
    }
    *mods = normalize_mods(mods);
}

pub fn parse_mods_spec(spec: &str) -> Result<Vec<String>> {
    let clean = spec.trim().to_ascii_uppercase();
    if clean.is_empty() || clean == "NM" || clean == "NOMOD" || clean == "NONE" {
        return Ok(vec![]);
    }
    let mut tokens = Vec::new();
    for part in clean.split([',', ' ', '+', '|', '/']).filter(|s| !s.is_empty()) {
        if matches!(part, "HD" | "HR" | "DT" | "NC" | "NM") {
            if part != "NM" {
                tokens.push(part.to_string());
            }
        } else if part.len() % 2 == 0 && part.is_ascii() {
            for chunk in part.as_bytes().chunks_exact(2) {
                let s = std::str::from_utf8(chunk).unwrap_or("");
                match s {
                    "HD" | "HR" | "DT" | "NC" => tokens.push(s.to_string()),
                    "NM" => {}
                    _ => bail!("Неподдерживаемый мод «{s}». Доступны: HD, HR, DT, NC"),
                }
            }
        } else {
            bail!("Неподдерживаемый мод «{part}». Доступны: HD, HR, DT, NC");
        }
    }
    Ok(normalize_mods(&tokens))
}

pub fn build_parsed_mods(mods: &[String]) -> ParsedMods {
    let norm = normalize_mods(mods);
    if norm.is_empty() {
        return ParsedMods::from_legacy_and_lazer(0, false, Some(&[]));
    }
    let entries: Vec<LazerModEntry> = norm
        .into_iter()
        .map(|acronym| LazerModEntry {
            acronym,
            settings: HashMap::new(),
        })
        .collect();
    ParsedMods::from_legacy_and_lazer(0, false, Some(&entries))
}

pub fn mods_label(mods: &[String]) -> String {
    let norm = normalize_mods(mods);
    if norm.is_empty() {
        "NM".into()
    } else {
        norm.join("")
    }
}

pub fn config_file_path(cache_root: Option<&Path>) -> PathBuf {
    cache_root
        .map(Path::to_path_buf)
        .unwrap_or_else(default_cache_root)
        .join("app_config.json")
}

pub fn load_shared_config(cache_root: Option<&Path>) -> SharedAppConfig {
    let path = config_file_path(cache_root);
    if let Ok(raw) = std::fs::read_to_string(&path)
        && let Ok(cfg) = serde_json::from_str::<SharedAppConfig>(&raw)
    {
        return cfg;
    }
    SharedAppConfig::default()
}

pub fn save_shared_config(cache_root: Option<&Path>, cfg: &SharedAppConfig) -> Result<()> {
    let path = config_file_path(cache_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(cfg)?)?;
    Ok(())
}

pub fn clamp_even(v: u32) -> u32 {
    let c = v.max(2);
    if c % 2 == 1 { c + 1 } else { c }
}

pub fn parse_resolution(spec: &str) -> Result<(u32, u32)> {
    let s = spec.trim().to_ascii_lowercase();
    let dims = match s.as_str() {
        "144p" => (256, 144),
        "240p" => (426, 240),
        "360p" => (640, 360),
        "480p" => (854, 480),
        "720p" | "hd" => (1280, 720),
        "1080p" | "fhd" | "fullhd" => (1920, 1080),
        "2k" => (2048, 1152),
        "1440p" | "qhd" | "2kqhd" => (2560, 1440),
        "4k" | "2160p" | "uhd" => (3840, 2160),
        _ => {
            let (w_s, h_s) = s.split_once('x').ok_or_else(|| {
                anyhow!("Некорректное разрешение «{spec}». Например: 720p, 1080p, 2k, 1440p, 4k или 1920x1080")
            })?;
            let w: u32 = w_s.trim().parse().context("Некорректная ширина")?;
            let h: u32 = h_s.trim().parse().context("Некорректная высота")?;
            (w, h)
        }
    };
    Ok((clamp_even(dims.0), clamp_even(dims.1)))
}

pub fn resolution_label(w: u32, h: u32) -> String {
    if let Some((name, _, _)) = RES_PRESETS.iter().find(|&&(_, pw, ph)| pw == w && ph == h) {
        format!("{name} ({w}×{h})")
    } else {
        format!("{w}×{h}")
    }
}

pub fn resolution_short(w: u32, h: u32) -> String {
    if let Some((name, _, _)) = RES_PRESETS.iter().find(|&&(_, pw, ph)| pw == w && ph == h) {
        name.split_whitespace().next().unwrap_or(name).to_string()
    } else {
        format!("{w}×{h}")
    }
}

pub fn encoder_label(enc: VideoEncoderKind) -> &'static str {
    match enc {
        VideoEncoderKind::Auto => "Auto",
        VideoEncoderKind::Nvenc => "NVENC",
        VideoEncoderKind::Qsv => "QSV",
        VideoEncoderKind::Amf => "AMF",
        VideoEncoderKind::Libx264 => "libx264",
    }
}

pub fn cq_hint(cq: u32) -> &'static str {
    match cq {
        0 => "без потерь",
        1..=14 => "ультра",
        15..=18 => "высокое",
        19..=23 => "баланс",
        24..=28 => "компактно",
        _ => "минимальный вес",
    }
}

pub fn summary_line(cfg: &RenderConfig, mods: &[String]) -> String {
    let mod_tag = if mods.is_empty() {
        String::new()
    } else {
        format!(" · +{}", mods_label(mods))
    };
    format!(
        "{} · {} fps{mod_tag} · SSAA {}x · CQ {} · {} · Dim {}%",
        resolution_short(cfg.width, cfg.height),
        cfg.fps,
        cfg.ssaa_scale,
        cfg.video_cq,
        encoder_label(cfg.encoder),
        (cfg.background_dim * 100.0).round() as u32
    )
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum EncoderArg {
    Auto,
    Nvenc,
    Qsv,
    Amf,
    Libx264,
}

impl From<EncoderArg> for VideoEncoderKind {
    fn from(v: EncoderArg) -> Self {
        match v {
            EncoderArg::Auto => VideoEncoderKind::Auto,
            EncoderArg::Nvenc => VideoEncoderKind::Nvenc,
            EncoderArg::Qsv => VideoEncoderKind::Qsv,
            EncoderArg::Amf => VideoEncoderKind::Amf,
            EncoderArg::Libx264 => VideoEncoderKind::Libx264,
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct RenderSettingsArgs {
    /// Загрузить базовый RenderConfig из JSON-файла
    #[arg(long, value_name = "FILE")]
    pub config_json: Option<PathBuf>,

    /// Сохранить итоговый RenderConfig в JSON-файл перед запуском
    #[arg(long, value_name = "FILE")]
    pub save_config: Option<PathBuf>,

    /// Моды для автоплея (HD, HR, DT, NC, например HDDT или HD,HR,NC; NM — без модов)
    #[arg(long, value_name = "MODS")]
    pub mods: Option<String>,

    /// Разрешение (144p, 360p, 720p, 1080p, 2k, 1440p, 4k или WxH)
    #[arg(long, value_name = "RES")]
    pub resolution: Option<String>,

    /// Ширина видео в пикселях
    #[arg(short = 'W', long)]
    pub width: Option<u32>,

    /// Высота видео в пикселях
    #[arg(short = 'H', long)]
    pub height: Option<u32>,

    /// Частота кадров (1..480)
    #[arg(long)]
    pub fps: Option<u32>,

    /// Сглаживание SSAA: 1 (4x MSAA + Mipmaps) или 2 (4x MSAA + 2x SSAA)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=2))]
    pub ssaa: Option<u32>,

    /// H.264 энкодер
    #[arg(long, value_enum)]
    pub encoder: Option<EncoderArg>,

    /// Качество видео CQ/CRF (0 = без потерь, 16 = высокое, 28 = компактно)
    #[arg(long, alias = "crf", value_parser = clap::value_parser!(u32).range(0..=51))]
    pub cq: Option<u32>,

    /// Затемнение фона (0.0..1.0 или 0..100%)
    #[arg(long, alias = "background-dim")]
    pub dim: Option<f32>,

    /// Размер курсора (0.2..4.0)
    #[arg(long)]
    pub cursor_size: Option<f32>,

    /// Длительность экрана результатов в секундах (0 — выкл)
    #[arg(long)]
    pub end_screen: Option<f64>,

    /// Громкость музыки (0.0..1.0)
    #[arg(long)]
    pub music_volume: Option<f32>,

    /// Громкость хитсаундов (0.0..1.0)
    #[arg(long)]
    pub hitsound_volume: Option<f32>,

    /// Показывать счётчик PP
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_pp")]
    pub pp: bool,
    /// Скрыть счётчик PP
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "pp")]
    pub no_pp: bool,

    /// Показывать Hit Error Meter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_hit_error")]
    pub hit_error: bool,
    /// Скрыть Hit Error Meter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "hit_error")]
    pub no_hit_error: bool,

    /// Показывать Key Counter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_key_counter")]
    pub key_counter: bool,
    /// Скрыть Key Counter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "key_counter")]
    pub no_key_counter: bool,

    /// Показывать Combo Bursts
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_combo_burst")]
    pub combo_burst: bool,
    /// Скрыть Combo Bursts
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "combo_burst")]
    pub no_combo_burst: bool,

    /// Показывать крестик при слайдербрейках
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_slider_break_cross")]
    pub slider_break_cross: bool,
    /// Скрыть крестик при слайдербрейках
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "slider_break_cross")]
    pub no_slider_break_cross: bool,

    /// Показывать видео и сториборд карты
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_video")]
    pub video: bool,
    /// Отключить видео и сториборд карты
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "video")]
    pub no_video: bool,

    /// Включить snaking-слайдеры
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_snaking_sliders")]
    pub snaking_sliders: bool,
    /// Отключить snaking-слайдеры
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "snaking_sliders")]
    pub no_snaking_sliders: bool,

    /// Включить hit lighting
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_hit_lighting")]
    pub hit_lighting: bool,
    /// Отключить hit lighting
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "hit_lighting")]
    pub no_hit_lighting: bool,

    /// Включить анимации попадания по нотам и слайдерам
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_hit_animations")]
    pub hit_animations: bool,
    /// Отключить анимации попадания (ноты и слайдеры пропадают почти моментально)
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "hit_animations")]
    pub no_hit_animations: bool,

    /// Использовать только цвета комбо скина
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_ignore_beatmap_colors")]
    pub ignore_beatmap_colors: bool,
    /// Разрешить цвета комбо карты
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "ignore_beatmap_colors")]
    pub no_ignore_beatmap_colors: bool,

    /// Игнорировать хитсаунды карты
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_ignore_beatmap_hitsounds")]
    pub ignore_beatmap_hitsounds: bool,
    /// Разрешить хитсаунды карты
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "ignore_beatmap_hitsounds")]
    pub no_ignore_beatmap_hitsounds: bool,
}

fn resolve_bool(enable: bool, disable: bool, current: bool) -> bool {
    if enable {
        true
    } else if disable {
        false
    } else {
        current
    }
}

impl RenderSettingsArgs {
    pub fn apply_to(&self, base: &RenderConfig) -> Result<RenderConfig> {
        let mut cfg = if let Some(ref p) = self.config_json {
            let raw = std::fs::read_to_string(p)
                .with_context(|| format!("Не удалось прочитать {}", p.display()))?;
            serde_json::from_str::<RenderConfig>(&raw)
                .with_context(|| format!("Некорректный JSON настроек в {}", p.display()))?
        } else {
            base.clone()
        };

        if let Some(ref res) = self.resolution {
            let (w, h) = parse_resolution(res)?;
            cfg.width = w;
            cfg.height = h;
        }
        if let Some(w) = self.width {
            cfg.width = clamp_even(w);
        }
        if let Some(h) = self.height {
            cfg.height = clamp_even(h);
        }
        if let Some(fps) = self.fps {
            cfg.fps = fps.clamp(1, 480);
        }
        if let Some(ssaa) = self.ssaa {
            cfg.ssaa_scale = ssaa.clamp(1, 2);
        }
        if let Some(enc) = self.encoder {
            cfg.encoder = enc.into();
        }
        if let Some(cq) = self.cq {
            cfg.video_cq = cq.min(51);
        }
        if let Some(dim) = self.dim {
            let norm = if dim > 1.0 { dim / 100.0 } else { dim };
            cfg.background_dim = norm.clamp(0.0, 1.0);
        }
        if let Some(cs) = self.cursor_size {
            cfg.cursor_size = cs.clamp(0.2, 4.0);
        }
        if let Some(es) = self.end_screen {
            cfg.end_screen_seconds = es.clamp(0.0, 30.0);
        }
        if let Some(mv) = self.music_volume {
            cfg.music_volume = mv.clamp(0.0, 1.0);
        }
        if let Some(hv) = self.hitsound_volume {
            cfg.hitsound_volume = hv.clamp(0.0, 1.0);
        }

        cfg.show_pp_counter = resolve_bool(self.pp, self.no_pp, cfg.show_pp_counter);
        cfg.show_hit_error_meter =
            resolve_bool(self.hit_error, self.no_hit_error, cfg.show_hit_error_meter);
        cfg.show_key_counter =
            resolve_bool(self.key_counter, self.no_key_counter, cfg.show_key_counter);
        cfg.show_combo_burst =
            resolve_bool(self.combo_burst, self.no_combo_burst, cfg.show_combo_burst);
        cfg.show_slider_break_cross = resolve_bool(
            self.slider_break_cross,
            self.no_slider_break_cross,
            cfg.show_slider_break_cross,
        );
        cfg.show_beatmap_video =
            resolve_bool(self.video, self.no_video, cfg.show_beatmap_video);
        cfg.snaking_sliders = resolve_bool(
            self.snaking_sliders,
            self.no_snaking_sliders,
            cfg.snaking_sliders,
        );
        cfg.hit_lighting =
            resolve_bool(self.hit_lighting, self.no_hit_lighting, cfg.hit_lighting);
        cfg.hit_animations = resolve_bool(
            self.hit_animations,
            self.no_hit_animations,
            cfg.hit_animations,
        );
        cfg.ignore_beatmap_combo_colours = resolve_bool(
            self.ignore_beatmap_colors,
            self.no_ignore_beatmap_colors,
            cfg.ignore_beatmap_combo_colours,
        );
        cfg.ignore_beatmap_hitsounds = resolve_bool(
            self.ignore_beatmap_hitsounds,
            self.no_ignore_beatmap_hitsounds,
            cfg.ignore_beatmap_hitsounds,
        );

        if let Some(ref save_p) = self.save_config {
            if let Some(parent) = save_p.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(save_p, serde_json::to_string_pretty(&cfg)?)?;
        }

        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_presets_and_even_clamping() {
        assert_eq!(parse_resolution("144p").unwrap(), (256, 144));
        assert_eq!(parse_resolution("720p").unwrap(), (1280, 720));
        assert_eq!(parse_resolution("1080p").unwrap(), (1920, 1080));
        assert_eq!(parse_resolution("2k").unwrap(), (2048, 1152));
        assert_eq!(parse_resolution("1440p").unwrap(), (2560, 1440));
        assert_eq!(parse_resolution("4k").unwrap(), (3840, 2160));
        assert_eq!(parse_resolution("1921x1081").unwrap(), (1922, 1082));
    }

    #[test]
    fn shared_config_roundtrip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut cfg = SharedAppConfig {
            last_username: "ttfotg".into(),
            ..Default::default()
        };
        cfg.render.fps = 144;
        cfg.render.video_cq = 14;
        cfg.render.show_pp_counter = false;
        save_shared_config(Some(dir.path()), &cfg)?;
        let loaded = load_shared_config(Some(dir.path()));
        assert_eq!(loaded.last_username, "ttfotg");
        assert_eq!(loaded.render.fps, 144);
        assert_eq!(loaded.render.video_cq, 14);
        assert!(!loaded.render.show_pp_counter);
        Ok(())
    }

    #[test]
    fn parse_and_build_supported_mods() {
        assert_eq!(parse_mods_spec("HDDT").unwrap(), vec!["HD", "DT"]);
        assert_eq!(parse_mods_spec("hr, hd, nc").unwrap(), vec!["HD", "HR", "NC"]);
        assert_eq!(parse_mods_spec("DTNC").unwrap(), vec!["NC"]);
        assert!(parse_mods_spec("NM").unwrap().is_empty());
        assert!(parse_mods_spec("EZ").is_err());

        let m = build_parsed_mods(&["HD".into(), "HR".into(), "NC".into()]);
        assert!(m.hidden);
        assert!(m.hard_rock);
        assert!(m.nightcore);
        assert!(m.double_time);
        assert!((m.clock_rate - 1.5).abs() < 1e-6);
        assert_eq!(m.rate_pitch_and_tempo(), (1.5, 1.0));

        let dt = build_parsed_mods(&["DT".into()]);
        assert!(dt.double_time);
        assert!(!dt.nightcore);
        assert_eq!(dt.rate_pitch_and_tempo(), (1.0, 1.5));
    }
}
