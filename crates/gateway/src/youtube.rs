//! Native YouTube lookups with a yt-dlp fallback, plus the
//! normalization that turns yt-dlp / connector items into the video shape
//! the UI and the queue use.

mod native;

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU32, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use axum::body::Body;
use bytes::Bytes;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use ytsession::media_command;
use tokio::sync::mpsc;
use unicode_normalization::UnicodeNormalization;

use crate::jsutil::{first_present, is_channel_id, is_video_id, js_number_or_zero, js_string, num, video_id_from_url};

const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const STREAM_CACHE_TTL: Duration = Duration::from_secs(15 * 60);

fn normalize_thumbnail(value: Option<&Value>, video_id: &str) -> String {
    match value {
        Some(Value::String(text)) if !text.is_empty() => return text.clone(),
        Some(Value::Array(items)) if !items.is_empty() => {
            fn url(item: Option<&Value>) -> Option<&Value> {
                item.and_then(|item| item.get("url")).filter(|url| !url.is_null())
            }
            return url(items.last()).or_else(|| url(items.first())).map(js_string).unwrap_or_default();
        }
        _ => {}
    }
    format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg")
}

/// Normalize a yt-dlp entry, connector item, or client-supplied video into
/// the canonical video object. Returns None unless it carries a valid
/// 11-character YouTube id.
pub fn normalize_video(item: &Value) -> Option<Value> {
    if !item.is_object() {
        return None;
    }
    let id = first_present(item, &["id", "videoId"])
        .map(js_string)
        .or_else(|| item.get("url").and_then(Value::as_str).and_then(video_id_from_url))?;
    if !is_video_id(&id) {
        return None;
    }
    let text = |keys: &[&str], fallback: &str| first_present(item, keys).map(js_string).unwrap_or_else(|| fallback.to_string());
    let mut video = json!({
        "id": id,
        "source": "youtube",
        "title": text(&["title"], "Untitled video"),
        "channelName": text(&["channel", "uploader", "uploaderName", "channelName"], ""),
        "channelId": first_present(item, &["channel_id", "uploader_id", "channelId"]).cloned().unwrap_or(Value::Null),
        "thumbnail": normalize_thumbnail(first_present(item, &["thumbnail", "thumbnails"]), &id),
        "duration": num(js_number_or_zero(first_present(item, &["duration"]))),
        "viewCount": num(js_number_or_zero(first_present(item, &["view_count", "views", "viewCount"])).max(0.0)),
        "publishedText": text(&["upload_date", "publishedText"], ""),
    });
    let duration = video["duration"].as_f64().unwrap_or_default();
    if let Some(seconds) = item["startSeconds"].as_u64().filter(|v| *v <= 604800)
        && (duration <= 0. || (seconds as f64) < duration)
    {
        video["startSeconds"] = json!(seconds);
    }
    Some(video)
}

/// Normalize an item from the YouTube session connector (Piped-like shape).
pub fn normalize_connector_video(item: &Value) -> Option<Value> {
    let id = item.get("url").and_then(Value::as_str).and_then(video_id_from_url);
    let channel_id = item
        .get("uploaderUrl")
        .and_then(Value::as_str)
        .and_then(|url| url.rsplit('/').next())
        .map(|segment| json!(segment))
        .unwrap_or(Value::Null);
    normalize_video(&json!({
        "id": id,
        "title": item.get("title"),
        "channel": item.get("uploaderName"),
        "channelId": channel_id,
        "thumbnail": item.get("thumbnail"),
        "duration": item.get("duration"),
        "views": item.get("views"),
        "publishedText": item.get("uploadedDate"),
    }))
}

pub fn normalize_entries(payload: &Value) -> Vec<Value> {
    payload
        .get("entries")
        .and_then(Value::as_array)
        .map(|entries| entries.iter().filter_map(normalize_video).collect())
        .unwrap_or_default()
}

pub fn normalize_connector_items(items: Option<&Value>) -> Vec<Value> {
    items.and_then(Value::as_array).map(|items| items.iter().filter_map(normalize_connector_video).collect()).unwrap_or_default()
}

// Count raw entries, including playlists and channels omitted from the video grid.
fn add_continuation(page: &mut Value, payload: &Value, offset: usize, size: usize) {
    if payload["entries"].as_array().is_some_and(|entries| entries.len() >= size) && offset + size <= 3000 {
        page["nextOffset"] = json!(offset + size);
    }
}

fn matching_channel(payload: &Value, query: &str) -> Option<Value> {
    let key = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let wanted = key(query);
    if wanted.is_empty() {
        return None;
    }
    payload["entries"].as_array()?.iter().find_map(|entry| {
        let id = entry["channel_id"].as_str()?;
        let title = entry["channel"].as_str()?;
        let handle = entry["uploader_id"].as_str().unwrap_or("");
        let exact = key(title) == wanted || key(handle) == wanted;
        let direct = entry["id"] == id && id.starts_with("UC");
        if !is_channel_id(id) || !(exact || direct && wanted.len() >= 3 && key(title).starts_with(&wanted)) {
            return None;
        }
        Some(json!({"channelId":id, "channelName":title}))
    })
}

/// Build the channel response from yt-dlp's flat playlist dump.
pub fn channel_from_payload(channel_id: &str, payload: &Value) -> Value {
    let title = first_present(payload, &["channel", "uploader", "title"]).cloned().unwrap_or(json!("Channel"));
    json!({
        "id": channel_id,
        "title": title,
        "description": first_present(payload, &["description"]).cloned().unwrap_or(json!("")),
        "items": normalize_entries(payload),
    })
}

pub fn channel_url(channel_id: &str) -> Result<String> {
    let channel_id = channel_id.strip_prefix('@').unwrap_or(channel_id);
    if !is_channel_id(&channel_id.replace('.', "_")) {
        bail!("Invalid channel id.");
    }
    Ok(if channel_id.starts_with("UC") {
        format!("https://www.youtube.com/channel/{channel_id}/videos")
    } else {
        format!("https://www.youtube.com/@{channel_id}/videos")
    })
}

/// Trim and cap a search query like the Node server did.
pub fn clean_query(query: &str) -> String {
    query.trim().chars().take(160).collect::<String>()
}

/// (ASCII fallback filename, UTF-8 filename) without extension.
pub fn download_filenames(requested_title: Option<&str>) -> (String, String) {
    let requested = requested_title.filter(|title| !title.is_empty()).unwrap_or("video");
    let mut collapsed = String::new();
    let mut in_run = false;
    for ch in requested.chars() {
        if matches!(ch, '\r' | '\n' | '"' | '\\' | '/' | ':' | '*' | '?' | '<' | '>' | '|') {
            if !in_run {
                collapsed.push(' ');
            }
            in_run = true;
        } else {
            collapsed.push(ch);
            in_run = false;
        }
    }
    let safe: String = collapsed.trim().chars().take(120).collect();
    let safe = if safe.is_empty() { "video".to_string() } else { safe };
    let ascii: String = safe.nfkd().filter(|ch| (' '..='~').contains(ch)).collect();
    let ascii: String = ascii.trim().chars().take(120).collect();
    let ascii = if ascii.is_empty() { "video".to_string() } else { ascii };
    (ascii, safe)
}

/// Is this the connection and not the video? Then trying another video is no use.
pub fn is_offline(error: &anyhow::Error) -> bool {
    const SIGNS: [&str; 14] = [
        "name resolution", "getaddrinfo", "name or service not known", "nodename nor servname", "failed to resolve",
        "could not resolve", "network is unreachable", "network is down", "no route to host", "timed out",
        "connection refused", "connection reset", "connection aborted", "unable to connect",
    ];
    let text = format!("{error:#}").to_lowercase();
    SIGNS.iter().any(|sign| text.contains(sign))
}

/// Live video comes as a playlist of short pieces that keeps growing. It has
/// no length, so the player follows it itself.
pub fn is_live_playlist(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.host_str().is_some_and(|host| host == "manifest.googlevideo.com") || url.path().ends_with(".m3u8") || url.path().contains("/manifest/")
    })
}

/// Replaces yt-dlp's long advice text with what the user can act on.
fn friendly_lookup_error(error: anyhow::Error) -> anyhow::Error {
    let text = error.to_string();
    if text.contains("not a bot") {
        anyhow!(
            "YouTube asked for a sign-in check and refused this video for now. Try again in a moment; connecting your YouTube account in Settings avoids this, and updating yt-dlp often helps."
        )
    } else {
        error
    }
}

fn chapters_from_output(stdout: &str) -> Vec<Value> {
    let Some(rows) =
        stdout.lines().find(|line| line.starts_with('[')).and_then(|line| serde_json::from_str::<Vec<Value>>(line).ok())
    else {
        return vec![];
    };
    let mut last = -1.;
    rows.iter()
        .filter_map(|row| {
            let start = row["start_time"].as_f64()?;
            let title = row["title"].as_str()?.trim();
            if start < 0. || start <= last || title.is_empty() {
                return None;
            }
            last = start;
            Some(json!({"start":start, "title":title.chars().take(160).collect::<String>()}))
        })
        .take(300)
        .collect()
}

#[derive(Clone, Debug)]
pub struct ResolvedStream {
    pub chapters: Vec<Value>,
    pub url: String,
    pub audio: Option<String>,
    pub title: Option<String>,
}

struct CachedStream {
    stream: ResolvedStream,
    expires_at: Instant,
}

pub struct YtDlp {
    native: Option<native::Native>,
    native_retry: Mutex<Option<Instant>>,
    bin: String,
    ffmpeg_bin: String,
    timeout: Duration,
    max_height: AtomicU32,
    display_height: AtomicU32,
    epoch: AtomicU64,
    lookups: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    stream_cache: Mutex<HashMap<String, CachedStream>>,
    /// Cookie file of the connected YouTube account; used when it exists.
    cookies_file: Option<std::path::PathBuf>,
    /// Set after an anonymous lookup was refused and the account succeeded.
    prefer_account_until: Mutex<Option<Instant>>,
}

const PREFER_ACCOUNT_FOR: Duration = Duration::from_secs(30 * 60);

impl YtDlp {
    pub fn new(bin: String, ffmpeg_bin: String, timeout: Duration) -> Self {
        // Keep explicit extractors (including local integrations) authoritative.
        let tool = std::path::Path::new(&bin);
        let standard = bin == "yt-dlp" || tool.ends_with("Contents/Helpers/yt-dlp")
            || tool.ends_with("helpers/yt-dlp.exe") || tool.ends_with("helpers/yt-dlp");
        Self {
            native: standard.then(native::Native::new).flatten(),
            native_retry: Mutex::new(None),
            bin,
            ffmpeg_bin,
            timeout,
            max_height: AtomicU32::new(1080),
            display_height: AtomicU32::new(1080),
            epoch: AtomicU64::new(0),
            lookups: Mutex::default(),
            stream_cache: Mutex::new(HashMap::new()),
            cookies_file: None,
            prefer_account_until: Mutex::new(None),
        }
    }

    /// Lookups run as the connected account while this file exists.
    pub fn with_cookies_file(mut self, path: std::path::PathBuf) -> Self {
        self.cookies_file = Some(path);
        self
    }

    /// Forget resolved streams, e.g. after the account changed.
    pub fn clear_cache(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.stream_cache.lock().clear();
        *self.prefer_account_until.lock() = None;
        *self.native_retry.lock() = None;
    }

    /// A new stream in place of one whose link no longer works.
    pub async fn renew(&self, video_id: &str, separate_audio: bool, refused: &str) -> Result<ResolvedStream> {
        self.stream_cache.lock().retain(|_, entry| entry.stream.url != refused && entry.stream.audio.as_deref() != Some(refused));
        self.resolve_streams(video_id, separate_audio).await
    }

    pub fn max_height(&self) -> u32 {
        self.max_height.load(Ordering::Relaxed)
    }
    pub(crate) fn set_display_height(&self, pixels: u32) {
        let cap = match pixels {
            0 => 1080,
            1..=720 => 720,
            721..=1080 => 1080,
            1081..=1440 => 1440,
            _ => 2160,
        };
        self.display_height.store(cap, Ordering::Relaxed);
    }

    fn effective_height(&self) -> u32 {
        match self.max_height() {
            0 => self.display_height.load(Ordering::Relaxed),
            cap => cap,
        }
    }

    pub fn set_max_height(&self, height: u32) -> Result<()> {
        if !matches!(height, 0 | 720 | 1080 | 1440 | 2160) {
            bail!("Unsupported video quality");
        }
        self.max_height.store(height, Ordering::Relaxed);
        Ok(())
    }

    /// Run yt-dlp and return its stdout. Arguments are passed directly
    /// (no shell); callers validate anything user-controlled.
    async fn run(&self, args: &[&str]) -> Result<String> {
        let mut child = media_command(&self.bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| anyhow!("Unable to run yt-dlp: {error}"))?;
        let mut stdout = child.stdout.take().ok_or_else(|| anyhow!("Unable to read yt-dlp output."))?;
        let mut stderr = child.stderr.take().ok_or_else(|| anyhow!("Unable to read yt-dlp output."))?;
        let work = async {
            let read_stdout = async {
                let mut buffer = Vec::new();
                (&mut stdout).take(MAX_OUTPUT_BYTES as u64 + 1).read_to_end(&mut buffer).await?;
                Ok::<_, std::io::Error>(buffer)
            };
            let read_stderr = async {
                let mut buffer = Vec::new();
                (&mut stderr).take(64 * 1024).read_to_end(&mut buffer).await?;
                // Keep draining so the child never blocks on a full pipe.
                tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await?;
                Ok::<_, std::io::Error>(buffer)
            };
            let (out, err) = tokio::try_join!(read_stdout, read_stderr)?;
            if out.len() > MAX_OUTPUT_BYTES {
                return Err(anyhow!("yt-dlp produced too much output."));
            }
            let status = child.wait().await?;
            Ok((status, out, err))
        };
        let (status, out, err) = match tokio::time::timeout(self.timeout, work).await {
            Ok(result) => result?,
            Err(_) => bail!("yt-dlp timed out."),
        };
        if !status.success() {
            let detail = String::from_utf8_lossy(&err);
            let detail = detail.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("").trim().to_string();
            if detail.is_empty() {
                bail!("yt-dlp failed.");
            }
            bail!("yt-dlp failed: {detail}");
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    async fn run_json(&self, args: &[&str]) -> Result<Value> {
        let stdout = self.run(args).await?;
        serde_json::from_str(&stdout).map_err(|_| anyhow!("yt-dlp returned an unexpected response."))
    }

    pub async fn search(&self, query: &str, limit: u32) -> Result<Vec<Value>> {
        let clean = clean_query(query);
        if clean.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(native) = &self.native {
            let url = format!("https://www.youtube.com/results?search_query={}", crate::jsutil::encode_uri_component(&clean));
            if let Some(mut page) = native.catalog(&url, limit as usize, Some(&clean)).await
                && let Value::Array(items) = page["items"].take()
            {
                return Ok(items);
            }
        }
        let target = format!("ytsearch{limit}:{clean}");
        let payload = self.run_json(&["--dump-single-json", "--flat-playlist", "--no-warnings", &target]).await?;
        Ok(normalize_entries(&payload))
    }

    pub async fn video(&self, id: &str) -> Result<Value> {
        if !is_video_id(id) {
            bail!("Invalid video id.");
        }
        let url = format!("https://www.youtube.com/watch?v={id}");
        if let Some(native) = &self.native
            && let Some(item) = native.video(&url, id).await
        {
            return Ok(item);
        }
        let mut args = vec![
            "--no-playlist",
            "--no-warnings",
            "--skip-download",
            "--ignore-no-formats-error",
            "--print",
            "%(.{id,title,channel,channel_id,thumbnail,duration,view_count,upload_date})j",
            &url,
        ];
        let first = self.run_json(&args).await;
        let item = match (first, self.cookies_file.as_ref().filter(|path| path.is_file())) {
            (Err(_), Some(path)) => {
                let cookies = path.to_string_lossy();
                args.extend(["--cookies", cookies.as_ref()]);
                self.run_json(&args).await.map_err(friendly_lookup_error)?
            }
            (other, _) => other.map_err(friendly_lookup_error)?,
        };
        normalize_video(&item).filter(|v| v["id"] == id).ok_or_else(|| anyhow!("Video unavailable."))
    }

    pub async fn results(&self, query: &str, offset: usize) -> Result<Value> {
        let clean = clean_query(query);
        if clean.is_empty() {
            return Ok(json!({"items":[]}));
        }
        // Unlike ytsearch, the normal results page also includes channel cards.
        let url = format!("https://www.youtube.com/results?search_query={}", crate::jsutil::encode_uri_component(&clean));
        if offset == 0
            && let Some(native) = &self.native
            && let Some(page) = native.catalog(&url, 24, Some(&clean)).await
        {
            return Ok(page);
        }
        let payload = self.page(&url, offset, 24).await?;
        let mut page = json!({"items":normalize_entries(&payload)});
        if offset == 0
            && let Some(channel) = matching_channel(&payload, &clean)
        {
            page["channel"] = channel;
        }
        add_continuation(&mut page, &payload, offset, 24);
        Ok(page)
    }

    async fn page(&self, url: &str, offset: usize, size: usize) -> Result<Value> {
        let range = format!("{}:{}", offset + 1, offset + size);
        self.run_json(&["--dump-single-json", "--flat-playlist", "--playlist-items", &range, "--no-warnings", url]).await
    }

    pub async fn channel(&self, channel_id: &str, offset: usize) -> Result<Value> {
        let url = channel_url(channel_id)?;
        if offset == 0
            && let Some(native) = &self.native
            && let Some(page) = native.catalog(&url, 30, None).await
        {
            return Ok(page);
        }
        let payload = self.page(&url, offset, 30).await?;
        let mut page = channel_from_payload(channel_id, &payload);
        add_continuation(&mut page, &payload, offset, 30);
        Ok(page)
    }

    /// Resolve a direct, single-file stream URL (cached for 15 minutes).
    #[cfg(test)]
    pub async fn resolve_stream(&self, video_id: &str) -> Result<String> {
        Ok(self.resolve_streams(video_id, false).await?.url)
    }

    /// Resolve direct stream URLs (cached for 15 minutes). With `separate_audio`
    /// the picture and the sound may come as two URLs, which is the only way
    /// YouTube serves most videos above 360p; without it a single muxed file
    /// is required.
    pub async fn resolve_streams(&self, video_id: &str, separate_audio: bool) -> Result<ResolvedStream> {
        if !is_video_id(video_id) {
            bail!("A valid YouTube video is required.");
        }
        tokio::time::timeout(self.timeout, self.lookup(video_id, separate_audio))
            .await
            .map_err(|_| anyhow!("Video lookup timed out. Try again."))?
    }

    async fn lookup(&self, video_id: &str, separate_audio: bool) -> Result<ResolvedStream> {
        let height = self.effective_height();
        let epoch = self.epoch.load(Ordering::SeqCst);
        let key = format!("{epoch}:{video_id}:{separate_audio}:{height}");
        // Coalesce preparation and play. A cancelled leader releases the permit.
        let permit = {
            let mut flights = self.lookups.lock();
            flights.retain(|_, entry| entry.strong_count() > 0);
            let slot = flights.entry(key.clone()).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                *slot = Arc::downgrade(&lock);
                lock
            })
        };
        let _guard = permit.lock().await;
        if let Some(cached) = self.stream_cache.lock().get(&key)
            && cached.expires_at > Instant::now()
        {
            return Ok(cached.stream.clone());
        }
        let watch = format!("https://www.youtube.com/watch?v={video_id}");
        let prefer_account = self.prefer_account_until.lock().is_some_and(|until| until > Instant::now());
        let cooling_down = self.native_retry.lock().is_some_and(|until| until > Instant::now());
        let direct = if separate_audio && !prefer_account && !cooling_down
            && let Some(native) = &self.native
        {
            let budget = (self.timeout / 5).min(Duration::from_secs(2));
            let hit = tokio::time::timeout(budget, native.stream(&watch, video_id, height)).await.ok().flatten();
            // Avoid adding a page request to every play on networks where
            // direct links are unavailable or the public page requires sign-in.
            if hit.is_none() {
                *self.native_retry.lock() = Some(Instant::now() + Duration::from_secs(60));
            }
            hit
        } else {
            None
        };
        let stream = match direct {
            Some(stream) => stream,
            None => self.extract(&watch, separate_audio, height).await?,
        };
        let now = Instant::now();
        let mut cache = self.stream_cache.lock();
        if self.epoch.load(Ordering::SeqCst) != epoch {
            bail!("Account changed during lookup.");
        }
        cache.retain(|_, entry| entry.expires_at > now);
        cache.insert(key, CachedStream { stream: stream.clone(), expires_at: now + STREAM_CACHE_TTL });
        Ok(stream)
    }

    async fn extract(&self, watch: &str, separate_audio: bool, height: u32) -> Result<ResolvedStream> {
        let stdout = if separate_audio {
            let selection = format!("bv*[height<={height}]+ba/b[height<={height}]");
            let format = selection.as_str();
            // The JavaScript challenge only lifts a download throttle, which the stream proxy
            // already avoids, and the manifests are never played; skipping both saves seconds.
            let quick = [
                "--no-warnings",
                "--no-playlist",
                "--no-js-runtimes",
                "--extractor-args",
                "youtube:skip=hls,dash,translated_subs",
                "-f",
                format,
                "-g",
                watch,
                "--print",
                "%(chapters)j",
                "--print",
                "title=%(title)j",
            ];
            let full = ["--no-warnings", "--no-playlist", "-f", format, "-g", watch, "--print", "%(chapters)j", "--print", "title=%(title)j"];
            // Anonymous lookups are the fastest. When YouTube refuses one (its "not a bot"
            // check), the connected account is used, which is not challenged that way, and it
            // stays first choice for a while. Account lookups need the full, slower path.
            let cookies =
                self.cookies_file.as_ref().filter(|path| path.is_file()).map(|path| path.to_string_lossy().into_owned());
            let as_account = || async {
                let cookies = cookies.as_deref()?;
                let mut args = full.to_vec();
                args.splice(0..0, ["--cookies", cookies]);
                match self.run(&args).await {
                    Ok(stdout) => {
                        *self.prefer_account_until.lock() = Some(Instant::now() + PREFER_ACCOUNT_FOR);
                        Some(stdout)
                    }
                    Err(error) => {
                        tracing::warn!("YouTube lookup as the connected account failed: {error}");
                        None
                    }
                }
            };
            let prefer_account =
                cookies.is_some() && self.prefer_account_until.lock().is_some_and(|until| until > Instant::now());
            let first = if prefer_account { as_account().await } else { None };
            match first {
                Some(stdout) => stdout,
                None => match self.run(&quick).await {
                    Ok(stdout) => stdout,
                    Err(_) => {
                        let second = if prefer_account { None } else { as_account().await };
                        match second {
                            Some(stdout) => stdout,
                            // Older yt-dlp versions do not know the quick options, and a
                            // refused lookup often passes on the next try.
                            None => match self.run(&full).await {
                                Ok(stdout) => stdout,
                                Err(_) => {
                                    tokio::time::sleep(Duration::from_millis(1500)).await;
                                    self.run(&quick).await.map_err(friendly_lookup_error)?
                                }
                            },
                        }
                    }
                },
            }
        } else {
            self.run(&["--no-warnings", "--no-playlist", "-f", "best[ext=mp4]/best", "-g", watch, "--print", "%(chapters)j", "--print", "title=%(title)j"])
                .await?
        };
        let mut urls = stdout.lines().map(str::trim).filter(|line| line.starts_with("http://") || line.starts_with("https://"));
        let Some(url) = urls.next().map(str::to_string) else { bail!("No playable stream was found.") };
        let audio = if separate_audio { urls.next().map(str::to_string) } else { None };
        // Keep the title alongside the media URLs so untitled links and preloaded
        // queue entries need no additional metadata lookup.
        let title = stdout.lines().find_map(|line| serde_json::from_str::<String>(line.strip_prefix("title=")?).ok());
        Ok(ResolvedStream { url, audio, chapters: chapters_from_output(&stdout), title })
    }

    /// Start `yt-dlp | ffmpeg` and return the fragmented-MP4 output as a
    /// streaming body. Both processes are killed when the client goes away.
    pub fn download(&self, video_id: &str) -> Result<Body> {
        if !is_video_id(video_id) {
            bail!("Invalid video.");
        }
        let watch = format!("https://www.youtube.com/watch?v={video_id}");
        let mut source = media_command(&self.bin)
            .args(["--no-warnings", "--no-playlist", "-f", "best[ext=mp4][vcodec^=avc1][acodec!=none]", "-o", "-", &watch])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| anyhow!("Unable to run yt-dlp: {error}"))?;
        let source_stdout: Stdio = source
            .stdout
            .take()
            .ok_or_else(|| anyhow!("Unable to read yt-dlp output."))?
            .try_into()
            .map_err(|error| anyhow!("Unable to connect yt-dlp to ffmpeg: {error}"))?;
        let mut remux = media_command(&self.ffmpeg_bin)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                "pipe:0",
                "-c",
                "copy",
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof",
                "-f",
                "mp4",
                "pipe:1",
            ])
            .stdin(source_stdout)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| anyhow!("Unable to run ffmpeg: {error}"))?;
        let mut output = remux.stdout.take().ok_or_else(|| anyhow!("Unable to read ffmpeg output."))?;
        if let Some(stderr) = source.stderr.take() {
            tokio::spawn(log_lines("Video download", stderr));
        }
        if let Some(stderr) = remux.stderr.take() {
            tokio::spawn(log_lines("Video remux", stderr));
        }

        let (sender, receiver) = mpsc::channel::<Result<Bytes, std::io::Error>>(8);
        tokio::spawn(async move {
            // Dropping `source` / `remux` (on any exit from this task) kills them.
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                let read = tokio::select! {
                    read = output.read(&mut buffer) => read,
                    _ = sender.closed() => return,
                };
                match read {
                    Ok(0) => break,
                    Ok(count) => {
                        if sender.send(Ok(Bytes::copy_from_slice(&buffer[..count]))).await.is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = sender.send(Err(error)).await;
                        return;
                    }
                }
            }
            let source_ok = source.wait().await.map(|status| status.success()).unwrap_or(false);
            let remux_ok = remux.wait().await.map(|status| status.success()).unwrap_or(false);
            if !source_ok {
                let _ = sender.send(Err(std::io::Error::other("Video download failed."))).await;
            } else if !remux_ok {
                let _ = sender.send(Err(std::io::Error::other("Video conversion failed."))).await;
            }
        });
        let stream =
            futures::stream::unfold(receiver, |mut receiver| async move { receiver.recv().await.map(|item| (item, receiver)) });
        Ok(Body::from_stream(stream))
    }
}

async fn log_lines(label: &'static str, stderr: tokio::process::ChildStderr) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim();
        if !line.is_empty() {
            tracing::warn!("{label}: {line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_yt_dlp_flat_playlist_entries() {
        let payload = json!({
            "entries": [
                {
                    "id": "dQw4w9WgXcQ", "title": "Never Gonna Give You Up", "channel": "Rick Astley",
                    "channel_id": "UCuAXFkgsw1L7xaCfnd5JJOw", "duration": 212.0, "view_count": 1500000000u64,
                    "thumbnails": [{ "url": "https://i.ytimg.com/small.jpg" }, { "url": "https://i.ytimg.com/large.jpg" }],
                    "upload_date": "20091025"
                },
                { "id": "abcdefghijk", "uploader": "Someone", "uploader_id": "@someone", "duration": null },
                { "id": "UCchannelresult000000", "title": "A channel result" },
                { "url": "https://www.youtube.com/watch?v=ZZZZZZZZZZZ", "title": 42 },
                "garbage"
            ]
        });
        let items = normalize_entries(&payload);
        assert_eq!(items.len(), 3);
        assert_eq!(
            items[0],
            json!({
                "id": "dQw4w9WgXcQ", "source": "youtube", "title": "Never Gonna Give You Up",
                "channelName": "Rick Astley", "channelId": "UCuAXFkgsw1L7xaCfnd5JJOw",
                "thumbnail": "https://i.ytimg.com/large.jpg", "duration": 212, "viewCount": 1500000000u64,
                "publishedText": "20091025"
            })
        );
        assert_eq!(
            items[1],
            json!({
                "id": "abcdefghijk", "source": "youtube", "title": "Untitled video", "channelName": "Someone",
                "channelId": "@someone", "thumbnail": "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg",
                "duration": 0, "viewCount": 0, "publishedText": ""
            })
        );
        assert_eq!(items[2]["id"], json!("ZZZZZZZZZZZ"));
        assert_eq!(items[2]["title"], json!("42"));
        // Key order is part of the on-disk queue format.
        let keys: Vec<&String> = items[0].as_object().unwrap().keys().collect();
        assert_eq!(keys[..3], ["id", "source", "title"]);
    }

    #[test]
    fn normalizing_is_idempotent_for_queue_items() {
        let first = normalize_video(&json!({
            "id": "dQw4w9WgXcQ", "title": "T", "channelName": "Chan", "viewCount": 9,
            "channelId": "UC1", "thumbnail": "t.jpg", "duration": "61.5", "queueId": "q"
        }))
        .unwrap();
        // Already-normalized videos (what the UI posts back) keep their fields.
        assert_eq!(first["channelName"], json!("Chan"));
        assert_eq!(first["viewCount"], json!(9));
        assert_eq!(first["channelId"], json!("UC1"));
        assert_eq!(first["duration"], json!(61.5));
        assert!(first.get("queueId").is_none());
        assert_eq!(normalize_video(&first).unwrap(), first);
    }

    #[test]
    fn rejects_invalid_ids() {
        assert!(normalize_video(&json!({ "id": "short" })).is_none());
        assert!(normalize_video(&json!({ "id": "has space!!" })).is_none());
        assert!(normalize_video(&json!({ "id": "../../../etc" })).is_none());
        assert!(normalize_video(&json!(null)).is_none());
        assert!(normalize_video(&json!({ "id": null, "videoId": "abcdefghijk" })).is_some());
    }

    #[test]
    fn unavailable_views_use_the_same_default_as_missing_views() {
        let item = json!({ "url": "/watch?v=dQw4w9WgXcQ", "views": -1, "uploadedDate": "2 days ago" });
        let video = normalize_connector_video(&item).unwrap();
        assert_eq!(video["viewCount"], 0);
        assert_eq!(video["publishedText"], "2 days ago");
        assert_eq!(normalize_video(&json!({ "id": "dQw4w9WgXcQ", "view_count": -1 })).unwrap()["viewCount"], 0);
    }

    #[test]
    fn connector_items_use_url_and_uploader() {
        let item = json!({
            "url": "/watch?v=dQw4w9WgXcQ", "title": "Title", "uploaderName": "Uploader",
            "uploaderUrl": "/channel/UC123", "thumbnail": "https://img/x.jpg", "duration": 100,
            "views": 5, "uploadedDate": "2 days ago"
        });
        assert_eq!(
            normalize_connector_video(&item).unwrap(),
            json!({
                "id": "dQw4w9WgXcQ", "source": "youtube", "title": "Title", "channelName": "Uploader",
                "channelId": "UC123", "thumbnail": "https://img/x.jpg", "duration": 100, "viewCount": 5,
                "publishedText": "2 days ago"
            })
        );
        assert!(normalize_connector_video(&json!({ "url": "/playlist?list=PL1", "title": "x" })).is_none());
        assert_eq!(normalize_connector_items(Some(&json!([item, { "url": "/shorts/x" }]))).len(), 1);
    }

    #[test]
    fn channel_payload_and_urls() {
        let channel = channel_from_payload(
            "UC123",
            &json!({ "uploader": "Name", "description": "About", "entries": [{ "id": "abcdefghijk" }] }),
        );
        assert_eq!(channel["title"], json!("Name"));
        assert_eq!(channel["items"].as_array().unwrap().len(), 1);
        assert_eq!(channel_from_payload("x", &json!({}))["title"], json!("Channel"));
        assert_eq!(channel_url("UCabc").unwrap(), "https://www.youtube.com/channel/UCabc/videos");
        assert_eq!(channel_url("handle").unwrap(), "https://www.youtube.com/@handle/videos");
        assert!(channel_url("a/../b").is_err());
        assert!(channel_url("--exec").is_ok_and(|url| url.starts_with("https://")));
        assert!(channel_url("ab").is_err());
    }

    #[test]
    fn mixed_search_keeps_only_strong_matches_and_counts_raw_entries() {
        let payload = json!({"entries":[
            {"id":"UC123","channel_id":"UC123","channel":"A Channel"},
            {"id":"abcdefghijk","channel":"Other","channel_id":"UC321","uploader_id":"@othername"}
        ]});
        assert!(matching_channel(&payload, "weather").is_none());
        assert_eq!(matching_channel(&payload, "a chan").unwrap()["channelId"], "UC123");
        assert_eq!(matching_channel(&payload, "@othername").unwrap()["channelId"], "UC321");
        let mut result = json!({});
        add_continuation(&mut result, &payload, 24, 2);
        assert_eq!(result["nextOffset"], 26);
    }

    #[test]
    fn chapter_metadata_is_optional_and_ordered() {
        assert!(chapters_from_output("NA\nhttps://cdn.example/a").is_empty());
        let output = r#"[{"title":"Intro","start_time":0},{"title":"","start_time":10},{"title":"Song","start_time":20.5},{"title":"Invalid","start_time":15}]
https://cdn.example/video"#;
        assert_eq!(
            chapters_from_output(output),
            vec![json!({"title":"Intro","start":0.0}), json!({"title":"Song","start":20.5})]
        );
    }

    #[test]
    fn query_and_filename_cleaning() {
        assert_eq!(clean_query("  cats  "), "cats");
        assert_eq!(clean_query(&"x".repeat(500)).len(), 160);
        assert_eq!(download_filenames(None), ("video".into(), "video".into()));
        assert_eq!(download_filenames(Some("a/b:c\r\n\"d\"")), ("a b c d".into(), "a b c d".into()));
        let (ascii, utf8) = download_filenames(Some("Café – Über"));
        assert_eq!(utf8, "Café – Über");
        assert_eq!(ascii, "Cafe  Uber");
        assert_eq!(download_filenames(Some("日本語")).0, "video");
    }

    #[tokio::test]
    async fn missing_binary_and_invalid_ids_fail_cleanly() {
        let yt = YtDlp::new("/nonexistent/yt-dlp".into(), "/nonexistent/ffmpeg".into(), Duration::from_secs(1));
        assert!(yt.search("cats", 5).await.unwrap_err().to_string().starts_with("Unable to run yt-dlp"));
        assert!(yt.search("   ", 5).await.unwrap().is_empty());
        assert_eq!(yt.channel("bad id", 0).await.unwrap_err().to_string(), "Invalid channel id.");
        assert!(yt.resolve_stream("nope").await.is_err());
        assert!(yt.download("nope").is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_a_stub_binary_and_caches_streams() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("gateway-ytdlp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("yt-dlp");
        let counter = dir.join("count");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho run >> '{}'\ncase \"$*\" in\n  *ytsearch*) echo '{{\"entries\":[{{\"id\":\"abcdefghijk\",\"title\":\"Hit\"}}]}}' ;;\n  *fail*) echo 'ERROR: boom' >&2; exit 1 ;;\n  *) echo 'https://cdn.example/video.mp4'; echo 'https://cdn.example/audio'; echo 'title=\"Movie, Part 1\"' ;;\nesac\n",
                counter.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let yt = YtDlp::new(script.to_string_lossy().into_owned(), "ffmpeg".into(), Duration::from_secs(10));

        let items = yt.search("anything", 3).await.unwrap();
        assert_eq!(items[0]["title"], json!("Hit"));
        let (warm, play) = tokio::join!(yt.resolve_stream("abcdefghijk"), yt.resolve_stream("abcdefghijk"));
        assert_eq!(warm.unwrap(), "https://cdn.example/video.mp4");
        assert_eq!(play.unwrap(), "https://cdn.example/video.mp4");
        assert_eq!(yt.resolve_stream("abcdefghijk").await.unwrap(), "https://cdn.example/video.mp4");
        let runs = std::fs::read_to_string(&counter).unwrap().lines().count();
        assert_eq!(runs, 2, "concurrent preparation and playback share one resolver");
        assert!(yt.set_max_height(3000).is_err());
        yt.set_max_height(0).unwrap();
        yt.set_display_height(4320);
        assert_eq!(yt.effective_height(),2160);
        yt.set_display_height(900);
        assert_eq!(yt.effective_height(),1080);
        yt.set_max_height(720).unwrap();
        for _ in 0..2 {
            let stream = yt.resolve_streams("abcdefghijk", true).await.unwrap();
            assert_eq!(stream.title.as_deref(), Some("Movie, Part 1"));
            assert_eq!(stream.audio.as_deref(), Some("https://cdn.example/audio"));
        }
        yt.set_max_height(2160).unwrap();
        yt.resolve_streams("abcdefghijk", true).await.unwrap();
        assert_eq!(std::fs::read_to_string(&counter).unwrap().lines().count(), 4);
        assert_eq!(yt.channel("failchannel", 0).await.unwrap_err().to_string(), "yt-dlp failed: ERROR: boom");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A refused anonymous lookup falls back to the account, which then stays first choice.
    #[cfg(unix)]
    #[tokio::test]
    async fn refused_lookups_use_the_account() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("yt-dlp");
        let log = dir.path().join("log");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in\n  *--cookies*) echo account >> '{0}'; echo 'https://cdn.example/v'; echo 'https://cdn.example/a' ;;\n  *) echo anonymous >> '{0}'; echo 'ERROR: Sign in to confirm you are not a bot' >&2; exit 1 ;;\nesac\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cookies = dir.path().join("cookies.txt");
        let yt = YtDlp::new(script.to_string_lossy().into_owned(), "ffmpeg".into(), Duration::from_secs(10))
            .with_cookies_file(cookies.clone());

        // Without an account the refusal is reported in plain words.
        let error = yt.resolve_streams("abcdefghijk", true).await.unwrap_err().to_string();
        assert!(error.contains("sign-in check"), "{error}");

        std::fs::write(&cookies, "# Netscape HTTP Cookie File\n").unwrap();
        std::fs::write(&log, "").unwrap();
        let ResolvedStream {url: video, audio, ..} = yt.resolve_streams("abcdefghijk", true).await.unwrap();
        assert_eq!((video.as_str(), audio.as_deref()), ("https://cdn.example/v", Some("https://cdn.example/a")));
        yt.resolve_streams("bbbbbbbbbbb", true).await.unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "anonymous\naccount\naccount\n");
    }
}
