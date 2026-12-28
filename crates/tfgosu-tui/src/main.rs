mod autoplay;
mod catalog;
mod config;
mod library;
mod render;
mod replay;
mod ui;

use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use config::{RenderSettingsArgs, load_shared_config};
use osu_renderer_core::{encoder::probe_ffmpeg_encoders, renderer::RenderConfig, replay::ParsedReplay};
use replay::{PreparedReplay, ReplaySourceArgs, ScoreCategory};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[derive(Parser)]
#[command(
    version,
    about = "TFG · Единый GPU-рендерер osu!standard: превью скинов, автоплей и реплеи .osr. Без команды открывает TUI."
)]
struct Cli {
    #[arg(
        long,
        short,
        global = true,
        help = "Путь к .osk, папка скина, classic или builtin (argon)"
    )]
    skin: Option<PathBuf>,
    #[arg(
        long,
        short,
        global = true,
        help = "Каталог результатов или путь к итоговому файлу (.mp4 / .png)"
    )]
    output: Option<PathBuf>,
    #[arg(long, global = true, help = "Папка Songs из osu!stable")]
    songs: Option<PathBuf>,
    #[arg(long, global = true, help = "Искать только в локальных библиотеках")]
    offline: bool,
    #[arg(long, global = true, help = "Каталог кэша карт, реплеев и настроек")]
    cache_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// 7 кадров скина PNG 3840×2160 или одиночный PNG-кадр реплея .osr
    Preview {
        #[command(flatten)]
        source: ReplaySourceArgs,
        #[command(flatten)]
        render: RenderSettingsArgs,
        /// Время кадра в миллисекундах (только для реплея)
        #[arg(long)]
        time_ms: Option<f64>,
        /// Позиция кадра по прогрессу карты [0.0..1.0] (только для реплея)
        #[arg(long, default_value_t = 0.35)]
        progress: f64,
        /// Отрендерить экран результатов End Screen вместо геймплея
        #[arg(long = "end-screen-frame")]
        end_screen_frame: bool,
    },
    /// Найти карты и показать ID сложностей
    Search { query: String },
    /// Вывести автоплей MP4 из .osu или по ID сложности
    Video {
        map: String,
        #[command(flatten)]
        render: RenderSettingsArgs,
    },
    /// Отрендерить реплей .osr или онлайн-скор игрока в H.264 MP4
    #[command(alias = "render")]
    Replay {
        #[command(flatten)]
        source: ReplaySourceArgs,
        #[command(flatten)]
        render: RenderSettingsArgs,
        /// Вывести сводку в JSON
        #[arg(long)]
        json: bool,
        /// Не печатать прогресс в stderr
        #[arg(short, long)]
        quiet: bool,
    },
    /// Показать доступные реплеи в профиле игрока osu!
    Lookup {
        #[arg(short, long)]
        user: String,
        #[arg(short, long, value_enum, default_value_t = ScoreCategory::All)]
        category: ScoreCategory,
        #[arg(short = 'n', long, default_value_t = 25)]
        limit: usize,
        #[arg(long = "scan-dir", value_name = "DIR")]
        scan_dirs: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Разобрать .osr и рассчитать PP/статистику без рендера видео
    Inspect {
        #[command(flatten)]
        source: ReplaySourceArgs,
        /// Только заголовок .osr без скачивания карты
        #[arg(long)]
        no_beatmap: bool,
        #[arg(long)]
        json: bool,
    },
    /// Показать метаданные, префиксы и HUD-компоненты скина
    SkinInfo {
        #[arg(value_name = "SKIN")]
        skin_path: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Показать найденные локальные скины
    Skins {
        #[arg(long = "dir", value_name = "DIR")]
        extra_dirs: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Проверить FFmpeg и доступные H.264 энкодеры
    Encoders {
        #[arg(long)]
        json: bool,
    },
    /// Войти через osu! OAuth2 и сохранить токен
    Oauth {
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        client_secret: String,
        #[arg(long, default_value_t = 39812)]
        port: u16,
        #[arg(long)]
        client_credentials: bool,
        #[arg(long)]
        no_browser: bool,
    },
    /// Вывести JSON-шаблон RenderConfig по умолчанию
    DefaultConfig,
}

#[derive(Clone)]
pub struct Settings {
    pub skin: PathBuf,
    pub output: PathBuf,
    pub songs: Option<PathBuf>,
    pub offline: bool,
    pub render: RenderConfig,
    pub mods: Vec<String>,
    pub cache_dir: Option<PathBuf>,
}

#[derive(Clone)]
pub enum Source {
    Stills,
    Local(library::Local),
    Online {
        id: u32,
        set_id: Option<u32>,
    },
    ReplayVideo {
        sess: Arc<PreparedReplay>,
        explicit_output: Option<PathBuf>,
    },
    ReplayFrame {
        sess: Arc<PreparedReplay>,
        explicit_output: Option<PathBuf>,
        time_ms: Option<f64>,
        progress: f64,
        end_screen: bool,
    },
}

fn has_audio_file(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("virtual")
}

impl Settings {
    pub fn render(
        &self,
        source: Source,
        cancelled: &AtomicBool,
        report: impl Fn(f64, String),
    ) -> Result<PathBuf> {
        let parsed_mods = config::build_parsed_mods(&self.mods);
        let job = render::Job {
            skin: &self.skin,
            output: &self.output,
            render_cfg: &self.render,
            mods: &parsed_mods,
            cancelled,
            report: &report,
        };
        let output = match source {
            Source::ReplayVideo {
                sess,
                explicit_output,
            } => job.run_replay_video(&sess, explicit_output.as_deref())?.0,
            Source::ReplayFrame {
                sess,
                explicit_output,
                time_ms,
                progress,
                end_screen,
            } => {
                job.run_replay_frame(
                    &sess,
                    explicit_output.as_deref(),
                    time_ms,
                    progress,
                    end_screen,
                )?
                .0
            }
            source => {
                let tmp = tempfile::tempdir()?;
                let requested = source.clone();
                let missing = match &source {
                    Source::Online { id, set_id } => Some((*id, *set_id, None)),
                    Source::Local(library::Local::File(path)) => catalog::header(path)
                        .filter(|map| {
                            map.beatmap_id > 0
                                && has_audio_file(&map.audio_file)
                                && osu_renderer_core::beatmap::resolve_asset_path(
                                    path.parent().unwrap_or(Path::new(".")),
                                    &map.audio_file,
                                )
                                .is_none()
                        })
                        .map(|map| {
                            let id = map.beatmap_id as u32;
                            let set_id =
                                (map.beatmap_set_id > 0).then_some(map.beatmap_set_id as u32);
                            (id, set_id, Some(map))
                        }),
                    _ => None,
                };
                let source = if let Some((id, _, _)) = &missing {
                    ensure!(*id > 0, "Укажите положительный ID сложности");
                    report(0., "Поиск музыки в библиотеке".into());
                    let (available, warning) = library::find(*id, "", self.songs.as_deref());
                    if let Some(w) = warning {
                        report(0., w);
                    }
                    available
                        .into_iter()
                        .next()
                        .map_or(source, |(_, local)| Source::Local(local))
                } else {
                    source
                };
                match source {
                    Source::Stills => job.run(None, false)?,
                    Source::Local(local) => {
                        if let (library::Local::File(original), Some((id, set_id, Some(map)))) =
                            (&local, missing.as_ref())
                            && !self.offline
                        {
                            let staged = tmp.path().join("map.osu");
                            std::fs::copy(original, &staged)?;
                            let local_bg = osu_renderer_core::beatmap::resolve_asset_path(
                                original.parent().unwrap_or(Path::new(".")),
                                &map.background_file,
                            );
                            let need_background = if let Some(bg_path) = local_bg {
                                let _ = std::fs::copy(bg_path, tmp.path().join("background.bin"));
                                false
                            } else {
                                !map.background_file.trim().is_empty()
                            };
                            let req = catalog::MediaRequest {
                                id: *id,
                                set_id: *set_id,
                                audio_file: &map.audio_file,
                                background_file: &map.background_file,
                                need_audio: true,
                                need_background,
                            };
                            if catalog::download_media(&req, tmp.path(), cancelled, &report)? {
                                job.run(Some(&staged), true)?
                            } else {
                                job.run(Some(original), false)?
                            }
                        } else {
                            report(0., format!("Карта · {}", local.label()));
                            let path = local.prepare(tmp.path())?;
                            if let Source::Local(library::Local::File(original)) = &requested
                                && !matches!(local, library::Local::File(_))
                            {
                                std::fs::copy(original, &path)?;
                            }
                            job.run(Some(&path), !matches!(local, library::Local::File(_)))?
                        }
                    }
                    Source::Online { id, set_id } => {
                        ensure!(!self.offline, "Сложность #{id} не найдена в библиотеке");
                        ensure!(!cancelled.load(Ordering::Relaxed), "Отменено");
                        report(0., format!("Загрузка .osu · #{id}"));
                        let (path, map) = catalog::download(id, tmp.path())?;
                        let effective_set_id = set_id.filter(|&s| s > 0).or_else(|| {
                            (map.beatmap_set_id > 0).then_some(map.beatmap_set_id as u32)
                        });
                        let need_audio = has_audio_file(&map.audio_file);
                        let need_background = !map.background_file.trim().is_empty();
                        if need_audio || need_background {
                            let req = catalog::MediaRequest {
                                id,
                                set_id: effective_set_id,
                                audio_file: &map.audio_file,
                                background_file: &map.background_file,
                                need_audio,
                                need_background,
                            };
                            catalog::download_media(&req, tmp.path(), cancelled, &report)?;
                        }
                        job.run(Some(&path), true)?
                    }
                    Source::ReplayVideo { .. } | Source::ReplayFrame { .. } => unreachable!(),
                }
            }
        };
        report(1., "Готово".into());
        Ok(output)
    }
}

fn resolve_default_skin(cli_skin: Option<PathBuf>, saved_skin: &str) -> PathBuf {
    if let Some(s) = cli_skin {
        return s;
    }
    let trimmed = saved_skin.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if trimmed.eq_ignore_ascii_case("classic")
            || trimmed.eq_ignore_ascii_case("builtin")
            || trimmed.eq_ignore_ascii_case("argon")
            || p.exists()
        {
            return p;
        }
    }
    PathBuf::from("classic")
}

fn is_file_output(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn main() -> Result<()> {
    // Explorer passes a dropped skin (.osk / folder) or replay (.osr) as the only argument.
    let args: Vec<_> = std::env::args_os().collect();
    let mut initial_osr: Option<PathBuf> = None;
    let cli = if args.len() == 2 {
        let dropped = Path::new(&args[1]);
        if dropped.is_dir()
            || dropped
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("osk"))
        {
            Cli::parse_from([args[0].clone(), "--skin".into(), args[1].clone()])
        } else if dropped
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("osr"))
            && dropped.is_file()
        {
            initial_osr = Some(dropped.to_path_buf());
            Cli::parse_from([args[0].clone()])
        } else {
            Cli::parse_from(args)
        }
    } else {
        Cli::parse_from(args)
    };

    let shared = load_shared_config(cli.cache_dir.as_deref());
    let output_raw = cli.output.clone().unwrap_or_else(|| {
        if !shared.output_dir.trim().is_empty() {
            PathBuf::from(shared.output_dir.trim())
        } else {
            PathBuf::from("renders")
        }
    });
    let output_dir = if is_file_output(&output_raw, "mp4") || is_file_output(&output_raw, "png") {
        output_raw
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("renders"))
    } else {
        output_raw.clone()
    };

    let mut settings = Settings {
        skin: resolve_default_skin(cli.skin, &shared.selected_skin_path),
        output: std::path::absolute(output_dir)?,
        songs: cli.songs.or_else(catalog::songs_dir),
        offline: cli.offline,
        render: shared.render,
        mods: config::normalize_mods(&shared.mods),
        cache_dir: cli.cache_dir,
    };

    let print_progress = |ratio: f64, text: String| {
        eprintln!("{:5.1}%  {text}", ratio * 100.);
    };

    match cli.command {
        None => ui::run(settings, initial_osr),
        Some(Action::Search { query }) => {
            let (sets, note) =
                catalog::search(&query, settings.songs.as_deref(), settings.offline)?;
            println!("{note}");
            for s in sets {
                println!("{} — {} / {}  #{}", s.artist, s.title, s.creator, s.id);
                for d in s.beatmaps {
                    println!("  {:>8}  {}", d.id, d.details());
                    if let Some(library::Local::File(p)) = d.local {
                        println!("            {}", p.display());
                    }
                }
            }
            Ok(())
        }
        Some(Action::Preview {
            source,
            render: render_args,
            time_ms,
            progress,
            end_screen_frame,
        }) => {
            settings.render = render_args.apply_to(&settings.render)?;
            if source.has_any_source() {
                let (osr, bms) = replay::resolve_replay_args(
                    &source,
                    settings.cache_dir.as_deref(),
                    &print_progress,
                )?;
                let sess = Arc::new(replay::prepare_replay(
                    &osr,
                    bms,
                    source.osu_file.as_deref(),
                    settings.cache_dir.as_deref(),
                    &print_progress,
                )?);
                let explicit = cli
                    .output
                    .as_deref()
                    .filter(|p| is_file_output(p, "png"))
                    .map(Path::to_path_buf);
                let output = settings.render(
                    Source::ReplayFrame {
                        sess,
                        explicit_output: explicit,
                        time_ms,
                        progress,
                        end_screen: end_screen_frame,
                    },
                    &AtomicBool::new(false),
                    print_progress,
                )?;
                println!("{}", output.display());
            } else {
                let output =
                    settings.render(Source::Stills, &AtomicBool::new(false), print_progress)?;
                println!("{}", output.display());
            }
            Ok(())
        }
        Some(Action::Video {
            map,
            render: render_args,
        }) => {
            settings.render = render_args.apply_to(&settings.render)?;
            if let Some(ref m) = render_args.mods {
                settings.mods = config::parse_mods_spec(m)?;
            }
            let source = match map.parse::<u32>() {
                Ok(id) => settings
                    .songs
                    .as_deref()
                    .and_then(|root| catalog::local_id(root, id))
                    .map(|p| Source::Local(library::Local::File(p)))
                    .unwrap_or(Source::Online { id, set_id: None }),
                Err(_) => Source::Local(library::Local::File(Path::new(&map).to_owned())),
            };
            let output = settings.render(source, &AtomicBool::new(false), print_progress)?;
            println!("{}", output.display());
            Ok(())
        }
        Some(Action::Replay {
            source,
            render: render_args,
            json,
            quiet,
        }) => {
            let t0 = Instant::now();
            settings.render = render_args.apply_to(&settings.render)?;
            let report = |ratio: f64, text: String| {
                if !quiet {
                    eprintln!("{:5.1}%  {text}", ratio * 100.);
                }
            };
            let (osr, bms) =
                replay::resolve_replay_args(&source, settings.cache_dir.as_deref(), &report)?;
            let sess = replay::prepare_replay(
                &osr,
                bms,
                source.osu_file.as_deref(),
                settings.cache_dir.as_deref(),
                &report,
            )?;
            let explicit = cli
                .output
                .as_deref()
                .filter(|p| is_file_output(p, "mp4"))
                .map(Path::to_path_buf);
            let cancelled = AtomicBool::new(false);
            let parsed_mods = config::build_parsed_mods(&settings.mods);
            let job = render::Job {
                skin: &settings.skin,
                output: &settings.output,
                render_cfg: &settings.render,
                mods: &parsed_mods,
                cancelled: &cancelled,
                report: &report,
            };
            let (out_path, adapter) = job.run_replay_video(&sess, explicit.as_deref())?;
            let elapsed = t0.elapsed().as_secs_f64();
            if json {
                let skin_summary = render::load_skin(&settings.skin)?.summary();
                let payload = serde_json::json!({
                    "ok": true,
                    "output_path": out_path.to_string_lossy(),
                    "elapsed_seconds": elapsed,
                    "gpu_adapter": adapter,
                    "config": settings.render,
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
            } else {
                println!("{}", out_path.display());
            }
            Ok(())
        }
        Some(Action::Lookup {
            user,
            category,
            limit,
            scan_dirs,
            json,
        }) => {
            let mut profile =
                replay::lookup_profile(&user, &scan_dirs, settings.cache_dir.as_deref())?;
            profile.scores.retain(|s| category.matches(&s.category));
            profile.scores.truncate(limit);
            if json {
                println!("{}", serde_json::to_string_pretty(&profile)?);
            } else {
                println!(
                    "Игрок: {} (#{}) · доступно реплеев: {}",
                    profile.username,
                    profile.user_id,
                    profile.scores.len()
                );
                for (i, s) in profile.scores.iter().enumerate() {
                    println!("{:>2}. #{}  {}", i + 1, s.score_id, replay::format_score_row(s));
                }
            }
            Ok(())
        }
        Some(Action::Inspect {
            source,
            no_beatmap,
            json,
        }) => {
            let (osr, bms) = replay::resolve_replay_args(
                &source,
                settings.cache_dir.as_deref(),
                &print_progress,
            )?;
            if no_beatmap {
                let r = ParsedReplay::from_file(&osr)?;
                if json {
                    let val = serde_json::json!({
                        "osr_path": osr.to_string_lossy(),
                        "player": r.player_name,
                        "beatmap_md5": r.beatmap_md5,
                        "score": r.total_score,
                        "accuracy": r.accuracy_percent(),
                        "rank": r.effective_rank(),
                        "max_combo": r.max_combo,
                        "mods": r.mods.acronyms,
                        "frames": r.raw_frames.len(),
                        "played_at": r.played_at_iso,
                    });
                    println!("{}", serde_json::to_string_pretty(&val)?);
                } else {
                    println!("Реплей: {}", osr.display());
                    println!("Игрок: {}  ·  Дата: {}", r.player_name, r.played_at_iso);
                    println!("MD5 карты: {}", r.beatmap_md5);
                    println!(
                        "Счёт: {}  ·  Ранг: {}  ·  Точность: {:.2}%  ·  Комбо: {}x  ·  Моды: {:?}",
                        r.total_score,
                        r.effective_rank(),
                        r.accuracy_percent(),
                        r.max_combo,
                        r.mods.acronyms
                    );
                }
            } else {
                let sess = replay::prepare_replay(
                    &osr,
                    bms,
                    source.osu_file.as_deref(),
                    settings.cache_dir.as_deref(),
                    &print_progress,
                )?;
                if json {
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
                            "pp": sess.sim.final_stats.pp,
                            "star_rating": sess.sim.final_stats.star_rating,
                            "accuracy": sess.sim.final_stats.accuracy,
                            "rank": sess.sim.final_stats.rank,
                            "score": sess.sim.final_stats.total_score,
                            "max_combo": sess.sim.final_stats.max_combo,
                            "unstable_rate": sess.sim.final_stats.unstable_rate,
                            "count_300": sess.sim.final_stats.count_300,
                            "count_100": sess.sim.final_stats.count_100,
                            "count_50": sess.sim.final_stats.count_50,
                            "count_miss": sess.sim.final_stats.count_miss,
                        }
                    });
                    println!("{}", serde_json::to_string_pretty(&val)?);
                } else {
                    println!(
                        "Карта: {} — {} [{}] / {}",
                        sess.beatmap.artist,
                        sess.beatmap.title,
                        sess.beatmap.version,
                        sess.beatmap.creator
                    );
                    println!(
                        "AR {:.2} · CS {:.2} · OD {:.2} · HP {:.2} · {:.2}★",
                        sess.beatmap.difficulty.ar,
                        sess.beatmap.difficulty.cs,
                        sess.beatmap.difficulty.od,
                        sess.beatmap.difficulty.hp,
                        sess.sim.final_stats.star_rating,
                    );
                    println!(
                        "Скор: {} · {} · {:.2}% · {:.2}pp · {}x · {:.1} UR",
                        sess.replay.player_name,
                        sess.sim.final_stats.rank,
                        sess.sim.final_stats.accuracy,
                        sess.sim.final_stats.pp,
                        sess.sim.final_stats.max_combo,
                        sess.sim.final_stats.unstable_rate
                    );
                }
            }
            Ok(())
        }
        Some(Action::SkinInfo { skin_path, json }) => {
            let target = skin_path.unwrap_or(settings.skin);
            let skin = render::load_skin(&target)?;
            let sum = skin.summary();
            if json {
                println!("{}", serde_json::to_string_pretty(&sum)?);
            } else {
                println!("Название: {} ({}) [skin.ini v{:.1}]", sum.name, sum.author, sum.version);
                println!("Путь: {}", sum.path);
                println!(
                    "Файлов: {} · HUD-компонентов: {} · Argon: {}",
                    sum.total_files, sum.hud_components_count, skin.is_argon
                );
                println!(
                    "Префиксы: hitcircle='{}' score='{}' combo='{}'",
                    sum.hitcircle_prefix, sum.score_prefix, sum.combo_prefix
                );
                println!("Особенности: {}", sum.detected_features.join(", "));
            }
            Ok(())
        }
        Some(Action::Skins { extra_dirs, json }) => {
            let list = ui::discover_skins(&settings, &extra_dirs);
            if json {
                let strs: Vec<String> = list
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                println!("{}", serde_json::to_string_pretty(&strs)?);
            } else {
                println!("Найдено скинов: {}", list.len());
                for p in list {
                    println!("  {}", p.display());
                }
            }
            Ok(())
        }
        Some(Action::Encoders { json }) => {
            let caps = probe_ffmpeg_encoders();
            if json {
                println!("{}", serde_json::to_string_pretty(&caps)?);
            } else {
                println!("FFmpeg найден: {}", caps.ffmpeg_found);
                println!("Рекомендованный: {:?}", caps.recommended);
                println!("Доступные H.264: {}", caps.available_h264_encoders.join(", "));
            }
            Ok(())
        }
        Some(Action::Oauth {
            client_id,
            client_secret,
            port,
            client_credentials,
            no_browser,
        }) => {
            let path = replay::run_oauth_login(
                &client_id,
                &client_secret,
                port,
                client_credentials,
                !no_browser,
                settings.cache_dir.as_deref(),
                &print_progress,
            )?;
            println!("OAuth токен сохранён в {}", path.display());
            Ok(())
        }
        Some(Action::DefaultConfig) => {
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
    fn cli_parses_all_render_flags() {
        let cli = Cli::try_parse_from([
            "tfg-skin",
            "--skin",
            "builtin",
            "replay",
            "test.osr",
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
            "--no-hit-animations",
            "--ignore-beatmap-colors",
            "--output",
            "out.mp4",
        ])
        .unwrap();

        match cli.command {
            Some(Action::Replay { render, .. }) => {
                let cfg = render.apply_to(&RenderConfig::default()).unwrap();
                assert_eq!((cfg.width, cfg.height), (2048, 1152));
                assert_eq!(cfg.fps, 144);
                assert_eq!(cfg.ssaa_scale, 2);
                assert_eq!(cfg.video_cq, 14);
                assert!((cfg.background_dim - 0.85).abs() < 1e-5);
                assert!((cfg.cursor_size - 1.25).abs() < 1e-5);
                assert!(!cfg.show_pp_counter);
                assert!(!cfg.show_beatmap_video);
                assert!(!cfg.show_slider_break_cross);
                assert!(!cfg.hit_animations);
                assert!(cfg.ignore_beatmap_combo_colours);
                assert!(cfg.show_hit_error_meter);
            }
            _ => panic!("Expected Replay command"),
        }
    }
}
