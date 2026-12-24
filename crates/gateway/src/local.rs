//! The built-in player: a [`Player`] whose library is a folder on disk and
//! whose playback goes to a video output supplied by the host app.
//!
//! Library items have the same JSON shape as Kodi's (see
//! `kodi::normalize_kodi_item`), so the web UI does not care which player
//! is active. [`SwitchPlayer`] picks between this player and Kodi.

pub mod discover;
pub mod folders;
mod artcache;
mod sidecars;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::jsutil::{js_number, js_string, js_truthy, num};
use crate::kodi::{
    KodiPlayer, kodi_catalog_item_matches, kodi_path_matches, normalize_kodi_item, same_number, season_episode_key,
    unique_id_matches_source,
};
use crate::player::{
    ActivePlayback, Availability, InputAction, LibraryKind, LibraryNowPlaying, PlaybackState, Player, PlayerImage,
    SkipDirection,
};
use crate::state::PlayerChoice;

/// `nowPlaying.source` for library items. The web UI switches to its
/// library layout when this is "kodi", so the built-in player reports the
/// same value.
const SOURCE_NAME: &str = "kodi";
const HEADLESS_ERROR: &str = "Open the Lichtsaal app on this computer to play.";
const VIDEO_EXTENSIONS: [&str; 7] = ["mkv", "mp4", "m4v", "avi", "mov", "webm", "ts"];
/// Folders inside a movie or show folder that never hold the feature.
const SKIPPED_FOLDERS: [&str; 8] =
    ["sample", "samples", "extras", "featurettes", "trailers", "behind the scenes", "subs", "subtitles"];
const SCAN_TTL: Duration = Duration::from_secs(5);
// Walking a mounted share on every browse or play would dominate latency.
// Explicit scans, source changes and finished imports always bypass this cache.
const MULTI_FOLDER_TTL: Duration = Duration::from_secs(60);
const WATCH_SAVE_INTERVAL: Duration = Duration::from_secs(10);
/// A failed (or empty) metadata lookup is retried after this long.
const METADATA_RETRY_SECONDS: u64 = 600;
const METADATA_TIMEOUT: Duration = Duration::from_secs(20);
/// Titles looked up at the same time.
const METADATA_LOOKUPS: usize = 6;
const METADATA_SAVE_INTERVAL: Duration = Duration::from_secs(15);
const IMAGE_TIMEOUT: Duration = Duration::from_secs(10);
const IMAGE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Positions below this are not worth resuming.
const MIN_RESUME_SECONDS: f64 = 10.0;
/// After a play command the output may still report the previous video.
/// Its state is trusted once the position is this close to the requested
/// start, or after `SETTLE_AFTER`.
const SETTLE_WINDOW_SECONDS: f64 = 10.0;
const SETTLE_AFTER: Duration = Duration::from_secs(5);
/// An item that never started playing is forgotten after this long.
const START_GRACE: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------------------
// Host-facing contract
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OutputOption {
    Speed { speed: f64 },
    SubtitleSize { scale: f64 },
    SubtitleDelay { seconds: f64 },
    Audio { id: i64 },
    Sub { id: Option<i64> },
}

/// Where LocalPlayer sends playback. Implemented by the host app. All
/// methods are quick and non-blocking.
pub trait VideoOutput: Send + Sync {
    /// `source` is an absolute file path or an http(s) URL.
    fn play(&self, source: &str, title: Option<&str>, start_seconds: f64) -> anyhow::Result<()>;
    /// Play a network stream whose sound is a second URL. Outputs that cannot
    /// combine two streams play the picture alone.
    fn play_with_audio(&self, source: &str, audio_url: &str, start: f64, title: Option<&str>) -> anyhow::Result<()> {
        let _ = audio_url;
        self.play(source, title, start)
    }
    fn stop(&self) -> anyhow::Result<()>;
    fn set_paused(&self, paused: bool) -> anyhow::Result<()>;
    fn seek_to(&self, seconds: f64) -> anyhow::Result<()>;
    /// 0..=100
    fn set_volume(&self, percent: f64) -> anyhow::Result<()>;
    fn state(&self) -> OutputState;
    fn options(&self) -> Value {
        json!({"speed":1.0, "tracks":[]})
    }
    fn set_option(&self, _option: OutputOption) -> Result<()> {
        bail!("Unsupported player option")
    }
    fn take_finished(&self) -> bool {
        false
    }
    /// Why the last video ended early or did not start, once.
    fn take_failure(&self) -> Option<String> {
        None
    }
    fn loaded(&self, _file: &Path) -> bool {
        true
    }
    fn buffering(&self) -> bool {
        false
    }
    fn speed(&self) -> f64 {
        1.0
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutputState {
    pub active: bool,
    pub paused: bool,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
}

/// Optional richer metadata (posters, plots, episode titles). Implemented
/// by the host from its catalog.
#[async_trait]
pub trait MetadataSource: Send + Sync {
    /// `kind` is "movie" or "tv". Either id may be None. Returns None when unknown.
    async fn lookup(&self, kind: &str, tmdb_id: Option<&str>, imdb_id: Option<&str>) -> Option<TitleMetadata>;
    async fn identify(&self, _kind: &str, _title: &str, _year: i64) -> Option<TitleMetadata> { None }
    /// Episode titles/plots for one season of a show; empty when unknown.
    async fn season(&self, tmdb_id: Option<&str>, imdb_id: Option<&str>, season: i64) -> Vec<EpisodeMetadata>;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TitleMetadata {
    #[serde(default)]
    pub original_language: String,
    pub title: String,
    pub year: Option<i64>,
    pub overview: String,
    pub poster_url: String,
    pub backdrop_url: String,
    pub tmdb_id: Option<String>,
    pub imdb_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EpisodeMetadata {
    pub episode: i64,
    pub title: String,
    pub overview: String,
    pub still_url: String,
}

#[derive(Clone)]
pub struct LocalConfig {
    /// Contains the movies and series folders named below.
    pub library_dir: PathBuf,
    /// "Movies"
    pub movies_folder: String,
    /// "TV Shows"
    pub series_folder: String,
    /// None = no screen attached (headless server): the library works,
    /// playback commands fail with "Open the Lichtsaal app on this computer
    /// to play." and `ping()` still succeeds.
    pub output: Option<Arc<dyn VideoOutput>>,
    pub metadata: Option<Arc<dyn MetadataSource>>,
}

impl std::fmt::Debug for LocalConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalConfig")
            .field("library_dir", &self.library_dir)
            .field("movies_folder", &self.movies_folder)
            .field("series_folder", &self.series_folder)
            .field("output", &self.output.is_some())
            .field("metadata", &self.metadata.is_some())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Name parsing (pure)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct ParsedName {
    #[serde(default)]
    local: sidecars::Sidecars,
    #[serde(skip)]
    auto: bool,
    title: String,
    year: Option<i64>,
    tmdb: Option<String>,
    imdb: Option<String>,
}

/// Split a name into the text outside `{..}`/`[..]` groups and the groups.
fn split_groups(name: &str) -> (String, Vec<String>) {
    let mut plain = String::new();
    let mut groups = Vec::new();
    let mut close: Option<char> = None;
    let mut current = String::new();
    for ch in name.chars() {
        match close {
            Some(end) if ch == end => {
                groups.push(std::mem::take(&mut current));
                close = None;
                plain.push(' ');
            }
            Some(_) => current.push(ch),
            None if ch == '{' => close = Some('}'),
            None if ch == '[' => close = Some(']'),
            None => plain.push(ch),
        }
    }
    if close.is_some() {
        plain.push_str(&current);
    }
    (plain, groups)
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `tmdb=603` / `imdb=tt0133093` (also `tmdbid-603`, `imdbid-tt…`).
/// Returns (is_tmdb, id).
fn parse_tag(group: &str) -> Option<(bool, String)> {
    let lower = group.trim().to_ascii_lowercase();
    for (prefix, tmdb) in [("tmdbid", true), ("tmdb", true), ("imdbid", false), ("imdb", false)] {
        let Some(value) = lower.strip_prefix(prefix).and_then(|rest| rest.strip_prefix(['=', '-', ':'])) else {
            continue;
        };
        let value = value.trim();
        let valid = if tmdb { all_digits(value) } else { value.strip_prefix("tt").is_some_and(all_digits) };
        return valid.then(|| (tmdb, value.to_string()));
    }
    None
}

fn clean_title(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_matches([' ', '-', '.', '_']).to_string()
}

fn plausible_year(text: &str) -> Option<i64> {
    (text.len() == 4 && all_digits(text)).then(|| text.parse::<i64>().ok()).flatten().filter(|year| (1870..=2100).contains(year))
}

const RELEASE_MARKERS: [&str; 14] = [
    "480p", "576p", "720p", "1080p", "2160p", "4k", "bluray", "brrip", "bdrip", "webrip", "web", "hdtv", "dvdrip",
    "remux",
];

/// Title, year and id tags from a movie/show folder name or a file stem,
/// e.g. `The Matrix (1999) {tmdb=603}`.
fn parse_name(name: &str) -> ParsedName {
    let (plain, groups) = split_groups(name);
    let mut parsed = ParsedName::default();
    for group in &groups {
        match parse_tag(group) {
            Some((true, id)) => parsed.tmdb.get_or_insert(id),
            Some((false, id)) => parsed.imdb.get_or_insert(id),
            None => continue,
        };
    }

    // "(1999)": the last parenthesised year wins.
    let bytes = plain.as_bytes();
    let year_at = (0..bytes.len().saturating_sub(5))
        .rev()
        .find(|&index| bytes[index] == b'(' && bytes[index + 5] == b')' && plausible_year(&plain[index + 1..index + 5]).is_some());
    if let Some(index) = year_at {
        parsed.year = plausible_year(&plain[index + 1..index + 5]);
        let before = clean_title(&plain[..index]);
        parsed.title =
            if before.is_empty() { clean_title(&format!("{} {}", &plain[..index], &plain[index + 6..])) } else { before };
        return parsed;
    }

    // Release-style names: "Some.Film.2020.1080p.WEB".
    let trimmed = plain.trim();
    if !trimmed.contains(' ') && (trimmed.contains('.') || trimmed.contains('_')) {
        let tokens: Vec<&str> = trimmed.split(['.', '_']).filter(|token| !token.is_empty()).collect();
        let mut end = tokens
            .iter()
            .skip(1)
            .position(|token| RELEASE_MARKERS.contains(&token.to_ascii_lowercase().as_str()))
            .map_or(tokens.len(), |index| index + 1);
        // The last year is the release: "Blade.Runner.2049.2017.1080p". One in
        // the future is a title of its own.
        let next_year = (now_seconds() / 31_556_952) as i64 + 1971;
        let year = (1..end)
            .rev()
            .find_map(|index| plausible_year(tokens[index]).filter(|year| *year <= next_year).map(|year| (index, year)));
        if let Some((index, year)) = year {
            parsed.year = Some(year);
            end = index;
        }
        parsed.title = clean_title(&tokens[..end].join(" "));
        return parsed;
    }
    parsed.title = clean_title(trimmed);
    parsed
}

/// Read 1..=`max` digits at `start`; None when there are none or more.
fn read_number(bytes: &[u8], start: usize, max: usize) -> Option<(i64, usize)> {
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == start || end - start > max {
        return None;
    }
    std::str::from_utf8(&bytes[start..end]).ok()?.parse().ok().map(|number| (number, end))
}

fn word_start(bytes: &[u8], index: usize) -> bool {
    index == 0 || !bytes[index - 1].is_ascii_alphanumeric()
}

fn word_end(bytes: &[u8], index: usize) -> bool {
    index >= bytes.len() || !bytes[index].is_ascii_alphanumeric()
}

/// `S14E03`, `s14.e03`, `S14 - E03`: (season, episode, end offset).
fn find_season_episode(lower: &[u8]) -> Option<(i64, i64, usize)> {
    (0..lower.len()).find_map(|index| {
        if lower[index] != b's' || !word_start(lower, index) {
            return None;
        }
        let (season, mut cursor) = read_number(lower, index + 1, 4)?;
        while cursor < lower.len() && matches!(lower[cursor], b' ' | b'.' | b'_' | b'-') {
            cursor += 1;
        }
        if lower.get(cursor) != Some(&b'e') {
            return None;
        }
        let (episode, end) = read_number(lower, cursor + 1, 4)?;
        Some((season, episode, end))
    })
}

/// `1x02`
fn find_cross_notation(lower: &[u8]) -> Option<(i64, i64, usize)> {
    (0..lower.len()).find_map(|index| {
        if !lower[index].is_ascii_digit() || !word_start(lower, index) {
            return None;
        }
        let (season, cursor) = read_number(lower, index, 2)?;
        if lower.get(cursor) != Some(&b'x') {
            return None;
        }
        let (episode, end) = read_number(lower, cursor + 1, 3)?;
        (end - cursor > 2 && word_end(lower, end)).then_some((season, episode, end))
    })
}

/// An episode number without a season: `E03`, `Ep 3`, `Episode 3`, or a
/// leading number (`03 - Title`).
fn find_episode_only(lower: &[u8]) -> Option<(i64, usize)> {
    let marked = (0..lower.len()).find_map(|index| {
        if !word_start(lower, index) {
            return None;
        }
        let rest = &lower[index..];
        let marker = ["episode", "ep", "e"].iter().find(|marker| rest.starts_with(marker.as_bytes()))?;
        let mut cursor = index + marker.len();
        while cursor < lower.len() && matches!(lower[cursor], b' ' | b'.' | b'_') {
            cursor += 1;
        }
        let (episode, end) = read_number(lower, cursor, 4)?;
        word_end(lower, end).then_some((episode, end))
    });
    marked.or_else(|| read_number(lower, 0, 3).filter(|(_, end)| word_end(lower, *end)))
}

/// "Season 14" -> 14, "Specials" -> 0, "S02" -> 2.
fn season_from_folder(name: &str) -> Option<i64> {
    let lower = name.trim().to_ascii_lowercase();
    if lower == "specials" {
        return Some(0);
    }
    let rest = lower.strip_prefix("season").or_else(|| lower.strip_prefix('s'))?;
    let rest = rest.trim_start_matches([' ', '.', '_', '-']);
    (rest.len() <= 4 && all_digits(rest)).then(|| rest.parse().ok()).flatten()
}

/// The last episode of a file that holds several, with the offset behind it:
/// `S01E02E03`, `S01E02-E03`, `S01E02-03`.
fn find_last_episode(lower: &[u8], first: i64, mut end: usize) -> (i64, usize) {
    let mut last = first;
    loop {
        let mut cursor = end;
        while cursor < lower.len() && matches!(lower[cursor], b' ' | b'.' | b'_' | b'-') {
            cursor += 1;
        }
        let marked = lower.get(cursor) == Some(&b'e');
        // A bare number has to follow directly: "S01E02 - 24 Hours" has a title.
        if !marked && lower.get(end..cursor) != Some(b"-") {
            break;
        }
        let Some((episode, next)) = read_number(lower, cursor + usize::from(marked), 3) else { break };
        let followed = word_end(lower, next) || (marked && lower[next] == b'e');
        if !followed || episode <= last || episode - first > 20 {
            break;
        }
        (last, end) = (episode, next);
    }
    (last, end)
}

/// (season, first episode, last episode, title hint) for an episode file stem.
fn parse_episode(stem: &str, folder_season: Option<i64>) -> Option<(i64, i64, i64, String)> {
    let lower = stem.to_ascii_lowercase();
    let lower = lower.as_bytes();
    let (season, episode, end) = find_season_episode(lower)
        .or_else(|| find_cross_notation(lower))
        .or_else(|| folder_season.and_then(|season| find_episode_only(lower).map(|(episode, end)| (season, episode, end))))?;
    let (last, end) = find_last_episode(lower, episode, end);
    // "Show - S01E02 - The Title [1080p]": only a dash-separated tail is a title.
    let (tail, _) = split_groups(stem.get(end..).unwrap_or(""));
    let hint = tail.trim().strip_prefix('-').map(clean_title).unwrap_or_default();
    Some((season, episode, last, hint))
}

fn is_sample(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    lower == "sample"
        || ["sample", "trailer"].iter().any(|word| {
            lower.strip_suffix(word).is_some_and(|rest| rest.ends_with(['-', '.', '_']))
                || lower.strip_prefix(word).is_some_and(|rest| rest.starts_with(['-', '.', '_']) && *word == "sample")
        })
}

fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| VIDEO_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

// ---------------------------------------------------------------------------
// Library scan (blocking)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Movie {
    #[serde(skip)]
    offline: bool,
    added: u64,
    id: i64,
    /// Library-relative folder (or loose file); identifies the movie in
    /// the watch file and is what the id is derived from.
    key: String,
    file: PathBuf,
    name: ParsedName,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Episode {
    added: u64,
    id: i64,
    /// `<show key>#S14E03`
    key: String,
    file: PathBuf,
    season: i64,
    episode: i64,
    /// The last episode when the file holds several.
    #[serde(default)]
    last: i64,
    title_hint: String,
}

impl Episode {
    /// The numbers of all episodes in the file.
    fn numbers(&self) -> std::ops::RangeInclusive<i64> {
        self.episode..=self.last.max(self.episode)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Show {
    #[serde(skip)]
    offline: bool,
    id: i64,
    key: String,
    name: ParsedName,
    /// Sorted by (season, episode).
    episodes: Vec<Episode>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Library {
    #[serde(skip)]
    sources: Vec<folders::Status>,
    #[serde(skip)]
    scanned: u64,
    #[serde(skip)]
    managed_online: bool,
    movies: Vec<Movie>,
    shows: Vec<Show>,
}

impl Library {
    fn ttl(&self) -> Duration {
        if self.sources.is_empty() { SCAN_TTL } else { MULTI_FOLDER_TTL }
    }

    fn movie(&self, id: i64) -> Option<&Movie> {
        self.movies.iter().find(|movie| movie.id == id)
    }

    fn show(&self, id: i64) -> Option<&Show> {
        self.shows.iter().find(|show| show.id == id)
    }

    fn episode(&self, id: i64) -> Option<(&Show, &Episode)> {
        self.shows
            .iter()
            .find_map(|show| show.episodes.iter().find(|episode| episode.id == id).map(|episode| (show, episode)))
    }
}

enum EntryKind {
    Folder,
    File(u64),
}

/// Classify a directory entry without leaving the library: a symlink is
/// only followed when its target is inside `root` (canonical).
fn entry_kind(path: &Path, root: &Path) -> Option<EntryKind> {
    let mut metadata = std::fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() {
        let target = std::fs::canonicalize(path).ok()?;
        if !target.starts_with(root) {
            return None;
        }
        metadata = std::fs::metadata(&target).ok()?;
    }
    if metadata.is_dir() {
        Some(EntryKind::Folder)
    } else if metadata.is_file() {
        Some(EntryKind::File(metadata.len()))
    } else {
        None
    }
}

/// Visible (non-dot) entries of a folder, sorted by name.
fn list_folder(folder: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut names: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| Some((entry.file_name().to_str()?.to_string(), entry.path())))
        .filter(|(name, _)| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

fn file_stem(path: &Path) -> &str {
    path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("")
}

/// Video files below `folder` (at most `depth` folders deep), with sizes.
fn collect_videos(folder: &Path, root: &Path, depth: usize, found: &mut Vec<(PathBuf, u64)>) {
    for (name, path) in list_folder(folder) {
        match entry_kind(&path, root) {
            Some(EntryKind::Folder) if depth > 0 && !SKIPPED_FOLDERS.contains(&name.to_ascii_lowercase().as_str()) => {
                collect_videos(&path, root, depth - 1, found);
            }
            Some(EntryKind::File(size)) if is_video(&path) && !is_sample(file_stem(&path)) => found.push((path, size)),
            _ => {}
        }
    }
}

fn relative_key(path: &Path, library_dir: &Path) -> String {
    let relative = path.strip_prefix(library_dir).unwrap_or(path);
    relative.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// Tags may sit on the folder or only on the file inside it.
fn with_file_tags(mut name: ParsedName, file: &Path) -> ParsedName {
    if name.tmdb.is_none() && name.imdb.is_none() {
        let from_file = parse_name(file_stem(file));
        name.tmdb = from_file.tmdb;
        name.imdb = from_file.imdb;
        if name.year.is_none() {
            name.year = from_file.year;
        }
    }
    name
}

fn added(path: &Path) -> u64 {
    path.metadata()
        .ok()
        .and_then(|m| m.created().or_else(|_| m.modified()).ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn scan_movies(folder: &Path, library_dir: &Path, root: &Path) -> Vec<Movie> {
    let mut movies = Vec::new();
    for (name, path) in list_folder(folder) {
        match entry_kind(&path, root) {
            Some(EntryKind::Folder) => {
                let mut videos = Vec::new();
                collect_videos(&path, root, 2, &mut videos);
                // Several files (extras, other cuts): the largest is the film.
                videos.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
                let Some((file, _)) = videos.into_iter().next() else { continue };
                movies.push(Movie {
                    offline: false,
                    id: 0,
                    key: relative_key(&path, library_dir),
                    added: added(&file),
                    name: sidecars::read(with_file_tags(parse_name(&name), &file), &path, root, Some(&file)),
                    file,
                });
            }
            Some(EntryKind::File(_)) if is_video(&path) && !is_sample(file_stem(&path)) => {
                movies.push(Movie {
                    offline: false,
                    id: 0,
                    key: relative_key(&path, library_dir),
                    name: sidecars::read(parse_name(file_stem(&path)), &path, root, Some(&path)),
                    added: added(&path),
                    file: path,
                });
            }
            _ => {}
        }
    }
    movies
}

fn scan_shows(folder: &Path, library_dir: &Path, root: &Path) -> Vec<Show> {
    let mut shows = Vec::new();
    for (name, path) in list_folder(folder) {
        if !matches!(entry_kind(&path, root), Some(EntryKind::Folder)) {
            continue;
        }
        let key = relative_key(&path, library_dir);
        let mut videos = Vec::new();
        collect_videos(&path, root, 3, &mut videos);
        // (season, episode) -> largest file.
        let mut best: BTreeMap<(i64, i64), (PathBuf, u64, i64, String)> = BTreeMap::new();
        for (file, size) in videos {
            let folder_season = file
                .strip_prefix(&path)
                .ok()
                .and_then(|relative| relative.parent())
                .and_then(|parent| parent.components().find_map(|part| season_from_folder(&part.as_os_str().to_string_lossy())));
            let Some((season, episode, last, hint)) = parse_episode(file_stem(&file), folder_season) else { continue };
            match best.get(&(season, episode)) {
                Some((_, existing, ..)) if *existing >= size => {}
                _ => {
                    best.insert((season, episode), (file, size, last, hint));
                }
            }
        }
        if best.is_empty() {
            continue;
        }
        let episodes = best
            .into_iter()
            .map(|((season, episode), (file, _, last, title_hint))| Episode {
                id: 0,
                added: added(&file),
                key: format!("{key}#S{season:02}E{episode:02}"),
                file,
                season,
                episode,
                last,
                title_hint,
            })
            .collect();
        shows.push(Show { offline: false, id: 0, key, name: sidecars::read(parse_name(&name), &path, root, None), episodes });
    }
    shows
}

/// First 6 bytes of SHA-256: stable, positive, below 2^48 (so it fits a
/// JavaScript safe integer). Zero is reserved for "no item".
fn hash_id(text: &str) -> i64 {
    let digest = Sha256::digest(text.as_bytes());
    let id = digest[..6].iter().fold(0i64, |id, byte| (id << 8) | i64::from(*byte));
    id.max(1)
}

const ID_MASK: i64 = (1 << 48) - 1;

/// Ids for a set of keys. A collision is resolved by giving the key that
/// sorts later the next free id, so the result only depends on the set.
fn assign_ids(keys: &[String], hash: impl Fn(&str) -> i64) -> HashMap<String, i64> {
    let mut sorted: Vec<&String> = keys.iter().collect();
    sorted.sort();
    sorted.dedup();
    let mut used = HashSet::new();
    let mut ids = HashMap::new();
    for key in sorted {
        let mut id = hash(key);
        while !used.insert(id) {
            id = ((id + 1) & ID_MASK).max(1);
        }
        ids.insert(key.clone(), id);
    }
    ids
}

fn assign_library_ids(mut library: Library) -> Library {
    let mut keys: Vec<String> = library.movies.iter().map(|movie| format!("movie:{}", movie.key)).collect();
    for show in &library.shows {
        keys.push(format!("show:{}", show.key));
        keys.extend(show.episodes.iter().map(|episode| format!("episode:{}", episode.key)));
    }
    let ids = assign_ids(&keys, hash_id);
    let id = |key: String| ids.get(&key).copied().unwrap_or(0);
    for movie in &mut library.movies {
        movie.id = id(format!("movie:{}", movie.key));
    }
    for show in &mut library.shows {
        show.id = id(format!("show:{}", show.key));
        for episode in &mut show.episodes {
            episode.id = id(format!("episode:{}", episode.key));
        }
    }
    library
}

// ---------------------------------------------------------------------------
// Persistent stores
// ---------------------------------------------------------------------------

fn now_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs()).unwrap_or(0)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct WatchEntry {
    #[serde(default)]
    position: f64,
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    watched: bool,
    #[serde(default)]
    updated_at: u64,
}

/// `library-watch.json`
#[derive(Debug, Default, Serialize, Deserialize)]
struct WatchFile {
    #[serde(default)]
    items: BTreeMap<String, WatchEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TitleEntry {
    fetched_at: u64,
    /// None: the source did not know the title (retried later).
    data: Option<TitleMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SeasonEntry {
    fetched_at: u64,
    episodes: Vec<EpisodeMetadata>,
}

/// `library-metadata.json`, keyed by kind + id (`movie:tmdb:603`,
/// `tv:tmdb:2190`, and `tv:tmdb:2190:s14` for seasons).
#[derive(Debug, Default, Serialize, Deserialize)]
struct MetadataFile {
    #[serde(default)]
    titles: BTreeMap<String, TitleEntry>,
    #[serde(default)]
    seasons: BTreeMap<String, SeasonEntry>,
}

#[derive(Default)]
struct MetadataCache {
    file: MetadataFile,
    /// Keys being fetched right now.
    pending: HashSet<String>,
}

fn load_json<T: Default + for<'de> Deserialize<'de>>(path: &Path) -> T {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            tracing::warn!(path = %path.display(), %error, "Ignoring an unreadable library file");
            T::default()
        }),
        Err(_) => T::default(),
    }
}

/// Like [`load_json`] for what nothing can fetch again: a damaged file comes
/// back from its last good copy.
fn load_kept<T: Default + for<'de> Deserialize<'de>>(path: &Path) -> T {
    platform::files::read_private(path, |bytes| serde_json::from_slice(bytes)).ok().flatten().unwrap_or_default()
}

fn metadata_key(kind: &str, tmdb: Option<&str>, imdb: Option<&str>) -> Option<String> {
    match (tmdb, imdb) {
        (Some(id), _) => Some(format!("{kind}:tmdb:{id}")),
        (None, Some(id)) => Some(format!("{kind}:imdb:{id}")),
        (None, None) => None,
    }
}

fn title_key(kind: &str, name: &ParsedName) -> Option<String> {
    metadata_key(kind, name.tmdb.as_deref(), name.imdb.as_deref()).or_else(|| {
        if !name.auto || name.title.is_empty() { return None; }
        Some(format!("{kind}:name:{}:{}",name.year?, name.title.to_lowercase()))
    })
}

/// A metadata lookup the library would like to have.
enum Want {
    Title { key: String, kind: &'static str, name: ParsedName },
    Season { key: String, tmdb: Option<String>, imdb: Option<String>, season: i64, episodes: Vec<i64> },
}

impl Want {
    fn title(kind: &'static str, name: &ParsedName) -> Option<Self> {
        let key = title_key(kind,name)?;
        Some(Self::Title { key, kind, name: name.clone() })
    }

    fn seasons(show: &Show, info: Option<&TitleMetadata>) -> Vec<Self> {
        let Some(show_key) = title_key("tv", &show.name) else {
            return Vec::new();
        };
        let tmdb = show.name.tmdb.clone().or_else(|| info?.tmdb_id.clone());
        let imdb = show.name.imdb.clone().or_else(|| info?.imdb_id.clone());
        if tmdb.is_none() && imdb.is_none() { return vec![]; }
        let mut seasons: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for episode in &show.episodes {
            seasons.entry(episode.season).or_default().push(episode.episode);
        }
        seasons
            .into_iter()
            .map(|(season, episodes)| Self::Season {
                key: format!("{show_key}:s{season}"),
                tmdb: tmdb.clone(),
                imdb: imdb.clone(),
                season,
                episodes,
            })
            .collect()
    }

    fn key(&self) -> &str {
        match self {
            Self::Title { key, .. } | Self::Season { key, .. } => key,
        }
    }
}

// ---------------------------------------------------------------------------
// Item JSON
// ---------------------------------------------------------------------------

/// Read access to the watch and metadata stores while building items.
struct View<'a> {
    watch: &'a WatchFile,
    metadata: &'a MetadataFile,
}

fn unique_id(name: &ParsedName, metadata: Option<&TitleMetadata>) -> Value {
    let mut unique = Map::new();
    let tmdb = name.tmdb.clone().or_else(|| metadata.and_then(|metadata| metadata.tmdb_id.clone()));
    let imdb = name.imdb.clone().or_else(|| metadata.and_then(|metadata| metadata.imdb_id.clone()));
    if let Some(tmdb) = tmdb.filter(|id| !id.is_empty()) {
        unique.insert("tmdb".into(), json!(tmdb));
    }
    if let Some(imdb) = imdb.filter(|id| !id.is_empty()) {
        unique.insert("imdb".into(), json!(imdb));
    }
    Value::Object(unique)
}

fn art(entries: &[(&str, &str)]) -> Value {
    Value::Object(
        entries.iter().filter(|(_, url)| !url.is_empty()).map(|(key, url)| ((*key).to_string(), json!(url))).collect(),
    )
}

fn display_title(name: &ParsedName, metadata: Option<&TitleMetadata>) -> String {
    metadata.map(|metadata| metadata.title.trim()).filter(|title| !title.is_empty()).unwrap_or(&name.title).to_string()
}

fn sort_title(item: &Value) -> String {
    let lower = item["title"].as_str().unwrap_or("").to_lowercase();
    ["the ", "a ", "an "].iter().find_map(|article| lower.strip_prefix(article)).unwrap_or(&lower).to_string()
}

impl View<'_> {
    fn title_metadata(&self, kind: &str, name: &ParsedName) -> Option<&TitleMetadata> {
        let by = |source: &str, id: &Option<String>| {
            let id = id.as_deref()?;
            self.metadata.titles.get(&format!("{kind}:{source}:{id}"))?.data.as_ref()
        };
        by("tmdb", &name.tmdb).or_else(|| by("imdb", &name.imdb))
            .or_else(||self.metadata.titles.get(&title_key(kind,name)?)?.data.as_ref())
    }

    fn episode_metadata(&self, show: &Show, episode: &Episode) -> Option<&EpisodeMetadata> {
        let show_key = title_key("tv", &show.name)?;
        let season = self.metadata.seasons.get(&format!("{show_key}:s{}", episode.season))?;
        season.episodes.iter().find(|entry| entry.episode == episode.episode)
    }

    fn watch_fields(&self, key: &str) -> (Value, Value, Value) {
        let entry = self.watch.items.get(key).cloned().unwrap_or_default();
        (
            num(entry.duration),
            json!(u8::from(entry.watched)),
            json!({ "position": num(entry.position), "total": num(entry.duration) }),
        )
    }

    fn movie_title(&self, movie: &Movie) -> String {
        display_title(&movie.name, self.title_metadata("movie", &movie.name))
    }

    fn movie(&self, movie: &Movie) -> Result<Value> {
        let metadata = self.title_metadata("movie", &movie.name);
        let title = display_title(&movie.name, metadata);
        let (runtime, playcount, resume) = self.watch_fields(&movie.key);
        let poster = metadata.map_or("", |metadata| metadata.poster_url.as_str());
        let fanart = metadata.map_or("", |metadata| metadata.backdrop_url.as_str());
        let local = &movie.name.local;
        let poster = local.url("movie", movie.id, "poster", poster);
        let fanart = local.url("movie", movie.id, "fanart", fanart);
        normalize_kodi_item(
            json!({
                "movieid": movie.id,
                "addedAt":movie.added,
                "lastPlayed":self.watch.items.get(&movie.key).map_or(0,|v|v.updated_at),
                "label": title,
                "title": title,
                "year": movie.name.year.or_else(|| metadata.and_then(|metadata| metadata.year)).unwrap_or(0),
                "genre": [],
                "plot": if local.plot.is_empty() { metadata.map_or("", |metadata| metadata.overview.as_str()) } else { &local.plot },
                "runtime": runtime,
                "playcount": playcount,
                "resume": resume,
                "art": art(&[("poster", &poster), ("fanart", &fanart)]),
                "offline": movie.offline,
                "uniqueid": unique_id(&movie.name, metadata),
            }),
            LibraryKind::Movies,
        )
    }

    fn show_title(&self, show: &Show) -> String {
        display_title(&show.name, self.title_metadata("tv", &show.name))
    }

    fn show(&self, show: &Show) -> Result<Value> {
        let metadata = self.title_metadata("tv", &show.name);
        let title = display_title(&show.name, metadata);
        let watched =
            show.episodes.iter().filter(|episode| self.watch.items.get(&episode.key).is_some_and(|entry| entry.watched)).count();
        let recent = show.episodes.iter().max_by_key(|e| e.added);
        let last = show
            .episodes
            .iter()
            .enumerate()
            .filter_map(|(i, e)| self.watch.items.get(&e.key).filter(|v| v.position > 0.0 || v.watched).map(|v| (i, v)))
            .max_by_key(|(i, v)| (v.updated_at, *i));
        let next = last.and_then(|(i, v)| {
            if v.position > 0.0 {
                show.episodes.get(i)
            } else {
                show.episodes.iter().skip(i + 1).find(|e| e.season > 0 && !self.watch.items.get(&e.key).is_some_and(|v| v.watched))
            }
        });
        let seasons: HashSet<i64> = show.episodes.iter().map(|episode| episode.season).collect();
        let poster = metadata.map_or("", |metadata| metadata.poster_url.as_str());
        let fanart = metadata.map_or("", |metadata| metadata.backdrop_url.as_str());
        let local = &show.name.local;
        let poster = local.url("tv", show.id, "poster", poster);
        let fanart = local.url("tv", show.id, "fanart", fanart);
        normalize_kodi_item(
            json!({
                "tvshowid": show.id,
                "addedAt": recent.map(|e|e.added),
                "recentEpisode":recent.and_then(|e|self.episode(show,e).ok()),
                "lastPlayed":last.map(|(_,v)|v.updated_at),
                "nextEpisode":next.and_then(|e|self.episode(show,e).ok()),
                "label": title,
                "title": title,
                "year": show.name.year.or_else(|| metadata.and_then(|metadata| metadata.year)).unwrap_or(0),
                "genre": [],
                "plot": if local.plot.is_empty() { metadata.map_or("", |metadata| metadata.overview.as_str()) } else { &local.plot },
                "playcount": u8::from(watched == show.episodes.len()),
                "art": art(&[("poster", &poster), ("fanart", &fanart)]),
                "season": seasons.len(),
                "episode": show.episodes.len(),
                "watchedepisodes": watched,
                "offline": show.offline,
                "uniqueid": unique_id(&show.name, metadata),
            }),
            LibraryKind::TvShows,
        )
    }

    fn episode_title(&self, show: &Show, episode: &Episode) -> String {
        self.episode_metadata(show, episode)
            .map(|metadata| metadata.title.trim())
            .filter(|title| !title.is_empty())
            .map(str::to_string)
            .or_else(|| (!episode.title_hint.is_empty()).then(|| episode.title_hint.clone()))
            .unwrap_or_else(|| format!("Episode {}", episode.episode))
    }

    fn episode(&self, show: &Show, episode: &Episode) -> Result<Value> {
        let show_metadata = self.title_metadata("tv", &show.name);
        let metadata = self.episode_metadata(show, episode);
        let title = self.episode_title(show, episode);
        let (runtime, playcount, resume) = self.watch_fields(&episode.key);
        let still = metadata.map_or("", |metadata| metadata.still_url.as_str());
        normalize_kodi_item(
            json!({
                "episodeid": episode.id,
                "label": title,
                "title": title,
                "plot": metadata.map_or("", |metadata| metadata.overview.as_str()),
                "runtime": runtime,
                "playcount": playcount,
                "resume": resume,
                "art": art(&[
                    ("thumb", still),
                    ("tvshow.poster", show_metadata.map_or("", |metadata| metadata.poster_url.as_str())),
                    ("tvshow.fanart", show_metadata.map_or("", |metadata| metadata.backdrop_url.as_str())),
                ]),
                "thumbnail": still,
                "season": episode.season,
                "episode": episode.episode,
                "showtitle": display_title(&show.name, show_metadata),
                "tvshowid": show.id,
                "offline": show.offline,
            }),
            LibraryKind::Episodes,
        )
    }

    /// The fields the catalog matchers in `kodi.rs` look at.
    fn match_item(&self, kind: &str, name: &ParsedName, offline: bool) -> Value {
        if offline {
            return Value::Null;
        }
        let metadata = self.title_metadata(kind, name);
        let mut item = json!({
            "uniqueid": unique_id(name, metadata),
            "title": name.title,
            "originaltitle": metadata.map_or("", |metadata| metadata.title.as_str()),
        });
        if let Some(year) = name.year.or_else(|| metadata.and_then(|metadata| metadata.year)) {
            item["year"] = json!(year);
        }
        item
    }
}

// ---------------------------------------------------------------------------
// LocalPlayer
// ---------------------------------------------------------------------------

/// The library item handed to the output.
struct Current {
    /// Watch-file key.
    key: String,
    item: LibraryNowPlaying,
    file: PathBuf,
    original_language: String,
    /// (show id, episode id) for episodes.
    episode: Option<(i64, i64)>,
    start: f64,
    started: Instant,
    /// The output's state is known to describe this item.
    settled: bool,
    position: f64,
    duration: f64,
    paused: bool,
    last_saved: Instant,
}

/// How long a request waits for an outdated library to be read again before
/// it answers with what is known. Reading a big or sleeping drive takes longer.
const SCAN_PATIENCE: Duration = Duration::from_millis(1500);

struct Inner {
    http: reqwest::Client,
    data_dir: PathBuf,
    library_dir: PathBuf,
    movies_folder: String,
    series_folder: String,
    output: Option<Arc<dyn VideoOutput>>,
    metadata_source: RwLock<Option<Arc<dyn MetadataSource>>>,
    cached: Mutex<Option<(Instant, Arc<Library>)>>,
    /// One disk walk at a time.
    scan: tokio::sync::Mutex<()>,
    // Lock order: `current`, then `watch`, then `metadata`.
    current: Mutex<Option<Current>>,
    watch: Mutex<WatchFile>,
    metadata: Mutex<MetadataCache>,
    watch_save: tokio::sync::Mutex<()>,
    metadata_save: tokio::sync::Mutex<()>,
    artwork: Mutex<artcache::ArtSync>,
}

/// The built-in player. See the module documentation.
pub struct LocalPlayer {
    inner: Arc<Inner>,
}

impl LocalPlayer {
    /// `data_dir` holds `library-watch.json` and `library-metadata.json`.
    pub fn new(http: reqwest::Client, data_dir: PathBuf, config: LocalConfig) -> Self {
        let watch = load_kept(&data_dir.join("library-watch.json"));
        let mut metadata = MetadataCache { file: load_json(&data_dir.join("library-metadata.json")), pending: HashSet::new() };
        // Older versions kept backdrops at the size of a poster.
        for data in metadata.file.titles.values_mut().filter_map(|entry| entry.data.as_mut()) {
            data.backdrop_url = data.backdrop_url.replacen("https://image.tmdb.org/t/p/w500/", "https://image.tmdb.org/t/p/w1280/", 1);
        }
        Self {
            inner: Arc::new(Inner {
                http,
                data_dir,
                library_dir: config.library_dir,
                movies_folder: config.movies_folder,
                series_folder: config.series_folder,
                output: config.output,
                metadata_source: RwLock::new(config.metadata),
                cached: Mutex::new(None),
                scan: tokio::sync::Mutex::new(()),
                current: Mutex::new(None),
                watch: Mutex::new(watch),
                metadata: Mutex::new(metadata),
                watch_save: tokio::sync::Mutex::new(()),
                metadata_save: tokio::sync::Mutex::new(()),
                artwork: Mutex::new(artcache::ArtSync::default()),
            }),
        }
    }

    pub fn set_metadata_source(&self, source: Arc<dyn MetadataSource>) {
        *self.inner.metadata_source.write() = Some(source);
    }

    pub(crate) fn preview_file(&self) -> Option<PathBuf> {
        let current = self.inner.current.lock();
        let item = current.as_ref()?;
        (item.settled && self.inner.output.as_ref()?.loaded(&item.file)).then(|| item.file.clone())
    }

    pub fn context(&self) -> Option<(Option<String>, String)> {
        let guard = self.inner.current.lock();
        let current = guard.as_ref()?;
        if !current.settled || !self.inner.output.as_ref()?.loaded(&current.file) {
            return None;
        }
        Some((current.episode.map(|(show, _)| format!("builtin:{show}")), current.original_language.clone()))
    }
    pub fn take_finished(&self) -> bool {
        self.inner.output.as_ref().is_some_and(|o| o.take_finished())
    }
    pub fn take_failure(&self) -> Option<String> {
        self.inner.output.as_ref()?.take_failure()
    }
    /// Only hand the analyser paths we would allow the player to open.
    pub(crate) async fn analysis_files(&self, episode: bool, id: i64) -> Option<(PathBuf, Option<PathBuf>)> {
        let library = self.inner.library().await.ok()?;
        let root = self.inner.library_dir.clone();
        tokio::task::spawn_blocking(move || {
            let resolve = |key: &str, file: &Path| library.playable_path(key, file, &root).ok();
            if !episode {
                let movie = library.movie(id)?;
                return Some((resolve(&movie.key, &movie.file)?, None));
            }
            let (show, current) = library.episode(id)?;
            let peer = show.episodes.iter()
                .filter(|e| e.season != 0 && e.season == current.season && e.id != id)
                .min_by_key(|e| e.episode.abs_diff(current.episode))
                .and_then(|e| resolve(&e.key, &e.file));
            let file = resolve(&current.key, &current.file)?;
            let peer = peer.filter(|other| other != &file);
            Some((file, peer))
        }).await.ok()?
    }

    pub async fn following(&self, id: i64) -> Option<Value> {
        let library = self.inner.library().await.ok()?;
        let (show, previous) = library.episode(id)?;
        let index = show.episodes.iter().position(|e| e.id == id)?;
        let next = show.episodes.get(index + 1)?;
        if show.offline
            || previous.season == 0
            || !((next.season == previous.season && next.episode == previous.numbers().end() + 1)
                || (next.season == previous.season + 1 && next.episode == 1))
        {
            return None;
        }
        self.inner.view(|view| view.episode(show, next).ok())
    }

    pub fn options(&self) -> Result<Value> {
        Ok(self.inner.output()?.options())
    }
    pub fn set_option(&self, option: OutputOption) -> Result<()> {
        self.inner.output()?.set_option(option)
    }
    pub fn speed(&self) -> f64 {
        self.inner.output.as_ref().map_or(1.0, |o| o.speed())
    }
    pub fn buffering(&self) -> bool {
        self.inner.output.as_ref().is_some_and(|o| o.buffering())
    }
    pub async fn flush(&self) {
        if let Some(output) = &self.inner.output {
            self.inner.observe(&output.state());
            self.inner.save_watch().await;
        }
    }

    /// Is there a video output (a screen) to play on?
    pub fn screen_attached(&self) -> bool {
        self.inner.output.is_some()
    }
}

impl Inner {
    fn output(&self) -> Result<&Arc<dyn VideoOutput>> {
        self.output.as_ref().ok_or_else(|| anyhow!(HEADLESS_ERROR))
    }

    async fn library(self: &Arc<Self>) -> Result<Arc<Library>> {
        let known = self.cached.lock().clone();
        if let Some((at, library)) = &known
            && at.elapsed() < library.ttl()
        {
            return Ok(library.clone());
        }
        // The walk goes on when nobody waits for it any more.
        let asked = Instant::now();
        let inner = self.clone();
        let walk = tokio::spawn(async move { inner.walk(asked).await });
        let Some((_, known)) = known else { return walk.await? };
        match tokio::time::timeout(SCAN_PATIENCE, walk).await {
            Ok(library) => library?,
            Err(_) => Ok(known),
        }
    }

    /// Coalesces concurrent movie, series and catalog requests into one disk walk.
    async fn walk(self: &Arc<Self>, asked: Instant) -> Result<Arc<Library>> {
        let _single = self.scan.lock().await;
        if let Some((at, library)) = &*self.cached.lock()
            && (*at >= asked || at.elapsed() < library.ttl())
        {
            return Ok(library.clone());
        }
        // Counts from the start: what changes during the walk may be missed.
        let started = Instant::now();
        let inner = self.clone();
        let library = tokio::task::spawn_blocking(move || inner.scan_folders())
            .await
            .map_err(|_| anyhow!("Unable to read the library folder."))??;
        let library = Arc::new(library);
        *self.cached.lock() = Some((started, library.clone()));
        Ok(library)
    }

    /// Build JSON with the watch and metadata stores locked (no awaits).
    fn view<T>(&self, build: impl FnOnce(&View<'_>) -> T) -> T {
        let watch = self.watch.lock();
        let metadata = self.metadata.lock();
        build(&View { watch: &watch, metadata: &metadata.file })
    }

    // --- metadata -----------------------------------------------------------

    /// Fetch missing metadata in the background. Never blocks or fails.
    fn request_metadata(self: &Arc<Self>, wants: Vec<Want>) {
        let Some(source) = self.metadata_source.read().clone() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let now = now_seconds();
        let due = |fetched_at: u64| now.saturating_sub(fetched_at) >= METADATA_RETRY_SECONDS;
        let wants: Vec<Want> = {
            let mut cache = self.metadata.lock();
            let mut needed = Vec::new();
            for want in wants {
                if cache.pending.contains(want.key()) {
                    continue;
                }
                let stale = match &want {
                    Want::Title { key, .. } => match cache.file.titles.get(key) {
                        None => true,
                        Some(entry) => entry.data.is_none() && due(entry.fetched_at),
                    },
                    Want::Season { key, episodes, .. } => match cache.file.seasons.get(key) {
                        None => true,
                        Some(entry) => {
                            let incomplete = episodes
                                .iter()
                                .any(|number| !entry.episodes.iter().any(|known| known.episode == *number));
                            incomplete && due(entry.fetched_at)
                        }
                    },
                };
                if stale {
                    cache.pending.insert(want.key().to_string());
                    needed.push(want);
                }
            }
            needed
        };
        if wants.is_empty() {
            return;
        }
        let inner = self.clone();
        runtime.spawn(async move {
            let mut lookups = futures::stream::iter(wants.into_iter().map(|want| inner.look_up(source.as_ref(), want))).buffer_unordered(METADATA_LOOKUPS);
            // A first import takes minutes. Keep what is there in case it is cut short.
            let mut saved = Instant::now();
            while lookups.next().await.is_some() {
                if saved.elapsed() >= METADATA_SAVE_INTERVAL {
                    inner.save_metadata().await;
                    inner.request_artwork();
                    saved = Instant::now();
                }
            }
            drop(lookups);
            inner.save_metadata().await;
            inner.request_artwork();
        });
    }

    async fn look_up(&self, source: &dyn MetadataSource, want: Want) {
        match want {
            Want::Title { key, kind, name } => {
                let lookup = async {
                    if name.tmdb.is_none() && name.imdb.is_none() {
                        source.identify(kind, &name.title, name.year?).await
                    } else {
                        source.lookup(kind, name.tmdb.as_deref(), name.imdb.as_deref()).await
                    }
                };
                let data = tokio::time::timeout(METADATA_TIMEOUT, lookup).await.ok().flatten();
                let mut cache = self.metadata.lock();
                cache.pending.remove(&key);
                cache.file.titles.insert(key, TitleEntry { fetched_at: now_seconds(), data });
            }
            Want::Season { key, tmdb, imdb, season, .. } => {
                let lookup = source.season(tmdb.as_deref(), imdb.as_deref(), season);
                let episodes = tokio::time::timeout(METADATA_TIMEOUT, lookup).await.unwrap_or_default();
                let mut cache = self.metadata.lock();
                cache.pending.remove(&key);
                match cache.file.seasons.get_mut(&key) {
                    // A lookup that failed must not wipe the names already known.
                    Some(known) if episodes.is_empty() => known.fetched_at = now_seconds(),
                    _ => {
                        cache.file.seasons.insert(key, SeasonEntry { fetched_at: now_seconds(), episodes });
                    }
                }
            }
        }
    }

    async fn save_metadata(&self) {
        let _order = self.metadata_save.lock().await;
        let serialized = serde_json::to_vec_pretty(&self.metadata.lock().file).unwrap_or_default();
        let path = self.data_dir.join("library-metadata.json");
        let written = tokio::task::spawn_blocking(move || platform::files::write_private(&path, &serialized)).await;
        if let Ok(Err(error)) = written {
            tracing::warn!(%error, "Unable to save library metadata");
        }
    }

    // --- watch state ----------------------------------------------------------

    async fn save_watch(&self) {
        let _order = self.watch_save.lock().await;
        let serialized = serde_json::to_vec_pretty(&*self.watch.lock()).unwrap_or_default();
        let path = self.data_dir.join("library-watch.json");
        let written = tokio::task::spawn_blocking(move || platform::files::write_private(&path, &serialized)).await;
        if let Ok(Err(error)) = written {
            tracing::warn!(%error, "Unable to save library watch state");
        }
    }

    /// Record an observed position. `ended`: playback stopped here.
    fn record(&self, key: &str, position: f64, duration: f64, ended: bool) {
        let position = if position.is_finite() { position.max(0.0) } else { 0.0 };
        let duration = if duration.is_finite() { duration.max(0.0) } else { 0.0 };
        let mut watch = self.watch.lock();
        let entry = watch.items.entry(key.to_string()).or_default();
        if duration > 0.0 {
            entry.duration = duration;
        }
        let finished = duration > 60.0 && (position >= duration * 0.9 || (ended && duration - position <= 30.0));
        if finished {
            entry.watched = true;
            entry.position = 0.0;
        } else {
            entry.position = if position >= MIN_RESUME_SECONDS { position } else { 0.0 };
        }
        entry.updated_at = now_seconds();
    }

    /// Fold one output state into the current item. Returns the item to
    /// report and whether the watch file should be written now.
    fn observe(&self, state: &OutputState) -> (Option<LibraryNowPlaying>, bool) {
        let mut guard = self.current.lock();
        let Some(current) = guard.as_mut() else { return (None, false) };
        let age = current.started.elapsed();
        if !state.active && age < SETTLE_AFTER {
            // Still loading (or between two videos): not an ending.
            current.settled = false;
            return (None, false);
        }
        // A slow drive or a drive that wakes up: the output has nothing to
        // report yet, and that must not count as being at the beginning.
        let loading = state.duration <= 0.0 && state.position <= 0.0;
        if state.active && loading && (current.start > 0.0 || current.position > 0.0) {
            return (Some(current.item.clone()), false);
        }
        if !current.settled {
            let near_start = (state.position - current.start).abs() <= SETTLE_WINDOW_SECONDS;
            if state.active && (near_start || (age >= SETTLE_AFTER && state.position > 0.0)) {
                current.settled = true;
            } else if !state.active && age >= START_GRACE {
                *guard = None;
                return (None, false);
            } else {
                // Probably still the previous video: report, do not record.
                return (state.active.then(|| current.item.clone()), false);
            }
        }
        if state.active {
            let pause_changed = current.paused != state.paused;
            current.paused = state.paused;
            current.position = state.position;
            current.duration = state.duration;
            self.record(&current.key, state.position, state.duration, false);
            let save = pause_changed || current.last_saved.elapsed() >= WATCH_SAVE_INTERVAL;
            if save {
                current.last_saved = Instant::now();
            }
            (Some(current.item.clone()), save)
        } else {
            // The output finished (or was closed) on its own.
            self.record(&current.key, current.position, current.duration, true);
            *guard = None;
            (None, true)
        }
    }

    /// Forget the current item, recording where it was. Returns whether
    /// the watch file changed.
    fn finish_current(&self, state: &OutputState, ended: bool) -> bool {
        let Some(current) = self.current.lock().take() else { return false };
        if !current.settled {
            return false;
        }
        let (position, duration) =
            if state.active && state.duration > 0.0 { (state.position, state.duration) } else { (current.position, current.duration) };
        self.record(&current.key, position, duration, ended);
        true
    }

    async fn play_item(self: &Arc<Self>, kind: LibraryKind, id: i64, resume: bool) -> Result<()> {
        let output = self.output()?.clone();
        let library = self.library().await?;
        let unknown = || anyhow!("Unknown library item.");
        let (key, file, title, item, episode, original_language) = match kind {
            LibraryKind::Movies => {
                let movie = library.movie(id).ok_or_else(unknown)?;
                self.view(|view| {
                    let metadata = view.title_metadata("movie", &movie.name);
                    let title = view.movie_title(movie);
                    let poster = metadata.map_or("", |metadata| metadata.poster_url.as_str());
                    let backdrop = metadata.map_or("", |metadata| metadata.backdrop_url.as_str());
                    let item = LibraryNowPlaying {
                        series_id: None,
                        id: json!(movie.id),
                        media_type: "movie".into(),
                        title: title.clone(),
                        subtitle: "Library".into(),
                        thumbnail: if backdrop.is_empty() { poster } else { backdrop }.to_string(),
                        poster: poster.to_string(),
                    };
                    (
                        movie.key.clone(),
                        movie.file.clone(),
                        title,
                        item,
                        None,
                        metadata.map(|m| m.original_language.clone()).unwrap_or_default(),
                    )
                })
            }
            LibraryKind::Episodes => {
                let (show, episode) = library.episode(id).ok_or_else(unknown)?;
                self.view(|view| {
                    let show_metadata = view.title_metadata("tv", &show.name);
                    let still = view.episode_metadata(show, episode).map_or("", |metadata| metadata.still_url.as_str());
                    let poster = show_metadata.map_or("", |metadata| metadata.poster_url.as_str());
                    let backdrop = show_metadata.map_or("", |metadata| metadata.backdrop_url.as_str());
                    let first = |candidates: [&str; 3]| {
                        candidates.into_iter().find(|candidate| !candidate.is_empty()).unwrap_or("").to_string()
                    };
                    let episode_title = view.episode_title(show, episode);
                    let subtitle = format!("{} · S{} E{}", view.show_title(show), episode.season, episode.episode);
                    let item = LibraryNowPlaying {
                        series_id: Some(show.id),
                        id: json!(episode.id),
                        media_type: "episode".into(),
                        title: episode_title.clone(),
                        subtitle: subtitle.clone(),
                        thumbnail: first([backdrop, still, poster]),
                        poster: first([poster, still, ""]),
                    };
                    let title = format!("{subtitle} · {episode_title}");
                    (
                        episode.key.clone(),
                        episode.file.clone(),
                        title,
                        item,
                        Some((show.id, episode.id)),
                        show_metadata.map(|m| m.original_language.clone()).unwrap_or_default(),
                    )
                })
            }
            LibraryKind::TvShows => return Err(unknown()),
        };
        let managed = self.library_dir.clone();
        let watch_key = key.clone();
        let file = tokio::task::spawn_blocking(move || library.playable_path(&watch_key, &file, &managed)).await??;
        let changed = self.finish_current(&output.state(), false);
        let start = if resume { self.watch.lock().items.get(&key).map_or(0.0, |entry| entry.position) } else { 0.0 };
        let played = output.play(&file.to_string_lossy(), Some(&title), start);
        if played.is_ok() {
            let now = Instant::now();
            *self.current.lock() = Some(Current {
                key,
                item,
                file,
                original_language,
                episode,
                start,
                started: now,
                settled: false,
                position: start,
                duration: 0.0,
                paused: false,
                last_saved: now,
            });
        }
        if changed {
            self.save_watch().await;
        }
        played
    }

    // --- catalog matching -----------------------------------------------------

    fn movie_match_items(&self, library: &Library) -> Vec<Value> {
        self.view(|view| library.movies.iter().map(|movie| view.match_item("movie", &movie.name, movie.offline)).collect())
    }

    fn show_match_items(&self, library: &Library) -> Vec<Value> {
        self.view(|view| library.shows.iter().map(|show| view.match_item("tv", &show.name, show.offline)).collect())
    }
}

fn catalog_source(media: &Value) -> Option<&str> {
    media["source"].as_str().filter(|source| matches!(*source, "tmdb" | "imdb"))
}

#[async_trait]
impl Player for LocalPlayer {
    fn name(&self) -> &'static str {
        SOURCE_NAME
    }

    async fn ping(&self) -> Result<()> {
        Ok(())
    }

    async fn play_url(&self, url: &str) -> Result<()> {
        self.play_stream(url, None, 0., None).await
    }

    fn separate_audio(&self) -> bool {
        true
    }

    async fn play_stream(&self, url: &str, audio_url: Option<&str>, start: f64, title: Option<&str>) -> Result<()> {
        let inner = &self.inner;
        let output = inner.output()?;
        let changed = inner.finish_current(&output.state(), false);
        let played = match audio_url {
            Some(audio) => output.play_with_audio(url, audio, start, title),
            None => output.play(url, title, start),
        };
        if changed {
            inner.save_watch().await;
        }
        played
    }

    async fn play_library_item(&self, kind: LibraryKind, id: i64, resume: bool) -> Result<()> {
        self.inner.play_item(kind, id, resume).await
    }

    async fn play_pause(&self) -> Result<()> {
        let output = self.inner.output()?;
        let state = output.state();
        if state.active {
            output.set_paused(!state.paused)?;
        }
        Ok(())
    }

    async fn seek(&self, seconds: f64) -> Result<()> {
        let output = self.inner.output()?;
        if output.state().active {
            output.seek_to(if seconds.is_finite() { seconds.max(0.0) } else { 0.0 })?;
        }
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        let inner = &self.inner;
        let output = inner.output()?;
        let changed = inner.finish_current(&output.state(), true);
        let stopped = output.stop();
        if changed {
            inner.save_watch().await;
        }
        stopped
    }

    async fn skip(&self, direction: SkipDirection) -> Result<()> {
        let inner = &self.inner;
        inner.output()?;
        let Some((show_id, episode_id)) = inner.current.lock().as_ref().and_then(|current| current.episode) else {
            return Ok(());
        };
        let library = inner.library().await?;
        let Some(show) = library.show(show_id) else { return Ok(()) };
        let Some(index) = show.episodes.iter().position(|episode| episode.id == episode_id) else { return Ok(()) };
        let neighbour = match direction {
            SkipDirection::Next => show.episodes.get(index + 1),
            SkipDirection::Previous => index.checked_sub(1).and_then(|index| show.episodes.get(index)),
        };
        match neighbour {
            Some(episode) => inner.play_item(LibraryKind::Episodes, episode.id, false).await,
            None => Ok(()),
        }
    }

    async fn set_volume(&self, volume: f64) -> Result<()> {
        let clamped = if volume.is_finite() { volume.clamp(0.0, 100.0) } else { 0.0 };
        self.inner.output()?.set_volume(clamped)
    }

    /// There are no menus to move through, so the remote's pad controls playback:
    /// up and down change the volume, left and right skip ten seconds, the centre pauses.
    async fn input(&self, action: InputAction) -> Result<()> {
        let output = self.inner.output()?;
        let state = output.state();
        let volume = if state.volume.is_finite() { state.volume } else { 100.0 };
        match action {
            InputAction::Up => output.set_volume((volume + 5.0).clamp(0.0, 100.0)),
            InputAction::Down => output.set_volume((volume - 5.0).clamp(0.0, 100.0)),
            InputAction::Left if state.active => output.seek_to((state.position - 10.0).max(0.0)),
            InputAction::Right if state.active => output.seek_to(state.position + 10.0),
            InputAction::Select if state.active => output.set_paused(!state.paused),
            _ => Ok(()),
        }
    }

    async fn send_text(&self, _text: &str) -> Result<()> {
        Ok(())
    }

    async fn playback_state(&self) -> Result<PlaybackState> {
        let inner = &self.inner;
        let Some(output) = &inner.output else { return Ok(PlaybackState::default()) };
        let state = output.state();
        let (library_item, save) = inner.observe(&state);
        if save {
            inner.save_watch().await;
        }
        Ok(PlaybackState {
            volume: state.volume.is_finite().then(|| state.volume.clamp(0.0, 100.0)),
            active: state.active.then_some(ActivePlayback {
                position: state.position,
                duration: state.duration,
                paused: state.paused,
                library_item,
            }),
        })
    }

    async fn library_movies(&self) -> Result<Vec<Value>> {
        let inner = &self.inner;
        let library = inner.library().await?;
        let mut items: Vec<Value> =
            inner.view(|view| library.movies.iter().filter_map(|movie| view.movie(movie).ok()).collect());
        items.sort_by_cached_key(sort_title);
        inner.request_artwork();
        inner.request_metadata(library.movies.iter().filter_map(|movie| Want::title("movie", &movie.name)).collect());
        Ok(items)
    }

    async fn library_tvshows(&self) -> Result<Vec<Value>> {
        let inner = &self.inner;
        let library = inner.library().await?;
        let mut items: Vec<Value> =
            inner.view(|view| library.shows.iter().filter_map(|show| view.show(show).ok()).collect());
        items.sort_by_cached_key(sort_title);
        inner.request_artwork();
        inner.request_metadata(library.shows.iter().filter_map(|show| Want::title("tv", &show.name)).collect());
        Ok(items)
    }

    async fn library_episodes(&self, tvshow_id: i64) -> Result<Vec<Value>> {
        let inner = &self.inner;
        let library = inner.library().await?;
        let show = library.show(tvshow_id).ok_or_else(|| anyhow!("Unknown library item."))?;
        let episodes =
            inner.view(|view| show.episodes.iter().filter_map(|episode| view.episode(show, episode).ok()).collect());
        let mut wants: Vec<Want> = Want::title("tv", &show.name).into_iter().collect();
        wants.extend(inner.view(|v| Want::seasons(show,v.title_metadata("tv",&show.name))));
        inner.request_artwork();
        inner.request_metadata(wants);
        Ok(episodes)
    }

    async fn movie_details(&self, id: i64) -> Result<Value> {
        let inner = &self.inner;
        let library = inner.library().await?;
        let movie = library.movie(id).ok_or_else(|| anyhow!("Unknown library item."))?;
        inner.request_metadata(Want::title("movie", &movie.name).into_iter().collect());
        inner.view(|view| view.movie(movie))
    }

    async fn tvshow_details(&self, id: i64) -> Result<Value> {
        let episodes = self.library_episodes(id).await?;
        let inner = &self.inner;
        let library = inner.library().await?;
        let show = library.show(id).ok_or_else(|| anyhow!("Unknown library item."))?;
        let mut details = inner.view(|view| view.show(show))?;
        details["episodes"] = Value::Array(episodes);
        Ok(details)
    }

    async fn scan_library(&self) -> Result<()> {
        self.inner.cached.lock().take();
        self.inner.library().await?;
        Ok(())
    }

    async fn set_watched(&self, kind: LibraryKind, id: i64, watched: bool) -> Result<()> {
        let inner = &self.inner;
        let library = inner.library().await?;
        let unknown = || anyhow!("Unknown library item.");
        let keys: Vec<&str> = match kind {
            LibraryKind::Movies => vec![library.movie(id).ok_or_else(unknown)?.key.as_str()],
            LibraryKind::Episodes => vec![library.episode(id).ok_or_else(unknown)?.1.key.as_str()],
            LibraryKind::TvShows => {
                library.show(id).ok_or_else(unknown)?.episodes.iter().map(|episode| episode.key.as_str()).collect()
            }
        };
        {
            let mut watch = inner.watch.lock();
            for key in keys {
                let entry = watch.items.entry(key.to_string()).or_default();
                entry.watched = watched;
                if watched {
                    entry.position = 0.0;
                }
                entry.updated_at = now_seconds();
            }
        }
        inner.save_watch().await;
        Ok(())
    }

    async fn fetch_image(&self, source: &str) -> Result<PlayerImage> {
        if let Some(key) = source.strip_prefix("lichtsaal-art:") {
            let library = self.inner.library().await?;
            let managed = self.inner.library_dir.clone();
            let key = key.to_owned();
            return tokio::task::spawn_blocking(move || sidecars::image(&library,&key,&managed)).await?;
        }
        let url = Url::parse(source).ok().filter(|url| url.scheme() == "https" && url.has_host());
        let url = url.ok_or_else(|| anyhow!("Artwork not found."))?;
        // Library artwork kept on disk works offline and saves a round trip.
        let dir = artcache::folder(&self.inner.data_dir);
        let key = url.to_string();
        if let Ok(Some(image)) = tokio::task::spawn_blocking(move || artcache::read(&dir, &key)).await {
            return Ok(image);
        }
        download_image(&self.inner.http, url).await
    }

    async fn availability(&self, task: &Value) -> Result<Availability> {
        let media = &task["media"];
        let scope = &task["scope"];
        let relative_paths: Vec<String> = task["relativePaths"]
            .as_array()
            .map(|paths| paths.iter().filter(|path| !path.is_null()).map(js_string).collect())
            .unwrap_or_default();
        let media_type = media["type"].as_str().unwrap_or("");
        let (Some(source), true, true, true) = (
            catalog_source(media),
            matches!(media_type, "movie" | "tv"),
            js_truthy(media.get("id")),
            js_truthy(scope.get("kind")),
        ) else {
            bail!("Invalid availability task.");
        };
        // For the title + year fallback (both optional in a task).
        let catalog = json!({
            "media": media,
            "title": task.get("title").or_else(|| media.get("title")),
            "year": task.get("year").or_else(|| media.get("year")),
        });
        let matches_title = |item: &Value| {
            unique_id_matches_source(item, source, &media["id"]) || kodi_catalog_item_matches(item, &catalog)
        };
        let inner = &self.inner;
        let library = inner.library().await?;
        let unavailable = Availability { available: false, item_type: String::new(), item_id: 0 };

        // Relative import hints only describe managed files. Never compare a
        // remote hint against the absolute path of a Mac or network folder.
        let matches_import = |file: &Path, paths: &[String]| {
            file.strip_prefix(&inner.library_dir).is_ok_and(|relative| {
                kodi_path_matches(&format!("/{}", relative.display()), paths)
            })
        };
        if media_type == "movie" {
            let items = inner.movie_match_items(&library);
            let found = library.movies.iter().zip(&items).find(|(movie, item)| {
                !movie.offline && (matches_title(item) || matches_import(&movie.file, &relative_paths))
            });
            return Ok(match found {
                Some((movie, _)) => Availability { available: true, item_type: "movie".into(), item_id: movie.id },
                None => unavailable,
            });
        }

        let items = inner.show_match_items(&library);
        let show = library.shows.iter().zip(&items).find(|(show, item)| !show.offline && matches_title(item)).map(|(show, _)| show);
        // Without a matching show only the imported file paths can prove
        // that the episodes are there.
        let candidates: Vec<&Episode> = match show {
            Some(show) => show.episodes.iter().collect(),
            None if relative_paths.is_empty() => Vec::new(),
            None => library.shows.iter().filter(|s| !s.offline).flat_map(|show| &show.episodes).collect(),
        };
        let wanted = |value: i64, key: &str| same_number(Some(&json!(value)), scope.get(key));
        let matching: Vec<&Episode> = match scope["kind"].as_str() {
            Some("episode") => candidates
                .into_iter()
                .filter(|episode| wanted(episode.season, "season") && episode.numbers().any(|number| wanted(number, "episode")))
                .collect(),
            Some("season") => candidates.into_iter().filter(|episode| wanted(episode.season, "season")).collect(),
            _ => Vec::new(),
        };
        let paths_visible = relative_paths.iter().all(|relative_path| {
            matching
                .iter()
                .any(|episode| matches_import(&episode.file, std::slice::from_ref(relative_path)))
        });
        Ok(match matching.first() {
            Some(first) if paths_visible => {
                Availability { available: true, item_type: "episode".into(), item_id: first.id }
            }
            _ => unavailable,
        })
    }

    async fn enrich_catalog(&self, payload: &mut Value) -> Result<()> {
        let inner = &self.inner;
        let is_tv = payload["media"]["type"] == "tv";

        if is_tv && payload["seasons"].is_array() {
            let library = inner.library().await?;
            let items = inner.show_match_items(&library);
            let show = library
                .shows
                .iter()
                .zip(&items)
                .find(|(_, item)| kodi_catalog_item_matches(item, payload))
                .map(|(show, _)| show);
            payload["inLibrary"] = json!(show.is_some());
            let Some(show) = show else { return Ok(()) };
            let mut counts: HashMap<String, u64> = HashMap::new();
            for episode in &show.episodes {
                *counts.entry(season_episode_key(Some(&json!(episode.season)), None)).or_default() += episode.numbers().count() as u64;
            }
            if let Some(seasons) = payload["seasons"].as_array_mut() {
                for season in seasons.iter_mut().filter(|season| season.is_object()) {
                    let expected = season.get("episodeCount").map(js_number).unwrap_or(f64::NAN);
                    let have = counts.get(&season_episode_key(season.get("number"), None)).copied().unwrap_or(0);
                    season["inLibrary"] = json!(expected > 0.0 && have as f64 >= expected);
                }
            }
            return Ok(());
        }

        if is_tv && payload["episodes"].is_array() {
            let Some(source) = catalog_source(&payload["media"]) else { return Ok(()) };
            let library = inner.library().await?;
            let items = inner.show_match_items(&library);
            let show = library
                .shows
                .iter()
                .zip(&items)
                .find(|(_, item)| unique_id_matches_source(item, source, &payload["media"]["id"]))
                .map(|(show, _)| show);
            let Some(show) = show else { return Ok(()) };
            let available: HashSet<String> = show
                .episodes
                .iter()
                .flat_map(|episode| episode.numbers().map(move |number| (episode.season, number)))
                .map(|(season, number)| season_episode_key(Some(&json!(season)), Some(&json!(number))))
                .collect();
            let season_number = payload.get("number").cloned();
            if let Some(episodes) = payload["episodes"].as_array_mut() {
                for episode in episodes.iter_mut().filter(|episode| episode.is_object()) {
                    let key = season_episode_key(season_number.as_ref(), episode.get("number"));
                    episode["inLibrary"] = json!(available.contains(&key));
                }
            }
            return Ok(());
        }

        let single = !payload["items"].is_array() && payload.get("media").is_some_and(|media| js_truthy(Some(media)));
        if !single && payload["items"].as_array().is_none_or(Vec::is_empty) {
            return Ok(());
        }
        let library = inner.library().await?;
        let movies = inner.movie_match_items(&library);
        let shows = inner.show_match_items(&library);
        let annotate = |item: &mut Value| {
            if !item.is_object() || catalog_source(&item["media"]).is_none() {
                return;
            }
            let pool = match item["media"]["type"].as_str() {
                Some("movie") => &movies,
                Some("tv") => &shows,
                _ => return,
            };
            let in_library = pool.iter().any(|library_item| kodi_catalog_item_matches(library_item, item));
            item["inLibrary"] = json!(in_library);
        };
        if single {
            annotate(payload);
        } else if let Some(items) = payload["items"].as_array_mut() {
            items.iter_mut().for_each(annotate);
        }
        Ok(())
    }
}

/// Fetch artwork: images only, at most `IMAGE_MAX_BYTES`.
async fn download_image(http: &reqwest::Client, url: Url) -> Result<PlayerImage> {
    let failed = |_| anyhow!("Unable to load the artwork.");
    let mut response = http.get(url).timeout(IMAGE_TIMEOUT).send().await.map_err(failed)?;
    if !response.status().is_success() {
        bail!("Artwork returned HTTP {}.", response.status().as_u16());
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !content_type.to_ascii_lowercase().starts_with("image/") {
        bail!("Artwork is not an image.");
    }
    let too_large = || anyhow!("Artwork is too large.");
    if response.content_length().is_some_and(|length| length > IMAGE_MAX_BYTES as u64) {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if bytes.len() + chunk.len() > IMAGE_MAX_BYTES {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(PlayerImage { content_type, bytes: Bytes::from(bytes) })
}

// ---------------------------------------------------------------------------
// SwitchPlayer
// ---------------------------------------------------------------------------

/// One [`Player`] that forwards every call to the built-in player or to
/// Kodi, according to the saved choice.
pub(crate) struct SwitchPlayer {
    local: Arc<LocalPlayer>,
    kodi: Arc<KodiPlayer>,
    use_kodi: AtomicBool,
}

impl SwitchPlayer {
    pub fn new(local: Arc<LocalPlayer>, kodi: Arc<KodiPlayer>, choice: PlayerChoice) -> Self {
        Self { local, kodi, use_kodi: AtomicBool::new(choice == PlayerChoice::Kodi) }
    }

    pub fn local(&self) -> &Arc<LocalPlayer> {
        &self.local
    }

    pub fn choice(&self) -> PlayerChoice {
        if self.use_kodi.load(Ordering::SeqCst) { PlayerChoice::Kodi } else { PlayerChoice::Builtin }
    }

    pub fn set_choice(&self, choice: PlayerChoice) {
        self.use_kodi.store(choice == PlayerChoice::Kodi, Ordering::SeqCst);
    }

    fn active(&self) -> &dyn Player {
        match self.choice() {
            PlayerChoice::Kodi => &*self.kodi,
            PlayerChoice::Builtin => &*self.local,
        }
    }
}

#[async_trait]
impl Player for SwitchPlayer {
    fn name(&self) -> &'static str {
        self.active().name()
    }

    async fn ping(&self) -> Result<()> {
        self.active().ping().await
    }

    async fn play_url(&self, url: &str) -> Result<()> {
        self.active().play_url(url).await
    }

    fn separate_audio(&self) -> bool {
        self.active().separate_audio()
    }

    async fn play_stream(&self, url: &str, audio_url: Option<&str>, start: f64, title: Option<&str>) -> Result<()> {
        self.active().play_stream(url, audio_url, start, title).await
    }

    async fn play_library_item(&self, kind: LibraryKind, id: i64, resume: bool) -> Result<()> {
        self.active().play_library_item(kind, id, resume).await
    }

    async fn play_pause(&self) -> Result<()> {
        self.active().play_pause().await
    }

    async fn seek(&self, seconds: f64) -> Result<()> {
        self.active().seek(seconds).await
    }

    async fn stop(&self) -> Result<()> {
        self.active().stop().await
    }

    async fn skip(&self, direction: SkipDirection) -> Result<()> {
        self.active().skip(direction).await
    }

    async fn set_volume(&self, volume: f64) -> Result<()> {
        self.active().set_volume(volume).await
    }

    async fn input(&self, action: InputAction) -> Result<()> {
        self.active().input(action).await
    }

    async fn send_text(&self, text: &str) -> Result<()> {
        self.active().send_text(text).await
    }

    async fn playback_state(&self) -> Result<PlaybackState> {
        self.active().playback_state().await
    }

    async fn library_movies(&self) -> Result<Vec<Value>> {
        self.active().library_movies().await
    }

    async fn library_tvshows(&self) -> Result<Vec<Value>> {
        self.active().library_tvshows().await
    }

    async fn library_episodes(&self, tvshow_id: i64) -> Result<Vec<Value>> {
        self.active().library_episodes(tvshow_id).await
    }

    async fn movie_details(&self, id: i64) -> Result<Value> {
        self.active().movie_details(id).await
    }

    async fn tvshow_details(&self, id: i64) -> Result<Value> {
        self.active().tvshow_details(id).await
    }

    async fn scan_library(&self) -> Result<()> {
        self.active().scan_library().await
    }

    async fn set_watched(&self, kind: LibraryKind, id: i64, watched: bool) -> Result<()> {
        self.active().set_watched(kind, id, watched).await
    }

    async fn fetch_image(&self, source: &str) -> Result<PlayerImage> {
        self.active().fetch_image(source).await
    }

    async fn availability(&self, task: &Value) -> Result<Availability> {
        self.active().availability(task).await
    }

    async fn enrich_catalog(&self, payload: &mut Value) -> Result<()> {
        self.active().enrich_catalog(payload).await
    }
}

#[cfg(test)]
#[path = "local_tests.rs"]
mod tests;
