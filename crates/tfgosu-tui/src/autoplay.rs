use anyhow::{Context, Result, ensure};
use glam::Vec2;
use osu_renderer_core::{
    beatmap::{OsuHitObject, OsuObjectKind, ProcessedBeatmap},
    replay::{ParsedMods, ParsedReplay, ReplayButtonState as Keys, ReplayFrame},
    simulation::{JudgementKind, SimulationResult, simulate_replay},
};

pub const SHOWCASE: &[u8] = include_bytes!("showcase.osu");

pub fn mods() -> ParsedMods {
    ParsedMods::from_legacy_and_lazer(0, true, None)
}

fn position(object: &OsuHitObject, time: f64) -> Vec2 {
    let dt = (time - object.start_time).max(0.0);
    match &object.kind {
        OsuObjectKind::Circle => object.stacked_pos(),
        OsuObjectKind::Slider(slider) => {
            let progress = dt / (object.end_time - object.start_time).max(0.001);
            object.stacked_pos() + slider.position_at_completion(progress)
        }
        OsuObjectKind::Spinner(_) => {
            let angle = std::f64::consts::TAU * dt / 135.0;
            Vec2::new(256., 192.) + Vec2::from_angle(angle as f32) * 83.
        }
    }
}

// Only the stills use deliberately late taps. OD 5 gives windows of 49.5/99.5/149.5 ms.
fn tap_time(object: &OsuHitObject, showcase: bool) -> f64 {
    object.start_time
        + if showcase {
            match object.start_time as i64 {
                11100 => 75.,
                11200 => 124.,
                11300 => 210.,
                _ => 0.,
            }
        } else {
            0.
        }
}

fn frames(map: &ProcessedBeatmap, showcase: bool) -> Vec<ReplayFrame> {
    let mut frames = Vec::new();
    let offset = if map.format_version < 5 { 24. } else { 0. };
    let mut push = |time: f64, p: Vec2, buttons| {
        frames.push(ReplayFrame {
            time: time - offset,
            x: p.x,
            y: p.y,
            buttons: Keys(buttons),
        });
    };
    let mut last = map.first_object_time - 600.;
    let mut from = Vec2::new(256., 192.);
    let mut held = 0;
    push(last, from, 0);
    for (i, obj) in map.objects.iter().enumerate() {
        let start = tap_time(obj, showcase);
        let target = position(obj, start);
        let travel = (start - last).clamp(0., 420.);
        let depart = start - travel;
        let release = last + ((start - last) * 0.4).clamp(0., 48.);
        let at = |t: f64| {
            let u = ((t - depart) / travel.max(0.001)).clamp(0., 1.) as f32;
            from.lerp(target, u * u * (3. - 2. * u))
        };
        if release <= depart {
            push(release, from, 0);
            push(depart, from, 0);
            held = 0;
        }
        let mut t = depart + 4.;
        while t < start {
            if t >= release && held != 0 {
                push(release, at(release), 0);
                held = 0;
            }
            push(t, at(t), held);
            t += 4.;
        }
        if held != 0 {
            push(release, at(release), 0);
        }
        held = if i % 2 == 0 {
            Keys::KEY_LEFT
        } else {
            Keys::KEY_RIGHT
        };
        push(start, target, held);
        last = map
            .objects
            .get(i + 1)
            .map_or(obj.end_time, |next| obj.end_time.min(next.start_time))
            .max(start);
        t = start + 4.;
        while t < last {
            push(t, position(obj, t), held);
            t += 4.;
        }
        from = position(obj, last);
        if last > start {
            push(last, from, held);
        }
        if showcase && obj.start_time == 11300. {
            // Keep the cursor and the bright part of its trail clear of hit0.
            held = 0;
            push(last + 8., from, held);
            last += 150.;
            from = Vec2::new(364., 306.);
            push(last, from, held);
        }
    }
    push(last + 48., from, 0);
    frames
}

pub fn play(
    map: &ProcessedBeatmap,
    mods: &ParsedMods,
    showcase: bool,
) -> Result<(ParsedReplay, SimulationResult)> {
    ensure!(!map.objects.is_empty(), "Нужна непустая карта osu!standard");
    // The renderer writes a stereo 16-bit RIFF/WAV, including the result screen.
    let rate = mods.clock_rate.max(0.05);
    let duration_ms = (map.last_object_end_time - map.gameplay_start_time().min(0.)) / rate + 6000.;
    let wav_bytes = duration_ms * osu_renderer_core::audio::SAMPLE_RATE as f64 * 4. / 1000.;
    ensure!(
        (0.0..(u32::MAX - 44) as f64).contains(&wav_bytes),
        "Некорректная длительность для WAV"
    );
    let mut replay = ParsedReplay {
        mode: 0,
        version: 20250101,
        is_legacy_score: mods.classic,
        beatmap_md5: String::new(),
        player_name: "Autoplay".into(),
        replay_md5: String::new(),
        count_300: 0,
        count_100: 0,
        count_50: 0,
        count_geki: 0,
        count_katu: 0,
        count_miss: 0,
        total_score: 0,
        max_combo: 0,
        perfect: false,
        mods: mods.clone(),
        life_bar: vec![],
        timestamp_ticks: 0,
        played_at_iso: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        legacy_online_id: 0,
        lazer_info: None,
        raw_frames: frames(map, showcase),
        rng_seed: None,
    };
    // The core reads final results and PP from the replay header, while the HUD
    // is computed from input. Derive that header from the first simulation.
    {
        let first = simulate_replay(map, &replay);
        // 26.11.03 has no judgement counters in HudSnapshot. Only count
        // object judgements, never slider ticks, repeats or spinner bonuses.
        for event in &first.judgement_events {
            let count = match event.kind {
                JudgementKind::Great => &mut replay.count_300,
                JudgementKind::Ok => &mut replay.count_100,
                JudgementKind::Meh => &mut replay.count_50,
                JudgementKind::Miss => &mut replay.count_miss,
                _ => continue,
            };
            *count = count
                .checked_add(1)
                .context("Переполнение счётчика попаданий")?;
        }
        let hud = first
            .hud_timeline
            .last()
            .context("Нет результата симуляции")?;
        replay.total_score = hud.total_score.try_into()?;
        replay.max_combo = hud.max_combo.try_into()?;
        replay.perfect = replay.count_miss == 0 && hud.combo == hud.max_combo;
    }
    let sim = simulate_replay(map, &replay);
    Ok((replay, sim))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Requires a local osu!stable Songs library"]
    fn local_autoplay() {
        let root = crate::catalog::songs_dir().expect("Songs");
        let mut checked = 0;
        let mut errors = vec![];
        for folder in std::fs::read_dir(root).unwrap().flatten() {
            for file in std::fs::read_dir(folder.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = file.path();
                if !path.extension().is_some_and(|e| e == "osu") {
                    continue;
                }
                let Ok(map) = ProcessedBeatmap::from_osu_file(&path, &mods()) else {
                    continue;
                };
                if map.objects.is_empty() {
                    continue;
                }
                let (r, s) = play(&map, &mods(), false).unwrap();
                checked += 1;
                if r.count_300 as usize != map.objects.len() || !s.combo_break_times.is_empty() {
                    errors.push((path, r.count_miss, r.count_100, r.count_50));
                }
            }
        }
        println!("Checked {checked} maps");
        assert!(checked > 0 && errors.is_empty(), "{errors:?}");
    }
    #[test]
    fn play_both_modes() {
        let m = mods();
        let map = ProcessedBeatmap::from_osu_bytes(SHOWCASE, &m).unwrap();
        for demo in [true, false] {
            let (rep, sim) = play(&map, &m, demo).unwrap();
            let n = u16::from(demo);
            assert_eq!([rep.count_100, rep.count_50, rep.count_miss], [n; 3]);
            assert_eq!(rep.count_300 as usize + 3 * n as usize, map.objects.len());
            assert!(sim.frames.windows(2).all(|w| w[0].time <= w[1].time));
            assert_eq!(
                sim.final_stats.total_score,
                sim.hud_timeline.last().unwrap().total_score
            );
            assert!(sim.final_stats.total_score > 0);
            assert_eq!(sim.final_stats.is_perfect, !demo);
        }
    }

    #[test]
    fn play_with_hd_hr_dt_nc() {
        for spec in ["HD", "HR", "DT", "NC", "HDHRDT", "HDHRNC"] {
            let list = crate::config::parse_mods_spec(spec).unwrap();
            let m = crate::config::build_parsed_mods(&list);
            let map = ProcessedBeatmap::from_osu_bytes(SHOWCASE, &m).unwrap();
            let (rep, sim) = play(&map, &m, false).unwrap();
            assert_eq!(rep.count_miss, 0, "{spec}");
            assert_eq!(rep.count_300 as usize, map.objects.len(), "{spec}");
            assert!(sim.final_stats.is_perfect, "{spec}");
            if m.hidden {
                assert_eq!(sim.final_stats.rank, "XH", "{spec}");
            }
        }
    }
}
