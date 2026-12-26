use crate::library::{self, Local};
use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::{Client, Response};
use rosu_map::{Beatmap, section::general::GameMode};
use serde::Deserialize;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Debug, Deserialize, Clone)]
pub struct Set {
    pub id: u32,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub beatmaps: Vec<Diff>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct Diff {
    pub id: u32,
    pub version: String,
    pub mode_int: u8,
    #[serde(default)]
    pub difficulty_rating: f32,
    pub ar: f32,
    pub cs: f32,
    #[serde(default)]
    pub total_length: u32,
    #[serde(skip)]
    pub local: Option<Local>,
}

impl Diff {
    pub fn details(&self) -> String {
        let stars = if self.difficulty_rating > 0. {
            format!("{:.2}★  ", self.difficulty_rating)
        } else {
            String::new()
        };
        let time = if self.total_length > 0 {
            format!("  {}:{:02}", self.total_length / 60, self.total_length % 60)
        } else {
            String::new()
        };
        format!(
            "{stars}{}   AR {}  CS {}{time}  {}",
            self.version,
            self.ar,
            self.cs,
            self.local.as_ref().map_or("онлайн", Local::label)
        )
    }
}

fn client(timeout: Duration) -> Result<Client> {
    Ok(Client::builder()
        .user_agent("TFG-Skin/0.1")
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .build()?)
}

fn read_response(response: Response) -> Result<Vec<u8>> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    let mut bytes = vec![];
    response
        .error_for_status()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= LIMIT as usize,
        "Слишком большой ответ сервера"
    );
    Ok(bytes)
}

fn is_valid_media_content_type(content_type: Option<&str>, expected_prefix: Option<&str>) -> bool {
    let Some(raw) = content_type else {
        return true;
    };
    let mime = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime.is_empty() {
        return true;
    }
    if mime.starts_with("text/")
        || mime == "application/json"
        || mime == "application/problem+json"
    {
        return false;
    }
    match expected_prefix {
        Some(prefix) => mime.starts_with(prefix) || mime == "application/octet-stream",
        None => true,
    }
}

fn download_to_file(
    url: &str,
    dest: &Path,
    max_bytes: u64,
    expected_prefix: Option<&str>,
    cancelled: &AtomicBool,
    on_progress: impl Fn(u64, Option<u64>),
) -> Result<u64> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Отменено");
    let mut response = client(Duration::from_secs(120))?
        .get(url)
        .send()?
        .error_for_status()?;
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    ensure!(
        is_valid_media_content_type(content_type, expected_prefix),
        "Некорректный тип ответа сервера"
    );
    let total = response.content_length();
    if let Some(len) = total {
        ensure!(len <= max_bytes, "Слишком большой файл на сервере");
    }
    let result = (|| -> Result<u64> {
        let mut out = fs::File::create(dest)?;
        let mut buf = [0u8; 64 * 1024];
        let mut written = 0u64;
        let mut last_report = Instant::now();
        loop {
            if cancelled.load(Ordering::Relaxed) {
                bail!("Отменено");
            }
            let n = response.read(&mut buf)?;
            if n == 0 {
                break;
            }
            written += n as u64;
            ensure!(written <= max_bytes, "Слишком большой файл на сервере");
            out.write_all(&buf[..n])?;
            if last_report.elapsed() >= Duration::from_millis(250) {
                on_progress(written, total);
                last_report = Instant::now();
            }
        }
        ensure!(written > 0, "Пустой ответ сервера");
        Ok(written)
    })();
    if result.is_err() {
        let _ = fs::remove_file(dest);
    }
    result
}

fn parse(data: &[u8]) -> Result<Vec<Set>> {
    let mut sets: Vec<Set> =
        serde_json::from_slice(data).context("Неизвестный формат ответа osu.direct")?;
    for set in &mut sets {
        set.beatmaps.retain(|d| d.mode_int == 0 && d.id != 0);
        set.beatmaps
            .sort_by(|a, b| a.difficulty_rating.total_cmp(&b.difficulty_rating));
    }
    sets.retain(|s| !s.beatmaps.is_empty());
    Ok(sets)
}

fn parse_beatmap_set_id(data: &[u8]) -> Result<u32> {
    #[derive(Deserialize)]
    struct BeatmapInfo {
        beatmapset_id: u32,
    }
    let info: BeatmapInfo =
        serde_json::from_slice(data).context("Неизвестный формат ответа osu.direct")?;
    Ok(info.beatmapset_id)
}

fn beatmap_set_id(id: u32) -> Result<u32> {
    let response = client(Duration::from_secs(20))?
        .get(format!("https://osu.direct/api/v2/b/{id}"))
        .send()?;
    parse_beatmap_set_id(&read_response(response)?)
}

fn online(query: &str) -> Result<Vec<Set>> {
    let response = client(Duration::from_secs(20))?
        .get("https://osu.direct/api/v2/search")
        .query(&[("q", query), ("m", "0")])
        .send()?;
    parse(&read_response(response)?)
}

fn fetch_osu_bytes(id: u32) -> Result<Vec<u8>> {
    let http = client(Duration::from_secs(20))?;
    let primary = http
        .get(format!("https://osu.ppy.sh/osu/{id}"))
        .send()
        .map_err(anyhow::Error::from)
        .and_then(read_response);
    match primary {
        Ok(bytes) => Ok(bytes),
        Err(first_err) => http
            .get(format!("https://osu.direct/api/osu/{id}/raw"))
            .send()
            .map_err(anyhow::Error::from)
            .and_then(read_response)
            .map_err(|_| first_err),
    }
}

pub fn download(id: u32, dir: &Path) -> Result<(PathBuf, Beatmap)> {
    let bytes = fetch_osu_bytes(id)?;
    let data = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    ensure!(
        data.starts_with(b"osu file format v"),
        "Сервер не вернул .osu для #{id}"
    );
    let map = rosu_map::from_bytes::<Beatmap>(data)?;
    ensure!(
        map.mode == GameMode::Osu
            && !map.hit_objects.is_empty()
            && (map.beatmap_id <= 0 || map.beatmap_id as u32 == id),
        "Некорректная сложность #{id}"
    );
    let path = dir.join(format!("{id}.osu"));
    fs::write(&path, data)?;
    Ok((path, map))
}

pub struct MediaRequest<'a> {
    pub id: u32,
    pub set_id: Option<u32>,
    pub audio_file: &'a str,
    pub background_file: &'a str,
    pub need_audio: bool,
    pub need_background: bool,
}

fn format_progress(label: &str, done: u64, total: Option<u64>) -> String {
    let mb = done as f64 / (1024. * 1024.);
    match total {
        Some(all) if all > 0 => format!("{label} · {mb:.1} / {:.1} МБ", all as f64 / (1024. * 1024.)),
        _ => format!("{label} · {mb:.1} МБ"),
    }
}

pub fn download_media(
    req: &MediaRequest<'_>,
    dir: &Path,
    cancelled: &AtomicBool,
    report: &dyn Fn(f64, String),
) -> Result<bool> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Отменено");
    let track = dir.join("track.bin");
    let bg = dir.join("background.bin");
    let mut has_audio = !req.need_audio;
    let mut has_bg = !req.need_background;

    if req.need_audio {
        let label = format!("Загрузка песни · #{}", req.id);
        report(0., label.clone());
        let direct = download_to_file(
            &format!("https://osu.direct/api/media/audio/{}", req.id),
            &track,
            256 << 20,
            None,
            cancelled,
            |done, total| report(0., format_progress(&label, done, total)),
        );
        match direct {
            Ok(_) => has_audio = true,
            Err(audio_err) => {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(audio_err);
                }
                let sid = req
                    .set_id
                    .filter(|&s| s > 0)
                    .or_else(|| beatmap_set_id(req.id).ok().filter(|&s| s > 0));
                if let Some(sid) = sid {
                    let osz_label = format!("Загрузка .osz · #{sid}");
                    report(0., osz_label.clone());
                    let osz = dir.join("set.osz");
                    let fetched = download_to_file(
                        &format!("https://osu.direct/api/d/{sid}?noVideo=1"),
                        &osz,
                        256 << 20,
                        None,
                        cancelled,
                        |done, total| report(0., format_progress(&osz_label, done, total)),
                    );
                    if cancelled.load(Ordering::Relaxed) {
                        let _ = fs::remove_file(&osz);
                        return Err(fetched.err().unwrap_or(audio_err));
                    }
                    if fetched.is_ok() {
                        if library::extract_archive_media(
                            &osz,
                            req.id,
                            req.audio_file,
                            req.background_file,
                            dir,
                            req.need_audio,
                            req.need_background,
                        )
                        .unwrap_or(false)
                        {
                            has_audio = true;
                        }
                        if bg.is_file() {
                            has_bg = true;
                        }
                        let _ = fs::remove_file(&osz);
                    }
                }
                if !has_audio {
                    report(0., format!("Трек недоступен ({audio_err:#}) · без трека"));
                }
            }
        }
    }

    if !has_bg && req.need_background {
        ensure!(!cancelled.load(Ordering::Relaxed), "Отменено");
        report(0., format!("Загрузка фона · #{}", req.id));
        let fetched = download_to_file(
            &format!("https://osu.direct/api/media/background/{}", req.id),
            &bg,
            32 << 20,
            Some("image/"),
            cancelled,
            |_, _| {},
        );
        if cancelled.load(Ordering::Relaxed) {
            return Err(fetched.err().unwrap_or_else(|| anyhow::anyhow!("Отменено")));
        }
    }

    Ok(has_audio)
}

pub fn songs_dir() -> Option<PathBuf> {
    let local =
        std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("osu!").join("Songs"));
    local
        .into_iter()
        .chain([
            PathBuf::from(r"D:\Osu!Stable\Songs"),
            PathBuf::from(r"D:\osu!\Songs"),
        ])
        .find(|p| p.is_dir())
}

pub fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|f| f.path())
}

pub fn header(path: &Path) -> Option<Beatmap> {
    let mut data = vec![];
    fs::File::open(path)
        .ok()?
        .take(16384)
        .read_to_end(&mut data)
        .ok()?;
    let map = rosu_map::from_bytes::<Beatmap>(&data).ok()?;
    (map.mode == GameMode::Osu && !map.title.is_empty()).then_some(map)
}

pub fn local_id(dir: &Path, id: u32) -> Option<PathBuf> {
    entries(dir)
        .flat_map(|p| {
            if p.is_dir() {
                entries(&p).collect()
            } else {
                vec![p]
            }
        })
        .find(|p| {
            p.extension().is_some_and(|e| e.eq_ignore_ascii_case("osu"))
                && header(p).is_some_and(|m| m.beatmap_id > 0 && m.beatmap_id as u32 == id)
        })
}

// Read just the headers of matching sets and skip unrelated folders.
fn merge(sets: &mut Vec<Set>, dir: &Path, query: &str) {
    let words = query.to_lowercase();
    let matches = |text: &str| {
        let s = text.to_lowercase();
        words.split_whitespace().all(|w| s.contains(w))
    };
    let mut paths = Vec::new();
    for p in entries(dir) {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        if p.is_dir() {
            let id = name
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u32>().ok());
            if matches(&name) || sets.iter().any(|s| Some(s.id) == id) {
                paths.extend(entries(&p));
            }
        } else if matches(&name) {
            paths.push(p);
        }
    }
    paths.sort();
    for p in paths {
        if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("osu")) {
            continue;
        }
        let Some(m) = header(&p) else { continue };
        add_local(sets, m, Local::File(p));
    }
}

fn add_local(sets: &mut Vec<Set>, m: Beatmap, p: Local) {
    let id = m.beatmap_id.max(0) as u32;
    let set_id = m.beatmap_set_id.max(0) as u32;
    if id != 0
        && let Some(diff) = sets
            .iter_mut()
            .flat_map(|s| &mut s.beatmaps)
            .find(|d| d.id == id)
    {
        if diff.local.is_none() {
            diff.local = Some(p);
        }
        return;
    }
    let diff = Diff {
        id,
        version: m.version,
        ar: m.approach_rate,
        cs: m.circle_size,
        local: Some(p),
        ..Default::default()
    };
    if let Some(set) = sets.iter_mut().find(|s| {
        if set_id > 0 {
            s.id == set_id
        } else {
            s.title == m.title && s.creator == m.creator && s.artist == m.artist
        }
    }) {
        set.beatmaps.push(diff);
    } else {
        sets.push(Set {
            id: set_id,
            title: m.title,
            artist: m.artist,
            creator: m.creator,
            beatmaps: vec![diff],
        });
    }
}

pub fn search(query: &str, songs: Option<&Path>, offline: bool) -> Result<(Vec<Set>, String)> {
    let (mut sets, mut hint) = if offline {
        (vec![], "Локальные карты".to_string())
    } else {
        match online(query) {
            Ok(v) => (v, "osu.direct + библиотека".into()),
            Err(err) => (
                vec![],
                format!("Локальные карты · osu.direct недоступен ({err:#})"),
            ),
        }
    };
    if let Some(dir) = songs {
        merge(&mut sets, dir, query);
    }
    let (extra, warning) = library::find(0, query, songs);
    for (m, local) in extra {
        add_local(&mut sets, m, local);
    }
    if let Some(note) = warning {
        hint.push_str(&format!(" · {note}"));
    }
    sets.sort_by_key(|s| !s.beatmaps.iter().any(|d| d.local.is_some()));
    ensure!(
        !sets.is_empty(),
        "Нет карт osu!standard по запросу «{query}». {hint}"
    );
    hint = format!("Найдено: {} · {hint}", sets.len());
    Ok((sets, hint))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modes_and_order() {
        let results = parse(
            br#"[{"id":23,"title":"test","artist":"a","creator":"b","beatmaps":[
          {"id":2,"mode_int":0,"difficulty_rating":6.1,"version":"Hard","cs":4,"ar":9},
          {"id":3,"mode_int":3,"version":"Mania","cs":4,"ar":9},
          {"id":1,"mode_int":0,"difficulty_rating":2.1,"version":"Easy","cs":4,"ar":5}]}]"#,
        )
        .unwrap();
        assert_eq!(
            results[0].beatmaps.iter().map(|d| d.id).collect::<Vec<_>>(),
            [1, 2]
        );
    }
    #[test]
    fn local_without_api() {
        let root = tempfile::tempdir().unwrap();
        let song = root.path().join("TFG - Skin Showcase");
        fs::create_dir(&song).unwrap();
        let file = song.join("Studio.osu");
        fs::write(&file, crate::autoplay::SHOWCASE).unwrap();
        let mut sets = vec![];
        merge(&mut sets, root.path(), "skin");
        assert!(matches!(&sets[0].beatmaps[0].local,Some(Local::File(p)) if p==&file));
    }

    #[test]
    fn media_content_type_and_set_id_parse() {
        assert!(is_valid_media_content_type(Some("audio/mpeg"), None));
        assert!(is_valid_media_content_type(Some("audio/ogg; charset=binary"), None));
        assert!(is_valid_media_content_type(Some("application/octet-stream"), None));
        assert!(is_valid_media_content_type(Some("image/jpeg"), Some("image/")));
        assert!(!is_valid_media_content_type(Some("text/html; charset=utf-8"), None));
        assert!(!is_valid_media_content_type(Some("application/json"), None));
        assert!(!is_valid_media_content_type(Some("audio/mpeg"), Some("image/")));
        assert_eq!(
            parse_beatmap_set_id(br#"{"id":129891,"beatmapset_id":39804}"#).unwrap(),
            39804
        );
    }

    #[test]
    fn download_media_respects_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let cancelled = AtomicBool::new(true);
        let req = MediaRequest {
            id: 129891,
            set_id: Some(39804),
            audio_file: "audio.mp3",
            background_file: "bg.jpg",
            need_audio: true,
            need_background: true,
        };
        assert!(download_media(&req, dir.path(), &cancelled, &|_, _| {}).is_err());
    }
}
