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
mod storyboard;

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

    fn minimal_osu_with_events(events: &str, ar: &str, cs: &str, od: &str, hp: &str, tick_rate: &str) -> String {
        format!(
            "osu file format v14\n\
             [General]\n\
             AudioFilename: audio.mp3\n\
             Mode: 0\n\
             [Metadata]\n\
             Title:Test\n\
             Artist:Tester\n\
             Creator:Mapper\n\
             Version:Hard\n\
             [Difficulty]\n\
             HPDrainRate:{hp}\n\
             CircleSize:{cs}\n\
             OverallDifficulty:{od}\n\
             ApproachRate:{ar}\n\
             SliderMultiplier:1.4\n\
             SliderTickRate:{tick_rate}\n\
             [Events]\n\
             {events}\n\
             [TimingPoints]\n\
             0,500,4,1,0,100,1,0\n\
             [HitObjects]\n\
             256,192,1000,1,0,0:0:0:0:\n\
             128,96,2000,2,0,L|228:96,1,100\n"
        )
    }

    #[test]
    fn test_video_event_parsing_storyboard_fallback_and_fade() {
        use super::beatmap::{is_supported_video_extension, parse_beatmap_video_event};
        use super::replay::{LazerModEntry, ParsedMods};
        use super::renderer::compute_video_alpha;

        assert!(is_supported_video_extension("MOVIE.MP4"));
        assert!(is_supported_video_extension("out.avi"));
        assert!(!is_supported_video_extension("bg.jpg"));

        // Non-video legacy event `1,0,"bg.jpg"` must be skipped in favor of real video
        let osu = minimal_osu_with_events(
            "0,0,\"bg.jpg\",0,0\n1,0,\"bg.jpg\"\nVideo,-250,\"my, video.mp4\"",
            "9", "4", "8", "5", "1",
        );
        let (vf, off) = parse_beatmap_video_event(osu.as_bytes());
        assert_eq!(vf, "my, video.mp4");
        assert!((off - (-250.0)).abs() < 1e-6);

        // .osb storyboard video fallback when .osu omits video event
        let tmp = tempfile::tempdir().unwrap();
        let no_vid_osu = minimal_osu_with_events("0,0,\"bg.jpg\",0,0", "9", "4", "8", "5", "1");
        let osu_path = tmp.path().join("map.osu");
        std::fs::write(&osu_path, no_vid_osu).unwrap();
        std::fs::write(tmp.path().join("map.osb"), "[Events]\nVideo,400,\"sb.flv\"\n").unwrap();
        let nomod = ParsedMods::from_legacy_and_lazer(0, false, None::<&[LazerModEntry]>);
        let bm = ProcessedBeatmap::from_osu_file(&osu_path, &nomod).unwrap();
        assert_eq!(bm.video_file, "sb.flv");
        assert!((bm.video_offset_ms - 400.0).abs() < 1e-6);

        std::fs::write(tmp.path().join("SB.FLV"), []).unwrap();
        let missing_primary = minimal_osu_with_events(
            "Video,0,\"missing.mp4\"", "9", "4", "8", "5", "1",
        );
        std::fs::write(&osu_path, missing_primary).unwrap();
        let bm = ProcessedBeatmap::from_osu_file(&osu_path, &nomod).unwrap();
        assert_eq!((bm.video_file.as_str(), bm.video_offset_ms), ("sb.flv", 400.0));

        // DrawableStoryboardVideo 500ms fade-in / fade-out envelope
        assert_eq!(compute_video_alpha(99.0, 100.0, Some(3000.0), true), 0.0);
        assert!((compute_video_alpha(350.0, 100.0, Some(3000.0), true) - 0.5).abs() < 1e-4);
        assert!((compute_video_alpha(1500.0, 100.0, Some(3000.0), true) - 1.0).abs() < 1e-4);
        assert!((compute_video_alpha(2850.0, 100.0, Some(3000.0), true) - 0.5).abs() < 1e-4);
        assert_eq!(compute_video_alpha(3100.0, 100.0, Some(3000.0), true), 0.0);
    }

    #[test]
    fn test_lazer_mods_hr_hd_dt_nc_mechanics_and_multipliers() {
        use super::beatmap::OsuObjectKind;
        use super::replay::{LazerModEntry, ParsedMods};
        use super::simulation::JudgementKind;
        use std::collections::HashMap;

        let osu = minimal_osu_with_events("0,0,\"bg.jpg\",0,0", "8", "4", "8", "5", "2");

        // 1. Hard Rock: difficulty ratios, cap at 10, vertical Y flip
        let hr = ParsedMods::from_legacy_and_lazer(1 << 4, false, None::<&[LazerModEntry]>);
        let bm_hr = ProcessedBeatmap::from_osu_bytes(osu.as_bytes(), &hr).unwrap();
        assert!((bm_hr.difficulty.ar - 10.0).abs() < 1e-4);
        assert!((bm_hr.difficulty.cs - 5.2).abs() < 1e-4);
        assert!((bm_hr.difficulty.od - 10.0).abs() < 1e-4);
        assert!((bm_hr.difficulty.hp - 7.0).abs() < 1e-4);
        assert!((bm_hr.objects[0].pos.y - (384.0 - 192.0)).abs() < 1e-4);
        assert!((bm_hr.objects[1].pos.y - (384.0 - 96.0)).abs() < 1e-4);
        let curved = osu.replace("L|228:96", "B|168:36|228:116");
        let unmodded = ParsedMods::from_legacy_and_lazer(0, false, None::<&[LazerModEntry]>);
        let normal = ProcessedBeatmap::from_osu_bytes(curved.as_bytes(), &unmodded).unwrap();
        let reflected = ProcessedBeatmap::from_osu_bytes(curved.as_bytes(), &hr).unwrap();
        let (OsuObjectKind::Slider(normal), OsuObjectKind::Slider(reflected)) =
            (&normal.objects[1].kind, &reflected.objects[1].kind)
        else {
            panic!("Expected curved sliders");
        };
        let normal_mid = normal.position_at_progress(0.5);
        let reflected_mid = reflected.position_at_progress(0.5);
        assert!(normal_mid.y.abs() > 1.0);
        assert!((normal_mid.x - reflected_mid.x).abs() < 1e-4);
        assert!((normal_mid.y + reflected_mid.y).abs() < 1e-4);
        assert!(JudgementKind::SmallTickHit.is_hit());
        assert!(!JudgementKind::SmallTickHit.increases_combo());
        assert!((hr.score_multiplier(false) - 1.09).abs() < 1e-6);

        // 2. Hidden: circle & SliderHead get 0.4 * preempt, Slider retains default TimeFadeIn!
        let hd = ParsedMods::from_legacy_and_lazer(1 << 3, false, None::<&[LazerModEntry]>);
        let bm_hd = ProcessedBeatmap::from_osu_bytes(osu.as_bytes(), &hd).unwrap();
        // AR 8 => preempt = 750ms; circle fade = 300ms; default slider fade = 400ms
        assert!((bm_hd.objects[0].time_preempt - 750.0).abs() < 1e-4);
        assert!((bm_hd.objects[0].time_fade_in - 300.0).abs() < 1e-4);
        assert!((bm_hd.objects[1].time_fade_in - 400.0).abs() < 1e-4);
        if let OsuObjectKind::Slider(ref sl) = bm_hd.objects[1].kind {
            assert!((sl.head_time_fade_in - 300.0).abs() < 1e-4);
        } else {
            panic!("Expected slider at index 1");
        }
        assert!((hd.score_multiplier(false) - 1.04).abs() < 1e-6);

        // HD OnlyFadeApproachCircles setting
        let mut ofac_settings = HashMap::new();
        ofac_settings.insert("only_fade_approach_circles".to_string(), serde_json::json!(true));
        let hd_ofac = ParsedMods::from_legacy_and_lazer(
            0,
            false,
            Some(&[LazerModEntry {
                acronym: "HD".to_string(),
                settings: ofac_settings,
            }]),
        );
        assert!(hd_ofac.hidden_only_fade_approach_circles);
        assert!((hd_ofac.score_multiplier(false) - 1.02).abs() < 1e-6);

        // 3. Double Time + Nightcore rate/pitch separation, multiplier, and AR/OD display adjustment
        let dt_hd = ParsedMods::from_legacy_and_lazer((1 << 6) | (1 << 3), false, None::<&[LazerModEntry]>);
        assert_eq!(dt_hd.rate_pitch_and_tempo(), (1.0, 1.5));
        assert!((dt_hd.score_multiplier(false) - 1.2792).abs() < 1e-6);
        let dt_custom = ParsedMods::from_legacy_and_lazer(
            0,
            false,
            Some(&[LazerModEntry {
                acronym: "DT".to_string(),
                settings: HashMap::from([
                    ("speed_change".to_string(), serde_json::json!(1.25)),
                    ("adjust_pitch".to_string(), serde_json::json!(true)),
                ]),
            }]),
        );
        assert_eq!(dt_custom.rate_pitch_and_tempo(), (1.25, 1.0));

        let mut nc_settings = HashMap::new();
        nc_settings.insert("speed_change".to_string(), serde_json::json!(1.75));
        let nc_custom = ParsedMods::from_legacy_and_lazer(
            0,
            false,
            Some(&[LazerModEntry {
                acronym: "NC".to_string(),
                settings: nc_settings,
            }]),
        );
        let (nc_pitch, nc_tempo) = nc_custom.rate_pitch_and_tempo();
        assert!((nc_pitch - 1.5).abs() < 1e-6);
        assert!((nc_tempo - (1.75 / 1.5)).abs() < 1e-6);

        // AR 9 (600ms) under 1.5x => 400ms => AR 10.3333; OD 8 (32ms) under 1.5x => 21.33ms => OD 9.7778
        let osu_ar9 = minimal_osu_with_events("0,0,\"bg.jpg\",0,0", "9", "4", "8", "5", "1");
        let nomod = ParsedMods::from_legacy_and_lazer(0, false, None::<&[LazerModEntry]>);
        let bm_ar9 = ProcessedBeatmap::from_osu_bytes(osu_ar9.as_bytes(), &nomod).unwrap();
        let (eff_ar, eff_od) = bm_ar9.difficulty.display_ar_od(1.5);
        assert!((eff_ar - (5.0 + (1200.0 - 400.0) * 5.0 / 750.0)).abs() < 1e-3);
        assert!((eff_od - (5.0 + (50.0 - 32.0 / 1.5) * 5.0 / 30.0)).abs() < 1e-3);
    }

    #[test]
    fn test_nightcore_beats_and_44100hz_audio_rate() {
        use super::audio::{NightcoreBeatKind, collect_nightcore_beats, decode_audio_to_f32_ffmpeg};
        use super::replay::{LazerModEntry, ParsedMods};
        use std::process::Command;

        // 4/4 @ 120 BPM (500ms beat => 250ms divisor=2), TickRate=2 (plays hats)
        let osu = minimal_osu_with_events("0,0,\"bg.jpg\",0,0", "8", "4", "8", "5", "2");
        let nc = ParsedMods::from_legacy_and_lazer((1 << 6) | (1 << 9), false, None::<&[LazerModEntry]>);
        let bm = ProcessedBeatmap::from_osu_bytes(osu.as_bytes(), &nc).unwrap();
        let beats = collect_nightcore_beats(&bm, 2000.0);
        // At t=0: Finish + Kick, t=250: Hat, t=500: Clap, t=750: Hat, t=1000: Kick...
        assert_eq!(beats[0], (0.0, NightcoreBeatKind::Finish));
        assert_eq!(beats[1], (0.0, NightcoreBeatKind::Kick));
        assert_eq!(beats[2], (250.0, NightcoreBeatKind::Hat));
        assert_eq!(beats[3], (500.0, NightcoreBeatKind::Clap));
        assert_eq!(beats[4], (750.0, NightcoreBeatKind::Hat));
        assert_eq!(beats[5], (1000.0, NightcoreBeatKind::Kick));

        // omit_first_bar_line suppresses Finish on beat 0 without shifting Kick off-beat!
        let mut bm_omit = bm.clone();
        bm_omit.timing_points[0].omit_first_bar_line = true;
        let beats_omit = collect_nightcore_beats(&bm_omit, 2000.0);
        assert_eq!(beats_omit[0], (0.0, NightcoreBeatKind::Kick));
        assert_eq!(beats_omit[1], (250.0, NightcoreBeatKind::Hat));
        assert_eq!(beats_omit[2], (500.0, NightcoreBeatKind::Clap));

        // 44.1 kHz input file with Nightcore 1.5x MUST produce ~1.333s (64,000 stereo frames), NOT 1.225s
        let tmp = tempfile::tempdir().unwrap();
        let wav_path = tmp.path().join("tone_44100.wav");
        let generated_audio = Command::new("ffmpeg")
            .args([
                "-v", "error", "-y",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100:duration=2.0",
                "-ac", "2", "-ar", "44100",
            ])
            .arg(&wav_path)
            .output()
            .unwrap();
        assert!(generated_audio.status.success(), "ffmpeg sine failed");

        let pcm = decode_audio_to_f32_ffmpeg(&wav_path, 1.5, 1.0).unwrap();
        let frames = pcm.len() / 2;
        let dur_sec = frames as f64 / 48_000.0;
        assert!(
            (dur_sec - (2.0 / 1.5)).abs() < 0.05,
            "Expected ~1.333s for 44.1kHz @ 1.5x Nightcore, got {dur_sec:.4}s"
        );
        let dt_pcm = decode_audio_to_f32_ffmpeg(&wav_path, 1.0, 1.5).unwrap();
        let pitch = |pcm: &[f32]| {
            pcm[9_600..57_600]
                .chunks_exact(2)
                .map(|frame| frame[0])
                .zip(pcm[9_602..57_602].chunks_exact(2).map(|frame| frame[0]))
                .filter(|(before, after)| *before <= 0.0 && *after > 0.0)
                .count() as f64 * 2.0
        };
        assert!((pitch(&pcm) - 660.0).abs() < 5.0);
        assert!((pitch(&dt_pcm) - 440.0).abs() < 5.0);
    }

    #[test]
    fn test_beatmap_video_toggle_gpu_render() {
        use super::replay::ParsedReplay;
        use super::renderer::{RenderConfig, ReplayRenderer};
        use lzma_rs::lzma_compress;
        use std::io::Cursor;
        use std::process::Command;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();

        // Dark 64x64 background PNG
        let bg_img = image::RgbaImage::from_pixel(64, 64, image::Rgba([8, 12, 24, 255]));
        bg_img.save(dir.join("bg.png")).unwrap();

        // Red for the first source second, then green.
        let vid_path = dir.join("bgvid.mp4");
        let mk_vid = Command::new("ffmpeg")
            .args([
                "-v", "error", "-y",
                "-f", "lavfi", "-i", "color=c=red:s=64x64:d=1:r=30",
                "-f", "lavfi", "-i", "color=c=lime:s=64x64:d=2:r=30",
                "-filter_complex", "[0:v][1:v]concat=n=2:v=1:a=0",
                "-c:v", "libx264", "-pix_fmt", "yuv420p",
            ])
            .arg(&vid_path)
            .output()
            .unwrap();
        assert!(mk_vid.status.success(), "ffmpeg color video failed");

        let osu = minimal_osu_with_events(
            "Video,300,\"bgvid.mp4\"\n0,0,\"bg.png\",0,0",
            "8", "4", "8", "5", "1",
        );
        let osu_path = dir.join("test.osu");
        std::fs::write(&osu_path, osu.as_bytes()).unwrap();
        let md5 = super::mirrors::md5_hex(osu.as_bytes());

        // Minimal synthetic valid .osr matching `osu`
        let frames_txt = "0|256|192|0,1000|256|192|1,100|256|192|0";
        let mut lzma_frames = Vec::new();
        lzma_compress(&mut Cursor::new(frames_txt.as_bytes()), &mut lzma_frames).unwrap();
        let write_str = |buf: &mut Vec<u8>, s: &str| {
            buf.push(0x0b);
            let mut len = s.len();
            loop {
                let mut byte = (len & 0x7f) as u8;
                len >>= 7;
                if len != 0 { byte |= 0x80; }
                buf.push(byte);
                if len == 0 { break; }
            }
            buf.extend_from_slice(s.as_bytes());
        };
        let mut osr = Vec::new();
        osr.push(0u8); // mode = 0
        osr.extend_from_slice(&20250101u32.to_le_bytes()); // version
        write_str(&mut osr, &md5);
        write_str(&mut osr, "Tester");
        write_str(&mut osr, &md5);
        osr.extend_from_slice(&[0u8; 12]); // counts
        osr.extend_from_slice(&0i32.to_le_bytes()); // score
        osr.extend_from_slice(&0u16.to_le_bytes()); // combo
        osr.push(0u8); // perfect
        osr.extend_from_slice(&(1u32 << 6).to_le_bytes()); // Double Time
        osr.push(0x00); // empty lifebar
        osr.extend_from_slice(&0u64.to_le_bytes()); // ticks
        osr.extend_from_slice(&(lzma_frames.len() as i32).to_le_bytes());
        osr.extend_from_slice(&lzma_frames);

        let replay = ParsedReplay::from_bytes(&osr).unwrap();
        let bm = ProcessedBeatmap::from_osu_file(&osu_path, &replay.mods).unwrap();
        let sim = simulate_replay(&bm, &replay);
        let skin = SkinPackage::builtin_argon();

        let mut cfg = RenderConfig::default();
        cfg.width = 160;
        cfg.height = 90;
        cfg.fps = 30;
        cfg.ssaa_scale = 1;
        cfg.background_dim = 0.0;
        cfg.show_beatmap_video = true;

        let mut renderer = ReplayRenderer::new(&bm, dir, &skin, &cfg).unwrap();
        // Sample corner pixel away from HUD/playfield at t=800ms (fully faded in video!)
        let rgba_vid = renderer
            .render_single_preview_rgba(&bm, &replay, &sim, &skin, &cfg, 800.0)
            .unwrap();
        cfg.show_beatmap_video = false;
        let rgba_bg = renderer
            .render_single_preview_rgba(&bm, &replay, &sim, &skin, &cfg, 800.0)
            .unwrap();

        let corner_px = |rgba: &[u8]| -> (u8, u8, u8) {
            let idx = (45 * 160 + 10) * 4;
            (rgba[idx], rgba[idx + 1], rgba[idx + 2])
        };
        let (vr, vg, _vb) = corner_px(&rgba_vid);
        let (br, bg_g, _bb) = corner_px(&rgba_bg);
        assert!(vr > 180 && vr > vg + 80, "Expected red video pixel, got ({vr}, {vg})");
        assert!(br < 40 && bg_g < 40, "Expected dark bg pixel when video disabled, got ({br}, {bg_g})");

        cfg.show_beatmap_video = true;
        cfg.encoder = super::encoder::VideoEncoderKind::Libx264;
        cfg.end_screen_seconds = 0.0;
        let output = dir.join("render.mp4");
        renderer.render_to_video(&bm, dir, &replay, &sim, &skin, &cfg, &output, |_| {}).unwrap();

        let sample_render = |map_time: f64| {
            let real_time = (map_time - bm.gameplay_start_time().min(0.0)) / replay.mods.clock_rate / 1000.0;
            let frame = Command::new("ffmpeg")
                .args(["-v", "error", "-ss", &format!("{real_time:.3}"), "-i"])
                .arg(&output)
                .args(["-frames:v", "1", "-vf", "crop=2:2:10:44", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
                .output()
                .unwrap();
            assert!(frame.status.success(), "{}", String::from_utf8_lossy(&frame.stderr));
            [frame.stdout[0], frame.stdout[1], frame.stdout[2]]
        };
        let [r, g, _] = sample_render(150.0);
        assert!(r < 40 && g < 40, "Video rendered before its offset: ({r}, {g})");
        let [r, g, _] = sample_render(900.0);
        assert!(r > 180 && g < 50, "Expected red video under DT, got ({r}, {g})");
        let [r, g, _] = sample_render(1500.0);
        assert!(g > 180 && r < 50, "Expected green video under DT, got ({r}, {g})");
    }

    #[test]
    fn test_skin_combo_colours_parsing_and_default_ignore_beatmap() {
        use super::renderer::RenderConfig;
        use super::skin::parse_skin_ini;

        assert!(RenderConfig::default().ignore_beatmap_combo_colours);

        let ini = parse_skin_ini(
            "[Colours]\n\
             Combo2: 194,161,255\n\
             Combo1: 10,20,30\n\
             Combo1: 253,161,255 // override\n\
             Combo0: 1,2,3\n\
             Combo9: 4,5,6\n",
        );
        assert_eq!(
            ini.combo_colours,
            vec![[253, 161, 255, 255], [194, 161, 255, 255]]
        );
    }

    #[test]
    fn test_main_hud_components_parsing_edge_cases() {
        use super::skin::parse_main_hud_components;

        // 1. UTF-8 BOM + partial global-only section falls back to default osu ruleset components
        let bom_global_only = b"\xEF\xBB\xBF{
            \"Version\": 1,
            \"DrawableInfo\": {
                \"Global\": [
                    {
                        \"Type\": \"osu.Game.Screens.Play.HUD.PerformancePointsCounter, osu.Game\",
                        \"Position\": { \"X\": -120.5, \"Y\": 12.25 },
                        \"Anchor\": \"TopRight\",
                        \"Origin\": \"TopRight\",
                        \"Scale\": null,
                        \"Settings\": null,
                        \"Children\": null
                    }
                ]
            }
        }";
        let comps = parse_main_hud_components(bom_global_only, false).expect("should parse BOM global-only JSON");
        assert_eq!(comps[0].short_type(), "TrianglesPerformancePointsCounter");
        assert!((comps[0].position.x - (-120.5)).abs() < 1e-4);
        assert_eq!(comps[0].anchor, 33);
        assert_eq!(comps[0].origin, 33);
        assert!((comps[0].scale.x - 1.0).abs() < 1e-4);
        assert!(comps.iter().any(|c| c.short_type() == "LegacyDefaultComboCounter"));

        // 2. Legacy v0 naked array format + LegacyComboCounter migration
        let v0_array = br#"[
            {
                "Type": "osu.Game.Skinning.LegacyComboCounter, osu.Game",
                "Position": { "x": 15.0, "y": -20.0 },
                "Anchor": 12,
                "Origin": 12
            }
        ]"#;
        let v0_comps = parse_main_hud_components(v0_array, false).expect("should parse v0 naked array");
        assert_eq!(v0_comps.len(), 1);
        assert_eq!(v0_comps[0].short_type(), "LegacyDefaultComboCounter");

        // 3. Explicit empty osu section stays empty (user intentionally cleared osu HUD)
        let explicit_empty_osu = br#"{
            "Version": 1,
            "DrawableInfo": {
                "global": [],
                "osu": []
            }
        }"#;
        let empty_comps = parse_main_hud_components(explicit_empty_osu, false).expect("should parse empty sections");
        assert!(empty_comps.is_empty());
    }

    #[test]
    fn test_hit_animations_toggle_default_and_serde() {
        use super::renderer::RenderConfig;

        assert!(RenderConfig::default().hit_animations);
        // Backwards-compatible deserialization when hit_animations is absent in older app_config.json
        let mut json_val = serde_json::to_value(RenderConfig::default()).unwrap();
        json_val.as_object_mut().unwrap().remove("hit_animations");
        let parsed: RenderConfig = serde_json::from_value(json_val).unwrap();
        assert!(parsed.hit_animations);
    }
}
