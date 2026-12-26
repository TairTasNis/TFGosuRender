use crate::config::{config_file_path, load_shared_config, save_shared_config};
use anyhow::{Result, anyhow, bail, ensure};
use clap::{Args, ValueEnum};
use osu_renderer_core::{
    beatmap::ProcessedBeatmap,
    mirrors::ensure_beatmap_for_md5,
    osu_web::{
        OnlineReplayScore, OnlineUserProfile, browser_score_download_url,
        build_oauth_authorize_url, download_online_replay_with_token,
        fetch_client_credentials_token, find_local_osr_for_score, lookup_user_replays,
        open_url_in_browser, refresh_oauth_token, wait_for_downloaded_osr,
        wait_for_oauth_callback_and_exchange,
    },
    replay::ParsedReplay,
    simulation::{SimulationResult, simulate_replay},
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum ScoreCategory {
    All,
    #[default]
    Best,
    Recent,
    Pinned,
    Firsts,
}

impl ScoreCategory {
    pub const ALL: &[Self] = &[
        Self::All,
        Self::Best,
        Self::Recent,
        Self::Pinned,
        Self::Firsts,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "Все",
            Self::Best => "Best",
            Self::Recent => "Recent",
            Self::Pinned => "Pinned",
            Self::Firsts => "Firsts",
        }
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|&c| c == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn matches(self, cat: &str) -> bool {
        match self {
            Self::All => true,
            Self::Best => cat.eq_ignore_ascii_case("best"),
            Self::Recent => cat.eq_ignore_ascii_case("recent"),
            Self::Pinned => cat.eq_ignore_ascii_case("pinned"),
            Self::Firsts => cat.eq_ignore_ascii_case("firsts"),
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct ReplaySourceArgs {
    /// Путь к локальному .osr файлу (позиционный аргумент)
    #[arg(value_name = "REPLAY_OSR")]
    pub positional_replay: Option<PathBuf>,

    /// Путь к локальному .osr файлу
    #[arg(short, long, value_name = "FILE")]
    pub replay: Option<PathBuf>,

    /// Ник или ID игрока osu!
    #[arg(short, long)]
    pub user: Option<String>,

    /// Конкретный ID скора для загрузки
    #[arg(long)]
    pub score_id: Option<u64>,

    /// Номер скора в профиле (с 1, например --best 1)
    #[arg(long, value_name = "INDEX")]
    pub best: Option<usize>,

    /// Категория скоров при использовании --best
    #[arg(long, value_enum, default_value_t = ScoreCategory::Best)]
    pub category: ScoreCategory,

    /// Подсказка ID набора карт (beatmapset_id) для зеркал
    #[arg(long)]
    pub beatmapset_id: Option<u64>,

    /// Использовать конкретный локальный .osu вместо скачивания с зеркал
    #[arg(long, value_name = "FILE")]
    pub osu_file: Option<PathBuf>,

    /// Дополнительные папки для поиска локальных .osr
    #[arg(long = "scan-dir", value_name = "DIR")]
    pub scan_dirs: Vec<PathBuf>,

    /// osu! API v2 OAuth access token
    #[arg(long, env = "OSU_OAUTH_TOKEN")]
    pub oauth_token: Option<String>,

    /// osu! OAuth Client ID
    #[arg(long, env = "OSU_CLIENT_ID")]
    pub client_id: Option<String>,

    /// osu! OAuth Client Secret
    #[arg(long, env = "OSU_CLIENT_SECRET")]
    pub client_secret: Option<String>,

    /// Скачать .osr через браузер (откроет osu.ppy.sh и подождёт файл в Загрузках)
    #[arg(long)]
    pub browser_download: bool,
}

impl ReplaySourceArgs {
    pub fn has_any_source(&self) -> bool {
        self.replay.is_some()
            || self.positional_replay.is_some()
            || self.user.is_some()
            || self.score_id.is_some()
    }
}

pub struct PreparedReplay {
    pub osr_path: PathBuf,
    pub replay: ParsedReplay,
    pub osu_file_path: PathBuf,
    pub beatmap_dir: PathBuf,
    pub beatmap: ProcessedBeatmap,
    pub sim: SimulationResult,
}

pub fn lookup_profile(
    user: &str,
    extra_scan_dirs: &[PathBuf],
    cache_root: Option<&Path>,
) -> Result<OnlineUserProfile> {
    let mut cfg = load_shared_config(cache_root);
    let mut scan_dirs: Vec<PathBuf> = cfg.scan_dirs.iter().map(PathBuf::from).collect();
    scan_dirs.extend(extra_scan_dirs.iter().cloned());
    let profile = lookup_user_replays(user, &scan_dirs)?;
    cfg.last_username = profile.username.clone();
    let _ = save_shared_config(cache_root, &cfg);
    Ok(profile)
}

pub fn download_score_osr(
    score_id: u64,
    local_hint: Option<&Path>,
    cache_root: Option<&Path>,
    extra_scan_dirs: &[PathBuf],
    oauth_override: Option<(&str, &str, &str)>,
    browser_download: bool,
    report: &dyn Fn(f64, String),
) -> Result<PathBuf> {
    let mut app_cfg = load_shared_config(cache_root);
    let mut scan_dirs: Vec<PathBuf> = app_cfg.scan_dirs.iter().map(PathBuf::from).collect();
    scan_dirs.extend(extra_scan_dirs.iter().cloned());

    if let Some(lp) = local_hint
        .filter(|p| p.is_file())
        .map(Path::to_path_buf)
        .or_else(|| find_local_osr_for_score(score_id, &scan_dirs))
    {
        return Ok(lp);
    }

    let (ovr_tok, ovr_cid, ovr_csec) = oauth_override.unwrap_or(("", "", ""));
    let token = if !ovr_tok.trim().is_empty() {
        ovr_tok.trim().to_string()
    } else {
        app_cfg.oauth_access_token.trim().to_string()
    };
    let cid = if !ovr_cid.trim().is_empty() {
        ovr_cid.trim().to_string()
    } else {
        app_cfg.oauth_client_id.trim().to_string()
    };
    let csec = if !ovr_csec.trim().is_empty() {
        ovr_csec.trim().to_string()
    } else {
        app_cfg.oauth_client_secret.trim().to_string()
    };

    if !token.is_empty() {
        report(0., format!("Загрузка реплея #{score_id} по OAuth"));
        match download_online_replay_with_token(&token, score_id, cache_root) {
            Ok(p) => return Ok(p),
            Err(e) if e.to_string().starts_with("UNAUTHORIZED:") => {
                if !cid.is_empty()
                    && !csec.is_empty()
                    && !app_cfg.oauth_refresh_token.is_empty()
                    && let Ok(tok) =
                        refresh_oauth_token(&cid, &csec, &app_cfg.oauth_refresh_token)
                {
                    app_cfg.oauth_access_token = tok.access_token.clone();
                    if let Some(rt) = tok.refresh_token {
                        app_cfg.oauth_refresh_token = rt;
                    }
                    let _ = save_shared_config(cache_root, &app_cfg);
                    if let Ok(p) = download_online_replay_with_token(
                        &app_cfg.oauth_access_token,
                        score_id,
                        cache_root,
                    ) {
                        return Ok(p);
                    }
                }
            }
            Err(e) => return Err(e),
        }
    }

    if !cid.is_empty() && !csec.is_empty() {
        report(0., "Получение токена osu! OAuth".into());
        let tok = fetch_client_credentials_token(&cid, &csec)?;
        app_cfg.oauth_client_id = cid;
        app_cfg.oauth_client_secret = csec;
        app_cfg.oauth_access_token = tok.access_token.clone();
        let _ = save_shared_config(cache_root, &app_cfg);
        return download_online_replay_with_token(&tok.access_token, score_id, cache_root);
    }

    if browser_download {
        let started_at = SystemTime::now();
        let url = browser_score_download_url(score_id);
        report(
            0.,
            format!("Открыт браузер для #{score_id} · ожидание .osr в Загрузках (30с)"),
        );
        open_url_in_browser(&url)?;
        if let Some(p) = wait_for_downloaded_osr(
            score_id,
            &scan_dirs,
            started_at,
            Duration::from_secs(30),
        ) {
            return Ok(p);
        }
        bail!("Не дождались скачивания .osr для скора #{score_id} за 30 секунд");
    }

    bail!(
        "NEED_AUTH: Скор #{score_id} не найден локально и OAuth не настроен. Нажмите B для скачивания через браузер или настройте osu! OAuth."
    )
}

pub fn resolve_replay_args(
    source: &ReplaySourceArgs,
    cache_root: Option<&Path>,
    report: &dyn Fn(f64, String),
) -> Result<(PathBuf, Option<u64>)> {
    if let Some(p) = source.replay.as_ref().or(source.positional_replay.as_ref()) {
        ensure!(p.is_file(), "Файл реплея не найден: {}", p.display());
        return Ok((p.clone(), source.beatmapset_id));
    }

    let mut chosen_score: Option<OnlineReplayScore> = None;
    let target_score_id = if let Some(sid) = source.score_id {
        if let Some(ref user) = source.user
            && let Ok(profile) = lookup_profile(user, &source.scan_dirs, cache_root)
        {
            chosen_score = profile.scores.into_iter().find(|s| s.score_id == sid);
        }
        sid
    } else if let Some(ref user) = source.user {
        report(0., format!("Поиск скоров игрока {user}"));
        let profile = lookup_profile(user, &source.scan_dirs, cache_root)?;
        let filtered: Vec<OnlineReplayScore> = profile
            .scores
            .into_iter()
            .filter(|s| source.category.matches(&s.category))
            .collect();
        let rank_idx = source.best.unwrap_or(1).max(1) - 1;
        let sc = filtered.get(rank_idx).cloned().ok_or_else(|| {
            anyhow!(
                "Нет реплея №{} в категории {} у игрока {}",
                rank_idx + 1,
                source.category.label(),
                profile.username
            )
        })?;
        let sid = sc.score_id;
        chosen_score = Some(sc);
        sid
    } else {
        bail!("Укажите .osr файл (--replay), --user <НИК> или --score-id <ID>");
    };

    let bms_hint = source
        .beatmapset_id
        .or_else(|| chosen_score.as_ref().map(|s| s.beatmapset_id).filter(|&id| id > 0));
    let local_hint = chosen_score
        .as_ref()
        .and_then(|s| s.local_osr_path.as_deref())
        .map(PathBuf::from);
    let ovr = (
        source.oauth_token.as_deref().unwrap_or(""),
        source.client_id.as_deref().unwrap_or(""),
        source.client_secret.as_deref().unwrap_or(""),
    );
    let osr_path = download_score_osr(
        target_score_id,
        local_hint.as_deref(),
        cache_root,
        &source.scan_dirs,
        Some(ovr),
        source.browser_download,
        report,
    )?;
    Ok((osr_path, bms_hint))
}

pub fn prepare_replay(
    osr_path: &Path,
    beatmapset_id: Option<u64>,
    osu_override: Option<&Path>,
    cache_root: Option<&Path>,
    report: &dyn Fn(f64, String),
) -> Result<PreparedReplay> {
    report(0., "Чтение реплея .osr".into());
    let replay = ParsedReplay::from_file(osr_path)?;
    ensure!(
        replay.mode == 0,
        "Поддерживается только osu!standard (получен режим {})",
        replay.mode
    );

    let (osu_file_path, beatmap_dir) = if let Some(local_osu) = osu_override {
        ensure!(local_osu.is_file(), "Карта не найдена: {}", local_osu.display());
        let dir = local_osu
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        (local_osu.to_path_buf(), dir)
    } else {
        report(0., "Поиск и загрузка карты по MD5".into());
        let resolved = ensure_beatmap_for_md5(&replay.beatmap_md5, beatmapset_id, cache_root)?;
        (resolved.osu_file_path, resolved.beatmap_dir)
    };

    report(0., "Симуляция реплея и расчёт PP".into());
    let beatmap = ProcessedBeatmap::from_osu_file(&osu_file_path, &replay.mods)?;
    let sim = simulate_replay(&beatmap, &replay);
    Ok(PreparedReplay {
        osr_path: osr_path.to_path_buf(),
        replay,
        osu_file_path,
        beatmap_dir,
        beatmap,
        sim,
    })
}

pub fn run_oauth_login(
    client_id: &str,
    client_secret: &str,
    port: u16,
    client_credentials: bool,
    open_browser: bool,
    cache_root: Option<&Path>,
    report: &dyn Fn(f64, String),
) -> Result<PathBuf> {
    let cid = client_id.trim().to_string();
    let csec = client_secret.trim().to_string();
    ensure!(!cid.is_empty() && !csec.is_empty(), "Укажите Client ID и Client Secret");

    let mut app_cfg = load_shared_config(cache_root);
    app_cfg.oauth_client_id = cid.clone();
    app_cfg.oauth_client_secret = csec.clone();

    let tok = if client_credentials {
        report(0., "Запрос токена client_credentials".into());
        fetch_client_credentials_token(&cid, &csec)?
    } else {
        let url = build_oauth_authorize_url(&cid, port);
        if open_browser {
            open_url_in_browser(&url)?;
        }
        report(
            0.,
            format!("Ожидание входа osu! OAuth на 127.0.0.1:{port}/callback"),
        );
        wait_for_oauth_callback_and_exchange(&cid, &csec, port)?
    };

    app_cfg.oauth_access_token = tok.access_token;
    if let Some(rt) = tok.refresh_token {
        app_cfg.oauth_refresh_token = rt;
    }
    save_shared_config(cache_root, &app_cfg)?;
    Ok(config_file_path(cache_root))
}

pub fn format_score_row(s: &OnlineReplayScore) -> String {
    let mark = if s.local_osr_path.is_some() { "◆" } else { " " };
    let pp = s
        .pp
        .map(|v| format!("{v:.0}pp"))
        .unwrap_or_else(|| "   -".into());
    let mods = if s.mods.is_empty() {
        "NM".into()
    } else {
        s.mods.join("")
    };
    format!(
        "{mark} {:>2} {:>6.2}% {:>4}x {:>6} {:<6} {} — {} [{}]",
        s.rank, s.accuracy, s.max_combo, pp, mods, s.artist, s.title, s.version
    )
}
