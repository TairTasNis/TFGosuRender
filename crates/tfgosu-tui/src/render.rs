use crate::{autoplay, replay::PreparedReplay};
use anyhow::{Context, Result, ensure};
use osu_renderer_core::{
    beatmap::{ProcessedBeatmap, resolve_asset_path},
    encoder::{VideoEncoderKind, probe_ffmpeg_encoders},
    renderer::{RenderConfig, ReplayRenderer},
    replay::ParsedMods,
    skin::SkinPackage,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

pub const SHOTS: &[(&str, f64)] = &[
    ("01-circles", 2670.),
    ("02-sliders", 5010.),
    ("03-reverse", 7330.),
    ("04-judgements", 11680.),
    ("05-spinner", 15550.),
    ("06-zigzag", 18280.),
    ("07-results", 24400.),
];

pub struct Job<'a> {
    pub skin: &'a Path,
    pub output: &'a Path,
    pub render_cfg: &'a RenderConfig,
    pub mods: &'a ParsedMods,
    pub cancelled: &'a AtomicBool,
    pub report: &'a dyn Fn(f64, String),
}

// Core 26.11.03 reads archives from disk. Load Classic only when explicitly
// selected, so its cursor and slider layers cannot leak into another skin.
fn classic_skin() -> Result<SkinPackage> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("classic.osk");
    fs::write(&file, include_bytes!("../assets/classic.osk"))?;
    let mut skin = SkinPackage::load(file)?;
    skin.source_path = "<builtin-classic>".into();
    skin.ini.name = "osu! \"classic\" (built-in)".into();
    skin.ini.author = "team osu!".into();
    Ok(skin)
}

pub fn load_skin(path: &Path) -> Result<SkinPackage> {
    let mut package = match path.to_str() {
        Some(s) if s.eq_ignore_ascii_case("builtin") || s.eq_ignore_ascii_case("argon") => {
            SkinPackage::builtin_argon()
        }
        Some(s) if s.eq_ignore_ascii_case("classic") => classic_skin()?,
        _ => {
            if path.is_dir() {
                ensure!(
                    fs::read_dir(path)?.flatten().any(|f| {
                        let name = f.file_name().to_string_lossy().to_ascii_lowercase();
                        matches!(
                            name.as_str(),
                            "skin.ini" | "skininfo.json" | "skin.json" | "mainhudcomponents.json"
                        ) || name.ends_with(".png")
                    }),
                    "Укажите папку самого скина или архив .osk"
                );
            }
            let skin = SkinPackage::load(path)
                .with_context(|| format!("Не удалось открыть {}", path.display()))?;
            ensure!(!skin.files.is_empty(), "Пустой скин");
            skin
        }
    };
    // The fixed legacy progress ring can overlap 100.00% with wide fonts.
    // Use the same score and accuracy scales as the core's legacy HUD.
    if !package.has_custom_hud_json && !package.is_argon {
        let size = |glyph: &str| {
            package
                .get_texture_with_max_size(
                    &format!("{}-{glyph}", package.ini.score_prefix),
                    Some((160., 160.)),
                )
                .map_or((0., 0.), |t| (t.display_width(), t.display_height()))
        };
        let (digit, height) = (0..10)
            .map(|n| size(&n.to_string()))
            .fold((0_f32, 0_f32), |(w, h), (x, y)| (w.max(x), h.max(y)));
        let text = 5. * digit + size("dot").0 + size("percent").0 - 6. * package.ini.score_overlap;
        let space = (text + 17.) * 0.576 + 6.;
        let row = height * 0.96 + 3.;
        for element in &mut package.main_hud_components {
            match element.short_type() {
                "LegacySongProgress" => {
                    element.position.x = element.position.x.min(-space);
                    element.position.y = element.position.y.max(row + 16.5);
                }
                "LegacyAccuracyCounter" => element.position.y = element.position.y.max(row - 3.),
                _ => {}
            }
        }
    }
    Ok(package)
}

fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(42)
        .collect()
}

pub fn resolve_encoder(requested: VideoEncoderKind) -> Result<VideoEncoderKind> {
    let caps = probe_ffmpeg_encoders();
    ensure!(caps.ffmpeg_found, "FFmpeg не найден в PATH");
    if requested != VideoEncoderKind::Auto {
        return Ok(requested);
    }
    if matches!(caps.recommended, VideoEncoderKind::Nvenc) {
        return Ok(caps.recommended);
    }
    // A compiled hardware encoder may not have a corresponding GPU.
    for (name, kind) in [
        ("h264_qsv", VideoEncoderKind::Qsv),
        ("h264_amf", VideoEncoderKind::Amf),
    ] {
        if caps.available_h264_encoders.iter().any(|s| s == name)
            && Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=s=1920x1080:d=0.05",
                    "-c:v",
                    name,
                    "-f",
                    "null",
                    "-",
                ])
                .output()?
                .status
                .success()
        {
            return Ok(kind);
        }
    }
    Ok(VideoEncoderKind::Libx264)
}

impl Job<'_> {
    fn check(&self) -> Result<()> {
        ensure!(!self.cancelled.load(Ordering::Relaxed), "Отменено");
        Ok(())
    }

    pub fn run(&self, file: Option<&Path>, staged: bool) -> Result<PathBuf> {
        self.check()?;
        (self.report)(0., "Чтение скина".into());
        let skin = load_skin(self.skin)?;
        let still = file.is_none();
        let mut cfg = self.render_cfg.clone();
        if still {
            cfg.width = 3840;
            cfg.height = 2160;
            cfg.fps = 60;
            cfg.ssaa_scale = 1;
            cfg.ignore_beatmap_combo_colours = true;
            cfg.ignore_beatmap_hitsounds = true;
            cfg.show_beatmap_video = false;
            cfg.encoder = VideoEncoderKind::Auto;
        } else {
            cfg.encoder = resolve_encoder(cfg.encoder)?;
        }
        let empty = tempfile::tempdir()?;
        let active_mods = if still {
            autoplay::mods()
        } else {
            self.mods.clone()
        };
        let (map, dir) = if let Some(path) = file {
            let mut map = ProcessedBeatmap::from_osu_file(path, &active_mods)?;
            if staged {
                map.audio_file = "track.bin".into();
                map.background_file = "background.bin".into();
            }
            (
                map,
                path.parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
            )
        } else {
            (
                ProcessedBeatmap::from_osu_bytes(autoplay::SHOWCASE, &active_mods)?,
                empty.path(),
            )
        };
        self.check()?;
        let mods_tag = if active_mods.acronyms.is_empty() {
            String::new()
        } else {
            format!(" +{}", active_mods.acronyms.join(""))
        };
        (self.report)(
            0.,
            format!("Автоплей · {} [{}]{mods_tag}", map.title, map.version),
        );
        let (replay, sim) = autoplay::play(&map, &active_mods, still)?;
        (self.report)(
            0.,
            format!(
                "Подготовка GPU · {} объектов · {:.2}%",
                map.objects.len(),
                sim.final_stats.accuracy
            ),
        );
        self.check()?;
        let mut renderer = ReplayRenderer::new(&map, dir, &skin, &cfg)?;
        fs::create_dir_all(self.output)?;
        let name = safe_name(&skin.summary().name);
        let prefix = if still {
            format!("4K-{name}-")
        } else {
            format!("{}p-{name}-", cfg.height)
        };
        let folder = tempfile::Builder::new()
            .prefix(&prefix)
            .tempdir_in(self.output)?;
        if still {
            for (i, (name, time)) in SHOTS.iter().enumerate() {
                self.check()?;
                (self.report)(
                    i as f64 / SHOTS.len() as f64,
                    format!(
                        "{}/{} · {name} · {}",
                        i + 1,
                        SHOTS.len(),
                        renderer.adapter_name()
                    ),
                );
                let pixels =
                    renderer.render_single_preview_rgba(&map, &replay, &sim, &skin, &cfg, *time)?;
                image::save_buffer(
                    folder.path().join(format!("{name}.png")),
                    &pixels,
                    cfg.width,
                    cfg.height,
                    image::ColorType::Rgba8,
                )?;
            }
            self.check()?;
            Ok(folder.keep())
        } else {
            let filename = format!(
                "{} [{}]{mods_tag}.mp4",
                safe_name(&map.title),
                safe_name(&map.version)
            );
            let audio = if resolve_asset_path(dir, &map.audio_file).is_some() {
                "Трек + скин"
            } else {
                "Без трека"
            };
            renderer.render_to_video_cancellable(
                &map,
                dir,
                &replay,
                &sim,
                &skin,
                &cfg,
                &folder.path().join(&filename),
                Some(self.cancelled),
                |p| {
                    (self.report)(
                        (p.percent / 100.).min(0.995),
                        format!(
                            "{} · {:.0} fps · ~{:.0} с · {audio}",
                            p.phase, p.fps, p.eta_secs
                        ),
                    )
                },
            )?;
            self.check()?;
            Ok(folder.keep().join(filename))
        }
    }

    pub fn run_replay_video(
        &self,
        sess: &PreparedReplay,
        explicit_output: Option<&Path>,
    ) -> Result<(PathBuf, String)> {
        self.check()?;
        (self.report)(0., "Чтение скина".into());
        let skin = load_skin(self.skin)?;
        let mut cfg = self.render_cfg.clone();
        cfg.encoder = resolve_encoder(cfg.encoder)?;
        (self.report)(
            0.,
            format!(
                "Подготовка GPU · {}x{} @ {}fps · SSAA {}x",
                cfg.width, cfg.height, cfg.fps, cfg.ssaa_scale
            ),
        );
        self.check()?;
        let mut renderer = ReplayRenderer::new(&sess.beatmap, &sess.beatmap_dir, &skin, &cfg)?;
        let adapter = renderer.adapter_name().to_string();
        let audio = if resolve_asset_path(&sess.beatmap_dir, &sess.beatmap.audio_file).is_some() {
            "Трек + скин"
        } else {
            "Без трека"
        };

        let (target_path, temp_folder) = if let Some(path) = explicit_output {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            (path.to_path_buf(), None)
        } else {
            fs::create_dir_all(self.output)?;
            let skin_tag = safe_name(&skin.summary().name);
            let prefix = format!("{}p-{skin_tag}-", cfg.height);
            let folder = tempfile::Builder::new()
                .prefix(&prefix)
                .tempdir_in(self.output)?;
            let filename = format!(
                "[{}] {} [{}].mp4",
                safe_name(&sess.replay.player_name),
                safe_name(&sess.beatmap.title),
                safe_name(&sess.beatmap.version)
            );
            (folder.path().join(filename), Some(folder))
        };

        renderer.render_to_video_cancellable(
            &sess.beatmap,
            &sess.beatmap_dir,
            &sess.replay,
            &sess.sim,
            &skin,
            &cfg,
            &target_path,
            Some(self.cancelled),
            |p| {
                (self.report)(
                    (p.percent / 100.).min(0.995),
                    format!(
                        "{} · {:.0} fps · ~{:.0} с · {audio}",
                        p.phase, p.fps, p.eta_secs
                    ),
                )
            },
        )?;
        self.check()?;
        if let Some(folder) = temp_folder {
            let name = target_path
                .file_name()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("replay.mp4"));
            Ok((folder.keep().join(name), adapter))
        } else {
            Ok((target_path, adapter))
        }
    }

    pub fn run_replay_frame(
        &self,
        sess: &PreparedReplay,
        explicit_output: Option<&Path>,
        time_ms: Option<f64>,
        progress: f64,
        end_screen: bool,
    ) -> Result<(PathBuf, f64)> {
        self.check()?;
        (self.report)(0., "Чтение скина".into());
        let skin = load_skin(self.skin)?;
        let cfg = self.render_cfg.clone();
        (self.report)(
            0.,
            format!(
                "Рендер кадра {}x{} (SSAA {}x)",
                cfg.width, cfg.height, cfg.ssaa_scale
            ),
        );
        self.check()?;
        let mut renderer = ReplayRenderer::new(&sess.beatmap, &sess.beatmap_dir, &skin, &cfg)?;
        let target_t = if end_screen {
            sess.beatmap.last_object_end_time
                + 1000.0
                + (cfg.end_screen_seconds * 500.0).min(2800.0)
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
        self.check()?;
        let out_path = if let Some(p) = explicit_output {
            if let Some(parent) = p.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            p.to_path_buf()
        } else {
            fs::create_dir_all(self.output)?;
            let tag = if end_screen { "endscreen" } else { "gameplay" };
            let filename = format!(
                "[{}] {} [{}] -{tag}.png",
                safe_name(&sess.replay.player_name),
                safe_name(&sess.beatmap.title),
                safe_name(&sess.beatmap.version)
            );
            self.output.join(filename)
        };
        image::save_buffer(
            &out_path,
            &rgba,
            cfg.width,
            cfg.height,
            image::ColorType::Rgba8,
        )?;
        Ok((out_path, target_t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_layers_stay_out_of_other_skins() -> Result<()> {
        let classic = load_skin(Path::new("classic"))?;
        let layers = ["cursormiddle", "sliderb-nd", "sliderb-spec"];
        for layer in layers {
            assert!(classic.get_texture(layer).is_some(), "{layer}");
        }

        let folder = tempfile::tempdir()?;
        let pixel = image::RgbaImage::from_pixel(1, 1, image::Rgba([12, 34, 56, 255]));
        for name in ["cursortrail", "sliderb"] {
            pixel.save(folder.path().join(format!("{name}.png")))?;
        }
        let skin = load_skin(folder.path())?;
        assert!(skin.get_texture("cursortrail").is_some());
        for layer in layers {
            assert!(skin.get_texture(layer).is_none(), "{layer}");
        }
        let ball = skin.get_animation("sliderb", "", false, None).unwrap();
        assert_eq!(ball.frames.len(), 1);
        assert_eq!(ball.frames[0].rgba, pixel.into_raw());
        Ok(())
    }
}
