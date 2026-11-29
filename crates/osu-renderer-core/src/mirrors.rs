use anyhow::{Context, Result, anyhow, bail};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedBeatmapFiles {
    pub beatmap_set_id: u64,
    pub beatmap_id: Option<u64>,
    pub beatmap_dir: PathBuf,
    pub osu_file_path: PathBuf,
    pub beatmap_md5: String,
    pub artist: String,
    pub title: String,
    pub version: String,
    pub creator: String,
}

#[derive(Debug, Deserialize)]
struct DirectBeatmapMeta {
    #[serde(default)]
    id: Option<u64>,
    beatmapset_id: u64,
    #[allow(dead_code)]
    #[serde(default)]
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SayoBeatmapInfoResp {
    data: Option<SayoBeatmapData>,
}

#[derive(Debug, Deserialize)]
struct SayoBeatmapData {
    sid: u64,
}

pub fn default_cache_root() -> PathBuf {
    if let Some(proj) = directories::ProjectDirs::from("com", "tfgosu", "TFGosuRenderer") {
        proj.cache_dir().to_path_buf()
    } else {
        std::env::temp_dir().join("TFGosuRendererCache")
    }
}

pub fn md5_hex(bytes: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn find_cached_osu_by_md5(beatmaps_dir: &Path, target_md5: &str) -> Option<(u64, PathBuf, PathBuf)> {
    let index_path = beatmaps_dir.join("md5_index.json");
    if let Ok(raw) = std::fs::read_to_string(&index_path) {
        if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
            if let Some(rel) = map.get(target_md5) {
                let full = beatmaps_dir.join(rel);
                if full.is_file() {
                    if let Ok(bytes) = std::fs::read(&full) {
                        if md5_hex(&bytes) == target_md5 {
                            let set_dir = full.parent()?.to_path_buf();
                            let set_id = set_dir
                                .file_name()
                                .and_then(|s| s.to_str())
                                .and_then(|s| s.parse::<u64>().ok())
                                .unwrap_or(0);
                            return Some((set_id, set_dir, full));
                        }
                    }
                }
            }
        }
    }

    // Fallback scan of cached directories if index missed
    if let Ok(entries) = std::fs::read_dir(beatmaps_dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if !p.is_dir() {
                continue;
            }
            if let Ok(files) = std::fs::read_dir(&p) {
                for f in files.flatten() {
                    let fp = f.path();
                    if fp.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("osu")).unwrap_or(false) {
                        if let Ok(bytes) = std::fs::read(&fp) {
                            if md5_hex(&bytes) == target_md5 {
                                let set_id = p
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .and_then(|s| s.parse::<u64>().ok())
                                    .unwrap_or(0);
                                return Some((set_id, p, fp));
                            }
                        }
                    }
                }
            }
        }
    }

    None
}

fn update_md5_index(beatmaps_dir: &Path, set_dir: &Path) {
    let index_path = beatmaps_dir.join("md5_index.json");
    let mut map: HashMap<String, String> = std::fs::read_to_string(&index_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    if let Ok(entries) = std::fs::read_dir(set_dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("osu")).unwrap_or(false) {
                if let Ok(bytes) = std::fs::read(&p) {
                    let h = md5_hex(&bytes);
                    if let Ok(rel) = p.strip_prefix(beatmaps_dir) {
                        map.insert(h, rel.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
    }

    if let Ok(json) = serde_json::to_string_pretty(&map) {
        let _ = std::fs::write(index_path, json);
    }
}

pub fn lookup_beatmapset_by_md5(md5: &str, client: &reqwest::blocking::Client) -> Result<(u64, Option<u64>)> {
    let urls = [
        format!("https://osu.direct/api/v2/md5/{md5}"),
        format!("https://catboy.best/api/v2/md5/{md5}"),
    ];
    for url in &urls {
        if let Ok(resp) = client.get(url).send() {
            if resp.status().is_success() {
                if let Ok(meta) = resp.json::<DirectBeatmapMeta>() {
                    if meta.beatmapset_id > 0 {
                        return Ok((meta.beatmapset_id, meta.id));
                    }
                }
            }
        }
    }

    let sayo_url = format!("https://api.sayobot.cn/v2/beatmapinfo?0={md5}&T=4");
    if let Ok(resp) = client.get(&sayo_url).send() {
        if resp.status().is_success() {
            if let Ok(s) = resp.json::<SayoBeatmapInfoResp>() {
                if let Some(d) = s.data {
                    if d.sid > 0 {
                        return Ok((d.sid, None));
                    }
                }
            }
        }
    }

    bail!("Beatmap MD5 {md5} not found on any osu! mirror (osu.direct / catboy.best / sayobot)")
}

fn osz_has_declared_videos(osz_bytes: &[u8]) -> bool {
    let Ok(mut archive) = ZipArchive::new(Cursor::new(osz_bytes)) else {
        return false;
    };
    let mut entry_names = Vec::with_capacity(archive.len());
    let mut required_videos = Vec::new();
    for i in 0..archive.len() {
        let Ok(mut file) = archive.by_index(i) else {
            continue;
        };
        let Some(rel) = file.enclosed_name().map(|p| p.to_string_lossy().replace('\\', "/")) else {
            continue;
        };
        let lower = rel.to_ascii_lowercase();
        if lower.ends_with(".osu") || lower.ends_with(".osb") {
            let mut buf = Vec::with_capacity(file.size() as usize);
            if file.read_to_end(&mut buf).is_ok() {
                let (vfile, _) = crate::beatmap::parse_beatmap_video_event(&buf);
                if !vfile.is_empty() {
                    required_videos.push(vfile);
                }
            }
        }
        entry_names.push(lower);
    }
    if required_videos.is_empty() {
        return true;
    }
    required_videos.iter().all(|req| {
        let req_lower = req.replace('\\', "/").to_ascii_lowercase();
        let req_base = Path::new(&req_lower)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&req_lower);
        entry_names.iter().any(|e| {
            e == &req_lower
                || Path::new(e)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|b| b == req_base)
        })
    })
}

fn beatmap_missing_video_asset(set_dir: &Path, osu_path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(osu_path) else {
        return false;
    };
    let (video_file, _) = crate::beatmap::prefer_available_video(
        set_dir,
        crate::beatmap::parse_beatmap_video_event(&bytes),
    );
    !video_file.is_empty() && crate::beatmap::resolve_asset_path(set_dir, &video_file).is_none()
}

pub fn download_osz_from_mirrors(
    beatmapset_id: u64,
    client: &reqwest::blocking::Client,
) -> Result<Vec<u8>> {
    let mirror_urls = [
        format!("https://osu.direct/api/d/{beatmapset_id}"),
        format!("https://dl.sayobot.cn/beatmaps/download/full/{beatmapset_id}"),
        format!("https://catboy.best/d/{beatmapset_id}"),
        format!("https://beatconnect.io/b/{beatmapset_id}"),
        format!("https://api.nerinyan.moe/d/{beatmapset_id}"),
    ];

    let mut errors = Vec::new();
    let mut fallback_novideo_osz: Option<Vec<u8>> = None;
    for url in mirror_urls {
        match client.get(&url).send() {
            Ok(resp) if resp.status().is_success() => {
                match resp.bytes() {
                    Ok(b) if b.len() > 22 && &b[0..2] == b"PK" => {
                        let vec = b.to_vec();
                        if osz_has_declared_videos(&vec) {
                            return Ok(vec);
                        }
                        if fallback_novideo_osz.is_none() {
                            fallback_novideo_osz = Some(vec);
                        }
                        errors.push(format!("{url}: archive stripped beatmap video"));
                    }
                    Ok(b) => errors.push(format!("{url}: invalid zip header ({} bytes)", b.len())),
                    Err(e) => errors.push(format!("{url}: read error {e}")),
                }
            }
            Ok(resp) => errors.push(format!("{url}: HTTP {}", resp.status())),
            Err(e) => errors.push(format!("{url}: {e}")),
        }
    }

    if let Some(osz) = fallback_novideo_osz {
        return Ok(osz);
    }

    Err(anyhow!(
        "Failed to download beatmapset {beatmapset_id} from all mirrors:\n{}",
        errors.join("\n")
    ))
}

fn extract_osz_safe(osz_bytes: &[u8], dest_dir: &Path, keep_existing: bool) -> Result<()> {
    std::fs::create_dir_all(dest_dir)?;
    let mut archive = ZipArchive::new(Cursor::new(osz_bytes)).context("Invalid .osz archive")?;

    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        let Some(rel_path) = file.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let out_path = dest_dir.join(rel_path);
        if file.is_dir() {
            std::fs::create_dir_all(&out_path)?;
            continue;
        }
        if keep_existing && out_path.is_file() {
            continue;
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut buf = Vec::with_capacity(file.size() as usize);
        file.read_to_end(&mut buf)?;
        std::fs::write(&out_path, &buf)?;
    }
    Ok(())
}

pub fn ensure_beatmap_for_md5(
    beatmap_md5: &str,
    known_beatmapset_id: Option<u64>,
    cache_root: Option<&Path>,
) -> Result<ResolvedBeatmapFiles> {
    let root = cache_root
        .map(Path::to_path_buf)
        .unwrap_or_else(default_cache_root);
    let beatmaps_dir = root.join("beatmaps");
    std::fs::create_dir_all(&beatmaps_dir)?;

    let client = reqwest::blocking::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) TFGosuRenderer/0.1")
        .timeout(std::time::Duration::from_secs(60))
        .build()?;

    if let Some((set_id, set_dir, osu_path)) = find_cached_osu_by_md5(&beatmaps_dir, beatmap_md5) {
        if set_id > 0 && beatmap_missing_video_asset(&set_dir, &osu_path) {
            if let Ok(osz_bytes) = download_osz_from_mirrors(set_id, &client) {
                if osz_has_declared_videos(&osz_bytes) {
                    let _ = extract_osz_safe(&osz_bytes, &set_dir, true);
                    update_md5_index(&beatmaps_dir, &set_dir);
                }
            }
        }
        return build_resolved_info(set_id, None, set_dir, osu_path, beatmap_md5.to_string());
    }

    let (set_id, bm_id) = match known_beatmapset_id {
        Some(id) if id > 0 => (id, None),
        _ => lookup_beatmapset_by_md5(beatmap_md5, &client)?,
    };

    let set_dir = beatmaps_dir.join(set_id.to_string());
    let osz_bytes = download_osz_from_mirrors(set_id, &client)?;
    extract_osz_safe(&osz_bytes, &set_dir, false)?;
    update_md5_index(&beatmaps_dir, &set_dir);

    let osu_path = find_osu_in_dir(&set_dir, beatmap_md5).ok_or_else(|| {
        anyhow!(
            "Downloaded beatmapset {set_id}, but none of the .osu files match MD5 {beatmap_md5}"
        )
    })?;

    build_resolved_info(set_id, bm_id, set_dir, osu_path, beatmap_md5.to_string())
}

fn find_osu_in_dir(dir: &Path, target_md5: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.eq_ignore_ascii_case("osu"))
            .unwrap_or(false)
        {
            if let Ok(bytes) = std::fs::read(&p) {
                if md5_hex(&bytes) == target_md5 {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn build_resolved_info(
    beatmap_set_id: u64,
    beatmap_id: Option<u64>,
    beatmap_dir: PathBuf,
    osu_file_path: PathBuf,
    beatmap_md5: String,
) -> Result<ResolvedBeatmapFiles> {
    let text = std::fs::read_to_string(&osu_file_path)?;
    let meta = rosu_map::from_str::<rosu_map::section::metadata::Metadata>(&text)
        .unwrap_or_default();

    Ok(ResolvedBeatmapFiles {
        beatmap_set_id: if meta.beatmap_set_id > 0 {
            meta.beatmap_set_id as u64
        } else {
            beatmap_set_id
        },
        beatmap_id: if meta.beatmap_id > 0 {
            Some(meta.beatmap_id as u64)
        } else {
            beatmap_id
        },
        beatmap_dir,
        osu_file_path,
        beatmap_md5,
        artist: meta.artist,
        title: meta.title,
        version: meta.version,
        creator: meta.creator,
    })
}
