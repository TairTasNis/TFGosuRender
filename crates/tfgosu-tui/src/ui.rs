use crate::{
    Settings, Source,
    catalog::{self, Set},
    config::{
        ENCODERS, FPS_PRESETS, RES_PRESETS, cq_hint, encoder_label, load_shared_config,
        mods_label, parse_resolution, resolution_label, resolution_short, save_shared_config,
        summary_line, toggle_mod,
    },
    render::SHOTS,
    replay::{self, PreparedReplay, ScoreCategory},
};
use anyhow::Result;
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode as K, KeyEvent,
        KeyEventKind, KeyModifiers,
    },
    execute,
};
use osu_renderer_core::{
    mirrors::default_cache_root,
    osu_web::{OnlineReplayScore, OnlineUserProfile},
    renderer::RenderConfig,
};
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Gauge, List, ListState, Paragraph, Wrap},
};
use std::{
    fs,
    io::stdout,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};
use unicode_width::UnicodeWidthStr;

const PINK: Color = Color::Rgb(255, 130, 176);
const MINT: Color = Color::Rgb(120, 231, 210);
const BG: Color = Color::Rgb(18, 20, 31);
const DIM: Color = Color::Rgb(159, 166, 192);
const TEXT: Color = Color::Rgb(237, 237, 248);

const SETTINGS_COUNT: usize = 27;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingField {
    Resolution,
    Fps,
    OutputDir,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OAuthField {
    ClientId,
    ClientSecret,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Home,
    Skins,
    Path,
    Query,
    Sets,
    Levels,
    ReplayMenu,
    OsrPath,
    UserQuery,
    UserScores,
    ReplayReady,
    Settings,
    SettingInput(SettingField),
    OAuth,
    OAuthInput(OAuthField),
    Working,
    Done,
}

enum Message {
    Progress(f64, String),
    Found(Vec<Set>, String),
    Profile(OnlineUserProfile),
    ReplayLoaded(Arc<PreparedReplay>),
    OAuthSaved,
    Saved(PathBuf),
    Error(String),
}

struct App {
    cfg: Settings,
    page: Page,
    return_page: Page,
    index: usize,
    set: usize,
    sets: Vec<Set>,
    skins: Vec<PathBuf>,
    filtered: Vec<PathBuf>,
    filter: String,
    input: String,
    query: String,
    username: String,
    profile: Option<OnlineUserProfile>,
    category: ScoreCategory,
    loaded_replay: Option<Arc<PreparedReplay>>,
    oauth_client_id: String,
    oauth_client_secret: String,
    has_oauth_token: bool,
    note: String,
    error: String,
    back: Page,
    rx: Option<Receiver<Message>>,
    cancellable_disconnect: bool,
    cancelled: Arc<AtomicBool>,
    ratio: f64,
    status: String,
    saved: PathBuf,
}

fn label(p: &Path) -> String {
    match p.to_str() {
        Some(s) if s.eq_ignore_ascii_case("classic") => "Classic  /  встроенный".into(),
        Some(s) if s.eq_ignore_ascii_case("builtin") || s.eq_ignore_ascii_case("argon") => {
            "Argon  /  встроенный".into()
        }
        _ => p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .trim()
            .to_owned(),
    }
}

fn clean(s: &str) -> &str {
    s.trim().trim_matches(['"', '\'']).trim()
}

pub fn discover_skins(cfg: &Settings, extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from("classic"), PathBuf::from("builtin")];
    let shared = load_shared_config(cfg.cache_dir.as_deref());
    let mut roots = vec![
        PathBuf::from("skins"),
        PathBuf::from(r"D:\Osu\exports"),
        default_cache_root().join("skins"),
    ];
    roots.extend(shared.skin_dirs.iter().map(PathBuf::from));
    roots.extend(extra_dirs.iter().cloned());
    if let Some(root) = cfg.songs.as_deref().and_then(Path::parent) {
        roots.push(root.join("Skins"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("osu!").join("Skins"));
    }
    if let Some(roaming) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(roaming).join("osu").join("exports"));
    }
    for dir in roots {
        for item in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = item.path();
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("osk"))
                || path.join("skin.ini").is_file()
                || path.join("skininfo.json").is_file()
            {
                paths.push(path);
            }
        }
    }
    paths[2..].sort_by_key(|p| label(p).to_lowercase());
    paths.dedup();
    paths
}

impl App {
    fn new(cfg: Settings) -> Self {
        let shared = load_shared_config(cfg.cache_dir.as_deref());
        Self {
            skins: vec![],
            filtered: vec![],
            filter: String::new(),
            username: shared.last_username,
            oauth_client_id: shared.oauth_client_id,
            oauth_client_secret: shared.oauth_client_secret,
            has_oauth_token: !shared.oauth_access_token.trim().is_empty(),
            cfg,
            page: Page::Home,
            return_page: Page::Home,
            index: 0,
            set: 0,
            sets: vec![],
            input: String::new(),
            query: String::new(),
            profile: None,
            category: ScoreCategory::All,
            loaded_replay: None,
            note: String::new(),
            error: String::new(),
            back: Page::Home,
            rx: None,
            cancellable_disconnect: false,
            cancelled: Arc::default(),
            ratio: 0.,
            status: String::new(),
            saved: PathBuf::new(),
        }
    }

    fn persist_settings(&self) {
        let mut shared = load_shared_config(self.cfg.cache_dir.as_deref());
        shared.render = self.cfg.render.clone();
        shared.mods = self.cfg.mods.clone();
        shared.selected_skin_path = self.cfg.skin.to_string_lossy().into_owned();
        shared.output_dir = self.cfg.output.to_string_lossy().into_owned();
        shared.oauth_client_id = self.oauth_client_id.clone();
        shared.oauth_client_secret = self.oauth_client_secret.clone();
        if !self.username.trim().is_empty() {
            shared.last_username = self.username.trim().to_string();
        }
        let _ = save_shared_config(self.cfg.cache_dir.as_deref(), &shared);
    }

    fn filtered_scores(&self) -> Vec<&OnlineReplayScore> {
        let Some(ref prof) = self.profile else {
            return vec![];
        };
        prof.scores
            .iter()
            .filter(|s| self.category.matches(&s.category))
            .collect()
    }

    fn filter_skins(&mut self) {
        let q = self.filter.to_lowercase();
        self.filtered = self
            .skins
            .iter()
            .filter(|path| label(path).to_lowercase().contains(&q))
            .cloned()
            .collect();
        self.index = usize::from(!q.is_empty() && !self.filtered.is_empty());
    }

    fn go(&mut self, page: Page, index: usize) {
        self.page = page;
        self.index = index;
        self.error.clear();
        match page {
            Page::Query => self.input = self.query.clone(),
            Page::UserQuery => self.input = self.username.clone(),
            Page::Path | Page::OsrPath => self.input.clear(),
            Page::SettingInput(SettingField::Resolution) => {
                self.input = format!("{}x{}", self.cfg.render.width, self.cfg.render.height);
            }
            Page::SettingInput(SettingField::Fps) => {
                self.input = self.cfg.render.fps.to_string();
            }
            Page::SettingInput(SettingField::OutputDir) => {
                self.input = self.cfg.output.display().to_string();
            }
            Page::OAuthInput(OAuthField::ClientId) => {
                self.input = self.oauth_client_id.clone();
            }
            Page::OAuthInput(OAuthField::ClientSecret) => {
                self.input = self.oauth_client_secret.clone();
            }
            _ => {}
        }
    }

    fn select_skin(&mut self, path: PathBuf) {
        let is_builtin = path.to_str().is_some_and(|s| {
            s.eq_ignore_ascii_case("classic")
                || s.eq_ignore_ascii_case("builtin")
                || s.eq_ignore_ascii_case("argon")
        });
        if !path.exists() && !is_builtin {
            self.error = "Не найден файл или каталог".into();
            return;
        }
        self.cfg.skin = path;
        self.persist_settings();
        let ret = self.return_page;
        let idx = if ret == Page::Home { 1 } else { 0 };
        self.go(ret, idx);
    }

    fn spawn_job(
        &mut self,
        initial_status: impl Into<String>,
        disconnect_on_cancel: bool,
        task: impl FnOnce(Arc<AtomicBool>, mpsc::Sender<Message>) + Send + 'static,
    ) {
        self.back = self.page;
        self.cancellable_disconnect = disconnect_on_cancel;
        self.page = Page::Working;
        self.status = initial_status.into();
        self.error.clear();
        self.ratio = 0.;
        self.cancelled = Arc::default();
        let flag = self.cancelled.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || task(flag, tx));
    }

    fn start_render(&mut self, source: Source) {
        let cfg = self.cfg.clone();
        self.spawn_job("Подготовка рендера", false, move |flag, tx| {
            let res = cfg
                .render(source, &flag, |r, t| {
                    let _ = tx.send(Message::Progress(r, t));
                })
                .map(Message::Saved);
            let _ = tx.send(res.unwrap_or_else(|e| Message::Error(format!("{e:#}"))));
        });
    }

    fn start_map_search(&mut self) {
        let cfg = self.cfg.clone();
        let query = self.query.clone();
        self.spawn_job("Поиск карт", true, move |_, tx| {
            let res = catalog::search(&query, cfg.songs.as_deref(), cfg.offline)
                .map(|(v, n)| Message::Found(v, n));
            let _ = tx.send(res.unwrap_or_else(|e| Message::Error(format!("{e:#}"))));
        });
    }

    fn start_user_lookup(&mut self) {
        let user = self.username.clone();
        let cache = self.cfg.cache_dir.clone();
        self.spawn_job(format!("Поиск реплеев игрока {user}"), true, move |_, tx| {
            let res = replay::lookup_profile(&user, &[], cache.as_deref()).map(Message::Profile);
            let _ = tx.send(res.unwrap_or_else(|e| Message::Error(format!("{e:#}"))));
        });
    }

    fn start_load_osr(&mut self, osr: PathBuf, bms_id: Option<u64>) {
        let cache = self.cfg.cache_dir.clone();
        self.spawn_job("Загрузка .osr и карты", true, move |_, tx| {
            let res = replay::prepare_replay(&osr, bms_id, None, cache.as_deref(), &|r, t| {
                let _ = tx.send(Message::Progress(r, t));
            })
            .map(|p| Message::ReplayLoaded(Arc::new(p)));
            let _ = tx.send(res.unwrap_or_else(|e| Message::Error(format!("{e:#}"))));
        });
    }

    fn start_load_score(&mut self, score: OnlineReplayScore, browser_download: bool) {
        let cache = self.cfg.cache_dir.clone();
        self.spawn_job(
            format!("Загрузка реплея #{}", score.score_id),
            true,
            move |_, tx| {
                let local_hint = score.local_osr_path.as_deref().map(PathBuf::from);
                let bms = (score.beatmapset_id > 0).then_some(score.beatmapset_id);
                let res = replay::download_score_osr(
                    score.score_id,
                    local_hint.as_deref(),
                    cache.as_deref(),
                    &[],
                    None,
                    browser_download,
                    &|r, t| {
                        let _ = tx.send(Message::Progress(r, t));
                    },
                )
                .and_then(|osr| {
                    replay::prepare_replay(&osr, bms, None, cache.as_deref(), &|r, t| {
                        let _ = tx.send(Message::Progress(r, t));
                    })
                })
                .map(|p| Message::ReplayLoaded(Arc::new(p)));
                let _ = tx.send(res.unwrap_or_else(|e| Message::Error(format!("{e:#}"))));
            },
        );
    }

    fn start_oauth(&mut self, client_credentials: bool) {
        let cid = self.oauth_client_id.clone();
        let csec = self.oauth_client_secret.clone();
        let cache = self.cfg.cache_dir.clone();
        self.spawn_job("Авторизация osu! OAuth", true, move |_, tx| {
            let res = replay::run_oauth_login(
                &cid,
                &csec,
                39812,
                client_credentials,
                true,
                cache.as_deref(),
                &|r, t| {
                    let _ = tx.send(Message::Progress(r, t));
                },
            )
            .map(|_| Message::OAuthSaved);
            let _ = tx.send(res.unwrap_or_else(|e| Message::Error(format!("{e:#}"))));
        });
    }

    fn poll(&mut self) {
        while let Some(rx) = &self.rx {
            let msg = match rx.try_recv() {
                Ok(m) => m,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    Message::Error("Задача неожиданно остановилась".into())
                }
            };
            match msg {
                Message::Progress(r, t) => {
                    self.ratio = r.clamp(self.ratio, 1.);
                    self.status = t;
                    continue;
                }
                Message::Saved(path) => {
                    self.saved = path;
                    self.go(Page::Done, 0);
                }
                Message::Found(v, n) => {
                    self.sets = v;
                    self.note = n;
                    self.go(Page::Sets, 0);
                }
                Message::Profile(prof) => {
                    self.username = prof.username.clone();
                    self.profile = Some(prof);
                    self.category = ScoreCategory::All;
                    self.go(Page::UserScores, 0);
                }
                Message::ReplayLoaded(sess) => {
                    self.loaded_replay = Some(sess);
                    self.go(Page::ReplayReady, 0);
                }
                Message::OAuthSaved => {
                    self.has_oauth_token = true;
                    self.note = "OAuth токен сохранён".into();
                    self.go(Page::OAuth, 0);
                }
                Message::Error(e) => {
                    self.page = self.back;
                    self.error = if self.cancelled.load(Ordering::Relaxed) {
                        "Отменено".into()
                    } else {
                        e.strip_prefix("NEED_AUTH: ").unwrap_or(&e).to_string()
                    };
                }
            }
            self.rx = None;
        }
    }

    fn len(&self) -> usize {
        match self.page {
            Page::Home => 6,
            Page::Skins => self.filtered.len() + 1,
            Page::Sets => self.sets.len(),
            Page::Levels => self.sets[self.set].beatmaps.len(),
            Page::ReplayMenu => 3,
            Page::UserScores => self.filtered_scores().len(),
            Page::ReplayReady => 5,
            Page::Settings => SETTINGS_COUNT,
            Page::OAuth => 5,
            _ => 0,
        }
    }

    fn adjust_setting(&mut self, dir: i32) {
        match self.index {
            0 => toggle_mod(&mut self.cfg.mods, "HD"),
            1 => toggle_mod(&mut self.cfg.mods, "HR"),
            2 => toggle_mod(&mut self.cfg.mods, "DT"),
            3 => toggle_mod(&mut self.cfg.mods, "NC"),
            4 => {
                let rc = &mut self.cfg.render;
                let cur = RES_PRESETS
                    .iter()
                    .position(|&(_, w, h)| w == rc.width && h == rc.height)
                    .unwrap_or(3);
                let next = (cur as i32 + dir).rem_euclid(RES_PRESETS.len() as i32) as usize;
                rc.width = RES_PRESETS[next].1;
                rc.height = RES_PRESETS[next].2;
            }
            5 => {
                let rc = &mut self.cfg.render;
                let cur = FPS_PRESETS
                    .iter()
                    .position(|&f| f == rc.fps)
                    .unwrap_or(1);
                let next = (cur as i32 + dir).rem_euclid(FPS_PRESETS.len() as i32) as usize;
                rc.fps = FPS_PRESETS[next];
            }
            6 => self.cfg.render.ssaa_scale = if self.cfg.render.ssaa_scale == 2 { 1 } else { 2 },
            7 => {
                let rc = &mut self.cfg.render;
                let cur = ENCODERS.iter().position(|&e| e == rc.encoder).unwrap_or(0);
                let next = (cur as i32 + dir).rem_euclid(ENCODERS.len() as i32) as usize;
                rc.encoder = ENCODERS[next];
            }
            8 => {
                self.cfg.render.video_cq =
                    (self.cfg.render.video_cq as i32 + dir).clamp(0, 51) as u32;
            }
            9 => {
                let pct = ((self.cfg.render.background_dim * 100.0).round() as i32 + dir * 5)
                    .clamp(0, 100);
                self.cfg.render.background_dim = pct as f32 / 100.0;
            }
            10 => {
                let v = ((self.cfg.render.cursor_size * 20.0).round() as i32 + dir).clamp(4, 80);
                self.cfg.render.cursor_size = v as f32 / 20.0;
            }
            11 => {
                let pct = ((self.cfg.render.music_volume * 100.0).round() as i32 + dir * 5)
                    .clamp(0, 100);
                self.cfg.render.music_volume = pct as f32 / 100.0;
            }
            12 => {
                let pct = ((self.cfg.render.hitsound_volume * 100.0).round() as i32 + dir * 5)
                    .clamp(0, 100);
                self.cfg.render.hitsound_volume = pct as f32 / 100.0;
            }
            13 => {
                let half =
                    ((self.cfg.render.end_screen_seconds * 2.0).round() as i32 + dir).clamp(0, 20);
                self.cfg.render.end_screen_seconds = half as f64 / 2.0;
            }
            14 => self.cfg.render.show_pp_counter = !self.cfg.render.show_pp_counter,
            15 => self.cfg.render.show_hit_error_meter = !self.cfg.render.show_hit_error_meter,
            16 => self.cfg.render.show_key_counter = !self.cfg.render.show_key_counter,
            17 => self.cfg.render.show_combo_burst = !self.cfg.render.show_combo_burst,
            18 => {
                self.cfg.render.show_slider_break_cross = !self.cfg.render.show_slider_break_cross
            }
            19 => self.cfg.render.show_beatmap_video = !self.cfg.render.show_beatmap_video,
            20 => self.cfg.render.snaking_sliders = !self.cfg.render.snaking_sliders,
            21 => self.cfg.render.hit_lighting = !self.cfg.render.hit_lighting,
            22 => self.cfg.render.hit_animations = !self.cfg.render.hit_animations,
            23 => {
                self.cfg.render.ignore_beatmap_combo_colours =
                    !self.cfg.render.ignore_beatmap_combo_colours
            }
            24 => {
                self.cfg.render.ignore_beatmap_hitsounds = !self.cfg.render.ignore_beatmap_hitsounds
            }
            _ => return,
        }
        self.persist_settings();
    }

    fn open_skins(&mut self, ret: Page) {
        self.return_page = ret;
        self.skins = discover_skins(&self.cfg, &[]);
        self.filter.clear();
        self.filter_skins();
        self.go(Page::Skins, 0);
    }

    fn open_settings(&mut self, ret: Page) {
        self.return_page = ret;
        self.go(Page::Settings, 0);
    }

    fn enter(&mut self) -> bool {
        match self.page {
            Page::Home => match self.index {
                0 => self.open_skins(Page::Home),
                1 => self.start_render(Source::Stills),
                2 => self.go(Page::Query, 0),
                3 => self.go(Page::ReplayMenu, 0),
                4 => self.open_settings(Page::Home),
                _ => return true,
            },
            Page::Skins => {
                if self.index == 0 {
                    self.go(Page::Path, 0)
                } else {
                    self.select_skin(self.filtered[self.index - 1].clone())
                }
            }
            Page::Path => self.select_skin(PathBuf::from(clean(&self.input))),
            Page::Query => {
                let q = clean(&self.input);
                if q.is_empty() {
                    self.error = "Введите название карты или путь к .osu / .osr".into();
                } else if q.to_lowercase().ends_with(".osr") {
                    self.start_load_osr(PathBuf::from(q), None);
                } else if q.to_lowercase().ends_with(".osu") {
                    self.start_render(Source::Local(crate::library::Local::File(q.into())));
                } else {
                    self.query = q.to_string();
                    self.start_map_search();
                }
            }
            Page::Sets => {
                self.set = self.index;
                self.go(Page::Levels, 0);
            }
            Page::Levels => {
                let set = &self.sets[self.set];
                let d = &set.beatmaps[self.index];
                self.start_render(d.local.clone().map(Source::Local).unwrap_or(
                    Source::Online {
                        id: d.id,
                        set_id: (set.id > 0).then_some(set.id),
                    },
                ));
            }
            Page::ReplayMenu => match self.index {
                0 => self.go(Page::OsrPath, 0),
                1 => self.go(Page::UserQuery, 0),
                2 => self.go(Page::OAuth, 0),
                _ => {}
            },
            Page::OsrPath => {
                let p = clean(&self.input);
                if p.is_empty() {
                    self.error = "Введите или вставьте путь к файлу .osr".into();
                } else {
                    self.start_load_osr(PathBuf::from(p), None);
                }
            }
            Page::UserQuery => {
                let u = clean(&self.input);
                if u.is_empty() {
                    self.error = "Введите ник или ID игрока osu!".into();
                } else {
                    self.username = u.to_string();
                    self.start_user_lookup();
                }
            }
            Page::UserScores => {
                let scores = self.filtered_scores();
                if let Some(score) = scores.get(self.index).copied().cloned() {
                    self.start_load_score(score, false);
                }
            }
            Page::ReplayReady => {
                let Some(sess) = self.loaded_replay.clone() else {
                    self.go(Page::ReplayMenu, 0);
                    return false;
                };
                match self.index {
                    0 => self.start_render(Source::ReplayVideo {
                        sess,
                        explicit_output: None,
                    }),
                    1 => self.start_render(Source::ReplayFrame {
                        sess,
                        explicit_output: None,
                        time_ms: None,
                        progress: 0.35,
                        end_screen: false,
                    }),
                    2 => self.start_render(Source::ReplayFrame {
                        sess,
                        explicit_output: None,
                        time_ms: None,
                        progress: 0.35,
                        end_screen: true,
                    }),
                    3 => self.open_settings(Page::ReplayReady),
                    4 => self.open_skins(Page::ReplayReady),
                    _ => {}
                }
            }
            Page::Settings => match self.index {
                4 => self.go(Page::SettingInput(SettingField::Resolution), 0),
                5 => self.go(Page::SettingInput(SettingField::Fps), 0),
                25 => self.go(Page::SettingInput(SettingField::OutputDir), 0),
                26 => {
                    self.cfg.render = RenderConfig::default();
                    self.cfg.mods.clear();
                    self.persist_settings();
                    self.note = "Настройки и моды сброшены по умолчанию".into();
                }
                _ => self.adjust_setting(1),
            },
            Page::SettingInput(field) => {
                let val = clean(&self.input).to_string();
                match field {
                    SettingField::Resolution => match parse_resolution(&val) {
                        Ok((w, h)) => {
                            self.cfg.render.width = w;
                            self.cfg.render.height = h;
                            self.persist_settings();
                            self.go(Page::Settings, 4);
                        }
                        Err(e) => self.error = format!("{e:#}"),
                    },
                    SettingField::Fps => match val.parse::<u32>() {
                        Ok(f) if (1..=480).contains(&f) => {
                            self.cfg.render.fps = f;
                            self.persist_settings();
                            self.go(Page::Settings, 5);
                        }
                        _ => self.error = "Введите число от 1 до 480".into(),
                    },
                    SettingField::OutputDir => {
                        if val.is_empty() {
                            self.error = "Укажите путь к папке вывода".into();
                        } else {
                            let path = PathBuf::from(&val);
                            self.cfg.output = std::path::absolute(&path).unwrap_or(path);
                            self.persist_settings();
                            self.go(Page::Settings, 25);
                        }
                    }
                }
            }
            Page::OAuth => match self.index {
                0 => self.go(Page::OAuthInput(OAuthField::ClientId), 0),
                1 => self.go(Page::OAuthInput(OAuthField::ClientSecret), 0),
                2 => self.start_oauth(false),
                3 => self.start_oauth(true),
                4 => {
                    let mut shared = load_shared_config(self.cfg.cache_dir.as_deref());
                    shared.oauth_access_token.clear();
                    shared.oauth_refresh_token.clear();
                    let _ = save_shared_config(self.cfg.cache_dir.as_deref(), &shared);
                    self.has_oauth_token = false;
                    self.note = "Токен очищен".into();
                }
                _ => {}
            },
            Page::OAuthInput(field) => {
                let val = clean(&self.input).to_string();
                match field {
                    OAuthField::ClientId => {
                        self.oauth_client_id = val;
                        self.persist_settings();
                        self.go(Page::OAuth, 0);
                    }
                    OAuthField::ClientSecret => {
                        self.oauth_client_secret = val;
                        self.persist_settings();
                        self.go(Page::OAuth, 1);
                    }
                }
            }
            Page::Done => {
                if self.loaded_replay.is_some() && self.back == Page::ReplayReady {
                    self.go(Page::ReplayReady, 0);
                } else {
                    self.go(Page::Home, 1);
                }
            }
            _ => {}
        }
        false
    }

    fn key(&mut self, k: KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let quit = ctrl && k.code == K::Char('c');
        if self.page == Page::Working {
            if k.code == K::Esc || quit {
                self.cancelled.store(true, Ordering::Relaxed);
                if self.cancellable_disconnect {
                    self.rx = None;
                    self.page = self.back;
                }
            }
            return false;
        }
        if quit {
            return true;
        }
        self.error.clear();

        let is_text_input = matches!(
            self.page,
            Page::Query
                | Page::Path
                | Page::OsrPath
                | Page::UserQuery
                | Page::SettingInput(_)
                | Page::OAuthInput(_)
        );

        match k.code {
            K::Esc => match self.page {
                Page::Home => return true,
                Page::Skins => self.go(self.return_page, 0),
                Page::Path => self.go(Page::Skins, 0),
                Page::Levels => self.go(Page::Sets, self.set),
                Page::Sets => self.go(Page::Query, 0),
                Page::Query => self.go(Page::Home, 2),
                Page::ReplayMenu => self.go(Page::Home, 3),
                Page::OsrPath | Page::UserQuery | Page::OAuth => self.go(Page::ReplayMenu, 0),
                Page::UserScores => self.go(Page::UserQuery, 0),
                Page::ReplayReady => {
                    if self.profile.is_some() {
                        self.go(Page::UserScores, 0);
                    } else {
                        self.go(Page::ReplayMenu, 0);
                    }
                }
                Page::Settings => self.go(self.return_page, 0),
                Page::SettingInput(SettingField::Resolution) => self.go(Page::Settings, 4),
                Page::SettingInput(SettingField::Fps) => self.go(Page::Settings, 5),
                Page::SettingInput(SettingField::OutputDir) => self.go(Page::Settings, 24),
                Page::OAuthInput(OAuthField::ClientId) => self.go(Page::OAuth, 0),
                Page::OAuthInput(OAuthField::ClientSecret) => self.go(Page::OAuth, 1),
                _ => self.go(Page::Home, 0),
            },
            K::Enter => return self.enter(),
            K::Left if self.page == Page::Settings => self.adjust_setting(-1),
            K::Right | K::Char(' ') if self.page == Page::Settings => self.adjust_setting(1),
            K::Tab if self.page == Page::UserScores => {
                self.category = self.category.next();
                self.index = 0;
            }
            K::Char('b') | K::Char('B') if self.page == Page::UserScores => {
                let scores = self.filtered_scores();
                if let Some(score) = scores.get(self.index).copied().cloned() {
                    self.start_load_score(score, true);
                }
            }
            K::Char('o') | K::Char('O') if self.page == Page::UserScores => {
                self.go(Page::OAuth, 0);
            }
            K::Char('s') | K::Char('S') if self.page == Page::Levels => {
                self.open_settings(Page::Levels);
            }
            K::Char(c) if self.page == Page::Skins => {
                if ctrl && c == 'u' {
                    self.filter.clear();
                } else if !ctrl {
                    self.filter.push(c);
                }
                self.filter_skins();
            }
            K::Backspace if self.page == Page::Skins => {
                self.filter.pop();
                self.filter_skins();
            }
            #[cfg(windows)]
            K::Char('o') | K::Char('O') if self.page == Page::Done => {
                let folder = if self.saved.is_dir() {
                    self.saved.as_path()
                } else {
                    self.saved.parent().unwrap_or(&self.saved)
                };
                if let Err(e) = std::process::Command::new("explorer.exe")
                    .arg(folder)
                    .spawn()
                {
                    self.error = e.to_string();
                }
            }
            code if is_text_input => match code {
                K::Char('u') if ctrl => self.input.clear(),
                K::Char(c) if !ctrl => self.input.push(c),
                K::Backspace => {
                    self.input.pop();
                }
                _ => {}
            },
            K::Up => self.index = self.index.saturating_sub(1),
            K::Down => self.index = (self.index + 1).min(self.len().saturating_sub(1)),
            K::PageUp => self.index = self.index.saturating_sub(10),
            K::PageDown => self.index = (self.index + 10).min(self.len().saturating_sub(1)),
            K::Home => self.index = 0,
            K::End => self.index = self.len().saturating_sub(1),
            K::Char('q') => return true,
            _ => {}
        }
        false
    }

    fn settings_rows(&self) -> Vec<String> {
        let rc = &self.cfg.render;
        let flag = |b: bool| if b { "Вкл" } else { "Выкл" };
        let has_mod = |m: &str| self.cfg.mods.iter().any(|x| x.eq_ignore_ascii_case(m));
        let ssaa = if rc.ssaa_scale == 2 {
            "2x  (4x MSAA + 2x SSAA)"
        } else {
            "1x  (4x MSAA + Mipmaps)"
        };
        let end_s = if rc.end_screen_seconds <= 0.0 {
            "выкл".into()
        } else {
            format!("{:.1} с", rc.end_screen_seconds)
        };
        vec![
            format!("{:<34} {}", "Мод: Hidden (HD)", flag(has_mod("HD"))),
            format!("{:<34} {}", "Мод: Hard Rock (HR)", flag(has_mod("HR"))),
            format!("{:<34} {}", "Мод: Double Time (DT)", flag(has_mod("DT"))),
            format!("{:<34} {}", "Мод: Nightcore (NC)", flag(has_mod("NC"))),
            format!(
                "{:<34} {}",
                "Разрешение",
                resolution_label(rc.width, rc.height)
            ),
            format!("{:<34} {} fps", "Частота кадров (FPS)", rc.fps),
            format!("{:<34} {ssaa}", "Сглаживание (SSAA)"),
            format!(
                "{:<34} {}",
                "H.264 Энкодер",
                encoder_label(rc.encoder)
            ),
            format!(
                "{:<34} {}  ({})",
                "Качество видео (CQ/CRF)",
                rc.video_cq,
                cq_hint(rc.video_cq)
            ),
            format!(
                "{:<34} {}%",
                "Затемнение фона",
                (rc.background_dim * 100.0).round() as u32
            ),
            format!("{:<34} {:.2}x", "Размер курсора", rc.cursor_size),
            format!(
                "{:<34} {}%",
                "Громкость музыки",
                (rc.music_volume * 100.0).round() as u32
            ),
            format!(
                "{:<34} {}%",
                "Громкость хитсаундов",
                (rc.hitsound_volume * 100.0).round() as u32
            ),
            format!("{:<34} {end_s}", "Экран результатов (End Screen)"),
            format!("{:<34} {}", "Счётчик PP", flag(rc.show_pp_counter)),
            format!(
                "{:<34} {}",
                "Hit Error Meter",
                flag(rc.show_hit_error_meter)
            ),
            format!(
                "{:<34} {}",
                "Key Counter (клавиши)",
                flag(rc.show_key_counter)
            ),
            format!("{:<34} {}", "Combo Bursts", flag(rc.show_combo_burst)),
            format!(
                "{:<34} {}",
                "Крестик слайдербрейка",
                flag(rc.show_slider_break_cross)
            ),
            format!(
                "{:<34} {}",
                "Видео и сториборд карты",
                flag(rc.show_beatmap_video)
            ),
            format!("{:<34} {}", "Snaking-слайдеры", flag(rc.snaking_sliders)),
            format!("{:<34} {}", "Hit Lighting (свечение)", flag(rc.hit_lighting)),
            format!(
                "{:<34} {}",
                "Анимация попадания (Hit Anim)",
                flag(rc.hit_animations)
            ),
            format!(
                "{:<34} {}",
                "Только цвета комбо скина",
                flag(rc.ignore_beatmap_combo_colours)
            ),
            format!(
                "{:<34} {}",
                "Игнорировать хитсаунды карты",
                flag(rc.ignore_beatmap_hitsounds)
            ),
            format!("{:<34} {}", "Папка вывода", self.cfg.output.display()),
            "↺  Сбросить настройки по умолчанию".into(),
        ]
    }

    fn rows(&self) -> Vec<String> {
        let rc = &self.cfg.render;
        match self.page {
            Page::Home => vec![
                "01   Сменить скин".into(),
                "02   Превью скина   /   7 PNG   ·   3840 × 2160".into(),
                format!(
                    "03   Автоплей карты   /   MP4   ·   {} {}fps · {}",
                    resolution_short(rc.width, rc.height),
                    rc.fps,
                    mods_label(&self.cfg.mods)
                ),
                "04   Реплей .osr / Игрок   /   MP4 или PNG".into(),
                "05   Настройки и моды   /   HD/HR/DT/NC, качество, HUD".into(),
                "06   Выход".into(),
            ],
            Page::Skins => std::iter::once("+  Вставить путь к .osk или папке".to_owned())
                .chain(self.filtered.iter().map(|p| label(p)))
                .collect(),
            Page::Sets => self
                .sets
                .iter()
                .map(|s| {
                    let mark = if s.beatmaps.iter().any(|d| d.local.is_some()) {
                        "◆"
                    } else {
                        " "
                    };
                    format!(
                        "{mark} {} — {}   /   {}   ·   {}",
                        s.artist,
                        s.title,
                        s.creator,
                        s.beatmaps.len()
                    )
                })
                .collect(),
            Page::Levels => self.sets[self.set]
                .beatmaps
                .iter()
                .map(|d| d.details())
                .collect(),
            Page::ReplayMenu => vec![
                "01   Открыть локальный файл .osr".into(),
                "02   Найти реплеи игрока osu! по нику".into(),
                format!(
                    "03   Настроить osu! OAuth2   ({})",
                    if self.has_oauth_token {
                        "токен сохранён"
                    } else {
                        "не настроен"
                    }
                ),
            ],
            Page::UserScores => self
                .filtered_scores()
                .into_iter()
                .map(replay::format_score_row)
                .collect(),
            Page::ReplayReady => vec![
                format!(
                    "01   Рендерить видео MP4   ·   {} {}fps · SSAA {}x · CQ {}",
                    resolution_short(rc.width, rc.height),
                    rc.fps,
                    rc.ssaa_scale,
                    rc.video_cq
                ),
                format!(
                    "02   Кадр геймплея PNG (35%)   ·   {}×{}",
                    rc.width, rc.height
                ),
                format!(
                    "03   Кадр End Screen PNG   ·   {}×{}",
                    rc.width, rc.height
                ),
                "04   Настройки рендера   /   качество, HUD, звук".into(),
                "05   Сменить скин".into(),
            ],
            Page::Settings => self.settings_rows(),
            Page::OAuth => vec![
                format!(
                    "01   Client ID:      {}",
                    if self.oauth_client_id.is_empty() {
                        "(не задан)"
                    } else {
                        &self.oauth_client_id
                    }
                ),
                format!(
                    "02   Client Secret:  {}",
                    if self.oauth_client_secret.is_empty() {
                        "(не задан)"
                    } else {
                        "•••••••• (задан)"
                    }
                ),
                "03   Войти через браузер (OAuth2, порт 39812)".into(),
                "04   Получить токен без браузера (client_credentials)".into(),
                "05   Очистить сохранённый токен".into(),
            ],
            _ => vec![],
        }
    }

    fn draw(&self, f: &mut Frame) {
        let area = f.area();
        f.render_widget(Block::new().bg(BG).fg(TEXT), area);
        if area.width < 44 || area.height < 16 {
            f.render_widget(
                Paragraph::new("Увеличьте терминал до 44 × 16").fg(PINK),
                area,
            );
            return;
        }
        let w = area.width.min(112);
        let h = area.height.min(36);
        let pane =
            Rect::new((area.width - w) / 2, (area.height - h) / 2, w, h).inner(Margin::new(2, 1));
        let [head, meta, body, msg, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .areas(pane);
        f.render_widget(
            Line::from(vec![
                "●  TFG ".bold().fg(PINK),
                " /  OSU RENDERER".bold(),
                "     скины · автоплей · реплеи".fg(DIM),
            ]),
            head,
        );
        f.render_widget(
            Paragraph::new(vec![
                Line::from(vec!["Скин      ".fg(DIM), label(&self.cfg.skin).fg(MINT)]),
                Line::from(vec![
                    "Профиль   ".fg(DIM),
                    summary_line(&self.cfg.render, &self.cfg.mods).fg(TEXT),
                ]),
            ]),
            meta,
        );
        let (title, context) = match self.page {
            Page::Home => (
                "Студия",
                format!(
                    "Превью {} сцен 4K · Автоплей карт · Реплеи .osr и профили osu!\n{}",
                    SHOTS.len(),
                    self.cfg.output.display()
                ),
            ),
            Page::Skins => (
                "Скины",
                format!(
                    "Фильтр   {}   ·   {} совпадений\n{}",
                    if self.filter.is_empty() {
                        "все"
                    } else {
                        &self.filter
                    },
                    self.filtered.len(),
                    self.index
                        .checked_sub(1)
                        .map(|i| self.filtered[i].display().to_string())
                        .unwrap_or("Вставьте путь, если скина нет в списке".into())
                ),
            ),
            Page::Path => ("Скин", "Архив .osk или папка с файлами скина".into()),
            Page::Query => (
                "Поиск карты",
                format!(
                    "{}  ·  Можно вставить путь к .osu или .osr",
                    if self.cfg.offline {
                        "Локальные карты"
                    } else {
                        "osu.direct + библиотека"
                    }
                ),
            ),
            Page::Sets => ("Карта", format!("{}  ·  ◆ есть на диске", self.note)),
            Page::Levels => (
                "Сложность",
                format!(
                    "{} — {}  /  {}\nМоды: {}  ·  {}",
                    self.sets[self.set].artist,
                    self.sets[self.set].title,
                    self.sets[self.set].creator,
                    mods_label(&self.cfg.mods),
                    if self.sets[self.set].beatmaps[self.index].local.is_some() {
                        "Музыка из локальной библиотеки"
                    } else if self.cfg.offline {
                        "Нет в локальной библиотеке (--offline)"
                    } else {
                        "Карта и песня загрузятся с osu.direct"
                    }
                ),
            ),
            Page::ReplayMenu => (
                "Реплей .osr / Игрок",
                "Загрузите локальный .osr или выберите скор из профиля osu! (автопоиск карты по MD5 и PP)"
                    .into(),
            ),
            Page::OsrPath => ("Файл .osr", "Вставьте путь к реплею .osr (можно перетащить файл)".into()),
            Page::UserQuery => (
                "Поиск игрока osu!",
                "Введите ник или ID игрока — покажем скоры с доступными реплеями".into(),
            ),
            Page::UserScores => {
                let pname = self
                    .profile
                    .as_ref()
                    .map(|p| p.username.as_str())
                    .unwrap_or("");
                let count = self.filtered_scores().len();
                (
                    "Реплеи игрока",
                    format!(
                        "{pname}  ·  категория: {} ({count})  ·  ◆ найден локально\nEnter — загрузить · B — скачать через браузер · Tab — фильтр",
                        self.category.label()
                    ),
                )
            }
            Page::ReplayReady => {
                let info = if let Some(ref s) = self.loaded_replay {
                    let mods = if s.replay.mods.acronyms.is_empty() {
                        "NM".into()
                    } else {
                        s.replay.mods.acronyms.join("")
                    };
                    format!(
                        "{} — {} [{}]  /  {}  ·  AR {:.1} CS {:.1} OD {:.1}  {:.2}★\n{}  ·  {} {:.2}%  ·  {}x  ·  {:.1}pp  ·  {:.1} UR  ·  {mods}",
                        s.beatmap.artist,
                        s.beatmap.title,
                        s.beatmap.version,
                        s.beatmap.creator,
                        s.beatmap.difficulty.ar,
                        s.beatmap.difficulty.cs,
                        s.beatmap.difficulty.od,
                        s.sim.final_stats.star_rating,
                        s.replay.player_name,
                        s.sim.final_stats.rank,
                        s.sim.final_stats.accuracy,
                        s.sim.final_stats.max_combo,
                        s.sim.final_stats.pp,
                        s.sim.final_stats.unstable_rate,
                    )
                } else {
                    String::new()
                };
                ("Реплей готов", info)
            }
            Page::Settings => (
                "Настройки рендера",
                if !self.note.is_empty() {
                    self.note.clone()
                } else {
                    "Изменения сохраняются автоматически и действуют для автоплея и реплеев".into()
                },
            ),
            Page::SettingInput(SettingField::Resolution) => (
                "Разрешение",
                "Введите пресет (720p, 1080p, 2k, 1440p, 4k) или WxH (например 1920x1080)".into(),
            ),
            Page::SettingInput(SettingField::Fps) => {
                ("Частота кадров", "Введите FPS от 1 до 480 (например 60, 120, 144, 240)".into())
            }
            Page::SettingInput(SettingField::OutputDir) => {
                ("Папка вывода", "Путь к каталогу для сохранения видео и превью".into())
            }
            Page::OAuth => (
                "osu! OAuth2",
                format!(
                    "Статус: {}  ·  Callback: http://127.0.0.1:39812/callback\n{}",
                    if self.has_oauth_token {
                        "токен активен"
                    } else {
                        "токен не настроен"
                    },
                    self.note
                ),
            ),
            Page::OAuthInput(OAuthField::ClientId) => {
                ("OAuth Client ID", "Скопируйте Client ID из настроек osu! (osu.ppy.sh/home/account/edit)".into())
            }
            Page::OAuthInput(OAuthField::ClientSecret) => {
                ("OAuth Client Secret", "Скопируйте Client Secret из настроек osu!".into())
            }
            Page::Working => ("В работе", self.status.clone()),
            Page::Done => ("Готово", "Файлы сохранены".into()),
        };

        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(Color::Rgb(82, 89, 116)))
            .title(format!("  {title}  ").bold().fg(PINK));
        let inner = block.inner(body).inner(Margin::new(1, 0));
        f.render_widget(block, body);

        let help = match self.page {
            Page::Path
            | Page::Query
            | Page::OsrPath
            | Page::UserQuery
            | Page::SettingInput(_)
            | Page::OAuthInput(_) => {
                let mut text = self.input.as_str();
                while text.width() + 4 > inner.width as usize && !text.is_empty() {
                    text = &text[text.chars().next().unwrap().len_utf8()..];
                }
                let hint = match self.page {
                    Page::Path => "Путь к скину",
                    Page::Query => "Название карты",
                    Page::OsrPath => "Путь к .osr",
                    Page::UserQuery => "Ник или ID игрока osu!",
                    Page::SettingInput(SettingField::Resolution) => "1920x1080",
                    Page::SettingInput(SettingField::Fps) => "60",
                    Page::SettingInput(SettingField::OutputDir) => "renders",
                    Page::OAuthInput(OAuthField::ClientId) => "Client ID",
                    Page::OAuthInput(OAuthField::ClientSecret) => "Client Secret",
                    _ => "",
                };
                let line = if text.is_empty() {
                    Line::from(vec!["› ".fg(MINT), hint.fg(DIM)])
                } else {
                    Line::from(vec!["› ".fg(MINT), text.fg(TEXT)])
                };
                f.render_widget(line, inner);
                f.set_cursor_position((inner.x + 2 + text.width() as u16, inner.y));
                "Enter  продолжить    Ctrl+U  очистить    Esc  назад"
            }
            Page::Working => {
                let gauge = Gauge::default()
                    .ratio(self.ratio)
                    .gauge_style(Style::default().fg(MINT).bg(Color::Rgb(48, 56, 78)))
                    .label(if self.cancelled.load(Ordering::Relaxed) {
                        "Отмена…".into()
                    } else {
                        format!("{:.1} %", 100. * self.ratio)
                    });
                f.render_widget(
                    gauge,
                    Rect::new(inner.x, inner.y + inner.height / 2, inner.width, 1),
                );
                "Esc  отменить"
            }
            Page::Done => {
                f.render_widget(
                    Paragraph::new(self.saved.display().to_string())
                        .fg(MINT)
                        .wrap(Wrap { trim: false }),
                    inner,
                );
                if cfg!(windows) {
                    "O  папка    Enter  назад    Q  выход"
                } else {
                    "Enter  назад    Q  выход"
                }
            }
            _ => {
                let rows = self.rows();
                if rows.is_empty() && self.page == Page::UserScores {
                    f.render_widget(
                        Paragraph::new("Нет скоров с реплеями в этой категории (нажмите Tab для смены)")
                            .fg(DIM),
                        inner,
                    );
                } else {
                    let list = List::new(rows)
                        .highlight_symbol(" › ")
                        .highlight_style(Style::new().fg(BG).bg(PINK).bold());
                    f.render_stateful_widget(
                        list,
                        inner,
                        &mut ListState::default().with_selected(Some(self.index)),
                    );
                }
                match self.page {
                    Page::Skins => "Печатайте для поиска   ↑↓  выбор   Enter  открыть   Esc  назад",
                    Page::Levels => "↑↓  выбор    Enter  рендер    S  настройки    Esc  назад",
                    Page::Settings => "↑↓  пункт    ←→  изменить    Enter  ввод/перекл.    Esc  назад",
                    Page::UserScores => "↑↓  выбор   Enter  открыть   B  браузер   Tab  фильтр   O  OAuth",
                    _ => "↑↓  выбор    Enter  открыть    Esc  назад    Q  выход",
                }
            }
        };

        let (note, color) = if self.error.is_empty() {
            (&context, DIM)
        } else {
            (&self.error, PINK)
        };
        f.render_widget(
            Paragraph::new(note.as_str())
                .fg(color)
                .wrap(Wrap { trim: false }),
            msg,
        );
        f.render_widget(Paragraph::new(help).fg(MINT), foot);
    }
}

pub fn run(cfg: Settings, initial_osr: Option<PathBuf>) -> Result<()> {
    let mut app = App::new(cfg);
    if let Some(osr) = initial_osr {
        app.start_load_osr(osr, None);
    }
    let mut terminal = ratatui::try_init()?;
    let result = (|| -> Result<()> {
        execute!(stdout(), EnableBracketedPaste)?;
        loop {
            app.poll();
            terminal.draw(|f| app.draw(f))?;
            if !event::poll(Duration::from_millis(100))? {
                continue;
            }
            match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => {
                    if app.key(k) {
                        break;
                    }
                }
                Event::Paste(s)
                    if matches!(
                        app.page,
                        Page::Query
                            | Page::Path
                            | Page::OsrPath
                            | Page::UserQuery
                            | Page::SettingInput(_)
                            | Page::OAuthInput(_)
                    ) =>
                {
                    app.input.extend(s.chars().filter(|c| !c.is_control()))
                }
                Event::Paste(s) if app.page == Page::Skins => {
                    if Path::new(clean(&s)).exists() {
                        app.select_skin(PathBuf::from(clean(&s)));
                    } else {
                        app.filter = clean(&s).to_string();
                        app.filter_skins();
                    }
                }
                _ => {}
            }
        }
        Ok(())
    })();
    let _ = execute!(stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_settings(dir: &Path) -> Settings {
        Settings {
            skin: "classic".into(),
            output: dir.join("renders"),
            songs: None,
            offline: true,
            render: RenderConfig::default(),
            mods: vec![],
            cache_dir: Some(dir.to_path_buf()),
        }
    }

    #[test]
    fn filter_and_select_skin() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(test_settings(dir.path()));
        app.skins = vec!["classic".into(), "builtin".into()];
        app.go(Page::Skins, 0);
        for c in "ARGON".chars() {
            app.key(K::Char(c).into());
        }
        assert_eq!(app.filtered, vec![PathBuf::from("builtin")]);
        app.enter();
        assert_eq!(app.cfg.skin, PathBuf::from("builtin"));
        assert_eq!(app.page, Page::Home);
        assert_eq!(app.index, 1);
    }

    #[test]
    fn settings_screen_adjusts_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(test_settings(dir.path()));
        app.open_settings(Page::Home);
        // Toggle HD, DT, then NC (NC disables DT)
        app.key(K::Right.into());
        app.key(K::Down.into());
        app.key(K::Down.into());
        app.key(K::Right.into());
        assert_eq!(app.cfg.mods, vec!["HD", "DT"]);
        app.key(K::Down.into());
        app.key(K::Right.into());
        assert_eq!(app.cfg.mods, vec!["HD", "NC"]);
        // Resolution -> 2K
        app.key(K::Down.into());
        app.key(K::Right.into());
        assert_eq!((app.cfg.render.width, app.cfg.render.height), (2048, 1152));
        // FPS -> 120
        app.key(K::Down.into());
        app.key(K::Right.into());
        assert_eq!(app.cfg.render.fps, 120);
        // SSAA -> 1
        app.key(K::Down.into());
        app.key(K::Right.into());
        assert_eq!(app.cfg.render.ssaa_scale, 1);

        let saved = load_shared_config(Some(dir.path()));
        assert_eq!(saved.mods, vec!["HD", "NC"]);
        assert_eq!((saved.render.width, saved.render.height), (2048, 1152));
        assert_eq!(saved.render.fps, 120);
        assert_eq!(saved.render.ssaa_scale, 1);
    }

    #[test]
    fn small_window_and_long_unicode_input() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(test_settings(dir.path()));
        app.go(Page::Query, 0);
        app.input = "Сложность 星".repeat(15);
        for (w, h) in [(20, 10), (44, 16), (80, 24)] {
            let mut term = Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
        }
        app.open_settings(Page::Home);
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
    }
}
