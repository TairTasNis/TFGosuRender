use anyhow::{Context, Result, anyhow, bail};
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use osu_renderer_core::beatmap::ProcessedBeatmap;
use osu_renderer_core::encoder::{VideoEncoderKind, probe_ffmpeg_encoders};
use osu_renderer_core::mirrors::{default_cache_root, ensure_beatmap_for_md5};
use osu_renderer_core::osu_web::{
    OnlineReplayScore, browser_score_download_url, build_oauth_authorize_url,
    download_online_replay_with_token, fetch_client_credentials_token, find_local_osr_for_score,
    lookup_user_replays_for_mode, open_url_in_browser, refresh_oauth_token,
    wait_for_downloaded_osr, wait_for_oauth_callback_and_exchange,
};
use osu_renderer_core::renderer::{
    ManiaJudgementVisibility, ManiaScrollDirection, RenderConfig, RenderProgress, ReplayRenderer,
};
use osu_renderer_core::replay::ParsedReplay;
use osu_renderer_core::simulation::{SimulationResult, simulate_replay};
use osu_renderer_core::skin::{
    BUILTIN_ARGON_PRO_SKIN_ID, BUILTIN_ARGON_SKIN_ID, BUILTIN_CLASSIC_SKIN_ID, DEFAULT_SKIN_PATH,
    SkinPackage,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

#[derive(Parser)]
#[command(
    name = "tfgosu-cli",
    version,
    about = "TFGosu Renderer CLI — GPU (wgpu 4x MSAA + 2x SSAA) osu!standard & osu!mania replay video & preview renderer"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Render an .osr replay or online user score into an H.264 .mp4 video
    Render {
        #[command(flatten)]
        source: ReplaySourceArgs,
        #[command(flatten)]
        render: RenderSettingsArgs,
        /// Output .mp4 file path (auto-named in --output-dir if omitted)
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Output directory when --output is not specified
        #[arg(long, value_name = "DIR")]
        output_dir: Option<PathBuf>,
        /// Print machine-readable JSON summary to stdout
        #[arg(long)]
        json: bool,
        /// Suppress interactive terminal progress output
        #[arg(short, long)]
        quiet: bool,
    },

    /// Render a single gameplay or end-screen frame as a .png image
    Preview {
        #[command(flatten)]
        source: ReplaySourceArgs,
        #[command(flatten)]
        render: RenderSettingsArgs,
        /// Output .png file path
        #[arg(short, long, value_name = "FILE", default_value = "preview.png")]
        output: PathBuf,
        /// Render timestamp in beatmap milliseconds
        #[arg(long)]
        time_ms: Option<f64>,
        /// Render timestamp as gameplay progress [0.0..1.0] (used when --time-ms is omitted)
        #[arg(long, default_value_t = 0.35)]
        progress: f64,
        /// Render the 5-second end screen instead of gameplay
        #[arg(long = "end-screen-frame")]
        end_screen_frame: bool,
    },

    /// Lookup available replays on an osu! user profile
    Lookup {
        /// osu! username or user ID
        #[arg(short, long)]
        user: String,
        /// Game mode (osu or mania)
        #[arg(short, long, value_enum, default_value_t = GameModeArg::Osu)]
        mode: GameModeArg,
        /// Score category filter
        #[arg(short, long, value_enum, default_value_t = ScoreCategory::All)]
        category: ScoreCategory,
        /// Maximum number of scores to display
        #[arg(short = 'n', long, default_value_t = 25)]
        limit: usize,
        /// Additional local folders to scan for existing .osr files
        #[arg(long = "scan-dir", value_name = "DIR")]
        scan_dirs: Vec<PathBuf>,
        /// Output JSON instead of a formatted table
        #[arg(long)]
        json: bool,
    },

    /// Parse and simulate an .osr replay (and beatmap/PP calculation) without rendering video
    Inspect {
        #[command(flatten)]
        source: ReplaySourceArgs,
        /// Skip beatmap download/simulation and only parse the .osr header/frames
        #[arg(long)]
        no_beatmap: bool,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },

    /// Inspect an .osk archive or skin folder (HUD layout, colours, prefixes, features)
    SkinInfo {
        /// Path to .osk archive or skin folder (or "builtin" / "argon")
        #[arg(value_name = "SKIN")]
        skin: Option<String>,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },

    /// Discover local .osk and folder skins
    Skins {
        /// Extra directory to scan for skins
        #[arg(long = "dir", value_name = "DIR")]
        extra_dirs: Vec<PathBuf>,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },

    /// Probe FFmpeg and available H.264 encoders (NVENC, QSV, AMF, libx264)
    Encoders {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },

    /// Authenticate with osu! OAuth2 and store the token for GUI + CLI reuse
    Oauth {
        /// osu! OAuth Client ID
        #[arg(long)]
        client_id: String,
        /// osu! OAuth Client Secret
        #[arg(long)]
        client_secret: String,
        /// Local callback port (must match http://127.0.0.1:<PORT>/callback in osu! settings)
        #[arg(long, default_value_t = 39812)]
        port: u16,
        /// Use client_credentials grant (no browser login needed, public scope)
        #[arg(long)]
        client_credentials: bool,
        /// Do not open the browser automatically; print the authorize URL instead
        #[arg(long)]
        no_browser: bool,
        /// Cache directory containing app_config.json
        #[arg(long, value_name = "DIR")]
        cache_dir: Option<PathBuf>,
    },

    /// Print the default RenderConfig JSON template
    DefaultConfig,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum GameModeArg {
    Osu,
    Mania,
}

impl GameModeArg {
    fn as_api_str(self) -> &'static str {
        match self {
            GameModeArg::Osu => "osu",
            GameModeArg::Mania => "mania",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ManiaScrollDirArg {
    Skin,
    Down,
    Up,
}

impl From<ManiaScrollDirArg> for ManiaScrollDirection {
    fn from(v: ManiaScrollDirArg) -> Self {
        match v {
            ManiaScrollDirArg::Skin => ManiaScrollDirection::SkinDefault,
            ManiaScrollDirArg::Down => ManiaScrollDirection::Down,
            ManiaScrollDirArg::Up => ManiaScrollDirection::Up,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ManiaJudgementVisArg {
    Skin,
    All,
    HideMax,
    HideMax300,
}

impl From<ManiaJudgementVisArg> for ManiaJudgementVisibility {
    fn from(v: ManiaJudgementVisArg) -> Self {
        match v {
            ManiaJudgementVisArg::Skin => ManiaJudgementVisibility::SkinDefault,
            ManiaJudgementVisArg::All => ManiaJudgementVisibility::ShowAll,
            ManiaJudgementVisArg::HideMax => ManiaJudgementVisibility::HideMaxOnly,
            ManiaJudgementVisArg::HideMax300 => ManiaJudgementVisibility::HideMaxAnd300,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ScoreCategory {
    All,
    Best,
    Recent,
    Pinned,
    Firsts,
}

impl ScoreCategory {
    fn matches(self, cat: &str) -> bool {
        match self {
            ScoreCategory::All => true,
            ScoreCategory::Best => cat.eq_ignore_ascii_case("best"),
            ScoreCategory::Recent => cat.eq_ignore_ascii_case("recent"),
            ScoreCategory::Pinned => cat.eq_ignore_ascii_case("pinned"),
            ScoreCategory::Firsts => cat.eq_ignore_ascii_case("firsts"),
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum EncoderArg {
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

#[derive(Args, Debug, Clone)]
struct ReplaySourceArgs {
    /// Local .osr replay file path (positional shortcut)
    #[arg(value_name = "REPLAY_OSR")]
    positional_replay: Option<PathBuf>,

    /// Local .osr replay file path
    #[arg(short, long, value_name = "FILE")]
    replay: Option<PathBuf>,

    /// osu! username or user ID to look up scores from
    #[arg(short, long)]
    user: Option<String>,

    /// Game mode when looking up online scores (--user)
    #[arg(long, value_enum, default_value_t = GameModeArg::Osu)]
    mode: GameModeArg,

    /// Specific online score ID to load/download (used with --user or directly)
    #[arg(long)]
    score_id: Option<u64>,

    /// 1-based index of score from user's profile (requires --user, e.g. --best 1)
    #[arg(long, value_name = "INDEX")]
    best: Option<usize>,

    /// Category filter when using --best
    #[arg(long, value_enum, default_value_t = ScoreCategory::Best)]
    category: ScoreCategory,

    /// Optional beatmapset ID hint for mirror download
    #[arg(long)]
    beatmapset_id: Option<u64>,

    /// Use an explicit local .osu beatmap file instead of downloading from mirrors
    #[arg(long, value_name = "FILE")]
    osu_file: Option<PathBuf>,

    /// Custom cache root directory for beatmaps, replays and app_config.json
    #[arg(long, value_name = "DIR")]
    cache_dir: Option<PathBuf>,

    /// Extra folder(s) to scan for existing .osr files
    #[arg(long = "scan-dir", value_name = "DIR")]
    scan_dirs: Vec<PathBuf>,

    /// osu! API v2 OAuth access token (overrides saved token)
    #[arg(long, env = "OSU_OAUTH_TOKEN")]
    oauth_token: Option<String>,

    /// osu! OAuth Client ID (for client_credentials or refresh fallback)
    #[arg(long, env = "OSU_CLIENT_ID")]
    client_id: Option<String>,

    /// osu! OAuth Client Secret
    #[arg(long, env = "OSU_CLIENT_SECRET")]
    client_secret: Option<String>,

    /// If no OAuth token is present, open osu.ppy.sh/scores/<id>/download in the default browser and watch Downloads
    #[arg(long)]
    browser_download: bool,
}

#[derive(Args, Debug, Clone)]
struct RenderSettingsArgs {
    /// Load base RenderConfig from a JSON file before applying CLI flags
    #[arg(long, value_name = "FILE")]
    config_json: Option<PathBuf>,

    /// Save effective RenderConfig to a JSON file before running
    #[arg(long, value_name = "FILE")]
    save_config: Option<PathBuf>,

    /// Skin .osk archive, skin folder, or "builtin" / "argon"
    #[arg(short, long, value_name = "SKIN")]
    skin: Option<String>,

    /// Resolution preset (144p, 360p, 720p, 1080p, 2k, 1440p) or WxH (e.g. 1920x1080)
    #[arg(long, value_name = "RES")]
    resolution: Option<String>,

    /// Output video width in pixels (clamped even)
    #[arg(short = 'W', long)]
    width: Option<u32>,

    /// Output video height in pixels (clamped even)
    #[arg(short = 'H', long)]
    height: Option<u32>,

    /// Video frame rate (1..480)
    #[arg(long)]
    fps: Option<u32>,

    /// Supersampling anti-aliasing scale: 1 (4x MSAA + Mipmaps) or 2 (4x MSAA + 2x SSAA)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=2))]
    ssaa: Option<u32>,

    /// H.264 encoder backend
    #[arg(long, value_enum)]
    encoder: Option<EncoderArg>,

    /// Video quality CQ/CRF (0 = lossless, 16 = high quality, 28 = small file)
    #[arg(long, alias = "crf", value_parser = clap::value_parser!(u32).range(0..=51))]
    cq: Option<u32>,

    /// Background dim (0.0..1.0 or 0..100%)
    #[arg(long, alias = "background-dim")]
    dim: Option<f32>,

    /// Cursor scale multiplier (0.2..4.0)
    #[arg(long)]
    cursor_size: Option<f32>,

    /// End screen duration in seconds (0 disables end screen)
    #[arg(long)]
    end_screen: Option<f64>,

    /// Beatmap music volume (0.0..1.0)
    #[arg(long)]
    music_volume: Option<f32>,

    /// Hitsounds and applause volume (0.0..1.0)
    #[arg(long)]
    hitsound_volume: Option<f32>,

    /// Enable live + end-screen PP counter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_pp")]
    pp: bool,
    /// Disable PP counter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "pp")]
    no_pp: bool,

    /// Enable hit error meter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_hit_error")]
    hit_error: bool,
    /// Disable hit error meter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "hit_error")]
    no_hit_error: bool,

    /// Enable key counter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_key_counter")]
    key_counter: bool,
    /// Disable key counter
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "key_counter")]
    no_key_counter: bool,

    /// Enable combo bursts
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_combo_burst")]
    combo_burst: bool,
    /// Disable combo bursts
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "combo_burst")]
    no_combo_burst: bool,

    /// Show sliderbreak cross markers
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_slider_break_cross")]
    slider_break_cross: bool,
    /// Hide sliderbreak cross markers
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "slider_break_cross")]
    no_slider_break_cross: bool,

    /// Show beatmap video and storyboard animations when present
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_video")]
    video: bool,
    /// Disable beatmap video and storyboard animations
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "video")]
    no_video: bool,

    /// Enable snaking sliders
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_snaking_sliders")]
    snaking_sliders: bool,
    /// Disable snaking sliders
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "snaking_sliders")]
    no_snaking_sliders: bool,

    /// Enable hit lighting glow
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_hit_lighting")]
    hit_lighting: bool,
    /// Disable hit lighting glow
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "hit_lighting")]
    no_hit_lighting: bool,

    /// Force skin combo colours (ignore beatmap custom combo colours)
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_ignore_beatmap_colors")]
    ignore_beatmap_colors: bool,
    /// Allow beatmap custom combo colours
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "ignore_beatmap_colors")]
    no_ignore_beatmap_colors: bool,

    /// Force skin hitsounds (ignore beatmap custom hitsound files)
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_ignore_beatmap_hitsounds")]
    ignore_beatmap_hitsounds: bool,
    /// Allow beatmap custom hitsounds
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "ignore_beatmap_hitsounds")]
    no_ignore_beatmap_hitsounds: bool,

    /// [osu!mania] Scroll speed (1.0..40.0, osu!lazer scale where 8 = 1435ms)
    #[arg(long)]
    scroll_speed: Option<f32>,

    /// [osu!mania] Use scroll speed from replay mods when present
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_auto_scroll_speed")]
    auto_scroll_speed: bool,
    /// [osu!mania] Always use --scroll-speed even if replay mods contain a speed setting
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "auto_scroll_speed")]
    no_auto_scroll_speed: bool,

    /// [osu!mania] Scroll direction override (skin, down, up)
    #[arg(long, value_enum)]
    scroll_direction: Option<ManiaScrollDirArg>,

    /// [osu!mania] Constant scroll speed (ignore SV multipliers)
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_constant_speed")]
    constant_speed: bool,
    /// [osu!mania] Enable SV scroll multipliers from beatmap
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "constant_speed")]
    no_constant_speed: bool,

    /// [osu!mania] Show measure barlines
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_barlines")]
    barlines: bool,
    /// [osu!mania] Hide measure barlines
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "barlines")]
    no_barlines: bool,

    /// [osu!mania] Judgement visibility policy (skin, all, hide-max, hide-max300)
    #[arg(long, value_enum)]
    judgement_visibility: Option<ManiaJudgementVisArg>,

    /// [osu!mania] Colour notes by rhythm snap (1/1, 1/2, 1/3, 1/4...)
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "no_timing_colors")]
    timing_colors: bool,
    /// [osu!mania] Use skin column colours instead of rhythm snap colours
    #[arg(long, action = ArgAction::SetTrue, overrides_with = "timing_colors")]
    no_timing_colors: bool,

    /// [osu!mania] Horizontal stage X offset in 768p virtual pixels (-400..+400)
    #[arg(long, allow_hyphen_values = true)]
    stage_offset_x: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SharedAppConfig {
    #[serde(default)]
    oauth_client_id: String,
    #[serde(default)]
    oauth_client_secret: String,
    #[serde(default)]
    oauth_access_token: String,
    #[serde(default)]
    oauth_refresh_token: String,
    #[serde(default)]
    last_username: String,
    #[serde(default)]
    selected_skin_path: String,
    #[serde(default)]
    scan_dirs: Vec<String>,
    #[serde(default)]
    skin_dirs: Vec<String>,
    #[serde(default)]
    output_dir: String,
}

fn config_file_path(cache_root: Option<&Path>) -> PathBuf {
    cache_root
        .map(Path::to_path_buf)
        .unwrap_or_else(default_cache_root)
        .join("app_config.json")
}

fn load_shared_config(cache_root: Option<&Path>) -> SharedAppConfig {
    let p = config_file_path(cache_root);
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Ok(cfg) = serde_json::from_str::<SharedAppConfig>(&raw) {
            return cfg;
        }
    }
    SharedAppConfig::default()
}

fn save_shared_config(cache_root: Option<&Path>, cfg: &SharedAppConfig) -> Result<()> {
    let p = config_file_path(cache_root);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(p, serde_json::to_string_pretty(cfg)?)?;
    Ok(())
}

fn resolve_bool_override(enable: bool, disable: bool, current: bool) -> bool {
    if enable {
        true
    } else if disable {
        false
    } else {
        current
    }
}

fn clamp_even(v: u32) -> u32 {
    let c = v.max(2);
    if c % 2 == 1 { c + 1 } else { c }
}

fn parse_resolution(spec: &str) -> Result<(u32, u32)> {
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
            let (w_s, h_s) = s
                .split_once('x')
                .ok_or_else(|| anyhow!("Invalid resolution '{spec}'. Use e.g. 144p, 720p, 1080p, 2k, 1440p, or 1920x1080"))?;
            let w: u32 = w_s.trim().parse().context("Invalid width in resolution")?;
            let h: u32 = h_s.trim().parse().context("Invalid height in resolution")?;
            (w, h)
        }
    };
    Ok((clamp_even(dims.0), clamp_even(dims.1)))
}

impl RenderSettingsArgs {
    fn to_render_config(&self) -> Result<RenderConfig> {
        let mut cfg = if let Some(ref p) = self.config_json {
            let raw = std::fs::read_to_string(p)
                .with_context(|| format!("Failed to read config JSON {}", p.display()))?;
            serde_json::from_str::<RenderConfig>(&raw)
                .with_context(|| format!("Invalid RenderConfig JSON in {}", p.display()))?
        } else {
            RenderConfig::default()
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
            cfg.end_screen_seconds = es.max(0.0);
        }
        if let Some(mv) = self.music_volume {
            cfg.music_volume = mv.clamp(0.0, 1.0);
        }
        if let Some(hv) = self.hitsound_volume {
            cfg.hitsound_volume = hv.clamp(0.0, 1.0);
        }

        cfg.show_pp_counter = resolve_bool_override(self.pp, self.no_pp, cfg.show_pp_counter);
        cfg.show_hit_error_meter =
            resolve_bool_override(self.hit_error, self.no_hit_error, cfg.show_hit_error_meter);
        cfg.show_key_counter =
            resolve_bool_override(self.key_counter, self.no_key_counter, cfg.show_key_counter);
        cfg.show_combo_burst =
            resolve_bool_override(self.combo_burst, self.no_combo_burst, cfg.show_combo_burst);
        cfg.show_slider_break_cross = resolve_bool_override(
            self.slider_break_cross,
            self.no_slider_break_cross,
            cfg.show_slider_break_cross,
        );
        cfg.show_beatmap_video =
            resolve_bool_override(self.video, self.no_video, cfg.show_beatmap_video);
        cfg.snaking_sliders = resolve_bool_override(
            self.snaking_sliders,
            self.no_snaking_sliders,
            cfg.snaking_sliders,
        );
        cfg.hit_lighting =
            resolve_bool_override(self.hit_lighting, self.no_hit_lighting, cfg.hit_lighting);
        cfg.ignore_beatmap_combo_colours = resolve_bool_override(
            self.ignore_beatmap_colors,
            self.no_ignore_beatmap_colors,
            cfg.ignore_beatmap_combo_colours,
        );
        cfg.ignore_beatmap_hitsounds = resolve_bool_override(
            self.ignore_beatmap_hitsounds,
            self.no_ignore_beatmap_hitsounds,
            cfg.ignore_beatmap_hitsounds,
        );

        if let Some(sp) = self.scroll_speed {
            cfg.mania_scroll_speed = sp.clamp(1.0, 40.0);
        }
        cfg.mania_auto_scroll_speed = resolve_bool_override(
            self.auto_scroll_speed,
            self.no_auto_scroll_speed,
            cfg.mania_auto_scroll_speed,
        );
        if let Some(dir) = self.scroll_direction {
            cfg.mania_scroll_direction = dir.into();
        }
        cfg.mania_constant_speed = resolve_bool_override(
            self.constant_speed,
            self.no_constant_speed,
            cfg.mania_constant_speed,
        );
        cfg.mania_show_barlines = resolve_bool_override(
            self.barlines,
            self.no_barlines,
            cfg.mania_show_barlines,
        );
        if let Some(jv) = self.judgement_visibility {
            cfg.mania_judgement_visibility = jv.into();
        }
        cfg.mania_timing_based_note_colouring = resolve_bool_override(
            self.timing_colors,
            self.no_timing_colors,
            cfg.mania_timing_based_note_colouring,
        );
        if let Some(ox) = self.stage_offset_x {
            cfg.mania_stage_offset_x = ox.clamp(-400.0, 400.0);
        }

        if let Some(ref save_p) = self.save_config {
            if let Some(parent) = save_p.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            std::fs::write(save_p, serde_json::to_string_pretty(&cfg)?)?;
        }
        Ok(cfg)
    }
}

fn load_skin(skin_arg: Option<&str>, cache_root: Option<&Path>) -> Result<SkinPackage> {
    if let Some(spec) = skin_arg {
        let trimmed = spec.trim();
        if trimmed.eq_ignore_ascii_case("builtin") || trimmed.eq_ignore_ascii_case("argon") {
            return Ok(SkinPackage::builtin_argon());
        }
        if trimmed.eq_ignore_ascii_case("argon-pro") || trimmed.eq_ignore_ascii_case("argon_pro") {
            return Ok(SkinPackage::builtin_argon_pro());
        }
        if trimmed.eq_ignore_ascii_case("classic")
            || trimmed.eq_ignore_ascii_case("default-legacy")
            || trimmed.eq_ignore_ascii_case("legacy")
        {
            return Ok(SkinPackage::builtin_classic());
        }
        return SkinPackage::load(trimmed);
    }

    let app_cfg = load_shared_config(cache_root);
    if !app_cfg.selected_skin_path.is_empty()
        && (matches!(
            app_cfg.selected_skin_path.as_str(),
            BUILTIN_CLASSIC_SKIN_ID | BUILTIN_ARGON_SKIN_ID | BUILTIN_ARGON_PRO_SKIN_ID
        ) || Path::new(&app_cfg.selected_skin_path).exists())
    {
        if let Ok(s) = SkinPackage::load(&app_cfg.selected_skin_path) {
            return Ok(s);
        }
    }
    if Path::new(DEFAULT_SKIN_PATH).exists() {
        return SkinPackage::load(DEFAULT_SKIN_PATH);
    }
    Ok(SkinPackage::builtin_classic())
}

struct PreparedCliSession {
    osr_path: PathBuf,
    replay: ParsedReplay,
    osu_file_path: PathBuf,
    beatmap_dir: PathBuf,
    beatmap: ProcessedBeatmap,
    sim: SimulationResult,
}

fn resolve_replay_path(source: &ReplaySourceArgs) -> Result<(PathBuf, Option<u64>)> {
    if let Some(p) = source.replay.as_ref().or(source.positional_replay.as_ref()) {
        if !p.is_file() {
            bail!("Replay file not found: {}", p.display());
        }
        return Ok((p.clone(), source.beatmapset_id));
    }

    let cache_root = source.cache_dir.as_deref();
    let mut app_cfg = load_shared_config(cache_root);
    let mut scan_dirs: Vec<PathBuf> = app_cfg.scan_dirs.iter().map(PathBuf::from).collect();
    scan_dirs.extend(source.scan_dirs.iter().cloned());

    let mut chosen_score: Option<OnlineReplayScore> = None;
    let mode_str = source.mode.as_api_str();
    let target_score_id = if let Some(sid) = source.score_id {
        if let Some(ref user) = source.user {
            if let Ok(profile) = lookup_user_replays_for_mode(user, mode_str, &scan_dirs) {
                chosen_score = profile.scores.into_iter().find(|s| s.score_id == sid);
            }
        }
        sid
    } else if let Some(ref user) = source.user {
        let profile = lookup_user_replays_for_mode(user, mode_str, &scan_dirs)?;
        let filtered: Vec<OnlineReplayScore> = profile
            .scores
            .into_iter()
            .filter(|s| source.category.matches(&s.category))
            .collect();
        let rank_idx = source.best.unwrap_or(1).max(1) - 1;
        let sc = filtered.get(rank_idx).cloned().ok_or_else(|| {
            anyhow!(
                "No replay score at index {} in category {:?} for user {}",
                rank_idx + 1,
                source.category,
                profile.username
            )
        })?;
        let sid = sc.score_id;
        chosen_score = Some(sc);
        sid
    } else {
        bail!(
            "Specify a replay file (--replay / positional arg), --user <NAME>, or --score-id <ID>"
        );
    };

    let bms_hint = source
        .beatmapset_id
        .or_else(|| chosen_score.as_ref().map(|s| s.beatmapset_id).filter(|&id| id > 0));

    if let Some(lp) = chosen_score
        .as_ref()
        .and_then(|s| s.local_osr_path.as_ref())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| find_local_osr_for_score(target_score_id, &scan_dirs))
    {
        return Ok((lp, bms_hint));
    }

    let token = source
        .oauth_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(app_cfg.oauth_access_token.trim())
        .to_string();
    let cid = source
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(app_cfg.oauth_client_id.trim())
        .to_string();
    let csec = source
        .client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(app_cfg.oauth_client_secret.trim())
        .to_string();

    if !token.is_empty() {
        match download_online_replay_with_token(&token, target_score_id, cache_root) {
            Ok(p) => return Ok((p, bms_hint)),
            Err(e) if e.to_string().starts_with("UNAUTHORIZED:") => {
                if !cid.is_empty() && !csec.is_empty() && !app_cfg.oauth_refresh_token.is_empty() {
                    if let Ok(tok) =
                        refresh_oauth_token(&cid, &csec, &app_cfg.oauth_refresh_token)
                    {
                        app_cfg.oauth_access_token = tok.access_token.clone();
                        if let Some(rt) = tok.refresh_token {
                            app_cfg.oauth_refresh_token = rt;
                        }
                        let _ = save_shared_config(cache_root, &app_cfg);
                        if let Ok(p) = download_online_replay_with_token(
                            &app_cfg.oauth_access_token,
                            target_score_id,
                            cache_root,
                        ) {
                            return Ok((p, bms_hint));
                        }
                    }
                }
            }
            Err(e) => return Err(e),
        }
    }

    if !cid.is_empty() && !csec.is_empty() {
        let tok = fetch_client_credentials_token(&cid, &csec)?;
        app_cfg.oauth_client_id = cid;
        app_cfg.oauth_client_secret = csec;
        app_cfg.oauth_access_token = tok.access_token.clone();
        let _ = save_shared_config(cache_root, &app_cfg);
        let p = download_online_replay_with_token(&tok.access_token, target_score_id, cache_root)?;
        return Ok((p, bms_hint));
    }

    if source.browser_download {
        let started_at = SystemTime::now();
        let url = browser_score_download_url(target_score_id);
        eprintln!("Opening browser for {url} (waiting up to 30s for .osr in Downloads)...");
        open_url_in_browser(&url)?;
        if let Some(p) =
            wait_for_downloaded_osr(target_score_id, &scan_dirs, started_at, Duration::from_secs(30))
        {
            return Ok((p, bms_hint));
        }
        bail!("Timed out waiting for browser download of score #{target_score_id}");
    }

    bail!(
        "Score #{target_score_id} was not found locally and no OAuth token/credentials are configured. Run `tfgosu-cli oauth`, pass --oauth-token / --client-id + --client-secret, or pass --browser-download."
    )
}

fn prepare_cli_session(source: &ReplaySourceArgs) -> Result<PreparedCliSession> {
    let (osr_path, bms_hint) = resolve_replay_path(source)?;
    let replay = ParsedReplay::from_file(&osr_path)?;
    if replay.mode != 0 && replay.mode != 3 {
        bail!(
            "Only osu!standard (mode 0) and osu!mania (mode 3) replays are supported (got mode {})",
            replay.mode
        );
    }

    let (osu_file_path, beatmap_dir) = if let Some(ref local_osu) = source.osu_file {
        if !local_osu.is_file() {
            bail!("Beatmap file not found: {}", local_osu.display());
        }
        let dir = local_osu
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        (local_osu.clone(), dir)
    } else {
        let resolved =
            ensure_beatmap_for_md5(&replay.beatmap_md5, bms_hint, source.cache_dir.as_deref())?;
        (resolved.osu_file_path, resolved.beatmap_dir)
    };

    let beatmap =
        ProcessedBeatmap::from_osu_file_for_mode(&osu_file_path, &replay.mods, Some(replay.mode))?;
    let sim = simulate_replay(&beatmap, &replay);
    Ok(PreparedCliSession {
        osr_path,
        replay,
        osu_file_path,
        beatmap_dir,
        beatmap,
        sim,
    })
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect()
}

fn default_output_mp4(
    sess: &PreparedCliSession,
    output_dir: Option<&Path>,
) -> PathBuf {
    let base_dir = output_dir
        .map(Path::to_path_buf)
        .or_else(|| {
            directories::UserDirs::new()
                .and_then(|u| u.video_dir().map(|v| v.join("TFGosuRenderer")))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    let raw = format!(
        "[{}] {} - {} [{}].mp4",
        sess.replay.player_name, sess.beatmap.artist, sess.beatmap.title, sess.beatmap.version
    );
    base_dir.join(sanitize_filename(&raw))
}

fn collect_skin_entries(extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let app_cfg = load_shared_config(None);
    dirs.extend(app_cfg.skin_dirs.iter().map(PathBuf::from));
    dirs.extend(extra_dirs.iter().cloned());
    if let Some(base) = directories::BaseDirs::new() {
        dirs.push(base.data_local_dir().join("osu!").join("Skins"));
        dirs.push(base.data_dir().join("osu").join("exports"));
    }
    dirs.push(default_cache_root().join("skins"));

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for d in dirs {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for ent in entries.flatten() {
            let p = ent.path();
            let is_osk = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("osk"))
                .unwrap_or(false);
            let is_dir_skin = p.is_dir()
                && (p.join("skin.ini").is_file() || p.join("skininfo.json").is_file());
            if is_osk || is_dir_skin {
                let key = p.to_string_lossy().to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(p);
                }
            }
        }
    }
    out
}

fn cmd_render(
    source: ReplaySourceArgs,
    render: RenderSettingsArgs,
    output: Option<PathBuf>,
    output_dir: Option<PathBuf>,
    json_out: bool,
    quiet: bool,
) -> Result<()> {
    let cfg = render.to_render_config()?;
    let cache_root = source.cache_dir.as_deref();
    if !quiet {
        eprintln!("Loading replay and beatmap...");
    }
    let sess = prepare_cli_session(&source)?;
    let skin = load_skin(render.skin.as_deref(), cache_root)?;
    let skin_summary = skin.summary();

    let out_mp4 = output.unwrap_or_else(|| default_output_mp4(&sess, output_dir.as_deref()));
    if let Some(parent) = out_mp4.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let mut renderer = ReplayRenderer::new(&sess.beatmap, &sess.beatmap_dir, &skin, &cfg)?;
    if !quiet {
        eprintln!(
            "Map: {} - {} [{}] (AR {:.1}, CS {:.1}, OD {:.1}, SR {:.2}*)",
            sess.beatmap.artist,
            sess.beatmap.title,
            sess.beatmap.version,
            sess.beatmap.difficulty.ar,
            sess.beatmap.difficulty.cs,
            sess.beatmap.difficulty.od,
            sess.sim.final_stats.star_rating,
        );
        eprintln!(
            "Replay: {} | {} {:.2}% | {:.2}pp | Mods: {:?} | Skin: {}",
            sess.replay.player_name,
            sess.sim.final_stats.rank,
            sess.sim.final_stats.accuracy,
            sess.sim.final_stats.pp,
            sess.replay.mods.acronyms,
            skin_summary.name,
        );
        eprintln!(
            "Rendering {}x{} @ {}fps (SSAA {}x, GPU: {}) -> {}",
            cfg.width,
            cfg.height,
            cfg.fps,
            cfg.ssaa_scale,
            renderer.adapter_name(),
            out_mp4.display(),
        );
    }

    let t0 = Instant::now();
    let mut last_print = Instant::now() - Duration::from_secs(1);
    renderer.render_to_video_cancellable(
        &sess.beatmap,
        &sess.beatmap_dir,
        &sess.replay,
        &sess.sim,
        &skin,
        &cfg,
        &out_mp4,
        None,
        |p: RenderProgress| {
            if !quiet && (last_print.elapsed() >= Duration::from_millis(250) || p.current_frame == p.total_frames) {
                last_print = Instant::now();
                eprint!(
                    "\r[{}] {:5.1}% ({}/{}) @ {:5.1} fps | ETA {:5.1}s   ",
                    p.phase, p.percent, p.current_frame, p.total_frames, p.fps, p.eta_secs
                );
                let _ = std::io::stderr().flush();
            }
        },
    )?;
    let elapsed = t0.elapsed().as_secs_f64();
    if !quiet {
        eprintln!("\nDone in {elapsed:.2}s -> {}", out_mp4.display());
    }

    if json_out {
        let payload = serde_json::json!({
            "ok": true,
            "output_path": out_mp4.to_string_lossy(),
            "elapsed_seconds": elapsed,
            "gpu_adapter": renderer.adapter_name(),
            "config": cfg,
            "skin": skin_summary,
            "stats": {
                "player": sess.replay.player_name,
                "pp": sess.sim.final_stats.pp,
                "star_rating": sess.sim.final_stats.star_rating,
                "accuracy": sess.sim.final_stats.accuracy,
                "rank": sess.sim.final_stats.rank,
                "max_combo": sess.sim.final_stats.max_combo,
                "unstable_rate": sess.sim.final_stats.unstable_rate,
            }
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    }
    Ok(())
}

fn cmd_preview(
    source: ReplaySourceArgs,
    render: RenderSettingsArgs,
    output: PathBuf,
    time_ms: Option<f64>,
    progress: f64,
    end_screen_frame: bool,
) -> Result<()> {
    let cfg = render.to_render_config()?;
    let sess = prepare_cli_session(&source)?;
    let skin = load_skin(render.skin.as_deref(), source.cache_dir.as_deref())?;
    let mut renderer = ReplayRenderer::new(&sess.beatmap, &sess.beatmap_dir, &skin, &cfg)?;

    let target_t = if end_screen_frame {
        sess.beatmap.last_object_end_time + 1000.0 + (cfg.end_screen_seconds * 500.0).min(2800.0)
    } else if let Some(t) = time_ms {
        t
    } else {
        let start = sess.beatmap.first_object_time;
        let end = sess.beatmap.last_object_end_time.max(start + 1.0);
        start + (end - start) * progress.clamp(0.0, 1.0)
    };

    let rgba = renderer.render_single_preview_rgba(
        &sess.beatmap,
        &sess.replay,
        &sess.sim,
        &skin,
        &cfg,
        target_t,
    )?;
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    image::save_buffer(
        &output,
        &rgba,
        cfg.width,
        cfg.height,
        image::ColorType::Rgba8,
    )?;
    println!(
        "Saved {}x{} preview frame at {:.0}ms (SSAA {}x) -> {}",
        cfg.width,
        cfg.height,
        target_t,
        cfg.ssaa_scale,
        output.display()
    );
    Ok(())
}

fn cmd_lookup(
    user: &str,
    mode: GameModeArg,
    category: ScoreCategory,
    limit: usize,
    extra_scan_dirs: Vec<PathBuf>,
    json_out: bool,
) -> Result<()> {
    let mut scan_dirs: Vec<PathBuf> = load_shared_config(None)
        .scan_dirs
        .into_iter()
        .map(PathBuf::from)
        .collect();
    scan_dirs.extend(extra_scan_dirs);
    let mut profile = lookup_user_replays_for_mode(user, mode.as_api_str(), &scan_dirs)?;
    profile.scores.retain(|s| category.matches(&s.category));
    if profile.scores.len() > limit {
        profile.scores.truncate(limit);
    }

    if json_out {
        println!("{}", serde_json::to_string_pretty(&profile)?);
        return Ok(());
    }

    println!(
        "User: {} (ID #{}) | Showing {} replay-available scores",
        profile.username,
        profile.user_id,
        profile.scores.len()
    );
    for (idx, s) in profile.scores.iter().enumerate() {
        let src_tag = if s.local_osr_path.is_some() {
            "LOCAL"
        } else {
            "ONLINE"
        };
        let pp_str = s
            .pp
            .map(|v| format!("{v:.0}pp"))
            .unwrap_or_else(|| "-".to_string());
        let mods_str = if s.mods.is_empty() {
            "NM".to_string()
        } else {
            s.mods.join("")
        };
        println!(
            "{:>2}. [{}] #{:<10} {:<7} {:>2} {:>6.2}% {:>4}x {:>6} {:<6} | {} - {} [{}]",
            idx + 1,
            src_tag,
            s.score_id,
            s.category.to_uppercase(),
            s.rank,
            s.accuracy,
            s.max_combo,
            pp_str,
            mods_str,
            s.artist,
            s.title,
            s.version
        );
    }
    Ok(())
}

fn cmd_inspect(source: ReplaySourceArgs, no_beatmap: bool, json_out: bool) -> Result<()> {
    if no_beatmap {
        let (osr_path, _) = resolve_replay_path(&source)?;
        let r = ParsedReplay::from_file(&osr_path)?;
        if json_out {
            let val = serde_json::json!({
                "osr_path": osr_path.to_string_lossy(),
                "mode": r.mode,
                "player": r.player_name,
                "beatmap_md5": r.beatmap_md5,
                "score": r.total_score,
                "accuracy": r.accuracy_percent(),
                "rank": r.effective_rank(),
                "max_combo": r.max_combo,
                "mods": r.mods.acronyms,
                "count_geki": r.count_geki,
                "count_300": r.count_300,
                "count_katu": r.count_katu,
                "count_100": r.count_100,
                "count_50": r.count_50,
                "count_miss": r.count_miss,
                "frames": r.raw_frames.len(),
                "played_at": r.played_at_iso,
            });
            println!("{}", serde_json::to_string_pretty(&val)?);
        } else {
            println!("Replay: {} (mode={})", osr_path.display(), r.mode);
            println!("Player: {} | Date: {}", r.player_name, r.played_at_iso);
            println!("Beatmap MD5: {}", r.beatmap_md5);
            println!(
                "Score: {} | Rank: {} | Acc: {:.2}% | Combo: {}x | Mods: {:?}",
                r.total_score,
                r.effective_rank(),
                r.accuracy_percent(),
                r.max_combo,
                r.mods.acronyms
            );
            if r.mode == 3 {
                println!(
                    "Counts: MAX={} 300={} 200={} 100={} 50={} Miss={} | Frames: {}",
                    r.count_geki, r.count_300, r.count_katu, r.count_100, r.count_50, r.count_miss, r.raw_frames.len()
                );
            } else {
                println!(
                    "Counts: 300={} 100={} 50={} Miss={} | Frames: {}",
                    r.count_300, r.count_100, r.count_50, r.count_miss, r.raw_frames.len()
                );
            }
        }
        return Ok(());
    }

    let sess = prepare_cli_session(&source)?;
    if json_out {
        let val = serde_json::json!({
            "osr_path": sess.osr_path.to_string_lossy(),
            "osu_file": sess.osu_file_path.to_string_lossy(),
            "player": sess.replay.player_name,
            "beatmap": {
                "artist": sess.beatmap.artist,
                "title": sess.beatmap.title,
                "version": sess.beatmap.version,
                "creator": sess.beatmap.creator,
                "ar": sess.beatmap.difficulty.ar,
                "cs": sess.beatmap.difficulty.cs,
                "od": sess.beatmap.difficulty.od,
                "hp": sess.beatmap.difficulty.hp,
                "has_video": osu_renderer_core::beatmap::resolve_asset_path(
                    &sess.beatmap_dir, &sess.beatmap.video_file
                ).is_some(),
                "has_storyboard": sess.beatmap.has_storyboard(),
            },
            "stats": {
                "mode": sess.beatmap.mode,
                "pp": sess.sim.final_stats.pp,
                "star_rating": sess.sim.final_stats.star_rating,
                "accuracy": sess.sim.final_stats.accuracy,
                "rank": sess.sim.final_stats.rank,
                "score": sess.sim.final_stats.total_score,
                "max_combo": sess.sim.final_stats.max_combo,
                "unstable_rate": sess.sim.final_stats.unstable_rate,
                "count_geki": sess.sim.final_stats.count_geki,
                "count_300": sess.sim.final_stats.count_300,
                "count_katu": sess.sim.final_stats.count_katu,
                "count_100": sess.sim.final_stats.count_100,
                "count_50": sess.sim.final_stats.count_50,
                "count_miss": sess.sim.final_stats.count_miss,
            }
        });
        println!("{}", serde_json::to_string_pretty(&val)?);
    } else {
        println!(
            "Map: {} - {} [{}] by {}",
            sess.beatmap.artist, sess.beatmap.title, sess.beatmap.version, sess.beatmap.creator
        );
        println!(
            "Difficulty: AR {:.2}, CS {:.2}, OD {:.2}, HP {:.2} | Star Rating: {:.2}* | Video: {} | Storyboard: {}",
            sess.beatmap.difficulty.ar,
            sess.beatmap.difficulty.cs,
            sess.beatmap.difficulty.od,
            sess.beatmap.difficulty.hp,
            sess.sim.final_stats.star_rating,
            if sess.beatmap.video_file.is_empty() { "No" } else { &sess.beatmap.video_file },
            if sess.beatmap.has_storyboard() { "Yes" } else { "No" }
        );
        println!(
            "Play: {} | {} | {:.2}% | {:.2}pp | {}x | {:.1} UR",
            sess.replay.player_name,
            sess.sim.final_stats.rank,
            sess.sim.final_stats.accuracy,
            sess.sim.final_stats.pp,
            sess.sim.final_stats.max_combo,
            sess.sim.final_stats.unstable_rate
        );
    }
    Ok(())
}

fn cmd_skin_info(skin_arg: Option<String>, json_out: bool) -> Result<()> {
    let skin = load_skin(skin_arg.as_deref(), None)?;
    let sum = skin.summary();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&sum)?);
    } else {
        println!("Name: {} (by {}) [skin.ini v{:.1}]", sum.name, sum.author, sum.version);
        println!("Path: {}", sum.path);
        println!("Files: {} | HUD components: {} | Argon: {}", sum.total_files, sum.hud_components_count, skin.is_argon);
        println!(
            "Prefixes: hitcircle='{}' score='{}' combo='{}'",
            sum.hitcircle_prefix, sum.score_prefix, sum.combo_prefix
        );
        println!("Features: {}", sum.detected_features.join(", "));
    }
    Ok(())
}

fn cmd_skins(extra_dirs: Vec<PathBuf>, json_out: bool) -> Result<()> {
    let list = collect_skin_entries(&extra_dirs);
    if json_out {
        let strs: Vec<String> = list.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        println!("{}", serde_json::to_string_pretty(&strs)?);
    } else {
        println!("Found {} skin(s) (+ built-in 'argon'):", list.len());
        for p in list {
            println!("  {}", p.display());
        }
    }
    Ok(())
}

fn cmd_encoders(json_out: bool) -> Result<()> {
    let caps = probe_ffmpeg_encoders();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&caps)?);
    } else {
        println!("FFmpeg found: {}", caps.ffmpeg_found);
        println!("Recommended: {:?}", caps.recommended);
        println!("Available H.264 encoders: {}", caps.available_h264_encoders.join(", "));
    }
    Ok(())
}

fn cmd_oauth(
    client_id: String,
    client_secret: String,
    port: u16,
    client_credentials: bool,
    no_browser: bool,
    cache_dir: Option<PathBuf>,
) -> Result<()> {
    let cid = client_id.trim().to_string();
    let csec = client_secret.trim().to_string();
    let mut app_cfg = load_shared_config(cache_dir.as_deref());
    app_cfg.oauth_client_id = cid.clone();
    app_cfg.oauth_client_secret = csec.clone();

    let tok = if client_credentials {
        fetch_client_credentials_token(&cid, &csec)?
    } else {
        let url = build_oauth_authorize_url(&cid, port);
        println!("Authorize URL: {url}");
        if !no_browser {
            open_url_in_browser(&url)?;
        }
        println!("Waiting for OAuth callback on http://127.0.0.1:{port}/callback ...");
        wait_for_oauth_callback_and_exchange(&cid, &csec, port)?
    };

    app_cfg.oauth_access_token = tok.access_token;
    if let Some(rt) = tok.refresh_token {
        app_cfg.oauth_refresh_token = rt;
    }
    save_shared_config(cache_dir.as_deref(), &app_cfg)?;
    println!(
        "OAuth token saved to {}",
        config_file_path(cache_dir.as_deref()).display()
    );
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Render {
            source,
            render,
            output,
            output_dir,
            json,
            quiet,
        } => cmd_render(source, render, output, output_dir, json, quiet),
        Commands::Preview {
            source,
            render,
            output,
            time_ms,
            progress,
            end_screen_frame,
        } => cmd_preview(source, render, output, time_ms, progress, end_screen_frame),
        Commands::Lookup {
            user,
            mode,
            category,
            limit,
            scan_dirs,
            json,
        } => cmd_lookup(&user, mode, category, limit, scan_dirs, json),
        Commands::Inspect {
            source,
            no_beatmap,
            json,
        } => cmd_inspect(source, no_beatmap, json),
        Commands::SkinInfo { skin, json } => cmd_skin_info(skin, json),
        Commands::Skins { extra_dirs, json } => cmd_skins(extra_dirs, json),
        Commands::Encoders { json } => cmd_encoders(json),
        Commands::Oauth {
            client_id,
            client_secret,
            port,
            client_credentials,
            no_browser,
            cache_dir,
        } => cmd_oauth(client_id, client_secret, port, client_credentials, no_browser, cache_dir),
        Commands::DefaultConfig => {
            println!("{}", serde_json::to_string_pretty(&RenderConfig::default())?);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn verify_cli_flags_and_help() {
        Cli::command().debug_assert();
    }

    #[test]
    fn test_resolution_presets_and_even_clamping() {
        assert_eq!(parse_resolution("144p").unwrap(), (256, 144));
        assert_eq!(parse_resolution("360p").unwrap(), (640, 360));
        assert_eq!(parse_resolution("720p").unwrap(), (1280, 720));
        assert_eq!(parse_resolution("1080p").unwrap(), (1920, 1080));
        assert_eq!(parse_resolution("2k").unwrap(), (2048, 1152));
        assert_eq!(parse_resolution("1440p").unwrap(), (2560, 1440));
        assert_eq!(parse_resolution("1921x1081").unwrap(), (1922, 1082));
    }

    #[test]
    fn test_cli_render_all_flags_parsing() {
        let cli = Cli::try_parse_from([
            "tfgosu-cli",
            "render",
            "test.osr",
            "--skin",
            "builtin",
            "--resolution",
            "2k",
            "--fps",
            "144",
            "--ssaa",
            "2",
            "--encoder",
            "nvenc",
            "--cq",
            "14",
            "--dim",
            "85",
            "--cursor-size",
            "1.25",
            "--end-screen",
            "5",
            "--music-volume",
            "0.7",
            "--hitsound-volume",
            "0.9",
            "--no-pp",
            "--no-video",
            "--no-slider-break-cross",
            "--ignore-beatmap-colors",
            "--output",
            "out.mp4",
        ])
        .unwrap();

        match cli.command {
            Commands::Render { render, output, .. } => {
                let cfg = render.to_render_config().unwrap();
                assert_eq!(cfg.width, 2048);
                assert_eq!(cfg.height, 1152);
                assert_eq!(cfg.fps, 144);
                assert_eq!(cfg.ssaa_scale, 2);
                assert_eq!(cfg.encoder, VideoEncoderKind::Nvenc);
                assert_eq!(cfg.video_cq, 14);
                assert!((cfg.background_dim - 0.85).abs() < 1e-5);
                assert!((cfg.cursor_size - 1.25).abs() < 1e-5);
                assert!(!cfg.show_pp_counter);
                assert!(!cfg.show_beatmap_video);
                assert!(!cfg.show_slider_break_cross);
                assert!(cfg.ignore_beatmap_combo_colours);
                assert!(cfg.show_hit_error_meter);
                assert_eq!(output.unwrap(), PathBuf::from("out.mp4"));
            }
            _ => panic!("Expected Render command"),
        }
    }
}
