use anyhow::{Context, Result, anyhow};
use base64::Engine;
use osu_renderer_core::beatmap::ProcessedBeatmap;
use osu_renderer_core::encoder::{EncoderCapabilities, probe_ffmpeg_encoders};
use osu_renderer_core::mirrors::{ResolvedBeatmapFiles, default_cache_root, ensure_beatmap_for_md5};
use osu_renderer_core::osu_web::{
    OnlineUserProfile, browser_score_download_url, build_oauth_authorize_url,
    download_online_replay_with_token, fetch_client_credentials_token, find_local_osr_for_score,
    lookup_user_replays_for_mode, open_url_in_browser, refresh_oauth_token, wait_for_downloaded_osr,
    wait_for_oauth_callback_and_exchange,
};
use osu_renderer_core::renderer::{RenderConfig, RenderProgress, ReplayRenderer};
use osu_renderer_core::replay::ParsedReplay;
use osu_renderer_core::simulation::{FinalScoreStats, SimulationResult, simulate_replay};
use osu_renderer_core::skin::{
    BUILTIN_ARGON_PRO_SKIN_ID, BUILTIN_ARGON_SKIN_ID, BUILTIN_CLASSIC_SKIN_ID, DEFAULT_SKIN_PATH,
    SkinPackage, SkinSummary,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredAppConfig {
    oauth_client_id: String,
    oauth_client_secret: String,
    oauth_access_token: String,
    #[serde(default)]
    oauth_refresh_token: String,
    last_username: String,
    selected_skin_path: String,
    scan_dirs: Vec<String>,
    skin_dirs: Vec<String>,
    output_dir: String,
}

impl Default for StoredAppConfig {
    fn default() -> Self {
        let mut scan_dirs = Vec::new();
        let mut skin_dirs = Vec::new();
        if let Some(ud) = directories::UserDirs::new() {
            if let Some(dl) = ud.download_dir() {
                scan_dirs.push(dl.to_string_lossy().into_owned());
            }
            if let Some(vid) = ud.video_dir() {
                let out = vid.join("TFGosuRenderer");
                let _ = std::fs::create_dir_all(&out);
            }
        }
        let default_dl = PathBuf::from(r"d:\Downloads");
        if default_dl.is_dir() && !scan_dirs.iter().any(|p| p.eq_ignore_ascii_case(r"d:\Downloads")) {
            scan_dirs.push(r"d:\Downloads".to_string());
        }
        scan_dirs.push(default_cache_root().join("replays").to_string_lossy().into_owned());

        for cand in [r"d:\Osu\exports", r"d:\Osu\Skins"] {
            if Path::new(cand).is_dir() {
                skin_dirs.push(cand.to_string());
            }
        }
        if let Some(base) = directories::BaseDirs::new() {
            let osu_skins = base.data_local_dir().join("osu!").join("Skins");
            if osu_skins.is_dir() {
                skin_dirs.push(osu_skins.to_string_lossy().into_owned());
            }
        }
        let imported_skins = default_cache_root().join("skins");
        let _ = std::fs::create_dir_all(&imported_skins);
        skin_dirs.push(imported_skins.to_string_lossy().into_owned());

        let output_dir = directories::UserDirs::new()
            .and_then(|u| u.video_dir().map(|v| v.join("TFGosuRenderer")))
            .unwrap_or_else(|| default_cache_root().join("renders"))
            .to_string_lossy()
            .into_owned();

        Self {
            oauth_client_id: String::new(),
            oauth_client_secret: String::new(),
            oauth_access_token: String::new(),
            oauth_refresh_token: String::new(),
            last_username: "ttfotg".to_string(),
            selected_skin_path: DEFAULT_SKIN_PATH.to_string(),
            scan_dirs,
            skin_dirs,
            output_dir,
        }
    }
}

fn config_file_path() -> PathBuf {
    default_cache_root().join("app_config.json")
}

fn load_stored_config() -> StoredAppConfig {
    let p = config_file_path();
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Ok(cfg) = serde_json::from_str::<StoredAppConfig>(&raw) {
            return cfg;
        }
    }
    StoredAppConfig::default()
}

fn save_stored_config(cfg: &StoredAppConfig) {
    let p = config_file_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let _ = std::fs::write(p, json);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicAppConfig {
    pub oauth_client_id: String,
    pub has_oauth_client_secret: bool,
    pub has_oauth_token: bool,
    pub last_username: String,
    pub selected_skin_path: String,
    pub scan_dirs: Vec<String>,
    pub output_dir: String,
}

impl From<&StoredAppConfig> for PublicAppConfig {
    fn from(c: &StoredAppConfig) -> Self {
        Self {
            oauth_client_id: c.oauth_client_id.clone(),
            has_oauth_client_secret: !c.oauth_client_secret.trim().is_empty(),
            has_oauth_token: !c.oauth_access_token.trim().is_empty(),
            last_username: c.last_username.clone(),
            selected_skin_path: c.selected_skin_path.clone(),
            scan_dirs: c.scan_dirs.clone(),
            output_dir: c.output_dir.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkinListEntry {
    pub path: String,
    pub name: String,
    pub is_osk: bool,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInitPayload {
    pub encoder_caps: EncoderCapabilities,
    pub default_skin_path: String,
    pub skin_summary: Option<SkinSummary>,
    pub available_skins: Vec<SkinListEntry>,
    pub config: PublicAppConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplaySummaryDto {
    pub osr_path: String,
    pub mode: u8,
    pub player_name: String,
    pub beatmap_md5: String,
    pub played_at_iso: String,
    pub total_score: i32,
    pub max_combo: u16,
    pub accuracy_percent: f64,
    pub rank: String,
    pub mods: Vec<String>,
    pub clock_rate: f64,
    pub is_legacy_score: bool,
    pub frames_count: usize,
    pub count_geki: u16,
    pub count_300: u16,
    pub count_katu: u16,
    pub count_100: u16,
    pub count_50: u16,
    pub count_miss: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeatmapSummaryDto {
    pub mode: u8,
    pub key_count: Option<u32>,
    pub beatmap_set_id: u64,
    pub beatmap_id: i32,
    pub beatmap_dir: String,
    pub artist: String,
    pub title: String,
    pub version: String,
    pub creator: String,
    pub ar: f32,
    pub effective_ar: f32,
    pub cs: f32,
    pub od: f32,
    pub effective_od: f32,
    pub hp: f32,
    pub objects_count: usize,
    pub gameplay_start_ms: f64,
    pub first_object_ms: f64,
    pub last_object_end_ms: f64,
    pub end_screen_start_ms: f64,
    pub has_video: bool,
    pub has_storyboard: bool,
    pub background_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatsDto {
    pub count_geki: u32,
    pub count_300: u32,
    pub count_katu: u32,
    pub count_100: u32,
    pub count_50: u32,
    pub count_miss: u32,
    pub max_combo: u32,
    pub total_score: i64,
    pub accuracy: f64,
    pub pp: f64,
    pub star_rating: f64,
    pub rank: String,
    pub unstable_rate: f64,
    pub is_perfect: bool,
}

impl From<&FinalScoreStats> for StatsDto {
    fn from(s: &FinalScoreStats) -> Self {
        Self {
            count_geki: s.count_geki,
            count_300: s.count_300,
            count_katu: s.count_katu,
            count_100: s.count_100,
            count_50: s.count_50,
            count_miss: s.count_miss,
            max_combo: s.max_combo,
            total_score: s.total_score,
            accuracy: s.accuracy,
            pp: s.pp,
            star_rating: s.star_rating,
            rank: s.rank.clone(),
            unstable_rate: s.unstable_rate,
            is_perfect: s.is_perfect,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedSessionPayload {
    pub replay: ReplaySummaryDto,
    pub beatmap: BeatmapSummaryDto,
    pub stats: StatsDto,
    pub suggested_output_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewFramePayload {
    pub data_url: String,
    pub time_ms: f64,
    pub width: u32,
    pub height: u32,
    pub adapter_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderFinishedEvent {
    pub ok: bool,
    pub output_path: Option<String>,
    pub error: Option<String>,
    pub elapsed_secs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthStatusEvent {
    pub ok: bool,
    pub message: String,
}

struct PreparedSession {
    #[allow(dead_code)]
    osr_path: String,
    replay: Arc<ParsedReplay>,
    resolved: ResolvedBeatmapFiles,
    beatmap: Arc<ProcessedBeatmap>,
    sim: Arc<SimulationResult>,
}

struct CachedPreviewRenderer {
    skin_path: String,
    beatmap_md5: String,
    mode: u8,
    ignore_beatmap_colors: bool,
    width: u32,
    height: u32,
    ssaa_scale: u32,
    renderer: ReplayRenderer,
}

struct AppState {
    config: Mutex<StoredAppConfig>,
    session: Mutex<Option<PreparedSession>>,
    skin: Mutex<Option<Arc<SkinPackage>>>,
    preview_renderer: Mutex<Option<CachedPreviewRenderer>>,
    cancel_flag: Arc<AtomicBool>,
    is_rendering: Arc<AtomicBool>,
}

impl AppState {
    fn new() -> Self {
        let cfg = load_stored_config();
        let is_builtin = matches!(
            cfg.selected_skin_path.as_str(),
            BUILTIN_CLASSIC_SKIN_ID | BUILTIN_ARGON_SKIN_ID | BUILTIN_ARGON_PRO_SKIN_ID
        );
        let initial_skin = if is_builtin || Path::new(&cfg.selected_skin_path).exists() {
            SkinPackage::load(&cfg.selected_skin_path).ok().map(Arc::new)
        } else if Path::new(DEFAULT_SKIN_PATH).exists() {
            SkinPackage::load(DEFAULT_SKIN_PATH).ok().map(Arc::new)
        } else {
            Some(Arc::new(SkinPackage::builtin_classic()))
        };
        Self {
            config: Mutex::new(cfg),
            session: Mutex::new(None),
            skin: Mutex::new(initial_skin),
            preview_renderer: Mutex::new(None),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            is_rendering: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn discover_skins(cfg: &StoredAppConfig) -> Vec<SkinListEntry> {
    let mut entries = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for (id, label) in [
        (BUILTIN_CLASSIC_SKIN_ID, "osu! \"classic\" (встроенный lazer default)"),
        (BUILTIN_ARGON_SKIN_ID, "osu! \"argon\" (встроенный lazer)"),
        (BUILTIN_ARGON_PRO_SKIN_ID, "osu! \"argon\" pro (встроенный lazer)"),
    ] {
        seen.insert(id.to_ascii_lowercase());
        entries.push(SkinListEntry {
            path: id.to_string(),
            name: label.to_string(),
            is_osk: false,
            is_default: false,
        });
    }

    let push_entry = |path: &Path, entries: &mut Vec<SkinListEntry>, seen: &mut std::collections::HashSet<String>| {
        let norm = path.to_string_lossy().into_owned();
        let key = norm.to_ascii_lowercase();
        if !seen.insert(key) {
            return;
        }
        let is_osk = path.is_file();
        let raw_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Unknown Skin")
            .to_string();
        let is_default = norm.eq_ignore_ascii_case(DEFAULT_SKIN_PATH);
        entries.push(SkinListEntry {
            path: norm,
            name: raw_name,
            is_osk,
            is_default,
        });
    };

    let def_p = Path::new(DEFAULT_SKIN_PATH);
    if def_p.exists() {
        push_entry(def_p, &mut entries, &mut seen);
    }

    for dir_str in &cfg.skin_dirs {
        let dir = Path::new(dir_str);
        if !dir.is_dir() {
            continue;
        }
        if let Ok(rd) = std::fs::read_dir(dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file() {
                    if p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("osk"))
                    {
                        push_entry(&p, &mut entries, &mut seen);
                    }
                } else if p.is_dir()
                    && (p.join("skin.ini").is_file()
                        || p.join("skininfo.json").is_file()
                        || p.join("hitcircle.png").is_file()
                        || p.join("mania-note1.png").is_file())
                {
                    push_entry(&p, &mut entries, &mut seen);
                }
            }
        }
    }
    entries
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn build_suggested_output(output_dir: &str, replay: &ParsedReplay, bm: &ProcessedBeatmap) -> String {
    let dir = Path::new(output_dir);
    let _ = std::fs::create_dir_all(dir);
    let mods_tag = if replay.mods.acronyms.is_empty() {
        String::new()
    } else {
        format!(" +{}", replay.mods.acronyms.join(""))
    };
    let stem = sanitize_filename(&format!(
        "{} - {} - {} [{}]{}",
        replay.player_name, bm.artist, bm.title, bm.version, mods_tag
    ));
    dir.join(format!("{stem}.mp4")).to_string_lossy().into_owned()
}

fn load_bg_data_url(beatmap_dir: &Path, bg_file: &str) -> Option<String> {
    if bg_file.is_empty() {
        return None;
    }
    let path = beatmap_dir.join(bg_file);
    let bytes = std::fs::read(&path).ok()?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "jpeg".to_string());
    let mime = match ext.as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "image/jpeg",
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{b64}"))
}

fn prepare_session_blocking(
    osr_path: String,
    beatmapset_id: Option<u64>,
    output_dir: String,
) -> Result<(PreparedSession, PreparedSessionPayload)> {
    let replay = ParsedReplay::from_file(&osr_path)?;
    if replay.mode != 0 && replay.mode != 3 {
        anyhow::bail!(
            "Поддерживаются только режимы osu!standard (mode=0) и osu!mania (mode=3), найден mode={}",
            replay.mode
        );
    }

    let resolved = ensure_beatmap_for_md5(&replay.beatmap_md5, beatmapset_id, None)
        .with_context(|| format!("Не удалось найти/скачать карту с зеркал для MD5 {}", replay.beatmap_md5))?;
    let bm = ProcessedBeatmap::from_osu_file_for_mode(&resolved.osu_file_path, &replay.mods, Some(replay.mode))?;
    let sim = simulate_replay(&bm, &replay);
    let suggested = build_suggested_output(&output_dir, &replay, &bm);
    let bg_url = load_bg_data_url(&resolved.beatmap_dir, &bm.background_file);
    let has_video = !bm.video_file.is_empty()
        && osu_renderer_core::beatmap::resolve_asset_path(&resolved.beatmap_dir, &bm.video_file).is_some();

    let (eff_ar, eff_od) = bm.difficulty.display_ar_od(replay.mods.clock_rate);
    let objects_count = if bm.mode == 3 {
        bm.mania.as_ref().map(|m| m.objects.len()).unwrap_or(0)
    } else {
        bm.objects.len()
    };
    let key_count = bm.mania.as_ref().map(|m| m.total_columns as u32);

    let payload = PreparedSessionPayload {
        replay: ReplaySummaryDto {
            osr_path: osr_path.clone(),
            mode: replay.mode,
            player_name: replay.player_name.clone(),
            beatmap_md5: replay.beatmap_md5.clone(),
            played_at_iso: replay.played_at_iso.clone(),
            total_score: replay.total_score,
            max_combo: replay.max_combo,
            accuracy_percent: replay.accuracy_percent(),
            rank: replay.effective_rank(),
            mods: replay.mods.acronyms.clone(),
            clock_rate: replay.mods.clock_rate,
            is_legacy_score: replay.is_legacy_score,
            frames_count: replay.raw_frames.len(),
            count_geki: replay.count_geki,
            count_300: replay.count_300,
            count_katu: replay.count_katu,
            count_100: replay.count_100,
            count_50: replay.count_50,
            count_miss: replay.count_miss,
        },
        beatmap: BeatmapSummaryDto {
            mode: bm.mode,
            key_count,
            beatmap_set_id: resolved.beatmap_set_id,
            beatmap_id: bm.beatmap_id,
            beatmap_dir: resolved.beatmap_dir.to_string_lossy().into_owned(),
            artist: bm.artist.clone(),
            title: bm.title.clone(),
            version: bm.version.clone(),
            creator: bm.creator.clone(),
            ar: bm.difficulty.ar,
            effective_ar: eff_ar as f32,
            cs: bm.difficulty.cs,
            od: bm.difficulty.od,
            effective_od: eff_od as f32,
            hp: bm.difficulty.hp,
            objects_count,
            gameplay_start_ms: bm.gameplay_start_time(),
            first_object_ms: bm.first_object_time,
            last_object_end_ms: bm.last_object_end_time,
            end_screen_start_ms: bm.last_object_end_time + 1000.0,
            has_video,
            has_storyboard: bm.has_storyboard(),
            background_data_url: bg_url,
        },
        stats: StatsDto::from(&sim.final_stats),
        suggested_output_path: suggested,
    };

    let session = PreparedSession {
        osr_path,
        replay: Arc::new(replay),
        resolved,
        beatmap: Arc::new(bm),
        sim: Arc::new(sim),
    };
    Ok((session, payload))
}

#[tauri::command]
async fn get_app_init(state: State<'_, AppState>) -> Result<AppInitPayload, String> {
    let cfg = state.config.lock().map_err(|e| e.to_string())?.clone();
    let skin_summary = state
        .skin
        .lock()
        .map_err(|e| e.to_string())?
        .as_ref()
        .map(|s| s.summary());
    let available_skins = discover_skins(&cfg);
    let encoder_caps = tokio::task::spawn_blocking(probe_ffmpeg_encoders)
        .await
        .map_err(|e| e.to_string())?;

    Ok(AppInitPayload {
        encoder_caps,
        default_skin_path: DEFAULT_SKIN_PATH.to_string(),
        skin_summary,
        available_skins,
        config: PublicAppConfig::from(&cfg),
    })
}

#[tauri::command]
async fn load_osr_and_beatmap(
    state: State<'_, AppState>,
    osr_path: String,
    beatmapset_id: Option<u64>,
) -> Result<PreparedSessionPayload, String> {
    let output_dir = state.config.lock().map_err(|e| e.to_string())?.output_dir.clone();
    let (session, payload) = tokio::task::spawn_blocking(move || {
        prepare_session_blocking(osr_path, beatmapset_id, output_dir)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;

    *state.session.lock().map_err(|e| e.to_string())? = Some(session);
    *state.preview_renderer.lock().map_err(|e| e.to_string())? = None;
    Ok(payload)
}

#[tauri::command]
async fn lookup_user_replays_cmd(
    state: State<'_, AppState>,
    username: String,
    mode: Option<String>,
) -> Result<OnlineUserProfile, String> {
    let scan_paths: Vec<PathBuf> = {
        let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
        cfg.last_username = username.trim().to_string();
        save_stored_config(&cfg);
        cfg.scan_dirs.iter().map(PathBuf::from).collect()
    };

    let mode_str = mode.unwrap_or_else(|| "osu".to_string());
    tokio::task::spawn_blocking(move || lookup_user_replays_for_mode(&username, &mode_str, &scan_paths))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn save_oauth_credentials(
    state: State<'_, AppState>,
    client_id: String,
    client_secret: String,
) -> Result<PublicAppConfig, String> {
    let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
    cfg.oauth_client_id = client_id.trim().to_string();
    let trimmed_secret = client_secret.trim();
    if !trimmed_secret.is_empty() {
        cfg.oauth_client_secret = trimmed_secret.to_string();
    }
    save_stored_config(&cfg);
    Ok(PublicAppConfig::from(&*cfg))
}

#[tauri::command]
fn get_oauth_authorize_url_cmd(state: State<'_, AppState>, client_id: String) -> Result<String, String> {
    let cid = {
        let trimmed = client_id.trim();
        if trimmed.is_empty() {
            state.config.lock().map_err(|e| e.to_string())?.oauth_client_id.clone()
        } else {
            trimmed.to_string()
        }
    };
    if cid.is_empty() {
        return Err("Сначала укажите Client ID osu! OAuth".to_string());
    }
    Ok(build_oauth_authorize_url(&cid, 39812))
}

#[tauri::command]
async fn connect_client_credentials_cmd(
    state: State<'_, AppState>,
    client_id: String,
    client_secret: String,
) -> Result<PublicAppConfig, String> {
    let (cid, csec) = {
        let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
        let cid = if client_id.trim().is_empty() {
            cfg.oauth_client_id.trim().to_string()
        } else {
            client_id.trim().to_string()
        };
        let csec = if client_secret.trim().is_empty() {
            cfg.oauth_client_secret.trim().to_string()
        } else {
            client_secret.trim().to_string()
        };
        if cid.is_empty() || csec.is_empty() {
            return Err("Укажите Client ID и Client Secret osu! OAuth".to_string());
        }
        cfg.oauth_client_id = cid.clone();
        cfg.oauth_client_secret = csec.clone();
        save_stored_config(&cfg);
        (cid, csec)
    };

    let tok = tokio::task::spawn_blocking(move || fetch_client_credentials_token(&cid, &csec))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;

    let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
    cfg.oauth_access_token = tok.access_token;
    cfg.oauth_refresh_token.clear();
    save_stored_config(&cfg);
    Ok(PublicAppConfig::from(&*cfg))
}

#[tauri::command]
async fn start_osu_oauth(
    app: AppHandle,
    state: State<'_, AppState>,
    client_id: String,
    client_secret: String,
) -> Result<String, String> {
    let port: u16 = 39812;
    let (cid, csec) = {
        let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
        let cid = if client_id.trim().is_empty() {
            cfg.oauth_client_id.trim().to_string()
        } else {
            client_id.trim().to_string()
        };
        let csec = if client_secret.trim().is_empty() {
            cfg.oauth_client_secret.trim().to_string()
        } else {
            client_secret.trim().to_string()
        };
        if cid.is_empty() || csec.is_empty() {
            return Err("Укажите Client ID и Client Secret osu! OAuth".to_string());
        }
        cfg.oauth_client_id = cid.clone();
        cfg.oauth_client_secret = csec.clone();
        save_stored_config(&cfg);
        (cid, csec)
    };

    let url = build_oauth_authorize_url(&cid, port);
    open_url_in_browser(&url).map_err(|e| e.to_string())?;

    let app_clone = app.clone();
    std::thread::spawn(move || {
        let res = wait_for_oauth_callback_and_exchange(&cid, &csec, port);
        match res {
            Ok(tok) => {
                let mut cfg = load_stored_config();
                cfg.oauth_client_id = cid.clone();
                cfg.oauth_client_secret = csec.clone();
                cfg.oauth_access_token = tok.access_token.clone();
                if let Some(rt) = tok.refresh_token.clone() {
                    cfg.oauth_refresh_token = rt;
                }
                save_stored_config(&cfg);
                if let Some(st) = app_clone.try_state::<AppState>() {
                    if let Ok(mut guard) = st.config.lock() {
                        *guard = cfg;
                    }
                }
                let _ = app_clone.emit(
                    "oauth-status",
                    OAuthStatusEvent {
                        ok: true,
                        message: "Авторизация osu! успешна! Теперь можно скачивать онлайн-реплеи."
                            .to_string(),
                    },
                );
            }
            Err(e) => {
                let _ = app_clone.emit(
                    "oauth-status",
                    OAuthStatusEvent {
                        ok: false,
                        message: format!("Ошибка OAuth: {e}"),
                    },
                );
            }
        }
    });

    Ok(url)
}

#[tauri::command]
fn reload_oauth_token_into_state(state: State<'_, AppState>) -> Result<PublicAppConfig, String> {
    let disk_cfg = load_stored_config();
    let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
    cfg.oauth_access_token = disk_cfg.oauth_access_token;
    cfg.oauth_refresh_token = disk_cfg.oauth_refresh_token;
    Ok(PublicAppConfig::from(&*cfg))
}

fn try_download_with_oauth_fallback(
    cfg_snapshot: &StoredAppConfig,
    score_id: u64,
) -> Result<(PathBuf, Option<(String, Option<String>)>)> {
    let token = cfg_snapshot.oauth_access_token.trim();
    if !token.is_empty() {
        match download_online_replay_with_token(token, score_id, None) {
            Ok(p) => return Ok((p, None)),
            Err(e) => {
                let msg = e.to_string();
                if !msg.starts_with("UNAUTHORIZED:") {
                    return Err(e);
                }
            }
        }
    }

    let cid = cfg_snapshot.oauth_client_id.trim();
    let csec = cfg_snapshot.oauth_client_secret.trim();
    let rt = cfg_snapshot.oauth_refresh_token.trim();

    if !cid.is_empty() && !csec.is_empty() && !rt.is_empty() {
        if let Ok(tok) = refresh_oauth_token(cid, csec, rt) {
            let new_access = tok.access_token.clone();
            let new_rt = tok.refresh_token.clone();
            if let Ok(p) = download_online_replay_with_token(&new_access, score_id, None) {
                return Ok((p, Some((new_access, new_rt))));
            }
        }
    }

    if !cid.is_empty() && !csec.is_empty() {
        let tok = fetch_client_credentials_token(cid, csec)?;
        let new_access = tok.access_token;
        let p = download_online_replay_with_token(&new_access, score_id, None)?;
        return Ok((p, Some((new_access, None))));
    }

    anyhow::bail!(
        "NEED_REPLAY_AUTH: osu.ppy.sh требует авторизацию для скачивания онлайн .osr #{score_id}. Нажмите «Скачать через браузер (без OAuth)» или войдите через OAuth."
    );
}

#[tauri::command]
async fn download_online_replay_cmd(
    state: State<'_, AppState>,
    score_id: u64,
    beatmapset_id: Option<u64>,
    local_osr_path: Option<String>,
) -> Result<PreparedSessionPayload, String> {
    let cfg_snapshot = {
        let disk = load_stored_config();
        let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
        if cfg.oauth_access_token.is_empty() && !disk.oauth_access_token.is_empty() {
            cfg.oauth_access_token = disk.oauth_access_token;
        }
        if cfg.oauth_refresh_token.is_empty() && !disk.oauth_refresh_token.is_empty() {
            cfg.oauth_refresh_token = disk.oauth_refresh_token;
        }
        cfg.clone()
    };

    let scan_paths: Vec<PathBuf> = cfg_snapshot.scan_dirs.iter().map(PathBuf::from).collect();
    let output_dir = cfg_snapshot.output_dir.clone();

    let (session, payload, updated_tokens) =
        tokio::task::spawn_blocking(move || -> Result<_> {
            let mut updated_tokens: Option<(String, Option<String>)> = None;
            let local_found = local_osr_path
                .as_ref()
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .or_else(|| find_local_osr_for_score(score_id, &scan_paths));

            let osr_path = if let Some(lp) = local_found {
                lp.to_string_lossy().into_owned()
            } else {
                let (p, toks) = try_download_with_oauth_fallback(&cfg_snapshot, score_id)?;
                updated_tokens = toks;
                p.to_string_lossy().into_owned()
            };

            let (session, payload) = prepare_session_blocking(osr_path, beatmapset_id, output_dir)?;
            Ok((session, payload, updated_tokens))
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;

    if let Some((access_token, maybe_rt)) = updated_tokens {
        if let Ok(mut cfg) = state.config.lock() {
            cfg.oauth_access_token = access_token;
            if let Some(rt) = maybe_rt {
                cfg.oauth_refresh_token = rt;
            }
            save_stored_config(&cfg);
        }
    }

    *state.session.lock().map_err(|e| e.to_string())? = Some(session);
    *state.preview_renderer.lock().map_err(|e| e.to_string())? = None;
    Ok(payload)
}

#[tauri::command]
async fn download_replay_via_browser_cmd(
    state: State<'_, AppState>,
    score_id: u64,
    beatmapset_id: Option<u64>,
) -> Result<PreparedSessionPayload, String> {
    let (scan_paths, output_dir) = {
        let cfg = state.config.lock().map_err(|e| e.to_string())?;
        (
            cfg.scan_dirs.iter().map(PathBuf::from).collect::<Vec<PathBuf>>(),
            cfg.output_dir.clone(),
        )
    };

    let (session, payload) = tokio::task::spawn_blocking(move || -> Result<_> {
        let existing = find_local_osr_for_score(score_id, &scan_paths);
        let osr_path = if let Some(lp) = existing {
            lp
        } else {
            let started_at = std::time::SystemTime::now();
            let dl_url = browser_score_download_url(score_id);
            open_url_in_browser(&dl_url)?;
            wait_for_downloaded_osr(
                score_id,
                &scan_paths,
                started_at,
                std::time::Duration::from_secs(28),
            )
            .ok_or_else(|| {
                anyhow!(
                    "Файл .osr для скора #{score_id} не появился в Загрузках за 28с. Убедитесь, что вы вошли на osu.ppy.sh в браузере, и нажмите кнопку ещё раз или перетащите скачанный .osr в окно."
                )
            })?
        };
        prepare_session_blocking(
            osr_path.to_string_lossy().into_owned(),
            beatmapset_id,
            output_dir,
        )
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;

    *state.session.lock().map_err(|e| e.to_string())? = Some(session);
    *state.preview_renderer.lock().map_err(|e| e.to_string())? = None;
    Ok(payload)
}

#[tauri::command]
async fn select_skin_cmd(state: State<'_, AppState>, path: String) -> Result<SkinSummary, String> {
    let p_clone = path.clone();
    let loaded = tokio::task::spawn_blocking(move || SkinPackage::load(&p_clone))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let summary = loaded.summary();

    {
        let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
        cfg.selected_skin_path = path;
        save_stored_config(&cfg);
    }
    *state.skin.lock().map_err(|e| e.to_string())? = Some(Arc::new(loaded));
    *state.preview_renderer.lock().map_err(|e| e.to_string())? = None;
    Ok(summary)
}

#[tauri::command]
async fn import_skin_osk_cmd(
    state: State<'_, AppState>,
    source_path: String,
) -> Result<(SkinSummary, Vec<SkinListEntry>), String> {
    let src = PathBuf::from(&source_path);
    if !src.exists() {
        return Err("Выбранный файл/папка скина не существует".to_string());
    }

    let final_path = if src.is_file() {
        let imported_dir = default_cache_root().join("skins");
        std::fs::create_dir_all(&imported_dir).map_err(|e| e.to_string())?;
        let fname = src
            .file_name()
            .ok_or_else(|| "Некорректное имя .osk".to_string())?;
        let dest = imported_dir.join(fname);
        if dest != src {
            std::fs::copy(&src, &dest).map_err(|e| e.to_string())?;
        }
        dest.to_string_lossy().into_owned()
    } else {
        source_path
    };

    let p_clone = final_path.clone();
    let loaded = tokio::task::spawn_blocking(move || SkinPackage::load(&p_clone))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let summary = loaded.summary();

    let skins = {
        let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
        cfg.selected_skin_path = final_path;
        save_stored_config(&cfg);
        discover_skins(&cfg)
    };
    *state.skin.lock().map_err(|e| e.to_string())? = Some(Arc::new(loaded));
    *state.preview_renderer.lock().map_err(|e| e.to_string())? = None;
    Ok((summary, skins))
}

#[tauri::command]
fn scan_skins_cmd(state: State<'_, AppState>, extra_dir: Option<String>) -> Result<Vec<SkinListEntry>, String> {
    let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
    if let Some(dir) = extra_dir {
        let p = Path::new(&dir);
        if p.is_dir() && !cfg.skin_dirs.iter().any(|d| d.eq_ignore_ascii_case(&dir)) {
            cfg.skin_dirs.push(dir);
            save_stored_config(&cfg);
        }
    }
    Ok(discover_skins(&cfg))
}

#[tauri::command]
async fn render_preview_frame_cmd(
    state: State<'_, AppState>,
    time_ms: Option<f64>,
    show_end_screen: bool,
    mut config: RenderConfig,
) -> Result<PreviewFramePayload, String> {
    if state.is_rendering.load(Ordering::SeqCst) {
        return Err("Идёт рендер видео, предпросмотр временно приостановлен".to_string());
    }
    // Render 1920x1080 preview with 2x SSAA + 4x MSAA so UI zoom stays crisp
    let prev_w = 1920u32;
    let prev_h = 1080u32;
    config.width = prev_w;
    config.height = prev_h;
    config.ssaa_scale = config.ssaa_scale.clamp(1, 2);

    let (replay, resolved, bm, sim, skin) = {
        let sess_guard = state.session.lock().map_err(|e| e.to_string())?;
        let s = sess_guard
            .as_ref()
            .ok_or_else(|| "Сначала загрузите .osr реплей".to_string())?;
        let skin = state
            .skin
            .lock()
            .map_err(|e| e.to_string())?
            .clone()
            .ok_or_else(|| "Скин не загружен".to_string())?;
        (
            s.replay.clone(),
            s.resolved.clone(),
            s.beatmap.clone(),
            s.sim.clone(),
            skin,
        )
    };

    let target_t = if show_end_screen {
        bm.last_object_end_time + 1000.0 + (config.end_screen_seconds * 500.0).min(2800.0)
    } else {
        time_ms.unwrap_or_else(|| {
            if let Some(ref mania) = bm.mania {
                let idx = mania.objects.len() / 3;
                mania
                    .objects
                    .get(idx)
                    .map(|o| o.start_time + 40.0)
                    .unwrap_or(bm.first_object_time + 500.0)
            } else {
                let idx = bm.objects.len() / 3;
                bm.objects
                    .get(idx)
                    .map(|o| o.start_time + 40.0)
                    .unwrap_or(bm.first_object_time + 500.0)
            }
        })
    };

    let cached_opt = state.preview_renderer.lock().map_err(|e| e.to_string())?.take();
    let skin_path_str = skin.source_path.to_string_lossy().into_owned();
    let bm_md5 = resolved.beatmap_md5.clone();

    let result = tokio::task::spawn_blocking(move || -> Result<(CachedPreviewRenderer, PreviewFramePayload)> {
        let mut cached = match cached_opt {
            Some(c)
                if c.skin_path == skin_path_str
                    && c.beatmap_md5 == bm_md5
                    && c.mode == bm.mode
                    && c.ignore_beatmap_colors == config.ignore_beatmap_combo_colours
                    && c.width == prev_w
                    && c.height == prev_h
                    && c.ssaa_scale == config.ssaa_scale =>
            {
                c
            }
            _ => {
                let r = ReplayRenderer::new(&bm, &resolved.beatmap_dir, &skin, &config)?;
                CachedPreviewRenderer {
                    skin_path: skin_path_str,
                    beatmap_md5: bm_md5,
                    mode: bm.mode,
                    ignore_beatmap_colors: config.ignore_beatmap_combo_colours,
                    width: prev_w,
                    height: prev_h,
                    ssaa_scale: config.ssaa_scale,
                    renderer: r,
                }
            }
        };

        let rgba = cached
            .renderer
            .render_single_preview_rgba(&bm, &replay, &sim, &skin, &config, target_t)?;
        let adapter_name = cached.renderer.adapter_name().to_string();

        let img = image::RgbaImage::from_raw(prev_w, prev_h, rgba)
            .ok_or_else(|| anyhow!("Failed to construct preview RGBA image"))?;
        let mut png_bytes = Vec::new();
        {
            let mut cursor = std::io::Cursor::new(&mut png_bytes);
            img.write_to(&mut cursor, image::ImageFormat::Png)?;
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
        Ok((
            cached,
            PreviewFramePayload {
                data_url: format!("data:image/png;base64,{b64}"),
                time_ms: target_t,
                width: prev_w,
                height: prev_h,
                adapter_name,
            },
        ))
    })
    .await
    .map_err(|e| e.to_string())?;

    match result {
        Ok((cached, payload)) => {
            *state.preview_renderer.lock().map_err(|e| e.to_string())? = Some(cached);
            Ok(payload)
        }
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
async fn start_render_video_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    output_path: String,
    mut config: RenderConfig,
) -> Result<(), String> {
    if state.is_rendering.swap(true, Ordering::SeqCst) {
        return Err("Рендер уже выполняется".to_string());
    }
    state.cancel_flag.store(false, Ordering::SeqCst);

    // Ensure valid even dimensions for yuv420p H.264 and valid custom FPS
    if config.width == 0 {
        config.width = 1920;
    }
    if config.height == 0 {
        config.height = 1080;
    }
    config.width = (config.width.clamp(64, 3840) / 2) * 2;
    config.height = (config.height.clamp(64, 2160) / 2) * 2;
    config.fps = config.fps.clamp(1, 480);

    let (replay, resolved, bm, sim, skin) = {
        let sess_guard = state.session.lock().map_err(|e| {
            state.is_rendering.store(false, Ordering::SeqCst);
            e.to_string()
        })?;
        let Some(s) = sess_guard.as_ref() else {
            state.is_rendering.store(false, Ordering::SeqCst);
            return Err("Сначала загрузите .osr реплей".to_string());
        };
        let skin = state
            .skin
            .lock()
            .map_err(|e| {
                state.is_rendering.store(false, Ordering::SeqCst);
                e.to_string()
            })?
            .clone();
        let Some(skin) = skin else {
            state.is_rendering.store(false, Ordering::SeqCst);
            return Err("Скин не загружен".to_string());
        };
        (
            s.replay.clone(),
            s.resolved.clone(),
            s.beatmap.clone(),
            s.sim.clone(),
            skin,
        )
    };

    // Free preview GPU buffers before full 1080p60 MSAA + NVENC pass
    if let Ok(mut pr) = state.preview_renderer.lock() {
        *pr = None;
    }

    if let Some(parent) = Path::new(&output_path).parent() {
        let _ = std::fs::create_dir_all(parent);
        if let Ok(mut cfg) = state.config.lock() {
            cfg.output_dir = parent.to_string_lossy().into_owned();
            save_stored_config(&cfg);
        }
    }

    let cancel_flag = state.cancel_flag.clone();
    let is_rendering = state.is_rendering.clone();

    std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        let out_p = PathBuf::from(&output_path);
        let run_res = (|| -> Result<()> {
            let mut renderer = ReplayRenderer::new(&bm, &resolved.beatmap_dir, &skin, &config)?;
            renderer.render_to_video_cancellable(
                &bm,
                &resolved.beatmap_dir,
                &replay,
                &sim,
                &skin,
                &config,
                &out_p,
                Some(cancel_flag.as_ref()),
                |progress: RenderProgress| {
                    let _ = app.emit("render-progress", progress);
                },
            )?;
            Ok(())
        })();

        is_rendering.store(false, Ordering::SeqCst);
        let elapsed = t0.elapsed().as_secs_f64();
        match run_res {
            Ok(()) => {
                let _ = app.emit(
                    "render-finished",
                    RenderFinishedEvent {
                        ok: true,
                        output_path: Some(output_path),
                        error: None,
                        elapsed_secs: elapsed,
                    },
                );
            }
            Err(e) => {
                if out_p.exists() && cancel_flag.load(Ordering::Relaxed) {
                    let _ = std::fs::remove_file(&out_p);
                }
                let _ = app.emit(
                    "render-finished",
                    RenderFinishedEvent {
                        ok: false,
                        output_path: None,
                        error: Some(e.to_string()),
                        elapsed_secs: elapsed,
                    },
                );
            }
        }
    });

    Ok(())
}

#[tauri::command]
fn cancel_render_cmd(state: State<'_, AppState>) {
    state.cancel_flag.store(true, Ordering::SeqCst);
}

#[tauri::command]
fn open_in_explorer_cmd(path: String, select_file: bool) -> Result<(), String> {
    let p = Path::new(&path);
    if !p.exists() {
        return Err(format!("Путь не найден: {path}"));
    }
    if select_file && p.is_file() {
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", p.display()))
            .spawn()
            .map_err(|e| e.to_string())?;
    } else if p.is_file() {
        open_url_in_browser(&path).map_err(|e| e.to_string())?;
    } else {
        std::process::Command::new("explorer")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            get_app_init,
            load_osr_and_beatmap,
            lookup_user_replays_cmd,
            save_oauth_credentials,
            get_oauth_authorize_url_cmd,
            connect_client_credentials_cmd,
            start_osu_oauth,
            reload_oauth_token_into_state,
            download_online_replay_cmd,
            download_replay_via_browser_cmd,
            select_skin_cmd,
            import_skin_osk_cmd,
            scan_skins_cmd,
            render_preview_frame_cmd,
            start_render_video_cmd,
            cancel_render_cmd,
            open_in_explorer_cmd,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
