use crate::beatmap::{MISS_WINDOW, OsuObjectKind, ProcessedBeatmap};
use crate::replay::{ParsedReplay, ReplayButtonState, ReplayFrame};
use glam::Vec2;
use rosu_map::section::hit_objects::hit_samples::HitSampleInfo;
use rosu_pp::osu::{OsuGradualPerformance, OsuScoreState};
use rosu_pp::Difficulty;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgementKind {
    Great,          // 300
    Ok,             // 100
    Meh,            // 50
    Miss,           // 0
    LargeTickHit,   // Slider head (classic) / tick / repeat hit
    LargeTickMiss,  // Slider tick / repeat miss (breaks combo)
    SliderTailHit,  // Slider end hit (lazer)
    SmallTickHit,   // Slider end hit (classic)
    IgnoreMiss,     // Slider end miss (lazer, no combo break)
    SmallTickMiss,  // Slider end miss (classic)
    LargeBonus,     // Spinner bonus spin
}

impl JudgementKind {
    pub fn is_hit(self) -> bool {
        matches!(
            self,
            Self::Great
                | Self::Ok
                | Self::Meh
                | Self::LargeTickHit
                | Self::SliderTailHit
                | Self::SmallTickHit
                | Self::LargeBonus
        )
    }

    pub fn is_miss(self) -> bool {
        matches!(
            self,
            Self::Miss | Self::LargeTickMiss | Self::IgnoreMiss | Self::SmallTickMiss
        )
    }

    pub fn is_scorable_basic(self) -> bool {
        matches!(self, Self::Great | Self::Ok | Self::Meh | Self::Miss)
    }

    pub fn increases_combo(self) -> bool {
        matches!(
            self,
            Self::Great
                | Self::Ok
                | Self::Meh
                | Self::LargeTickHit
                | Self::SliderTailHit
        )
    }

    pub fn breaks_combo(self) -> bool {
        matches!(self, Self::Miss | Self::LargeTickMiss)
    }

    pub fn affects_accuracy(self, classic_slider_acc: bool) -> bool {
        if classic_slider_acc {
            matches!(self, Self::Great | Self::Ok | Self::Meh | Self::Miss)
        } else {
            matches!(
                self,
                Self::Great
                    | Self::Ok
                    | Self::Meh
                    | Self::Miss
                    | Self::LargeTickHit
                    | Self::LargeTickMiss
                    | Self::SliderTailHit
                    | Self::IgnoreMiss
            )
        }
    }

    pub fn base_score(self) -> f64 {
        match self {
            Self::Great => 300.0,
            Self::Ok => 100.0,
            Self::Meh => 50.0,
            Self::LargeTickHit => 30.0,
            Self::SliderTailHit => 150.0,
            Self::SmallTickHit => 10.0,
            Self::LargeBonus => 50.0,
            _ => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComboBadge {
    None,
    Geki,
    Katu,
}

#[derive(Debug, Clone)]
pub struct JudgementEvent {
    pub time: f64,
    pub time_offset: f64,
    pub pos: Vec2,
    pub kind: JudgementKind,
    pub object_index: usize,
    pub combo_index: usize,
    pub show_judgement_sprite: bool,
    pub show_hit_error: bool,
    pub scale: f32,
}

#[derive(Debug, Clone)]
pub struct AudioSampleTrigger {
    pub time: f64,
    pub samples: Vec<HitSampleInfo>,
    pub balance_x: f32, // 0..1 across playfield
}

#[derive(Debug, Clone)]
pub struct CircleOutcome {
    pub hit_time: f64,
    pub kind: JudgementKind,
    pub shake_times: Vec<f64>,
}

#[derive(Debug, Clone)]
pub struct SliderOutcome {
    pub head_hit_time: f64,
    pub head_kind: JudgementKind,
    pub tracking_intervals: Vec<(f64, f64)>,
    pub tick_hits: Vec<(f64, bool)>,   // (time, hit)
    pub repeat_hits: Vec<(f64, bool)>, // (time, hit)
    pub tail_hit: bool,
    pub final_kind: JudgementKind,
    pub shake_times: Vec<f64>,
}

#[derive(Debug, Clone)]
pub struct SpinnerSamplePoint {
    pub time: f64,
    pub total_rotation_deg: f32,
    pub progress: f32,
    pub is_spinning: bool,
}

#[derive(Debug, Clone)]
pub struct SpinnerOutcome {
    pub final_kind: JudgementKind,
    pub max_progress: f32,
    pub total_rotation_deg: f32,
    pub bonus_hits: Vec<f64>,
    pub timeline: Vec<SpinnerSamplePoint>,
}

#[derive(Debug, Clone)]
pub enum ObjectOutcome {
    Circle(CircleOutcome),
    Slider(SliderOutcome),
    Spinner(SpinnerOutcome),
}

#[derive(Debug, Clone)]
pub struct HudSnapshot {
    pub time: f64,
    pub total_score: i64,
    pub accuracy: f64, // 0..100
    pub combo: u32,
    pub max_combo: u32,
    pub health: f64, // 0..1
    pub pp: f64,
    pub k1_count: u32,
    pub k2_count: u32,
    pub m1_count: u32,
    pub m2_count: u32,
    pub rank: String,
    pub unstable_rate: f64,
}

#[derive(Debug, Clone)]
pub struct SimulationResult {
    pub frames: Vec<ReplayFrame>,
    pub object_outcomes: Vec<ObjectOutcome>,
    pub judgement_events: Vec<JudgementEvent>,
    pub combo_badges: Vec<ComboBadge>,
    pub slider_break_events: Vec<bool>,
    pub audio_triggers: Vec<AudioSampleTrigger>,
    pub combo_break_times: Vec<f64>,
    pub hud_timeline: Vec<HudSnapshot>,
    pub final_stats: FinalScoreStats,
    pub cursor_ripple_times: Vec<(f64, Vec2)>,
}

#[derive(Debug, Clone)]
pub struct FinalScoreStats {
    pub count_300: u32,
    pub count_100: u32,
    pub count_50: u32,
    pub count_miss: u32,
    pub large_tick_hit: u32,
    pub large_tick_miss: u32,
    pub slider_tail_hit: u32,
    pub ignore_miss: u32,
    pub max_combo: u32,
    pub total_score: i64,
    pub accuracy: f64,
    pub pp: f64,
    pub star_rating: f64,
    pub rank: String,
    pub unstable_rate: f64,
    pub is_perfect: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackButton {
    Left,
    Right,
}

fn interpolate_cursor(frames: &[ReplayFrame], time: f64) -> (Vec2, ReplayButtonState) {
    if frames.is_empty() {
        return (Vec2::new(256.0, 192.0), ReplayButtonState(0));
    }
    let idx = frames.partition_point(|f| f.time <= time);
    if idx == 0 {
        return (Vec2::new(frames[0].x, frames[0].y), frames[0].buttons);
    }
    if idx >= frames.len() {
        let last = frames.last().unwrap();
        return (Vec2::new(last.x, last.y), last.buttons);
    }
    let a = &frames[idx - 1];
    let b = &frames[idx];
    let dt = b.time - a.time;
    let pos = if dt > 1e-4 {
        let w = ((time - a.time) / dt).clamp(0.0, 1.0) as f32;
        Vec2::new(a.x + (b.x - a.x) * w, a.y + (b.y - a.y) * w)
    } else {
        Vec2::new(a.x, a.y)
    };
    (pos, a.buttons)
}

pub fn simulate_replay(beatmap: &ProcessedBeatmap, replay: &ParsedReplay) -> SimulationResult {
    let early_offset = if beatmap.format_version < 5 { 24.0 } else { 0.0 };
    let mut frames: Vec<ReplayFrame> = replay
        .raw_frames
        .iter()
        .map(|f| ReplayFrame {
            time: f.time + early_offset,
            x: f.x,
            y: f.y,
            buttons: f.buttons,
        })
        .collect();
    if frames.is_empty() {
        frames.push(ReplayFrame {
            time: 0.0,
            x: 256.0,
            y: 192.0,
            buttons: ReplayButtonState(0),
        });
    }

    let classic = replay.mods.classic_no_slider_head_accuracy;
    let hw = beatmap.difficulty.hit_windows;

    // Collect press events from replay frames
    #[derive(Clone, Copy)]
    struct PressAttempt {
        time: f64,
        pos: Vec2,
        btn: TrackButton,
    }
    let mut press_attempts = Vec::new();
    let mut cursor_ripples = Vec::new();
    let mut prev_btns = ReplayButtonState(0);

    for f in &frames {
        let pos = Vec2::new(f.x, f.y);
        if f.buttons.left_pressed() && !prev_btns.left_pressed() {
            press_attempts.push(PressAttempt {
                time: f.time,
                pos,
                btn: TrackButton::Left,
            });
            cursor_ripples.push((f.time, pos));
        }
        if f.buttons.right_pressed() && !prev_btns.right_pressed() {
            press_attempts.push(PressAttempt {
                time: f.time,
                pos,
                btn: TrackButton::Right,
            });
            cursor_ripples.push((f.time, pos));
        }
        prev_btns = f.buttons;
    }

    // Track object judgement state
    let n_obj = beatmap.objects.len();
    let mut head_judged: Vec<Option<(f64, JudgementKind, Option<TrackButton>)>> = vec![None; n_obj];
    let mut shake_map: Vec<Vec<f64>> = vec![Vec::new(); n_obj];

    // Process all button presses against unjudged objects in start_time order
    for press in &press_attempts {
        // First expire any objects whose miss window passed before press.time
        for (idx, obj) in beatmap.objects.iter().enumerate() {
            if head_judged[idx].is_some() {
                continue;
            }
            if matches!(obj.kind, OsuObjectKind::Spinner(_)) {
                continue;
            }
            if press.time > obj.start_time + MISS_WINDOW {
                let kind = if classic && matches!(obj.kind, OsuObjectKind::Slider(_)) {
                    JudgementKind::LargeTickMiss
                } else {
                    JudgementKind::Miss
                };
                head_judged[idx] = Some((obj.start_time + MISS_WINDOW, kind, None));
            }
        }

        // Find first alive hovered Circle/SliderHead
        let mut target: Option<usize> = None;
        for (idx, obj) in beatmap.objects.iter().enumerate() {
            if head_judged[idx].is_some() {
                continue;
            }
            if matches!(obj.kind, OsuObjectKind::Spinner(_)) {
                continue;
            }
            let dt = press.time - obj.start_time;
            if dt.abs() <= MISS_WINDOW {
                if press.pos.distance(obj.stacked_pos()) <= obj.radius {
                    target = Some(idx);
                    break;
                }
            }
        }

        let Some(hit_idx) = target else {
            continue;
        };
        let obj = &beatmap.objects[hit_idx];
        let offset = press.time - obj.start_time;
        let abs_off = offset.abs();

        // Notelock check: last blocking object with start_time < obj.start_time
        let mut blocking_idx: Option<usize> = None;
        for (k, prev_obj) in beatmap.objects[..hit_idx].iter().enumerate() {
            if matches!(prev_obj.kind, OsuObjectKind::Spinner(_)) {
                continue;
            }
            if prev_obj.start_time < obj.start_time {
                blocking_idx = Some(k);
            }
        }
        if let Some(bk) = blocking_idx {
            if head_judged[bk].is_none() && press.time < beatmap.objects[bk].start_time {
                shake_map[hit_idx].push(press.time);
                continue;
            }
        }

        // Determine hit result
        let base_res = if abs_off <= hw.great {
            JudgementKind::Great
        } else if abs_off <= hw.ok {
            JudgementKind::Ok
        } else if abs_off <= hw.meh {
            JudgementKind::Meh
        } else {
            JudgementKind::Miss
        };

        // Too early shake? Note in osu!lazer, MISS_WINDOW is 400ms; if result is None (>400ms), shake. Here abs_off <= 400.
        // Force miss all prior unjudged blocking objects
        for (k, prev_obj) in beatmap.objects[..hit_idx].iter().enumerate() {
            if head_judged[k].is_some() || matches!(prev_obj.kind, OsuObjectKind::Spinner(_)) {
                continue;
            }
            if prev_obj.start_time < obj.start_time {
                let kind = if classic && matches!(prev_obj.kind, OsuObjectKind::Slider(_)) {
                    JudgementKind::LargeTickMiss
                } else {
                    JudgementKind::Miss
                };
                head_judged[k] = Some((press.time, kind, None));
            }
        }

        let final_head_res = match obj.kind {
            OsuObjectKind::Slider(_) if classic => {
                if base_res.is_hit() {
                    JudgementKind::LargeTickHit
                } else {
                    JudgementKind::LargeTickMiss
                }
            }
            _ => base_res,
        };
        head_judged[hit_idx] = Some((press.time, final_head_res, Some(press.btn)));
    }

    // Expire remaining unjudged circles/slider heads
    for (idx, obj) in beatmap.objects.iter().enumerate() {
        if head_judged[idx].is_none() && !matches!(obj.kind, OsuObjectKind::Spinner(_)) {
            let kind = if classic && matches!(obj.kind, OsuObjectKind::Slider(_)) {
                JudgementKind::LargeTickMiss
            } else {
                JudgementKind::Miss
            };
            head_judged[idx] = Some((obj.start_time + MISS_WINDOW, kind, None));
        }
    }

    // Now simulate Sliders & Spinners in detail and assemble all events
    let mut object_outcomes = Vec::with_capacity(n_obj);
    let mut judgement_events = Vec::new();
    let mut audio_triggers = Vec::new();
    let mut slider_head_breaks: HashSet<usize> = HashSet::new();

    for (idx, obj) in beatmap.objects.iter().enumerate() {
        let stacked_pos = obj.stacked_pos();
        let balance_x = (stacked_pos.x / 512.0).clamp(0.0, 1.0);

        match &obj.kind {
            OsuObjectKind::Circle => {
                let (hit_time, kind, _) = head_judged[idx].unwrap();
                let time_offset = hit_time - obj.start_time;
                object_outcomes.push(ObjectOutcome::Circle(CircleOutcome {
                    hit_time,
                    kind,
                    shake_times: std::mem::take(&mut shake_map[idx]),
                }));
                judgement_events.push(JudgementEvent {
                    time: hit_time,
                    time_offset,
                    pos: stacked_pos,
                    kind,
                    object_index: idx,
                    combo_index: obj.combo_index_with_offsets,
                    show_judgement_sprite: true,
                    show_hit_error: true,
                    scale: obj.scale,
                });
                if kind.is_hit() {
                    audio_triggers.push(AudioSampleTrigger {
                        time: hit_time,
                        samples: obj.samples.clone(),
                        balance_x,
                    });
                }
            }
            OsuObjectKind::Slider(sl) => {
                let (head_hit_time, head_kind, head_btn) = head_judged[idx].unwrap();
                let head_offset = head_hit_time - obj.start_time;

                if head_kind.is_hit() {
                    audio_triggers.push(AudioSampleTrigger {
                        time: head_hit_time,
                        samples: sl.head_samples.clone(),
                        balance_x,
                    });
                }

                judgement_events.push(JudgementEvent {
                    time: head_hit_time,
                    time_offset: head_offset,
                    pos: stacked_pos,
                    kind: head_kind,
                    object_index: idx,
                    combo_index: obj.combo_index_with_offsets,
                    show_judgement_sprite: if classic {
                        head_kind == JudgementKind::LargeTickMiss
                    } else {
                        true
                    },
                    show_hit_error: !classic,
                    scale: obj.scale,
                });

                // Simulate slider tracking across 2ms steps + exact replay frame timestamps
                let mut sim_times: Vec<f64> = Vec::new();
                let start_sim = obj.start_time.min(head_hit_time);
                let tail_eval_time = (obj.start_time + (obj.end_time - obj.start_time) / 2.0)
                    .max(obj.end_time - 36.0);
                sim_times.push(start_sim);
                let mut t = start_sim + 2.0;
                while t < obj.end_time {
                    sim_times.push(t);
                    t += 2.0;
                }
                for rf in &frames {
                    if rf.time >= start_sim && rf.time <= obj.end_time {
                        sim_times.push(rf.time);
                    }
                }
                for tk in &sl.ticks {
                    sim_times.push(tk.start_time);
                }
                for rp in &sl.repeats {
                    sim_times.push(rp.start_time);
                }
                sim_times.push(tail_eval_time);
                sim_times.push(obj.end_time);
                sim_times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                sim_times.dedup_by(|a, b| (*a - *b).abs() < 1e-4);

                let mut tracking = false;
                let mut time_to_accept_any_key_after: Option<f64> = None;
                let mut last_left = false;
                let mut last_right = false;
                let mut tracking_intervals: Vec<(f64, f64)> = Vec::new();
                let mut track_start: Option<f64> = None;

                let mut tick_idx = 0usize;
                let mut repeat_idx = 0usize;
                let mut tick_hits = vec![(0.0, false); sl.ticks.len()];
                let mut repeat_hits = vec![(0.0, false); sl.repeats.len()];
                let mut tail_judged = false;
                let mut tail_hit = false;

                // Pre-check late head hit post-processing
                let mut head_post_processed = head_hit_time <= obj.start_time;

                for &cur_t in &sim_times {
                    let (cursor_pos, btns) = interpolate_cursor(&frames, cur_t);
                    let cur_left = btns.left_pressed();
                    let cur_right = btns.right_pressed();

                    if cur_t >= head_hit_time {
                        if let Some(hb) = head_btn {
                            if time_to_accept_any_key_after.is_none() {
                                let other_held = match hb {
                                    TrackButton::Left => last_right,
                                    TrackButton::Right => last_left,
                                };
                                if !other_held {
                                    time_to_accept_any_key_after = Some(cur_t);
                                }
                            }
                        }
                    }

                    let valid_key = if cur_t < head_hit_time {
                        cur_left || cur_right
                    } else if let Some(hb) = head_btn {
                        if time_to_accept_any_key_after
                            .map(|ta| cur_t <= ta)
                            .unwrap_or(true)
                        {
                            match hb {
                                TrackButton::Left => cur_left,
                                TrackButton::Right => cur_right,
                            }
                        } else {
                            cur_left || cur_right
                        }
                    } else {
                        cur_left || cur_right
                    };

                    let duration = (obj.end_time - obj.start_time).max(1.0);
                    let progress = ((cur_t - obj.start_time) / duration).clamp(0.0, 1.0);
                    let ball_pos = stacked_pos + sl.position_at_completion(progress);
                    let radius = if tracking { obj.radius * 2.4 } else { obj.radius };
                    let in_area = cursor_pos.distance(ball_pos) <= radius;

                    if !head_post_processed && cur_t >= head_hit_time {
                        head_post_processed = true;
                        if head_kind.is_hit() && cursor_pos.distance(ball_pos) <= obj.radius * 2.4 {
                            // Judge passed ticks/repeats if cursor is in expanded follow area
                            let exp_r = obj.radius * 2.4;
                            let mut all_ok = true;
                            for tk in &sl.ticks {
                                if tk.start_time <= cur_t {
                                    let p = ((tk.start_time - obj.start_time) / duration).clamp(0.0, 1.0);
                                    let tp = stacked_pos + sl.position_at_completion(p);
                                    if cursor_pos.distance(tp) > exp_r {
                                        all_ok = false;
                                        break;
                                    }
                                }
                            }
                            while tick_idx < sl.ticks.len() && sl.ticks[tick_idx].start_time <= cur_t {
                                let tk = &sl.ticks[tick_idx];
                                tick_hits[tick_idx] = (tk.start_time, all_ok);
                                let tk_pos = stacked_pos + tk.pos;
                                let jk = if all_ok {
                                    JudgementKind::LargeTickHit
                                } else {
                                    JudgementKind::LargeTickMiss
                                };
                                judgement_events.push(JudgementEvent {
                                    time: head_hit_time,
                                    time_offset: 0.0,
                                    pos: tk_pos,
                                    kind: jk,
                                    object_index: idx,
                                    combo_index: obj.combo_index_with_offsets,
                                    show_judgement_sprite: !all_ok,
                                    show_hit_error: false,
                                    scale: obj.scale,
                                });
                                if all_ok {
                                    audio_triggers.push(AudioSampleTrigger {
                                        time: head_hit_time,
                                        samples: tk.samples.clone(),
                                        balance_x: (tk_pos.x / 512.0).clamp(0.0, 1.0),
                                    });
                                }
                                tick_idx += 1;
                            }
                            while repeat_idx < sl.repeats.len() && sl.repeats[repeat_idx].start_time <= cur_t {
                                let rp = &sl.repeats[repeat_idx];
                                repeat_hits[repeat_idx] = (rp.start_time, all_ok);
                                let rp_pos = stacked_pos + rp.pos;
                                let jk = if all_ok {
                                    JudgementKind::LargeTickHit
                                } else {
                                    JudgementKind::LargeTickMiss
                                };
                                judgement_events.push(JudgementEvent {
                                    time: head_hit_time,
                                    time_offset: 0.0,
                                    pos: rp_pos,
                                    kind: jk,
                                    object_index: idx,
                                    combo_index: obj.combo_index_with_offsets,
                                    show_judgement_sprite: !all_ok,
                                    show_hit_error: false,
                                    scale: obj.scale,
                                });
                                if all_ok {
                                    audio_triggers.push(AudioSampleTrigger {
                                        time: head_hit_time,
                                        samples: rp.samples.clone(),
                                        balance_x: (rp_pos.x / 512.0).clamp(0.0, 1.0),
                                    });
                                }
                                repeat_idx += 1;
                            }
                            tracking = valid_key && (all_ok || cursor_pos.distance(ball_pos) <= obj.radius);
                        }
                    } else {
                        let new_tracking = cur_t >= obj.start_time && in_area && valid_key;
                        tracking = new_tracking;
                    }

                    if tracking && track_start.is_none() && cur_t >= obj.start_time {
                        track_start = Some(cur_t);
                    } else if !tracking {
                        if let Some(ts) = track_start.take() {
                            if cur_t > ts {
                                tracking_intervals.push((ts, cur_t));
                            }
                        }
                    }

                    // Judge ticks & repeats at cur_t
                    while tick_idx < sl.ticks.len() && sl.ticks[tick_idx].start_time <= cur_t + 1e-4 {
                        let tk = &sl.ticks[tick_idx];
                        let hit = cur_t >= head_hit_time && tracking;
                        tick_hits[tick_idx] = (tk.start_time, hit);
                        let tk_pos = stacked_pos + tk.pos;
                        let jk = if hit {
                            JudgementKind::LargeTickHit
                        } else {
                            JudgementKind::LargeTickMiss
                        };
                        judgement_events.push(JudgementEvent {
                            time: tk.start_time,
                            time_offset: 0.0,
                            pos: tk_pos,
                            kind: jk,
                            object_index: idx,
                            combo_index: obj.combo_index_with_offsets,
                            show_judgement_sprite: !hit,
                            show_hit_error: false,
                            scale: obj.scale,
                        });
                        if hit {
                            audio_triggers.push(AudioSampleTrigger {
                                time: tk.start_time,
                                samples: tk.samples.clone(),
                                balance_x: (tk_pos.x / 512.0).clamp(0.0, 1.0),
                            });
                        }
                        tick_idx += 1;
                    }

                    while repeat_idx < sl.repeats.len() && sl.repeats[repeat_idx].start_time <= cur_t + 1e-4 {
                        let rp = &sl.repeats[repeat_idx];
                        let hit = cur_t >= head_hit_time && tracking;
                        repeat_hits[repeat_idx] = (rp.start_time, hit);
                        let rp_pos = stacked_pos + rp.pos;
                        let jk = if hit {
                            JudgementKind::LargeTickHit
                        } else {
                            JudgementKind::LargeTickMiss
                        };
                        judgement_events.push(JudgementEvent {
                            time: rp.start_time,
                            time_offset: 0.0,
                            pos: rp_pos,
                            kind: jk,
                            object_index: idx,
                            combo_index: obj.combo_index_with_offsets,
                            show_judgement_sprite: !hit,
                            show_hit_error: false,
                            scale: obj.scale,
                        });
                        if hit {
                            audio_triggers.push(AudioSampleTrigger {
                                time: rp.start_time,
                                samples: rp.samples.clone(),
                                balance_x: (rp_pos.x / 512.0).clamp(0.0, 1.0),
                            });
                        }
                        repeat_idx += 1;
                    }

                    // Judge tail at tail_eval_time (or once tracking becomes true in [tail_eval_time, end_time])
                    if !tail_judged
                        && cur_t >= tail_eval_time - 1e-4
                        && cur_t >= head_hit_time
                        && tick_idx == sl.ticks.len()
                        && repeat_idx == sl.repeats.len()
                    {
                        if tracking || cur_t >= obj.end_time - 1e-4 {
                            tail_judged = true;
                            tail_hit = tracking;
                        }
                    }

                    last_left = cur_left;
                    last_right = cur_right;
                }

                if let Some(ts) = track_start.take() {
                    if obj.end_time > ts {
                        tracking_intervals.push((ts, obj.end_time));
                    }
                }

                let tail_pos = stacked_pos + sl.tail_pos;
                let tail_kind = if classic {
                    if tail_hit {
                        JudgementKind::SmallTickHit
                    } else {
                        JudgementKind::SmallTickMiss
                    }
                } else if tail_hit {
                    JudgementKind::SliderTailHit
                } else {
                    JudgementKind::IgnoreMiss
                };

                judgement_events.push(JudgementEvent {
                    time: obj.end_time,
                    time_offset: 0.0,
                    pos: tail_pos,
                    kind: tail_kind,
                    object_index: idx,
                    combo_index: obj.combo_index_with_offsets,
                    show_judgement_sprite: !tail_hit && !classic,
                    show_hit_error: false,
                    scale: obj.scale,
                });

                if tail_hit {
                    audio_triggers.push(AudioSampleTrigger {
                        time: obj.end_time,
                        samples: sl.tail_samples.clone(),
                        balance_x: (tail_pos.x / 512.0).clamp(0.0, 1.0),
                    });
                }

                let total_nested = 1 + sl.ticks.len() + sl.repeats.len() + 1;
                let hit_nested = (if head_kind.is_hit() { 1 } else { 0 })
                    + tick_hits.iter().filter(|x| x.1).count()
                    + repeat_hits.iter().filter(|x| x.1).count()
                    + (if tail_hit { 1 } else { 0 });

                if head_kind.is_miss() && hit_nested > 0 {
                    slider_head_breaks.insert(idx);
                }

                let final_kind = if classic {
                    let res = if hit_nested == total_nested {
                        JudgementKind::Great
                    } else if hit_nested == 0 {
                        JudgementKind::Miss
                    } else if (hit_nested as f64 / total_nested as f64) >= 0.5 {
                        JudgementKind::Ok
                    } else {
                        JudgementKind::Meh
                    };
                    judgement_events.push(JudgementEvent {
                        time: obj.end_time,
                        time_offset: 0.0,
                        pos: tail_pos,
                        kind: res,
                        object_index: idx,
                        combo_index: obj.combo_index_with_offsets,
                        show_judgement_sprite: true,
                        show_hit_error: false,
                        scale: obj.scale,
                    });
                    res
                } else if hit_nested > 0 {
                    JudgementKind::Great
                } else {
                    JudgementKind::Miss
                };

                object_outcomes.push(ObjectOutcome::Slider(SliderOutcome {
                    head_hit_time,
                    head_kind,
                    tracking_intervals,
                    tick_hits,
                    repeat_hits,
                    tail_hit,
                    final_kind,
                    shake_times: std::mem::take(&mut shake_map[idx]),
                }));
            }
            OsuObjectKind::Spinner(spn) => {
                let centre = Vec2::new(256.0, 192.0);
                let mut total_rot_rad = 0.0_f64;
                let mut prev_angle: Option<f64> = None;
                let mut timeline = Vec::new();
                let mut bonus_hits = Vec::new();
                let mut completed_spins = 0u32;

                let step = 4.0;
                let mut t = obj.start_time;
                while t <= obj.end_time + 1e-4 {
                    let cur_t = t.min(obj.end_time);
                    let (pos, btns) = interpolate_cursor(&frames, cur_t);
                    let active = btns.left_pressed() || btns.right_pressed();
                    let delta = pos - centre;
                    let angle = (delta.y as f64).atan2(delta.x as f64);
                    if active {
                        if let Some(pa) = prev_angle {
                            let mut d = angle - pa;
                            while d > std::f64::consts::PI {
                                d -= std::f64::consts::TAU;
                            }
                            while d < -std::f64::consts::PI {
                                d += std::f64::consts::TAU;
                            }
                            total_rot_rad += d.abs();
                        }
                    }
                    prev_angle = Some(angle);

                    let total_deg = total_rot_rad.to_degrees() as f32;
                    let progress = if spn.spins_required == 0 {
                        1.0
                    } else {
                        (total_deg / 360.0 / spn.spins_required as f32).clamp(0.0, 1.0)
                    };

                    let spins_now = (total_deg / 360.0) as u32;
                    while completed_spins < spins_now {
                        completed_spins += 1;
                        if completed_spins > spn.spins_required_for_bonus
                            && completed_spins <= spn.spins_required_for_bonus + spn.max_bonus_spins
                        {
                            bonus_hits.push(cur_t);
                            judgement_events.push(JudgementEvent {
                                time: cur_t,
                                time_offset: 0.0,
                                pos: centre,
                                kind: JudgementKind::LargeBonus,
                                object_index: idx,
                                combo_index: obj.combo_index_with_offsets,
                                show_judgement_sprite: false,
                                show_hit_error: false,
                                scale: 1.0,
                            });
                        }
                    }

                    timeline.push(SpinnerSamplePoint {
                        time: cur_t,
                        total_rotation_deg: total_deg,
                        progress,
                        is_spinning: active,
                    });
                    t += step;
                }

                let final_prog = timeline.last().map(|s| s.progress).unwrap_or(0.0);
                let final_deg = timeline.last().map(|s| s.total_rotation_deg).unwrap_or(0.0);
                let final_kind = if final_prog >= 1.0 {
                    JudgementKind::Great
                } else if final_prog > 0.9 {
                    JudgementKind::Ok
                } else if final_prog > 0.75 {
                    JudgementKind::Meh
                } else {
                    JudgementKind::Miss
                };

                judgement_events.push(JudgementEvent {
                    time: obj.end_time,
                    time_offset: 0.0,
                    pos: centre,
                    kind: final_kind,
                    object_index: idx,
                    combo_index: obj.combo_index_with_offsets,
                    show_judgement_sprite: true,
                    show_hit_error: false,
                    scale: 1.0,
                });
                if final_kind.is_hit() {
                    audio_triggers.push(AudioSampleTrigger {
                        time: obj.end_time,
                        samples: spn.samples.clone(),
                        balance_x: 0.5,
                    });
                }

                object_outcomes.push(ObjectOutcome::Spinner(SpinnerOutcome {
                    final_kind,
                    max_progress: final_prog,
                    total_rotation_deg: final_deg,
                    bonus_hits,
                    timeline,
                }));
            }
        }
    }

    // Sort all judgement events chronologically
    judgement_events.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.object_index.cmp(&b.object_index))
    });

    // Compute osu! combo-end Geki/Katu badges (used for skin hit300g/hit300k/hit100k)
    let mut combo_badges = vec![ComboBadge::None; judgement_events.len()];
    let mut cur_combo_idx: Option<usize> = None;
    let mut combo_had_100 = false;
    let mut combo_had_50_or_miss = false;
    for (ei, ev) in judgement_events.iter().enumerate() {
        if !ev.show_judgement_sprite || !ev.kind.is_scorable_basic() {
            continue;
        }
        if cur_combo_idx != Some(ev.combo_index) {
            cur_combo_idx = Some(ev.combo_index);
            combo_had_100 = false;
            combo_had_50_or_miss = false;
        }
        match ev.kind {
            JudgementKind::Ok => combo_had_100 = true,
            JudgementKind::Meh | JudgementKind::Miss => combo_had_50_or_miss = true,
            _ => {}
        }
        if beatmap
            .objects
            .get(ev.object_index)
            .is_some_and(|o| o.last_in_combo)
        {
            if !combo_had_50_or_miss {
                combo_badges[ei] = if !combo_had_100 && ev.kind == JudgementKind::Great {
                    ComboBadge::Geki
                } else if matches!(ev.kind, JudgementKind::Great | JudgementKind::Ok) {
                    ComboBadge::Katu
                } else {
                    ComboBadge::None
                };
            }
            combo_had_100 = false;
            combo_had_50_or_miss = false;
        }
    }

    let slider_break_events: Vec<bool> = judgement_events
        .iter()
        .map(|ev| {
            ev.kind == JudgementKind::LargeTickMiss
                || (ev.kind == JudgementKind::Miss
                    && ev.show_judgement_sprite
                    && ev.show_hit_error
                    && slider_head_breaks.contains(&ev.object_index))
        })
        .collect();

    // Compute beatmap maximums for standardized scoring
    let mut _max_base_score = 0.0_f64;
    let mut max_acc_count = 0usize;
    let mut max_combo_portion = 0.0_f64;
    let mut sim_combo = 0u32;

    for obj in &beatmap.objects {
        match &obj.kind {
            OsuObjectKind::Circle => {
                sim_combo += 1;
                _max_base_score += 300.0;
                max_acc_count += 1;
                max_combo_portion += 300.0 * (sim_combo as f64).powf(0.5);
            }
            OsuObjectKind::Slider(sl) => {
                if classic {
                    sim_combo += 1 + (sl.ticks.len() + sl.repeats.len() + 1) as u32;
                    _max_base_score += 300.0;
                    max_acc_count += 1;
                    // Classic slider max combo portion approximates nested ticks + final slider judgement
                    for _ in 0..(1 + sl.ticks.len() + sl.repeats.len()) {
                        max_combo_portion += 30.0 * (sim_combo as f64).powf(0.5);
                    }
                    max_combo_portion += 300.0 * (sim_combo as f64).powf(0.5);
                } else {
                    // Head
                    sim_combo += 1;
                    _max_base_score += 300.0;
                    max_acc_count += 1;
                    max_combo_portion += 300.0 * (sim_combo as f64).powf(0.5);
                    // Ticks & Repeats
                    for _ in 0..(sl.ticks.len() + sl.repeats.len()) {
                        sim_combo += 1;
                        _max_base_score += 30.0;
                        max_acc_count += 1;
                        max_combo_portion += 30.0 * (sim_combo as f64).powf(0.5);
                    }
                    // Tail
                    sim_combo += 1;
                    _max_base_score += 150.0;
                    max_acc_count += 1;
                    max_combo_portion += 150.0 * (sim_combo as f64).powf(0.5);
                }
            }
            OsuObjectKind::Spinner(_) => {
                sim_combo += 1;
                _max_base_score += 300.0;
                max_acc_count += 1;
                max_combo_portion += 300.0 * (sim_combo as f64).powf(0.5);
            }
        }
    }

    // Gradual PP setup via rosu-pp
    let difficulty = Difficulty::new()
        .mods(replay.mods.rosu_mods_bits)
        .clock_rate(replay.mods.clock_rate)
        .lazer(!classic);
    let mut gradual_pp = OsuGradualPerformance::new(difficulty, &beatmap.raw_rosu_pp_map).ok();
    let mut pp_state = OsuScoreState::new();
    let mut current_pp = 0.0_f64;
    let mut last_pp_obj_done: Option<usize> = None;

    // Track object completion times so gradual_pp advances cleanly per top-level object
    let mut obj_complete_events: Vec<(f64, usize)> = beatmap
        .objects
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let t = match &object_outcomes[i] {
                ObjectOutcome::Circle(c) => c.hit_time,
                ObjectOutcome::Slider(_) | ObjectOutcome::Spinner(_) => o.end_time,
            };
            (t, i)
        })
        .collect();
    obj_complete_events.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    // Walk events & frames to build HUD timeline + combo breaks
    let mut combo_break_times = Vec::new();
    let mut hud_timeline = Vec::new();

    let mut cur_base_score = 0.0_f64;
    let mut cur_max_base_score = 0.0_f64;
    let mut cur_acc_count = 0usize;
    let mut cur_combo_portion = 0.0_f64;
    let mut cur_bonus_portion = 0.0_f64;

    let mut combo = 0u32;
    let mut max_combo = 0u32;
    let mut c300 = 0u32;
    let mut c100 = 0u32;
    let mut c50 = 0u32;
    let mut cmiss = 0u32;
    let mut c_large_tick_hit = 0u32;
    let mut c_large_tick_miss = 0u32;
    let mut c_tail_hit = 0u32;
    let mut c_ignore_miss = 0u32;
    let mut c_small_tick_hit = 0u32;
    let mut hit_errors: Vec<f64> = Vec::new();

    let mut k1_count = 0u32;
    let mut k2_count = 0u32;
    let mut m1_count = 0u32;
    let mut m2_count = 0u32;

    let mut prev_k1 = false;
    let mut prev_k2 = false;
    let mut prev_m1 = false;
    let mut prev_m2 = false;

    let mut frame_idx = 0usize;
    let mut obj_pp_cursor = 0usize;

    // Health graph lookup (use replay's recorded health graph when present, else simulated)
    let health_at = |time: f64| -> f64 {
        if !replay.life_bar.is_empty() {
            let idx = replay.life_bar.partition_point(|p| p.time <= time);
            if idx == 0 {
                return 1.0;
            }
            if idx >= replay.life_bar.len() {
                return replay.life_bar.last().unwrap().health as f64;
            }
            let a = &replay.life_bar[idx - 1];
            let b = &replay.life_bar[idx];
            let dt = b.time - a.time;
            if dt > 1e-4 {
                let w = ((time - a.time) / dt).clamp(0.0, 1.0);
                return (a.health as f64) * (1.0 - w) + (b.health as f64) * w;
            }
            return a.health as f64;
        }
        1.0
    };

    let score_multiplier = replay
        .lazer_info
        .as_ref()
        .and_then(|i| i.total_score_without_mods)
        .filter(|&wo| wo >= 1_000 && replay.total_score > 0 && replay.mods.da_ar.is_some())
        .map(|wo| replay.total_score as f64 / wo as f64)
        .unwrap_or_else(|| replay.mods.score_multiplier(false));

    let compute_score = |acc: f64, combo_p: f64, acc_cnt: usize, bonus: f64| -> i64 {
        let cp = if max_combo_portion > 0.0 {
            combo_p / max_combo_portion
        } else {
            1.0
        };
        let ap = if max_acc_count > 0 {
            acc_cnt as f64 / max_acc_count as f64
        } else {
            1.0
        };
        let without_mods = (500_000.0 * acc * cp + 500_000.0 * acc.powi(5) * ap + bonus).round();
        (without_mods * score_multiplier).round() as i64
    };

    let compute_rank = |acc: f64, misses: u32, cnt300: u32, cnt50: u32, cnt100: u32| -> String {
        let hd_fl = replay.mods.hidden || replay.mods.flashlight;
        let total = (cnt300 + cnt100 + cnt50 + misses) as f64;
        if total == 0.0 {
            return if hd_fl { "XH" } else { "X" }.to_string();
        }
        if (acc - 1.0).abs() < 1e-6 && misses == 0 {
            return if hd_fl { "XH" } else { "X" }.to_string();
        }
        if acc >= 0.95 && misses == 0 {
            return if hd_fl { "SH" } else { "S" }.to_string();
        }
        if acc >= 0.90 {
            return "A".to_string();
        }
        if acc >= 0.80 {
            return "B".to_string();
        }
        if acc >= 0.70 {
            return "C".to_string();
        }
        "D".to_string()
    };

    let calc_ur = |errs: &[f64]| -> f64 {
        if errs.is_empty() {
            return 0.0;
        }
        let rate = replay.mods.clock_rate.max(0.05);
        let n = errs.len() as f64;
        let mean = errs.iter().map(|e| e / rate).sum::<f64>() / n;
        let var = errs
            .iter()
            .map(|e| {
                let v = e / rate - mean;
                v * v
            })
            .sum::<f64>()
            / n;
        var.sqrt() * 10.0
    };

    let mut ev_idx = 0usize;
    while ev_idx < judgement_events.len() {
        let t = judgement_events[ev_idx].time;

        // Advance key press counters up to time t
        while frame_idx < frames.len() && frames[frame_idx].time <= t {
            let b = frames[frame_idx].buttons;
            if b.k1_pressed() && !prev_k1 {
                k1_count += 1;
            }
            if b.k2_pressed() && !prev_k2 {
                k2_count += 1;
            }
            if b.m1_pressed() && !prev_m1 {
                m1_count += 1;
            }
            if b.m2_pressed() && !prev_m2 {
                m2_count += 1;
            }
            prev_k1 = b.k1_pressed();
            prev_k2 = b.k2_pressed();
            prev_m1 = b.m1_pressed();
            prev_m2 = b.m2_pressed();
            frame_idx += 1;
        }

        // Apply all events at timestamp t
        while ev_idx < judgement_events.len() && (judgement_events[ev_idx].time - t).abs() < 1e-6 {
            let ev = &judgement_events[ev_idx];
            if ev.show_hit_error && ev.kind.is_hit() {
                hit_errors.push(ev.time_offset);
            }

            if ev.kind.increases_combo() {
                combo += 1;
                max_combo = max_combo.max(combo);
            } else if ev.kind.breaks_combo() {
                if combo >= 20 {
                    combo_break_times.push(ev.time);
                }
                combo = 0;
            }

            match ev.kind {
                JudgementKind::Great => c300 += 1,
                JudgementKind::Ok => c100 += 1,
                JudgementKind::Meh => c50 += 1,
                JudgementKind::Miss => cmiss += 1,
                JudgementKind::LargeTickHit => c_large_tick_hit += 1,
                JudgementKind::LargeTickMiss => c_large_tick_miss += 1,
                JudgementKind::SliderTailHit => c_tail_hit += 1,
                JudgementKind::IgnoreMiss => c_ignore_miss += 1,
                JudgementKind::SmallTickHit => c_small_tick_hit += 1,
                _ => {}
            }

            if ev.kind.affects_accuracy(classic) {
                cur_acc_count += 1;
                cur_base_score += ev.kind.base_score();
                let max_res_score = match ev.kind {
                    JudgementKind::Great | JudgementKind::Ok | JudgementKind::Meh | JudgementKind::Miss => 300.0,
                    JudgementKind::LargeTickHit | JudgementKind::LargeTickMiss => 30.0,
                    JudgementKind::SliderTailHit | JudgementKind::IgnoreMiss => 150.0,
                    JudgementKind::SmallTickHit | JudgementKind::SmallTickMiss => 10.0,
                    _ => 0.0,
                };
                cur_max_base_score += max_res_score;
            }

            if matches!(ev.kind, JudgementKind::LargeBonus) {
                cur_bonus_portion += ev.kind.base_score();
            } else if !matches!(ev.kind, JudgementKind::IgnoreMiss | JudgementKind::SmallTickMiss) {
                let max_res_score = match ev.kind {
                    JudgementKind::Great | JudgementKind::Ok | JudgementKind::Meh | JudgementKind::Miss => 300.0,
                    JudgementKind::LargeTickHit | JudgementKind::LargeTickMiss => 30.0,
                    JudgementKind::SliderTailHit => 150.0,
                    JudgementKind::SmallTickHit => 10.0,
                    _ => 0.0,
                };
                cur_combo_portion += max_res_score * (combo as f64).powf(0.5);
            }

            ev_idx += 1;
        }

        // Advance gradual PP for any top-level objects completed up to t
        let mut advanced = 0usize;
        while obj_pp_cursor < obj_complete_events.len() && obj_complete_events[obj_pp_cursor].0 <= t + 1e-4 {
            obj_pp_cursor += 1;
            advanced += 1;
        }
        if advanced > 0 {
            if let Some(ref mut grad) = gradual_pp {
                pp_state.max_combo = max_combo;
                pp_state.hitresults.n300 = c300;
                pp_state.hitresults.n100 = c100;
                pp_state.hitresults.n50 = c50;
                pp_state.hitresults.misses = cmiss;
                pp_state.hitresults.large_tick_hits = c_large_tick_hit;
                pp_state.hitresults.small_tick_hits = c_small_tick_hit;
                pp_state.hitresults.slider_end_hits = c_tail_hit;

                let attrs = if advanced == 1 {
                    grad.next(pp_state.clone())
                } else {
                    grad.nth(pp_state.clone(), advanced - 1)
                };
                if let Some(a) = attrs {
                    current_pp = a.pp;
                    last_pp_obj_done = Some(obj_pp_cursor);
                }
            }
        }

        let acc = if cur_max_base_score > 0.0 {
            cur_base_score / cur_max_base_score
        } else {
            1.0
        };
        let total_score = compute_score(acc, cur_combo_portion, cur_acc_count, cur_bonus_portion);
        let rank = compute_rank(acc, cmiss, c300, c50, c100);

        hud_timeline.push(HudSnapshot {
            time: t,
            total_score,
            accuracy: acc * 100.0,
            combo,
            max_combo,
            health: health_at(t),
            pp: current_pp,
            k1_count,
            k2_count,
            m1_count,
            m2_count,
            rank,
            unstable_rate: calc_ur(&hit_errors),
        });
    }

    // The replay header supplies the final score and basic results for both formats.
    let final_diff = Difficulty::new()
        .mods(replay.mods.rosu_mods_bits)
        .clock_rate(replay.mods.clock_rate)
        .lazer(!classic)
        .calculate(&beatmap.raw_rosu_pp_map);
    let star_rating = final_diff.stars();

    let (fc300, fc100, fc50, fcmiss, fcombo, flt_hit, flt_miss, fst_hit, fig_miss, fscore, facc, frank) =
        if let Some(ref info) = replay.lazer_info {
            let n300 = *info.statistics.get("great").unwrap_or(&(replay.count_300 as u32));
            let n100 = *info.statistics.get("ok").unwrap_or(&(replay.count_100 as u32));
            let n50 = *info.statistics.get("meh").unwrap_or(&(replay.count_50 as u32));
            let nmiss = *info.statistics.get("miss").unwrap_or(&(replay.count_miss as u32));
            let lt_hit = *info.statistics.get("large_tick_hit").unwrap_or(&c_large_tick_hit);
            let lt_miss = *info.statistics.get("large_tick_miss").unwrap_or(&c_large_tick_miss);
            let st_hit = *info.statistics.get("slider_tail_hit").unwrap_or(&c_tail_hit);
            let ig_miss = *info.statistics.get("ignore_miss").unwrap_or(&c_ignore_miss);
            (
                n300,
                n100,
                n50,
                nmiss,
                replay.max_combo as u32,
                lt_hit,
                lt_miss,
                st_hit,
                ig_miss,
                replay.total_score as i64,
                replay.accuracy_percent(),
                replay.effective_rank(),
            )
        } else {
            (
                replay.count_300 as u32,
                replay.count_100 as u32,
                replay.count_50 as u32,
                replay.count_miss as u32,
                replay.max_combo as u32,
                c_large_tick_hit,
                c_large_tick_miss,
                c_tail_hit,
                c_ignore_miss,
                replay.total_score as i64,
                replay.accuracy_percent(),
                replay.effective_rank(),
            )
        };

    // Exact final PP via rosu-pp Performance
    let final_perf = rosu_pp::Performance::new(final_diff)
        .mods(replay.mods.rosu_mods_bits)
        .clock_rate(replay.mods.clock_rate)
        .lazer(!classic)
        .combo(fcombo)
        .n300(fc300)
        .n100(fc100)
        .n50(fc50)
        .misses(fcmiss)
        .large_tick_hits(flt_hit)
        .slider_end_hits(fst_hit)
        .calculate();
    let final_pp = final_perf.pp();

    if let Some(last) = hud_timeline.last_mut() {
        last.pp = final_pp;
        let _ = last_pp_obj_done;
    }

    let is_perfect = fcmiss == 0 && (fcombo >= sim_combo || replay.perfect);
    let ur = calc_ur(&hit_errors);

    SimulationResult {
        frames,
        object_outcomes,
        judgement_events,
        combo_badges,
        slider_break_events,
        audio_triggers,
        combo_break_times,
        hud_timeline,
        final_stats: FinalScoreStats {
            count_300: fc300,
            count_100: fc100,
            count_50: fc50,
            count_miss: fcmiss,
            large_tick_hit: flt_hit,
            large_tick_miss: flt_miss,
            slider_tail_hit: fst_hit,
            ignore_miss: fig_miss,
            max_combo: fcombo,
            total_score: fscore,
            accuracy: facc,
            pp: final_pp,
            star_rating,
            rank: frank,
            unstable_rate: ur,
            is_perfect,
        },
        cursor_ripple_times: cursor_ripples,
    }
}

pub fn hud_state_at(timeline: &[HudSnapshot], time: f64) -> HudSnapshot {
    if timeline.is_empty() {
        return HudSnapshot {
            time,
            total_score: 0,
            accuracy: 100.0,
            combo: 0,
            max_combo: 0,
            health: 1.0,
            pp: 0.0,
            k1_count: 0,
            k2_count: 0,
            m1_count: 0,
            m2_count: 0,
            rank: "X".to_string(),
            unstable_rate: 0.0,
        };
    }
    let idx = timeline.partition_point(|h| h.time <= time);
    if idx == 0 {
        HudSnapshot {
            time,
            total_score: 0,
            accuracy: 100.0,
            combo: 0,
            max_combo: 0,
            health: 1.0,
            pp: 0.0,
            k1_count: 0,
            k2_count: 0,
            m1_count: 0,
            m2_count: 0,
            rank: "X".to_string(),
            unstable_rate: 0.0,
        }
    } else {
        timeline[idx - 1].clone()
    }
}
