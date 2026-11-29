pub mod audio;
pub mod beatmap;
pub mod encoder;
pub mod gpu;
pub mod mirrors;
pub mod osu_web;
pub mod renderer;
pub mod replay;
pub mod simulation;
pub mod skin;

#[cfg(test)]
mod tests {
    use super::beatmap::ProcessedBeatmap;
    use super::encoder::probe_ffmpeg_encoders;
    use super::mirrors::ensure_beatmap_for_md5;
    use super::osu_web::lookup_user_replays;
    use super::replay::ParsedReplay;
    use super::simulation::simulate_replay;
    use super::skin::{DEFAULT_SKIN_PATH, SkinPackage};
    use std::path::Path;

    #[test]
    fn test_parse_sample_osrs() {
        let paths = [
            r"d:\Downloads\solo-replay-osu_5279536_7920223104 (1).osr",
            r"d:\Downloads\solo-replay-osu_2118443_7952048080.osr",
            r"d:\Downloads\solo-replay-osu_5525527_7976531608.osr",
        ];
        for p in paths {
            if !Path::new(p).exists() {
                continue;
            }
            let r = ParsedReplay::from_file(p).expect("Failed to parse sample .osr");
            assert_eq!(r.mode, 0);
            assert!(!r.beatmap_md5.is_empty());
            assert!(!r.raw_frames.is_empty());
            assert!(r.lazer_info.is_some());
            println!(
                "Parsed {} -> player={}, md5={}, score={}, combo={}, frames={}, rank={}, acc={:.2}%",
                p,
                r.player_name,
                r.beatmap_md5,
                r.total_score,
                r.max_combo,
                r.raw_frames.len(),
                r.effective_rank(),
                r.accuracy_percent()
            );
        }
    }

    #[test]
    fn test_mirror_beatmap_sim_and_pp() {
        let paths = [
            r"d:\Downloads\solo-replay-osu_5279536_7920223104 (1).osr",
            r"d:\Downloads\solo-replay-osu_2118443_7952048080.osr",
            r"d:\Downloads\solo-replay-osu_5525527_7976531608.osr",
        ];
        for p in paths {
            if !Path::new(p).exists() {
                continue;
            }
            let r = ParsedReplay::from_file(p).unwrap();
            let resolved = ensure_beatmap_for_md5(&r.beatmap_md5, None, None).unwrap();
            assert_eq!(resolved.beatmap_md5, r.beatmap_md5);
            let bm = ProcessedBeatmap::from_osu_file(&resolved.osu_file_path, &r.mods).unwrap();
            let sim = simulate_replay(&bm, &r);
            println!(
                "Map {} - {} [{}] | SR={:.2} PP={:.2} | Sim vs OSR: 300={} vs {}, 100={} vs {}, miss={} vs {}, max_combo={} vs {}",
                bm.artist,
                bm.title,
                bm.version,
                sim.final_stats.star_rating,
                sim.final_stats.pp,
                sim.final_stats.count_300,
                r.count_300,
                sim.final_stats.count_100,
                r.count_100,
                sim.final_stats.count_miss,
                r.count_miss,
                sim.final_stats.max_combo,
                r.max_combo
            );
            assert!(sim.final_stats.pp > 10.0);
        }
    }

    #[test]
    fn test_default_skin_load() {
        if !Path::new(DEFAULT_SKIN_PATH).exists() {
            return;
        }
        let skin = SkinPackage::load(DEFAULT_SKIN_PATH).unwrap();
        let summary = skin.summary();
        println!("Loaded default skin: {:?}", summary);
        assert!(summary.has_main_hud_json);
        assert!(skin.has_texture("hitcircle"));
        assert!(skin.has_texture("hit300"));
        assert!(skin.has_texture("particle300"));
        assert!(skin.has_texture("ranking-panel"));
    }

    #[test]
    fn test_username_replay_lookup_ttfotg() {
        let profile =
            lookup_user_replays("ttfotg", &[Path::new(r"d:\Downloads").to_path_buf()]).unwrap();
        assert_eq!(profile.user_id, 38184359);
        assert!(!profile.scores.is_empty());
        println!(
            "Found {} replay-available scores for {}",
            profile.scores.len(),
            profile.username
        );
    }

    #[test]
    fn test_ffmpeg_capabilities() {
        let caps = probe_ffmpeg_encoders();
        println!("FFmpeg caps: {:?}", caps);
        assert!(caps.ffmpeg_found);
    }

    #[test]
    fn test_render_preview_pngs() {
        use super::renderer::{RenderConfig, ReplayRenderer};
        let replay_path = Path::new(r"d:\Downloads\solo-replay-osu_5525527_7976531608.osr");
        if !replay_path.exists() || !Path::new(DEFAULT_SKIN_PATH).exists() {
            return;
        }
        let replay = ParsedReplay::from_file(replay_path).unwrap();
        let resolved = ensure_beatmap_for_md5(&replay.beatmap_md5, None, None).unwrap();
        let bm = ProcessedBeatmap::from_osu_file(&resolved.osu_file_path, &replay.mods).unwrap();
        let sim = simulate_replay(&bm, &replay);
        let skin = SkinPackage::load(DEFAULT_SKIN_PATH).unwrap();

        let cfg = RenderConfig::default();
        let mut renderer = ReplayRenderer::new(&bm, &resolved.beatmap_dir, &skin, &cfg).unwrap();
        println!("GPU Adapter: {}", renderer.adapter_name());

        let out_dir = Path::new("target").join("test_renders");
        std::fs::create_dir_all(&out_dir).unwrap();

        let mid_idx = bm.objects.len() / 3;
        let gameplay_t = bm.objects[mid_idx].start_time + 40.0;
        let rgba_game = renderer
            .render_single_preview_rgba(&bm, &replay, &sim, &skin, &cfg, gameplay_t)
            .unwrap();
        image::save_buffer(
            out_dir.join("preview_gameplay.png"),
            &rgba_game,
            cfg.width,
            cfg.height,
            image::ColorType::Rgba8,
        )
        .unwrap();

        let end_t = bm.last_object_end_time + 1000.0 + 3000.0;
        let rgba_end = renderer
            .render_single_preview_rgba(&bm, &replay, &sim, &skin, &cfg, end_t)
            .unwrap();
        image::save_buffer(
            out_dir.join("preview_endscreen.png"),
            &rgba_end,
            cfg.width,
            cfg.height,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }

    #[test]
    fn test_load_all_user_skins() {
        use super::renderer::{RenderConfig, ReplayRenderer};
        let replay_path = Path::new(r"d:\Downloads\solo-replay-osu_5525527_7976531608.osr");
        if !replay_path.exists() {
            return;
        }
        let replay = ParsedReplay::from_file(replay_path).unwrap();
        let resolved = ensure_beatmap_for_md5(&replay.beatmap_md5, None, None).unwrap();
        let bm = ProcessedBeatmap::from_osu_file(&resolved.osu_file_path, &replay.mods).unwrap();
        let sim = simulate_replay(&bm, &replay);
        let cfg = RenderConfig::default();

        let skins = [
            ("bubbleskin", r"d:\Osu\exports\BubbleSkin20-10-09 (chicony edit) (Various).osk"),
            ("whitecat3", r"d:\Osu\exports\-         《CK》 WhiteCat 3.0 ~ Violet [- 《CK》 WhiteCat 3.0 ~ Violet] (cyperdark) (1).osk"),
            ("freedomdive", r"d:\Osu\exports\-  {S}  FREEDOM DiVE REiMAGINED (Spoo).osk"),
            ("delta4", r"d:\Osu\exports\Delta 4 2026.9.21.080x [Modded by ttfotg].osk"),
            ("argon", r"d:\Osu\exports\osu! argon (2022) (modified) (Unknown).osk"),
            ("argonpro", r"d:\Osu\exports\osu! argon pro (2022) (modified) (Unknown).osk"),
        ];
        let out_dir = Path::new("target").join("test_renders");
        std::fs::create_dir_all(&out_dir).unwrap();
        let mid_idx = bm.objects.len() / 3;
        let gameplay_t = bm.objects[mid_idx].start_time + 40.0;

        for (tag, spath) in skins {
            if !Path::new(spath).exists() {
                continue;
            }
            let skin = SkinPackage::load(spath).unwrap();
            let mut renderer = ReplayRenderer::new(&bm, &resolved.beatmap_dir, &skin, &cfg).unwrap();
            let rgba = renderer
                .render_single_preview_rgba(&bm, &replay, &sim, &skin, &cfg, gameplay_t)
                .unwrap();
            image::save_buffer(
                out_dir.join(format!("skin_{tag}.png")),
                &rgba,
                cfg.width,
                cfg.height,
                image::ColorType::Rgba8,
            )
            .unwrap();
            println!("Skin OK: {} ({})", skin.summary().name, tag);
        }
    }

    #[test]
    #[ignore]
    fn test_render_full_mp4_e2e() {
        use super::renderer::{RenderConfig, ReplayRenderer};
        let replay_path = Path::new(r"d:\Downloads\solo-replay-osu_5525527_7976531608.osr");
        if !replay_path.exists() || !Path::new(DEFAULT_SKIN_PATH).exists() {
            return;
        }
        let replay = ParsedReplay::from_file(replay_path).unwrap();
        let resolved = ensure_beatmap_for_md5(&replay.beatmap_md5, None, None).unwrap();
        let bm = ProcessedBeatmap::from_osu_file(&resolved.osu_file_path, &replay.mods).unwrap();
        let sim = simulate_replay(&bm, &replay);
        let skin = SkinPackage::load(DEFAULT_SKIN_PATH).unwrap();

        let cfg = RenderConfig::default();
        let mut renderer = ReplayRenderer::new(&bm, &resolved.beatmap_dir, &skin, &cfg).unwrap();
        let out_dir = Path::new("target").join("test_renders");
        std::fs::create_dir_all(&out_dir).unwrap();
        let mp4_path = out_dir.join("handclap_1080p60.mp4");
        let start = std::time::Instant::now();
        let mut last_log_pct = -10.0_f64;
        renderer
            .render_to_video(&bm, &resolved.beatmap_dir, &replay, &sim, &skin, &cfg, &mp4_path, |p| {
                if p.percent - last_log_pct >= 20.0 || p.current_frame == p.total_frames {
                    last_log_pct = p.percent;
                    println!(
                        "[Render] {} {:.1}% ({}/{}) @ {:.1} fps",
                        p.phase, p.percent, p.current_frame, p.total_frames, p.fps
                    );
                }
            })
            .unwrap();
        let total_secs = start.elapsed().as_secs_f64();
        let meta = std::fs::metadata(&mp4_path).unwrap();
        println!(
            "Rendered {} ({} bytes) in {:.2}s",
            mp4_path.display(),
            meta.len(),
            total_secs
        );
        assert!(meta.len() > 100_000);
    }

    #[test]
    fn test_slider_smoothness_and_break_fade() {
        use super::gpu::build_slider_mesh;
        use super::renderer::compute_background_brightness;
        use glam::Vec2;
        use rosu_map::section::events::BreakPeriod;

        // Synthetic bent slider: 72-segment circular end caps / joints
        let pts = vec![Vec2::ZERO, Vec2::new(60.0, 0.0), Vec2::new(60.0, 60.0)];
        let lens = vec![0.0, 60.0, 120.0];
        let mesh = build_slider_mesh(Vec2::new(100.0, 100.0), &pts, &lens, 120.0, 32.0, 0.0, 1.0);
        // 2 segments * 12 verts + 3 joints * 72 cap_segments * 3 verts = 24 + 648 = 672
        assert_eq!(mesh.len(), 672);

        // Smooth 1s break fade-in and fade-out
        let breaks = vec![BreakPeriod {
            start_time: 5000.0,
            end_time: 10000.0,
        }];
        let b_before = compute_background_brightness(&breaks, 4999.0, 90000.0, 0.80);
        let b_mid_in = compute_background_brightness(&breaks, 5500.0, 90000.0, 0.80);
        let b_mid = compute_background_brightness(&breaks, 7500.0, 90000.0, 0.80);
        let b_mid_out = compute_background_brightness(&breaks, 9500.0, 90000.0, 0.80);
        let b_after = compute_background_brightness(&breaks, 10001.0, 90000.0, 0.80);

        assert!((b_before - 0.20).abs() < 1e-4);
        assert!((b_mid_in - 0.325).abs() < 1e-3);
        assert!((b_mid - 0.45).abs() < 1e-4);
        assert!((b_mid_out - 0.325).abs() < 1e-3);
        assert!((b_after - 0.20).abs() < 1e-4);
    }
}
