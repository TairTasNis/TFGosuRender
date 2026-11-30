use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnlineUserProfile {
    pub user_id: u64,
    pub username: String,
    pub avatar_url: String,
    pub profile_url: String,
    pub scores: Vec<OnlineReplayScore>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnlineReplayScore {
    pub score_id: u64,
    pub category: String,
    pub beatmap_id: u64,
    pub beatmapset_id: u64,
    pub beatmap_md5: String,
    pub artist: String,
    pub title: String,
    pub version: String,
    pub difficulty_rating: f64,
    pub rank: String,
    pub accuracy: f64,
    pub max_combo: u32,
    pub total_score: u64,
    pub classic_total_score: u64,
    pub pp: Option<f64>,
    pub mods: Vec<String>,
    pub has_replay: bool,
    pub ended_at: String,
    #[serde(default)]
    pub count_geki: u32,
    pub count_300: u32,
    #[serde(default)]
    pub count_katu: u32,
    pub count_100: u32,
    pub count_50: u32,
    pub count_miss: u32,
    pub cover_url: String,
    pub local_osr_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthTokenResponse {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<u64>,
    pub token_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebScoreItem {
    id: u64,
    beatmap_id: u64,
    rank: String,
    accuracy: f64,
    max_combo: u32,
    #[serde(default)]
    total_score: u64,
    #[serde(default)]
    classic_total_score: u64,
    #[serde(default)]
    pp: Option<f64>,
    #[serde(default)]
    has_replay: bool,
    #[serde(default)]
    ended_at: String,
    #[serde(default)]
    mods: Vec<WebModItem>,
    #[serde(default)]
    statistics: HashMap<String, u32>,
    #[serde(default)]
    beatmap: Option<WebBeatmapItem>,
    #[serde(default)]
    beatmapset: Option<WebBeatmapsetItem>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum WebModItem {
    Acronym(String),
    Obj { acronym: String },
}

impl WebModItem {
    fn acronym(&self) -> String {
        match self {
            WebModItem::Acronym(s) => s.clone(),
            WebModItem::Obj { acronym } => acronym.clone(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct WebBeatmapItem {
    #[serde(default)]
    beatmapset_id: u64,
    #[serde(default)]
    difficulty_rating: f64,
    #[serde(default)]
    version: String,
    #[serde(default)]
    checksum: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebBeatmapsetItem {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    covers: Option<WebCovers>,
}

#[derive(Debug, Deserialize)]
struct WebCovers {
    #[serde(default)]
    card: String,
    #[serde(default)]
    cover: String,
}

fn web_client() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent("Mozilla/5.0")
        .timeout(std::time::Duration::from_secs(20))
        .build()?)
}

fn push_unique_dir(out: &mut Vec<PathBuf>, seen: &mut HashSet<String>, p: PathBuf) {
    if p.is_dir() {
        let key = p.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            out.push(p);
        }
    }
}

fn default_osr_scan_dirs(extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs_to_scan = Vec::new();
    let mut seen = HashSet::new();

    for d in extra_dirs {
        push_unique_dir(&mut dirs_to_scan, &mut seen, d.clone());
    }
    if let Some(ud) = directories::UserDirs::new() {
        if let Some(dl) = ud.download_dir() {
            push_unique_dir(&mut dirs_to_scan, &mut seen, dl.to_path_buf());
        }
    }
    if let Some(base) = directories::BaseDirs::new() {
        push_unique_dir(
            &mut dirs_to_scan,
            &mut seen,
            base.data_local_dir().join("osu!").join("Replays"),
        );
        push_unique_dir(
            &mut dirs_to_scan,
            &mut seen,
            base.data_dir().join("osu").join("exports"),
        );
    }
    push_unique_dir(&mut dirs_to_scan, &mut seen, PathBuf::from(r"d:\Downloads"));
    push_unique_dir(&mut dirs_to_scan, &mut seen, PathBuf::from(r"d:\Osu\exports"));
    push_unique_dir(
        &mut dirs_to_scan,
        &mut seen,
        crate::mirrors::default_cache_root().join("replays"),
    );

    dirs_to_scan
}

fn scan_local_osr_by_online_id(extra_dirs: &[PathBuf]) -> HashMap<u64, PathBuf> {
    let mut found = HashMap::new();
    for dir in default_osr_scan_dirs(extra_dirs) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in entries.flatten() {
            let p = ent.path();
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|s| s.eq_ignore_ascii_case("osr"))
                .unwrap_or(false)
            {
                if let Ok(parsed) = crate::replay::ParsedReplay::from_file(&p) {
                    if let Some(info) = parsed.lazer_info {
                        if info.online_id > 0 {
                            found.entry(info.online_id as u64).or_insert_with(|| p.clone());
                        }
                    }
                    if parsed.legacy_online_id > 0 {
                        found
                            .entry(parsed.legacy_online_id as u64)
                            .or_insert_with(|| p.clone());
                    }
                }
            }
        }
    }
    found
}

pub fn find_local_osr_for_score(score_id: u64, extra_dirs: &[PathBuf]) -> Option<PathBuf> {
    scan_local_osr_by_online_id(extra_dirs).remove(&score_id)
}

/// Polls local replay / Download folders for up to `timeout` waiting for the user's browser
/// to finish downloading the `.osr` for `score_id` after opening `browser_score_download_url`.
pub fn wait_for_downloaded_osr(
    score_id: u64,
    extra_dirs: &[PathBuf],
    started_at: std::time::SystemTime,
    timeout: std::time::Duration,
) -> Option<PathBuf> {
    let deadline = std::time::Instant::now() + timeout;
    let id_token = score_id.to_string();
    let dirs = default_osr_scan_dirs(extra_dirs);

    while std::time::Instant::now() < deadline {
        if let Some(p) = scan_local_osr_by_online_id(extra_dirs).remove(&score_id) {
            return Some(p);
        }
        // Fallback: accept a freshly written .osr in Downloads whose filename matches score_id
        for dir in &dirs {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for ent in entries.flatten() {
                let p = ent.path();
                let is_osr = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.eq_ignore_ascii_case("osr"))
                    .unwrap_or(false);
                if !is_osr {
                    continue;
                }
                let Ok(meta) = ent.metadata() else { continue };
                let Ok(modified) = meta.modified() else { continue };
                let fresh = modified + std::time::Duration::from_secs(2) >= started_at;
                let name_matches = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.contains(&id_token))
                    .unwrap_or(false);
                if (fresh || name_matches) && meta.len() > 32 {
                    if crate::replay::ParsedReplay::from_file(&p).is_ok() {
                        return Some(p);
                    }
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(450));
    }
    None
}

pub fn lookup_user_replays(
    username_or_id: &str,
    local_scan_dirs: &[PathBuf],
) -> Result<OnlineUserProfile> {
    lookup_user_replays_for_mode(username_or_id, "osu", local_scan_dirs)
}

pub fn lookup_user_replays_for_mode(
    username_or_id: &str,
    mode: &str,
    local_scan_dirs: &[PathBuf],
) -> Result<OnlineUserProfile> {
    let query = username_or_id.trim();
    if query.is_empty() {
        bail!("Username cannot be empty");
    }
    let ruleset = match mode.trim().to_ascii_lowercase().as_str() {
        "mania" | "3" => "mania",
        "taiko" | "1" => "taiko",
        "fruits" | "catch" | "2" => "fruits",
        _ => "osu",
    };

    let client = web_client()?;
    let encoded = urlencoding::encode(query);
    let resp = client
        .get(format!("https://osu.ppy.sh/users/{encoded}/{ruleset}"))
        .send()
        .context("Failed to connect to osu.ppy.sh")?;

    if !resp.status().is_success() {
        bail!("osu! profile lookup returned HTTP {}", resp.status());
    }

    let final_url = resp.url().to_string();
    let trimmed = final_url.trim_end_matches('/');
    let user_id: u64 = trimmed
        .split('/')
        .filter_map(|seg| seg.split('?').next()?.parse::<u64>().ok())
        .next_back()
        .ok_or_else(|| anyhow!("Could not resolve user ID from {final_url}"))?;

    let html = resp.text().unwrap_or_default();
    let display_name = extract_meta_title(&html).unwrap_or_else(|| query.to_string());
    let avatar_url = format!("https://a.ppy.sh/{user_id}");

    let local_osrs = scan_local_osr_by_online_id(local_scan_dirs);

    let endpoints = [
        ("best", format!("https://osu.ppy.sh/users/{user_id}/scores/best?mode={ruleset}&limit=100")),
        ("recent", format!("https://osu.ppy.sh/users/{user_id}/scores/recent?mode={ruleset}&include_fails=0&limit=100")),
        ("pinned", format!("https://osu.ppy.sh/users/{user_id}/scores/pinned?mode={ruleset}&limit=100")),
        ("firsts", format!("https://osu.ppy.sh/users/{user_id}/scores/firsts?mode={ruleset}&limit=100")),
    ];

    let mut seen_ids = HashSet::new();
    let mut scores = Vec::new();

    for (category, url) in endpoints {
        let Ok(r) = client
            .get(&url)
            .header("Accept", "application/json")
            .send()
        else {
            continue;
        };
        if !r.status().is_success() {
            continue;
        }
        let Ok(items) = r.json::<Vec<WebScoreItem>>() else {
            continue;
        };
        for item in items {
            if !seen_ids.insert(item.id) {
                continue;
            }
            let bm = item.beatmap.as_ref();
            let bms = item.beatmapset.as_ref();
            let local_path = local_osrs
                .get(&item.id)
                .map(|p| p.to_string_lossy().into_owned());

            // Show all scores that either have a replay on osu! servers OR exist locally in scanned folders
            if !item.has_replay && local_path.is_none() {
                continue;
            }

            let cover_url = bms
                .and_then(|s| s.covers.as_ref())
                .map(|c| {
                    if !c.card.is_empty() {
                        c.card.clone()
                    } else {
                        c.cover.clone()
                    }
                })
                .unwrap_or_default();

            scores.push(OnlineReplayScore {
                score_id: item.id,
                category: category.to_string(),
                beatmap_id: item.beatmap_id,
                beatmapset_id: bms
                    .map(|s| s.id)
                    .filter(|&id| id > 0)
                    .or_else(|| bm.map(|b| b.beatmapset_id))
                    .unwrap_or(0),
                beatmap_md5: bm.and_then(|b| b.checksum.clone()).unwrap_or_default(),
                artist: bms.map(|s| s.artist.clone()).unwrap_or_default(),
                title: bms.map(|s| s.title.clone()).unwrap_or_default(),
                version: bm.map(|b| b.version.clone()).unwrap_or_default(),
                difficulty_rating: bm.map(|b| b.difficulty_rating).unwrap_or(0.0),
                rank: item.rank,
                accuracy: item.accuracy * 100.0,
                max_combo: item.max_combo,
                total_score: item.total_score,
                classic_total_score: item.classic_total_score,
                pp: item.pp,
                mods: item.mods.iter().map(|m| m.acronym()).collect(),
                has_replay: item.has_replay,
                ended_at: item.ended_at,
                count_geki: *item
                    .statistics
                    .get("perfect")
                    .or_else(|| item.statistics.get("count_geki"))
                    .unwrap_or(&0),
                count_300: *item.statistics.get("great").or_else(|| item.statistics.get("count_300")).unwrap_or(&0),
                count_katu: *item
                    .statistics
                    .get("good")
                    .or_else(|| item.statistics.get("count_katu"))
                    .unwrap_or(&0),
                count_100: *item.statistics.get("ok").or_else(|| item.statistics.get("count_100")).unwrap_or(&0),
                count_50: *item.statistics.get("meh").or_else(|| item.statistics.get("count_50")).unwrap_or(&0),
                count_miss: *item.statistics.get("miss").or_else(|| item.statistics.get("count_miss")).unwrap_or(&0),
                cover_url,
                local_osr_path: local_path,
            });
        }
    }

    Ok(OnlineUserProfile {
        user_id,
        username: display_name,
        avatar_url,
        profile_url: final_url,
        scores,
    })
}

fn extract_meta_title(html: &str) -> Option<String> {
    let marker = "<title>";
    let start = html.find(marker)? + marker.len();
    let end = html[start..].find("</title>")? + start;
    let raw = html[start..end].trim();
    let name = raw
        .split("·")
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(name.to_string())
}

pub fn open_url_in_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        // Use rundll32 / ShellExecuteW instead of `cmd /C start`, which splits URLs at `&`
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
            .context("Не удалось открыть URL в системном браузере")?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn()?;
        return Ok(());
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
        return Ok(());
    }
}

pub fn browser_score_download_url(score_id: u64) -> String {
    format!("https://osu.ppy.sh/scores/{score_id}/download")
}

pub fn build_oauth_authorize_url(client_id: &str, port: u16) -> String {
    let raw_redirect = format!("http://127.0.0.1:{port}/callback");
    let redirect = urlencoding::encode(&raw_redirect);
    let cid = urlencoding::encode(client_id.trim());
    format!(
        "https://osu.ppy.sh/oauth/authorize?client_id={cid}&redirect_uri={redirect}&response_type=code&scope=public%20identify"
    )
}

pub fn fetch_client_credentials_token(
    client_id: &str,
    client_secret: &str,
) -> Result<OAuthTokenResponse> {
    let client = web_client()?;
    let resp = client
        .post("https://osu.ppy.sh/oauth/token")
        .form(&[
            ("client_id", client_id.trim()),
            ("client_secret", client_secret.trim()),
            ("grant_type", "client_credentials"),
            ("scope", "public"),
        ])
        .send()?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().unwrap_or_default();
        bail!("OAuth client_credentials failed ({status}): {body}");
    }
    Ok(resp.json::<OAuthTokenResponse>()?)
}

pub fn refresh_oauth_token(
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
) -> Result<OAuthTokenResponse> {
    let client = web_client()?;
    let resp = client
        .post("https://osu.ppy.sh/oauth/token")
        .form(&[
            ("client_id", client_id.trim()),
            ("client_secret", client_secret.trim()),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.trim()),
        ])
        .send()?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().unwrap_or_default();
        bail!("OAuth token refresh failed ({status}): {body}");
    }
    Ok(resp.json::<OAuthTokenResponse>()?)
}

fn write_oauth_html_response(stream: &mut std::net::TcpStream, status: &str, body_html: &str) {
    let resp_str = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body_html.len(),
        body_html
    );
    let _ = stream.write_all(resp_str.as_bytes());
    let _ = stream.flush();
}

pub fn wait_for_oauth_callback_and_exchange(
    client_id: &str,
    client_secret: &str,
    port: u16,
) -> Result<OAuthTokenResponse> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .with_context(|| format!("Failed to bind OAuth callback listener on 127.0.0.1:{port}"))?;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
    let mut code: Option<String> = None;

    while std::time::Instant::now() < deadline {
        let (mut stream, _) = listener.accept()?;
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let mut reader = BufReader::new(&stream);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).is_err() || request_line.trim().is_empty() {
            continue;
        }

        let Some(path) = request_line.split_whitespace().nth(1) else {
            continue;
        };
        if path.starts_with("/favicon") {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = stream.flush();
            continue;
        }
        if !path.starts_with("/callback") {
            continue;
        }

        let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
        let mut oauth_err: Option<String> = None;
        let mut oauth_err_desc: Option<String> = None;
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                let decoded = urlencoding::decode(v).map(|c| c.into_owned()).unwrap_or_default();
                match k {
                    "code" => code = Some(decoded),
                    "error" => oauth_err = Some(decoded),
                    "error_description" => oauth_err_desc = Some(decoded),
                    _ => {}
                }
            }
        }

        if let Some(err) = oauth_err {
            let detail = oauth_err_desc.unwrap_or_else(|| err.clone());
            let html_err = format!(
                "<html><body style='background:#0b0f19;color:#fecaca;font-family:sans-serif;display:flex;align-items:center;justify-content:center;height:100vh'><div><h2>Ошибка авторизации osu! OAuth</h2><p>{detail}</p></div></body></html>"
            );
            write_oauth_html_response(&mut stream, "400 Bad Request", &html_err);
            bail!("osu! OAuth вернул ошибку: {detail}");
        }

        if code.is_some() {
            let html_ok = "<html><body style='background:#0b0f19;color:#f8fafc;font-family:sans-serif;display:flex;align-items:center;justify-content:center;height:100vh'><div><h2>TFGosu Renderer: Авторизация выполнена!</h2><p>Можно закрыть эту вкладку и вернуться в приложение.</p></div></body></html>";
            write_oauth_html_response(&mut stream, "200 OK", html_ok);
            break;
        }

        let html_missing = "<html><body style='background:#0b0f19;color:#fde68a;font-family:sans-serif;display:flex;align-items:center;justify-content:center;height:100vh'><div><h2>Нет параметра code</h2><p>Попробуйте нажать «Войти через osu!» ещё раз.</p></div></body></html>";
        write_oauth_html_response(&mut stream, "400 Bad Request", html_missing);
        bail!("OAuth callback did not contain ?code=");
    }

    let code = code.ok_or_else(|| anyhow!("Таймаут ожидания подтверждения OAuth в браузере"))?;
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let client = web_client()?;
    let resp = client
        .post("https://osu.ppy.sh/oauth/token")
        .form(&[
            ("client_id", client_id.trim()),
            ("client_secret", client_secret.trim()),
            ("code", code.as_str()),
            ("grant_type", "authorization_code"),
            ("redirect_uri", redirect_uri.as_str()),
        ])
        .send()?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().unwrap_or_default();
        bail!("OAuth token exchange failed ({status}): {body}");
    }

    Ok(resp.json::<OAuthTokenResponse>()?)
}

pub fn download_online_replay_with_token(
    access_token: &str,
    score_id: u64,
    cache_root: Option<&Path>,
) -> Result<PathBuf> {
    let root = cache_root
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::mirrors::default_cache_root);
    let replay_dir = root.join("replays");
    std::fs::create_dir_all(&replay_dir)?;
    let out_path = replay_dir.join(format!("score_{score_id}.osr"));
    if out_path.is_file() {
        return Ok(out_path);
    }

    let client = web_client()?;
    let urls = [
        format!("https://osu.ppy.sh/api/v2/scores/{score_id}/download"),
        format!("https://osu.ppy.sh/api/v2/scores/osu/{score_id}/download"),
        format!("https://osu.ppy.sh/api/v2/scores/mania/{score_id}/download"),
    ];

    let mut last_status = None;
    for url in urls {
        let resp = client
            .get(&url)
            .bearer_auth(access_token.trim())
            .send()?;
        let status = resp.status();
        last_status = Some(status);
        if status.is_success() {
            let bytes = resp.bytes()?;
            // Guard against unexpected HTML/JSON error pages returned with 200 OK
            if bytes.len() > 20 && bytes[0] != b'<' && bytes[0] != b'{' {
                std::fs::write(&out_path, &bytes)?;
                return Ok(out_path);
            }
        }
    }

    match last_status {
        Some(st) if st.as_u16() == 401 || st.as_u16() == 403 => {
            bail!("UNAUTHORIZED: osu! API v2 вернул {st} для скачивания реплея #{score_id}")
        }
        Some(st) => {
            bail!("osu! API v2 вернул {st} для реплея #{score_id} (возможно, реплей недоступен на сервере)")
        }
        None => bail!("Не удалось выполнить запрос к osu! API v2 для реплея #{score_id}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_oauth_and_browser_urls() {
        let u = build_oauth_authorize_url("31415", 39812);
        assert!(u.starts_with("https://osu.ppy.sh/oauth/authorize?"));
        assert!(u.contains("client_id=31415"));
        assert!(u.contains("response_type=code"));
        assert!(u.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A39812%2Fcallback"));
        assert_eq!(
            browser_score_download_url(7976531608),
            "https://osu.ppy.sh/scores/7976531608/download"
        );
    }
}
