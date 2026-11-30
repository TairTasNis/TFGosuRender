use anyhow::{Context, Result, bail};
use lzma_rs::lzma_decompress;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufReader, Cursor};
use std::path::Path;

pub const FIRST_LAZER_VERSION: u32 = 30_000_001;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayButtonState(pub u32);

impl ReplayButtonState {
    pub const MOUSE_LEFT: u32 = 1 << 0;
    pub const MOUSE_RIGHT: u32 = 1 << 1;
    pub const KEY_LEFT: u32 = 1 << 2;
    pub const KEY_RIGHT: u32 = 1 << 3;
    pub const SMOKE: u32 = 1 << 4;

    pub fn left_pressed(self) -> bool {
        (self.0 & (Self::MOUSE_LEFT | Self::KEY_LEFT)) != 0
    }

    pub fn right_pressed(self) -> bool {
        (self.0 & (Self::MOUSE_RIGHT | Self::KEY_RIGHT)) != 0
    }

    pub fn k1_pressed(self) -> bool {
        (self.0 & Self::KEY_LEFT) != 0
    }

    pub fn k2_pressed(self) -> bool {
        (self.0 & Self::KEY_RIGHT) != 0
    }

    pub fn m1_pressed(self) -> bool {
        (self.0 & Self::MOUSE_LEFT) != 0 && !self.k1_pressed()
    }

    pub fn m2_pressed(self) -> bool {
        (self.0 & Self::MOUSE_RIGHT) != 0 && !self.k2_pressed()
    }

    pub fn smoke_pressed(self) -> bool {
        (self.0 & Self::SMOKE) != 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayFrame {
    pub time: f64,
    pub x: f32,
    pub y: f32,
    pub buttons: ReplayButtonState,
}

impl ReplayFrame {
    /// Returns the bitmask of active columns for `osu!mania` replays (`ManiaReplayFrame`).
    pub fn mania_active_columns(&self) -> u32 {
        (self.x.round() as i32).max(0) as u32
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthPoint {
    pub time: f64,
    pub health: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LazerModEntry {
    pub acronym: String,
    #[serde(default)]
    pub settings: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyReplaySoloScoreInfo {
    #[serde(default)]
    pub client_version: String,
    #[serde(default)]
    pub rank: String,
    #[serde(default)]
    pub user_id: i64,
    #[serde(default)]
    pub online_id: i64,
    #[serde(default)]
    pub mods: Vec<LazerModEntry>,
    #[serde(default)]
    pub statistics: HashMap<String, u32>,
    #[serde(default)]
    pub maximum_statistics: HashMap<String, u32>,
    #[serde(default)]
    pub total_score_without_mods: Option<i64>,
    #[serde(default)]
    pub pauses: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedMods {
    pub raw_legacy_bits: u32,
    pub acronyms: Vec<String>,
    pub clock_rate: f64,
    pub easy: bool,
    pub no_fail: bool,
    pub half_time: bool,
    pub hard_rock: bool,
    pub sudden_death: bool,
    pub perfect: bool,
    pub double_time: bool,
    pub nightcore: bool,
    pub daycore: bool,
    pub adjust_pitch: bool,
    pub hidden: bool,
    pub hidden_only_fade_approach_circles: bool,
    pub flashlight: bool,
    pub spun_out: bool,
    pub relax: bool,
    pub autopilot: bool,
    pub score_v2: bool,
    pub classic: bool,
    pub classic_no_slider_head_accuracy: bool,
    pub classic_note_lock: bool,
    pub mirror_horizontal: bool,
    pub mirror_vertical: bool,
    #[serde(default)]
    pub fade_in: bool,
    #[serde(default)]
    pub random: bool,
    #[serde(default)]
    pub dual_stages: bool,
    #[serde(default)]
    pub constant_speed: bool,
    #[serde(default)]
    pub hold_off: bool,
    #[serde(default)]
    pub no_release: bool,
    #[serde(default)]
    pub invert: bool,
    #[serde(default)]
    pub cover: bool,
    #[serde(default)]
    pub cover_amount: f32,
    #[serde(default)]
    pub mania_key_mod: Option<u32>,
    #[serde(default)]
    pub mania_scroll_speed: Option<f32>,
    pub da_ar: Option<f32>,
    pub da_cs: Option<f32>,
    pub da_od: Option<f32>,
    pub da_hp: Option<f32>,
    pub rosu_mods_bits: u32,
    pub lazer_mods_json: Vec<LazerModEntry>,
}

impl ParsedMods {
    pub fn from_legacy_and_lazer(
        legacy_bits: u32,
        is_legacy_score: bool,
        lazer_mods: Option<&[LazerModEntry]>,
    ) -> Self {
        let mut acronyms = Vec::new();
        let mut clock_rate = 1.0_f64;
        let mut easy = false;
        let mut no_fail = false;
        let mut half_time = false;
        let mut hard_rock = false;
        let mut sudden_death = false;
        let mut perfect = false;
        let mut double_time = false;
        let mut nightcore = false;
        let mut daycore = false;
        let mut adjust_pitch = false;
        let mut hidden = false;
        let mut hidden_only_fade_approach_circles = false;
        let mut flashlight = false;
        let mut spun_out = false;
        let mut relax = false;
        let mut autopilot = false;
        let mut score_v2 = false;
        let mut classic = is_legacy_score;
        let mut classic_no_slider_head_accuracy = is_legacy_score;
        let mut classic_note_lock = is_legacy_score;
        let mut mirror_horizontal = false;
        let mut mirror_vertical = false;
        let mut fade_in = false;
        let mut random = false;
        let mut dual_stages = false;
        let mut constant_speed = false;
        let mut hold_off = false;
        let mut no_release = false;
        let mut invert = false;
        let mut cover = false;
        let mut cover_amount = 0.0_f32;
        let mut mania_key_mod = None;
        let mut mania_scroll_speed = None;
        let mut da_ar = None;
        let mut da_cs = None;
        let mut da_od = None;
        let mut da_hp = None;
        let mut rosu_bits = legacy_bits;
        let mut stored_lazer = Vec::new();

        if let Some(entries) = lazer_mods {
            stored_lazer = entries.to_vec();
            rosu_bits = 0;
            classic = false;
            classic_no_slider_head_accuracy = false;
            classic_note_lock = false;
            for m in entries {
                let acr = m.acronym.as_str();
                acronyms.push(acr.to_string());
                if let Some(ss) = m.settings.get("scroll_speed").and_then(|v| v.as_f64()) {
                    mania_scroll_speed = Some((ss as f32).clamp(1.0, 40.0));
                }
                match acr {
                    "EZ" => {
                        easy = true;
                        rosu_bits |= 1 << 1;
                    }
                    "NF" => {
                        no_fail = true;
                        rosu_bits |= 1 << 0;
                    }
                    "HT" => {
                        half_time = true;
                        rosu_bits |= 1 << 8;
                        clock_rate = m
                            .settings
                            .get("speed_change")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.75);
                        if m.settings
                            .get("adjust_pitch")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                        {
                            adjust_pitch = true;
                        }
                    }
                    "DC" => {
                        daycore = true;
                        half_time = true;
                        adjust_pitch = true;
                        rosu_bits |= 1 << 8;
                        clock_rate = m
                            .settings
                            .get("speed_change")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.75);
                    }
                    "HR" => {
                        hard_rock = true;
                        rosu_bits |= 1 << 4;
                    }
                    "SD" => {
                        sudden_death = true;
                        rosu_bits |= 1 << 5;
                    }
                    "PF" => {
                        perfect = true;
                        rosu_bits |= 1 << 14;
                    }
                    "DT" => {
                        double_time = true;
                        rosu_bits |= 1 << 6;
                        clock_rate = m
                            .settings
                            .get("speed_change")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1.5);
                        if m.settings
                            .get("adjust_pitch")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                        {
                            adjust_pitch = true;
                        }
                    }
                    "NC" => {
                        nightcore = true;
                        double_time = true;
                        adjust_pitch = true;
                        rosu_bits |= (1 << 6) | (1 << 9);
                        clock_rate = m
                            .settings
                            .get("speed_change")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1.5);
                    }
                    "HD" => {
                        hidden = true;
                        rosu_bits |= 1 << 3;
                        hidden_only_fade_approach_circles = m
                            .settings
                            .get("only_fade_approach_circles")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                    }
                    "FI" => {
                        fade_in = true;
                        rosu_bits |= 1 << 20;
                    }
                    "FL" => {
                        flashlight = true;
                        rosu_bits |= 1 << 10;
                    }
                    "SO" => {
                        spun_out = true;
                        rosu_bits |= 1 << 12;
                    }
                    "RX" => {
                        relax = true;
                        rosu_bits |= 1 << 7;
                    }
                    "AP" => {
                        autopilot = true;
                        rosu_bits |= 1 << 13;
                    }
                    "SV2" => {
                        score_v2 = true;
                        rosu_bits |= 1 << 29;
                    }
                    "CL" => {
                        classic = true;
                        classic_no_slider_head_accuracy = m
                            .settings
                            .get("no_slider_head_accuracy")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        classic_note_lock = m
                            .settings
                            .get("classic_note_lock")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                    }
                    "MR" => {
                        let axis = m
                            .settings
                            .get("reflection")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0);
                        rosu_bits |= 1 << 30;
                        if axis == 1 {
                            mirror_vertical = true;
                        } else if axis == 2 {
                            mirror_horizontal = true;
                            mirror_vertical = true;
                        } else {
                            mirror_horizontal = true;
                        }
                    }
                    "RD" => {
                        random = true;
                        rosu_bits |= 1 << 21;
                    }
                    "DS" | "2P" => {
                        dual_stages = true;
                        rosu_bits |= 1 << 24;
                    }
                    "CS" => {
                        constant_speed = true;
                    }
                    "HO" => {
                        hold_off = true;
                    }
                    "NR" => {
                        no_release = true;
                    }
                    "IN" => {
                        invert = true;
                    }
                    "CO" => {
                        cover = true;
                        cover_amount = m
                            .settings
                            .get("coverage")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.5) as f32;
                    }
                    "1K" => {
                        mania_key_mod = Some(1);
                        rosu_bits |= 1 << 26;
                    }
                    "2K" => {
                        mania_key_mod = Some(2);
                        rosu_bits |= 1 << 28;
                    }
                    "3K" => {
                        mania_key_mod = Some(3);
                        rosu_bits |= 1 << 27;
                    }
                    "4K" => {
                        mania_key_mod = Some(4);
                        rosu_bits |= 1 << 15;
                    }
                    "5K" => {
                        mania_key_mod = Some(5);
                        rosu_bits |= 1 << 16;
                    }
                    "6K" => {
                        mania_key_mod = Some(6);
                        rosu_bits |= 1 << 17;
                    }
                    "7K" => {
                        mania_key_mod = Some(7);
                        rosu_bits |= 1 << 18;
                    }
                    "8K" => {
                        mania_key_mod = Some(8);
                        rosu_bits |= 1 << 19;
                    }
                    "9K" => {
                        mania_key_mod = Some(9);
                        rosu_bits |= 1 << 25;
                    }
                    "10K" => {
                        mania_key_mod = Some(10);
                    }
                    "DA" => {
                        da_ar = m.settings.get("approach_rate").and_then(|v| v.as_f64()).map(|v| v as f32);
                        da_cs = m.settings.get("circle_size").and_then(|v| v.as_f64()).map(|v| v as f32);
                        da_od = m.settings.get("overall_difficulty").and_then(|v| v.as_f64()).map(|v| v as f32);
                        da_hp = m.settings.get("drain_rate").and_then(|v| v.as_f64()).map(|v| v as f32);
                    }
                    _ => {}
                }
            }
        } else {
            let map = [
                (1 << 0, "NF"),
                (1 << 1, "EZ"),
                (1 << 3, "HD"),
                (1 << 4, "HR"),
                (1 << 5, "SD"),
                (1 << 6, "DT"),
                (1 << 7, "RX"),
                (1 << 8, "HT"),
                (1 << 9, "NC"),
                (1 << 10, "FL"),
                (1 << 12, "SO"),
                (1 << 13, "AP"),
                (1 << 14, "PF"),
                (1 << 26, "1K"),
                (1 << 28, "2K"),
                (1 << 27, "3K"),
                (1 << 15, "4K"),
                (1 << 16, "5K"),
                (1 << 17, "6K"),
                (1 << 18, "7K"),
                (1 << 19, "8K"),
                (1 << 25, "9K"),
                (1 << 20, "FI"),
                (1 << 21, "RD"),
                (1 << 24, "DS"),
                (1 << 29, "SV2"),
                (1 << 30, "MR"),
            ];
            for (bit, name) in map {
                if (legacy_bits & bit) != 0 {
                    // If NC is active, osu! sets both DT and NC bits; display NC rather than both.
                    if name == "DT" && (legacy_bits & (1 << 9)) != 0 {
                        continue;
                    }
                    if name == "PF" && (legacy_bits & (1 << 5)) != 0 {
                        acronyms.retain(|a| a != "SD");
                    }
                    acronyms.push(name.to_string());
                }
            }
            if is_legacy_score {
                acronyms.push("CL".to_string());
            }
            easy = (legacy_bits & (1 << 1)) != 0;
            no_fail = (legacy_bits & (1 << 0)) != 0;
            half_time = (legacy_bits & (1 << 8)) != 0;
            hard_rock = (legacy_bits & (1 << 4)) != 0;
            sudden_death = (legacy_bits & (1 << 5)) != 0;
            perfect = (legacy_bits & (1 << 14)) != 0;
            nightcore = (legacy_bits & (1 << 9)) != 0;
            double_time = (legacy_bits & (1 << 6)) != 0 || nightcore;
            adjust_pitch = nightcore;
            hidden = (legacy_bits & (1 << 3)) != 0;
            fade_in = (legacy_bits & (1 << 20)) != 0;
            random = (legacy_bits & (1 << 21)) != 0;
            dual_stages = (legacy_bits & (1 << 24)) != 0;
            mirror_horizontal = (legacy_bits & (1 << 30)) != 0;
            flashlight = (legacy_bits & (1 << 10)) != 0;
            spun_out = (legacy_bits & (1 << 12)) != 0;
            relax = (legacy_bits & (1 << 7)) != 0;
            autopilot = (legacy_bits & (1 << 13)) != 0;
            score_v2 = (legacy_bits & (1 << 29)) != 0;
            let key_bits = [
                (1 << 26, 1),
                (1 << 28, 2),
                (1 << 27, 3),
                (1 << 15, 4),
                (1 << 16, 5),
                (1 << 17, 6),
                (1 << 18, 7),
                (1 << 19, 8),
                (1 << 25, 9),
            ];
            for (bit, k) in key_bits {
                if (legacy_bits & bit) != 0 {
                    mania_key_mod = Some(k);
                    break;
                }
            }
            if double_time {
                clock_rate = 1.5;
            } else if half_time {
                clock_rate = 0.75;
            }
        }

        Self {
            raw_legacy_bits: legacy_bits,
            acronyms,
            clock_rate,
            easy,
            no_fail,
            half_time,
            hard_rock,
            sudden_death,
            perfect,
            double_time,
            nightcore,
            daycore,
            adjust_pitch,
            hidden,
            hidden_only_fade_approach_circles,
            flashlight,
            spun_out,
            relax,
            autopilot,
            score_v2,
            classic,
            classic_no_slider_head_accuracy,
            classic_note_lock,
            mirror_horizontal,
            mirror_vertical,
            fade_in,
            random,
            dual_stages,
            constant_speed,
            hold_off,
            no_release,
            invert,
            cover,
            cover_amount,
            mania_key_mod,
            mania_scroll_speed,
            da_ar,
            da_cs,
            da_od,
            da_hp,
            rosu_mods_bits: rosu_bits,
            lazer_mods_json: stored_lazer,
        }
    }
}

impl ParsedMods {
    /// Returns `(pitch_rate, tempo_rate)` matching osu!lazer `ModDoubleTime`/`ModNightcore`/`RateAdjustModHelper`.
    pub fn rate_pitch_and_tempo(&self) -> (f64, f64) {
        if self.nightcore {
            (1.5, self.clock_rate / 1.5)
        } else if self.daycore {
            (0.75, self.clock_rate / 0.75)
        } else if self.adjust_pitch {
            (self.clock_rate, 1.0)
        } else {
            (1.0, self.clock_rate)
        }
    }

    /// Computes osu!lazer mod score multiplier (`OsuScoreMultiplierCalculatorV2` / `V1`).
    pub fn score_multiplier(&self, use_v1: bool) -> f64 {
        let mut mult = 1.0;
        if self.easy {
            mult *= if use_v1 { 0.5 } else { 0.8 };
        }
        if self.no_fail {
            mult *= 0.5;
        }
        if self.hard_rock {
            mult *= if use_v1 { 1.06 } else { 1.09 };
        }
        if self.hidden {
            if use_v1 {
                if !self.hidden_only_fade_approach_circles {
                    mult *= 1.06;
                }
            } else {
                let mut hm = 1.04;
                if self.hidden_only_fade_approach_circles {
                    hm -= 0.02;
                }
                mult *= hm;
            }
        }
        if self.double_time || self.nightcore || self.half_time || self.daycore {
            if use_v1 {
                let v = (self.clock_rate * 10.0).floor() / 10.0 - 1.0;
                mult *= if self.clock_rate >= 1.0 {
                    1.0 + v / 5.0
                } else {
                    0.6 + v
                };
            } else if self.clock_rate >= 1.0 {
                let v = (self.clock_rate * 10.0).floor() / 10.0;
                let penalty = if (v - 1.5).abs() > 1e-9 && (v - 1.0).abs() > 1e-9 {
                    0.01
                } else {
                    0.0
                };
                mult *= (v - 1.0) * 0.46 + 1.0 - penalty;
            } else {
                let v = (self.clock_rate * 20.0).floor() / 20.0;
                mult *= v * 1.4 - 0.5;
            }
        }
        if self.flashlight {
            mult *= if use_v1 { 1.12 } else { 1.2 };
        }
        if self.spun_out {
            mult *= if use_v1 { 0.9 } else { 0.95 };
        }
        if self.relax || self.autopilot {
            mult *= 0.1;
        }
        if self.classic {
            mult *= if use_v1 {
                0.96
            } else if self.classic_note_lock {
                0.985
            } else {
                0.96
            };
        }
        mult
    }

    pub fn mania_score_multiplier(&self) -> f64 {
        let mut mult = 1.0;
        if self.easy {
            mult *= 0.5;
        }
        if self.no_fail {
            mult *= 0.5;
        }
        if self.half_time || self.daycore {
            mult *= 0.5;
        }
        if self.constant_speed || self.hold_off {
            mult *= 0.9;
        }
        if self.no_release {
            mult *= 0.9;
        }
        mult
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedReplay {
    pub mode: u8,
    pub version: u32,
    pub is_legacy_score: bool,
    pub beatmap_md5: String,
    pub player_name: String,
    pub replay_md5: String,
    pub count_300: u16,
    pub count_100: u16,
    pub count_50: u16,
    pub count_geki: u16,
    pub count_katu: u16,
    pub count_miss: u16,
    pub total_score: i32,
    pub max_combo: u16,
    pub perfect: bool,
    pub mods: ParsedMods,
    pub life_bar: Vec<HealthPoint>,
    pub timestamp_ticks: u64,
    pub played_at_iso: String,
    pub legacy_online_id: i64,
    pub lazer_info: Option<LegacyReplaySoloScoreInfo>,
    pub raw_frames: Vec<ReplayFrame>,
    pub rng_seed: Option<i32>,
}

struct OsrCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> OsrCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_u8(&mut self) -> Result<u8> {
        if self.pos >= self.data.len() {
            bail!("Unexpected EOF reading u8");
        }
        let v = self.data[self.pos];
        self.pos += 1;
        Ok(v)
    }

    fn read_u16(&mut self) -> Result<u16> {
        if self.pos + 2 > self.data.len() {
            bail!("Unexpected EOF reading u16");
        }
        let v = u16::from_le_bytes(self.data[self.pos..self.pos + 2].try_into()?);
        self.pos += 2;
        Ok(v)
    }

    fn read_u32(&mut self) -> Result<u32> {
        if self.pos + 4 > self.data.len() {
            bail!("Unexpected EOF reading u32");
        }
        let v = u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into()?);
        self.pos += 4;
        Ok(v)
    }

    fn read_i32(&mut self) -> Result<i32> {
        if self.pos + 4 > self.data.len() {
            bail!("Unexpected EOF reading i32");
        }
        let v = i32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into()?);
        self.pos += 4;
        Ok(v)
    }

    fn read_u64(&mut self) -> Result<u64> {
        if self.pos + 8 > self.data.len() {
            bail!("Unexpected EOF reading u64");
        }
        let v = u64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into()?);
        self.pos += 8;
        Ok(v)
    }

    fn read_i64(&mut self) -> Result<i64> {
        if self.pos + 8 > self.data.len() {
            bail!("Unexpected EOF reading i64");
        }
        let v = i64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into()?);
        self.pos += 8;
        Ok(v)
    }

    fn read_uleb128(&mut self) -> Result<usize> {
        let mut result = 0usize;
        let mut shift = 0u32;
        loop {
            let byte = self.read_u8()?;
            result |= ((byte & 0x7f) as usize) << shift;
            if (byte & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift > 35 {
                bail!("ULEB128 overflow");
            }
        }
    }

    fn read_string(&mut self) -> Result<String> {
        let flag = self.read_u8()?;
        match flag {
            0x00 => Ok(String::new()),
            0x0b => {
                let len = self.read_uleb128()?;
                if self.pos + len > self.data.len() {
                    bail!("Unexpected EOF reading string of length {len}");
                }
                let s = String::from_utf8_lossy(&self.data[self.pos..self.pos + len]).into_owned();
                self.pos += len;
                Ok(s)
            }
            other => bail!("Invalid string marker 0x{other:02x} in .osr"),
        }
    }

    fn read_bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.read_i32()?;
        if len <= 0 {
            return Ok(&[]);
        }
        let len = len as usize;
        if self.pos + len > self.data.len() {
            bail!("Unexpected EOF reading byte array of length {len}");
        }
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }
}

fn decompress_lzma_bytes(data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let mut reader = BufReader::new(Cursor::new(data));
    let mut out = Vec::new();
    lzma_decompress(&mut reader, &mut out).context("LZMA decompression failed")?;
    Ok(out)
}

fn ticks_to_iso8601(ticks: u64) -> String {
    // .NET DateTime ticks: 100-nanosecond intervals since 0001-01-01T00:00:00Z
    // Unix epoch 1970-01-01 is 621_355_968_000_000_000 ticks
    const UNIX_EPOCH_TICKS: i128 = 621_355_968_000_000_000;
    let unix_secs = ((ticks as i128 - UNIX_EPOCH_TICKS) / 10_000_000) as i64;
    chrono::DateTime::from_timestamp(unix_secs, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| "Unknown Date".to_string())
}

fn parse_life_bar(s: &str) -> Vec<HealthPoint> {
    let mut out = Vec::new();
    for entry in s.split(',') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((t, hp)) = trimmed.split_once('|') {
            if let (Ok(time), Ok(health)) = (t.parse::<f64>(), hp.parse::<f32>()) {
                out.push(HealthPoint { time, health });
            }
        }
    }
    out
}

fn parse_replay_frames(text: &str) -> (Vec<ReplayFrame>, Option<i32>) {
    let mut raw_frames = Vec::new();
    let mut last_time: f64 = 0.0;
    let mut rng_seed = None;

    for chunk in text.split(',') {
        let mut parts = chunk.split('|');
        let Some(dt_str) = parts.next() else { continue };
        let Some(x_str) = parts.next() else { continue };
        let Some(y_str) = parts.next() else { continue };
        let Some(btn_str) = parts.next() else { continue };

        if dt_str == "-12345" {
            if let Ok(seed) = btn_str.trim().parse::<i32>() {
                rng_seed = Some(seed);
            }
            continue;
        }

        let dt: f64 = if let Ok(i) = dt_str.trim().parse::<i64>() {
            i as f64
        } else if let Ok(f) = dt_str.trim().parse::<f64>() {
            f.round()
        } else {
            continue;
        };

        let x = x_str.trim().parse::<f32>().unwrap_or(0.0).clamp(-131072.0, 131072.0);
        let y = y_str.trim().parse::<f32>().unwrap_or(0.0).clamp(-131072.0, 131072.0);
        let btns = btn_str.trim().parse::<u32>().unwrap_or(0);

        last_time += dt;
        raw_frames.push(ReplayFrame {
            time: last_time,
            x,
            y,
            buttons: ReplayButtonState(btns),
        });
    }

    // Match osu!lazer LegacyScoreDecoder frame cleanup:
    if raw_frames.len() >= 2 && raw_frames[1].time < raw_frames[0].time {
        raw_frames[1].time = raw_frames[0].time;
        raw_frames[0].time = 0.0;
    }
    if raw_frames.len() >= 3 && raw_frames[0].time > raw_frames[2].time {
        let t2 = raw_frames[2].time;
        raw_frames[0].time = t2;
        raw_frames[1].time = t2;
    }
    if raw_frames.len() >= 2 && (raw_frames[1].x - 256.0).abs() < 0.001 && (raw_frames[1].y - (-500.0)).abs() < 0.001 {
        raw_frames.remove(1);
    }
    if !raw_frames.is_empty() && (raw_frames[0].x - 256.0).abs() < 0.001 && (raw_frames[0].y - (-500.0)).abs() < 0.001 {
        raw_frames.remove(0);
    }

    let mut clean_frames: Vec<ReplayFrame> = Vec::with_capacity(raw_frames.len());
    let mut prev_t = f64::NEG_INFINITY;
    for f in raw_frames {
        if f.time < prev_t {
            continue;
        }
        prev_t = f.time;
        clean_frames.push(f);
    }

    (clean_frames, rng_seed)
}

impl ParsedReplay {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let bytes = std::fs::read(path.as_ref())
            .with_context(|| format!("Failed to read .osr file: {}", path.as_ref().display()))?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut c = OsrCursor::new(bytes);
        let mode = c.read_u8()?;
        if mode != 0 && mode != 3 {
            bail!("Supported game modes are osu!standard (mode 0) and osu!mania (mode 3), got mode {mode}");
        }
        let version = c.read_u32()?;
        let is_legacy_score = version < FIRST_LAZER_VERSION;
        let beatmap_md5 = c.read_string()?;
        let player_name = c.read_string()?;
        let replay_md5 = c.read_string()?;

        let count_300 = c.read_u16()?;
        let count_100 = c.read_u16()?;
        let count_50 = c.read_u16()?;
        let count_geki = c.read_u16()?;
        let count_katu = c.read_u16()?;
        let count_miss = c.read_u16()?;

        let total_score = c.read_i32()?;
        let max_combo = c.read_u16()?;
        let perfect = c.read_u8()? != 0;
        let legacy_mods_bits = c.read_u32()?;

        let life_bar_str = c.read_string()?;
        let life_bar = parse_life_bar(&life_bar_str);

        let timestamp_ticks = c.read_u64()?;
        let played_at_iso = ticks_to_iso8601(timestamp_ticks);

        let compressed_replay = c.read_bytes()?;

        let mut legacy_online_id: i64 = -1;
        if version >= 20_140_721 && c.remaining() >= 8 {
            legacy_online_id = c.read_i64()?;
        } else if version >= 20_121_008 && c.remaining() >= 4 {
            legacy_online_id = c.read_i32()? as i64;
        }
        if legacy_online_id == 0 {
            legacy_online_id = -1;
        }

        let mut lazer_info: Option<LegacyReplaySoloScoreInfo> = None;
        if version >= FIRST_LAZER_VERSION && c.remaining() >= 4 {
            let compressed_info = c.read_bytes()?;
            if !compressed_info.is_empty() {
                let raw_json = decompress_lzma_bytes(compressed_info)?;
                let parsed: LegacyReplaySoloScoreInfo = serde_json::from_slice(&raw_json)
                    .context("Failed to deserialize LegacyReplaySoloScoreInfo JSON")?;
                lazer_info = Some(parsed);
            }
        }

        let decompressed_replay = decompress_lzma_bytes(compressed_replay)?;
        let replay_str = String::from_utf8_lossy(&decompressed_replay);
        let (raw_frames, rng_seed) = parse_replay_frames(&replay_str);

        if raw_frames.is_empty() {
            bail!("Replay contains no cursor frames");
        }

        let mods = ParsedMods::from_legacy_and_lazer(
            legacy_mods_bits,
            is_legacy_score,
            lazer_info.as_ref().map(|i| i.mods.as_slice()),
        );

        Ok(Self {
            mode,
            version,
            is_legacy_score,
            beatmap_md5,
            player_name,
            replay_md5,
            count_300,
            count_100,
            count_50,
            count_geki,
            count_katu,
            count_miss,
            total_score,
            max_combo,
            perfect,
            mods,
            life_bar,
            timestamp_ticks,
            played_at_iso,
            legacy_online_id,
            lazer_info,
            raw_frames,
            rng_seed,
        })
    }

    pub fn accuracy_percent(&self) -> f64 {
        if self.mode == 3 {
            let (n320, n300, n200, n100, n50, nmiss) = if let Some(ref info) = self.lazer_info {
                (
                    *info.statistics.get("perfect").unwrap_or(&(self.count_geki as u32)) as f64,
                    *info.statistics.get("great").unwrap_or(&(self.count_300 as u32)) as f64,
                    *info.statistics.get("good").unwrap_or(&(self.count_katu as u32)) as f64,
                    *info.statistics.get("ok").unwrap_or(&(self.count_100 as u32)) as f64,
                    *info.statistics.get("meh").unwrap_or(&(self.count_50 as u32)) as f64,
                    *info.statistics.get("miss").unwrap_or(&(self.count_miss as u32)) as f64,
                )
            } else {
                (
                    self.count_geki as f64,
                    self.count_300 as f64,
                    self.count_katu as f64,
                    self.count_100 as f64,
                    self.count_50 as f64,
                    self.count_miss as f64,
                )
            };
            let total = n320 + n300 + n200 + n100 + n50 + nmiss;
            if total <= 0.0 {
                return 100.0;
            }
            let w_perf = if self.mods.classic && !self.mods.score_v2 {
                300.0
            } else {
                305.0
            };
            let num = w_perf * n320 + 300.0 * n300 + 200.0 * n200 + 100.0 * n100 + 50.0 * n50;
            let den = w_perf * total;
            return (num / den) * 100.0;
        }

        if let Some(ref info) = self.lazer_info {
            let n300 = *info.statistics.get("great").unwrap_or(&(self.count_300 as u32)) as f64;
            let n100 = *info.statistics.get("ok").unwrap_or(&(self.count_100 as u32)) as f64;
            let n50 = *info.statistics.get("meh").unwrap_or(&(self.count_50 as u32)) as f64;
            let nmiss = *info.statistics.get("miss").unwrap_or(&(self.count_miss as u32)) as f64;

            if self.mods.classic_no_slider_head_accuracy {
                let total = n300 + n100 + n50 + nmiss;
                if total == 0.0 {
                    return 100.0;
                }
                return ((6.0 * n300 + 2.0 * n100 + n50) / (6.0 * total)) * 100.0;
            }

            let max_slider_ends = *info.maximum_statistics.get("slider_tail_hit").unwrap_or(&0) as f64;
            let hit_slider_ends = *info.statistics.get("slider_tail_hit").unwrap_or(&0) as f64;
            let max_large_ticks = *info.maximum_statistics.get("large_tick_hit").unwrap_or(&0) as f64;
            let hit_large_ticks = *info.statistics.get("large_tick_hit").unwrap_or(&0) as f64;

            let num = 300.0 * n300 + 100.0 * n100 + 50.0 * n50 + 150.0 * hit_slider_ends + 30.0 * hit_large_ticks;
            let den = 300.0 * (n300 + n100 + n50 + nmiss) + 150.0 * max_slider_ends + 30.0 * max_large_ticks;
            if den <= 0.0 {
                100.0
            } else {
                (num / den) * 100.0
            }
        } else {
            let n300 = self.count_300 as f64;
            let n100 = self.count_100 as f64;
            let n50 = self.count_50 as f64;
            let nmiss = self.count_miss as f64;
            let total = n300 + n100 + n50 + nmiss;
            if total == 0.0 {
                100.0
            } else {
                ((6.0 * n300 + 2.0 * n100 + n50) / (6.0 * total)) * 100.0
            }
        }
    }

    pub fn effective_rank(&self) -> String {
        if let Some(ref info) = self.lazer_info {
            if !info.rank.is_empty() {
                return info.rank.clone();
            }
        }
        let acc = self.accuracy_percent() / 100.0;
        if self.mode == 3 {
            let hd_fl = self.mods.hidden || self.mods.flashlight || self.mods.fade_in;
            let any_imperfect = self.count_katu > 0
                || self.count_100 > 0
                || self.count_50 > 0
                || self.count_miss > 0;
            if !any_imperfect && acc > 0.95 {
                return if hd_fl { "XH" } else { "X" }.to_string();
            }
            if acc > 0.95 {
                return if hd_fl { "SH" } else { "S" }.to_string();
            }
            if acc > 0.90 {
                return "A".to_string();
            }
            if acc > 0.80 {
                return "B".to_string();
            }
            if acc > 0.70 {
                return "C".to_string();
            }
            return "D".to_string();
        }

        let hd_fl = self.mods.hidden || self.mods.flashlight;
        let total = (self.count_300 + self.count_100 + self.count_50 + self.count_miss) as f64;
        if total == 0.0 {
            return if hd_fl { "XH" } else { "X" }.to_string();
        }
        let r300 = self.count_300 as f64 / total;
        let r50 = self.count_50 as f64 / total;
        if (acc - 1.0).abs() < 1e-6 && self.count_miss == 0 {
            return if hd_fl { "XH" } else { "X" }.to_string();
        }
        if r300 > 0.9 && r50 <= 0.01 && self.count_miss == 0 {
            return if hd_fl { "SH" } else { "S" }.to_string();
        }
        if (r300 > 0.8 && self.count_miss == 0) || r300 > 0.9 {
            return "A".to_string();
        }
        if (r300 > 0.7 && self.count_miss == 0) || r300 > 0.8 {
            return "B".to_string();
        }
        if r300 > 0.6 {
            return "C".to_string();
        }
        "D".to_string()
    }
}
