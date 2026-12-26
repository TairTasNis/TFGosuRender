//! Locate an installed difficulty and its own music. Never match "audio.mp3"
//! across unrelated beatmap sets.
use crate::catalog;
use anyhow::{Result, ensure};
use rosu_map::{Beatmap, section::general::GameMode};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use zip::ZipArchive;

#[derive(Clone, Debug)]
pub enum Local {
    File(PathBuf),
    #[cfg(lazer_index)]
    Lazer {
        map: PathBuf,
        audio: PathBuf,
        background: Option<PathBuf>,
    },
    Archive {
        path: PathBuf,
        chart: String,
        audio: String,
        background: Option<String>,
    },
}

fn extract_zip_entry(
    archive: &mut ZipArchive<fs::File>,
    name: &str,
    destination: &Path,
    max: u64,
) -> Result<()> {
    let file = archive.by_name(name)?;
    ensure!(file.size() <= max, "Слишком большой файл в .osz");
    let result = (|| -> Result<u64> {
        let mut out = fs::File::create(destination)?;
        let size = std::io::copy(&mut file.take(max + 1), &mut out)?;
        ensure!(size > 0 && size <= max, "Неверный размер файла в .osz");
        Ok(size)
    })();
    if result.is_err() {
        let _ = fs::remove_file(destination);
    }
    result.map(|_| ())
}

impl Local {
    pub fn label(&self) -> &'static str {
        match self {
            Self::File(_) => "Songs",
            #[cfg(lazer_index)]
            Self::Lazer { .. } => "osu!lazer",
            Self::Archive { .. } => ".osz",
        }
    }

    // Never extract archive names as filesystem paths. The core receives
    // the original chart plus fixed local names for its two media assets.
    pub fn prepare(&self, dir: &Path) -> Result<PathBuf> {
        let chart = dir.join("map.osu");
        match self {
            Self::File(path) => return Ok(path.clone()),
            #[cfg(lazer_index)]
            Self::Lazer {
                map,
                audio,
                background,
            } => {
                fs::copy(map, &chart)?;
                fs::copy(audio, dir.join("track.bin"))?;
                if let Some(bg) = background {
                    fs::copy(bg, dir.join("background.bin"))?;
                }
            }
            Self::Archive {
                path,
                chart: name,
                audio,
                background,
            } => {
                let mut archive = ZipArchive::new(fs::File::open(path)?)?;
                extract_zip_entry(&mut archive, name, &chart, 16 << 20)?;
                extract_zip_entry(&mut archive, audio, &dir.join("track.bin"), 256 << 20)?;
                if let Some(bg) = background {
                    extract_zip_entry(&mut archive, bg, &dir.join("background.bin"), 32 << 20)?;
                }
            }
        }
        Ok(chart)
    }
}

pub fn extract_archive_media(
    path: &Path,
    id: u32,
    audio_file: &str,
    background_file: &str,
    dir: &Path,
    need_audio: bool,
    need_background: bool,
) -> Result<bool> {
    let mut archive = ZipArchive::new(fs::File::open(path)?)?;
    let mut audio_entry = None;
    let mut bg_entry = None;

    if id > 0
        && let Ok(rows) = archive_maps(path, id, "")
        && let Some((_, Local::Archive { audio, background, .. })) = rows.into_iter().next()
    {
        audio_entry = Some(audio);
        bg_entry = background;
    }

    if (need_audio && audio_entry.is_none()) || (need_background && bg_entry.is_none()) {
        let names: Vec<_> = archive.file_names().map(str::to_owned).collect();
        let find_entry = |file: &str| {
            let clean = file.trim().replace('\\', "/");
            if clean.is_empty() {
                return None;
            }
            names
                .iter()
                .find(|s| s.eq_ignore_ascii_case(&clean))
                .or_else(|| {
                    let suffix = format!("/{clean}").to_lowercase();
                    let mut matches = names
                        .iter()
                        .filter(|s| s.to_lowercase().ends_with(&suffix));
                    let first = matches.next()?;
                    matches.next().is_none().then_some(first)
                })
                .cloned()
        };
        if need_audio && audio_entry.is_none() {
            audio_entry = find_entry(audio_file);
        }
        if need_background && bg_entry.is_none() {
            bg_entry = find_entry(background_file);
        }
    }

    let mut extracted_audio = !need_audio;
    if need_audio && let Some(name) = audio_entry {
        extract_zip_entry(&mut archive, &name, &dir.join("track.bin"), 256 << 20)?;
        extracted_audio = true;
    }
    if need_background && let Some(name) = bg_entry {
        let _ = extract_zip_entry(&mut archive, &name, &dir.join("background.bin"), 32 << 20);
    }
    Ok(extracted_audio)
}

fn matches(map: &Beatmap, id: u32, query: &str) -> bool {
    if map.mode != GameMode::Osu {
        return false;
    }
    if id > 0 {
        return map.beatmap_id > 0 && map.beatmap_id as u32 == id;
    }
    let text = format!(
        "{} {} {} {}",
        map.title, map.artist, map.title_unicode, map.artist_unicode
    )
    .to_lowercase();
    query
        .to_lowercase()
        .split([' ', '-', '_'])
        .all(|w| text.contains(w))
}

fn archive_maps(path: &Path, id: u32, query: &str) -> Result<Vec<(Beatmap, Local)>> {
    let mut zip = ZipArchive::new(fs::File::open(path)?)?;
    let names: Vec<_> = zip.file_names().map(str::to_owned).collect();
    let mut results = vec![];
    for name in names
        .iter()
        .filter(|s| s.to_ascii_lowercase().ends_with(".osu"))
        .take(256)
    {
        let mut data = vec![];
        zip.by_name(name)?.take(16384).read_to_end(&mut data)?;
        let Ok(map) = rosu_map::from_bytes::<Beatmap>(&data) else {
            continue;
        };
        if !matches(&map, id, query) {
            continue;
        }
        let prefix = name
            .rsplit_once('/')
            .map_or("", |(dir, _)| &name[..=dir.len()]);
        let entry = |file: &str| {
            let target = format!("{prefix}{}", file.replace('\\', "/"));
            names
                .iter()
                .find(|s| s.eq_ignore_ascii_case(&target))
                .cloned()
        };
        let Some(audio) = entry(&map.audio_file) else {
            continue;
        };
        let local = Local::Archive {
            path: path.to_owned(),
            chart: name.clone(),
            audio,
            background: entry(&map.background_file),
        };
        results.push((map, local));
    }
    Ok(results)
}

#[cfg(lazer_index)]
fn lazer_maps(id: u32, query: &str) -> Result<Vec<(Beatmap, Local)>> {
    use anyhow::Context;
    use std::{env, process::Command};
    #[derive(serde::Deserialize)]
    struct Record {
        map: String,
        audio: String,
        background: Option<String>,
    }
    let client = env::var_os("TFG_LAZER_CLIENT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default()).join("osulazer/current")
        });
    let root = env::var_os("TFG_LAZER_DIR")
        .map(PathBuf::from)
        .into_iter()
        .chain([
            PathBuf::from(r"D:\Osu"),
            PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join("osu"),
        ])
        .find(|dir| dir.join("client.realm").is_file() && dir.join("files").is_dir());
    let Some(root) = root else { return Ok(vec![]) };
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("client.realm");
    fs::copy(root.join("client.realm"), &db)?;
    let dll = temp.path().join("LazerIndex.dll");
    fs::write(
        &dll,
        include_bytes!(concat!(env!("OUT_DIR"), "/LazerIndex.dll")),
    )?;
    fs::write(
        temp.path().join("LazerIndex.runtimeconfig.json"),
        include_bytes!(concat!(env!("OUT_DIR"), "/LazerIndex.runtimeconfig.json")),
    )?;
    let paths = env::var_os("PATH").unwrap_or_default();
    let result = Command::new("dotnet")
        .arg(dll)
        .arg(&client)
        .arg(db)
        .arg(id.to_string())
        .arg(query)
        .env(
            "PATH",
            env::join_paths(std::iter::once(client.clone()).chain(env::split_paths(&paths)))?,
        )
        .output()
        .context("Для osu!lazer требуется .NET 8+")?;
    ensure!(result.status.success(), "Нет доступа к индексу osu!lazer");
    let file = |hash: &str| {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let path = root
            .join("files")
            .join(&hash[..1])
            .join(&hash[..2])
            .join(hash);
        path.is_file().then_some(path)
    };
    let mut maps = vec![];
    for line in String::from_utf8(result.stdout)?.lines() {
        let row: Record = serde_json::from_str(line)?;
        let (Some(map), Some(audio)) = (file(&row.map), file(&row.audio)) else {
            continue;
        };
        let Some(info) = catalog::header(&map) else {
            continue;
        };
        if !matches(&info, id, query) {
            continue;
        }
        let background = row.background.as_deref().and_then(file);
        maps.push((
            info,
            Local::Lazer {
                map,
                audio,
                background,
            },
        ));
    }
    Ok(maps)
}

pub fn find(id: u32, query: &str, songs: Option<&Path>) -> (Vec<(Beatmap, Local)>, Option<String>) {
    #[cfg(lazer_index)]
    let (mut maps, warning) = match lazer_maps(id, query) {
        Ok(rows) => (rows, None),
        Err(e) => (vec![], Some(e.to_string())),
    };
    #[cfg(not(lazer_index))]
    let (mut maps, warning) = (vec![], None);
    if id > 0 && !maps.is_empty() {
        return (maps, warning);
    }
    let mut roots = vec![
        PathBuf::from("maps"),
        PathBuf::from(r"D:\Downloads"),
        PathBuf::from(r"D:\Osu\exports"),
    ];
    if let Some(home) = std::env::var_os("USERPROFILE") {
        roots.push(PathBuf::from(home).join("Downloads"));
    }
    if let Some(dir) = songs {
        roots.push(dir.into());
    }
    for dir in roots {
        for path in catalog::entries(&dir)
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("osz")))
        {
            if let Ok(mut rows) = archive_maps(&path, id, query) {
                maps.append(&mut rows);
                if id > 0 && !maps.is_empty() {
                    return (maps, warning);
                }
            }
        }
    }
    (maps, warning)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn archive_pairs_audio_with_exact_difficulty() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("test.osz");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path)?);
        let options = zip::write::SimpleFileOptions::default();
        for (folder, id) in [("first", 12), ("second", 13)] {
            zip.start_file(format!("{folder}/map.osu"), options)?;
            write!(
                zip,
                "osu file format v14\n[General]\nAudioFilename: audio.mp3\nMode: 0\n[Metadata]\nTitle: Sample\nBeatmapID:{id}\n"
            )?;
            zip.start_file(format!("{folder}/Audio.mp3"), options)?;
            zip.write_all(folder.as_bytes())?;
        }
        zip.finish()?;
        assert!(archive_maps(&path, 14, "")?.is_empty());
        let rows = archive_maps(&path, 13, "")?;
        assert_eq!(rows.len(), 1);
        rows[0].1.prepare(temp.path())?;
        assert_eq!(fs::read(temp.path().join("track.bin"))?, b"second");
        Ok(())
    }

    #[test]
    fn extract_archive_media_handles_id_and_fallback_filename() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("legacy.osz");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path)?);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("песня/map.osu", options)?;
        write!(
            zip,
            "osu file format v10\n[General]\nAudioFilename: audio.mp3\nMode: 0\n[Metadata]\nTitle: Legacy\n"
        )?;
        zip.start_file("песня/Audio.mp3", options)?;
        zip.write_all(b"audio-bytes")?;
        zip.start_file("песня/bg.jpg", options)?;
        zip.write_all(b"bg-bytes")?;
        zip.finish()?;

        let out = temp.path().join("out");
        fs::create_dir(&out)?;
        assert!(extract_archive_media(
            &path,
            999999,
            "audio.mp3",
            "bg.jpg",
            &out,
            true,
            true,
        )?);
        assert_eq!(fs::read(out.join("track.bin"))?, b"audio-bytes");
        assert_eq!(fs::read(out.join("background.bin"))?, b"bg-bytes");
        Ok(())
    }
}
