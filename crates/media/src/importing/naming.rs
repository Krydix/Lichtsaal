//! Library folder and file names for imported media.
//!
//! Movies:  `<Movies>/<Title (Year) {id}>/<Title (Year) {id} [quality]>.ext`
//! Shows:   `<TV Shows>/<Title (Year) {id}>/Season NN/<Title - SNNENN - Episode NN [quality]>.ext`
//!
//! `{id}` is `{tmdb=ID}` when the request's TMDB id is known and
//! `{imdb=ttID}` otherwise, the folder tags Kodi's scrapers understand.

use std::{collections::HashMap, sync::LazyLock};

use regex::Regex;

use crate::app::{DownloadFile, MediaRequest, ParsedRelease, ReleaseCandidate, ScopeKind};

static WINDOWS_RESERVED_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\..*)?$").expect("static regex is valid"));

const VIDEO_EXTENSIONS: [&str; 7] = ["mkv", "mp4", "avi", "m4v", "ts", "mov", "wmv"];

/// The `{tmdb=…}` / `{imdb=…}` tag of a request.
pub(crate) fn identity_tag(request: &MediaRequest) -> String {
    match (request.tmdb_id(), request.imdb_id()) {
        (Some(tmdb), _) => format!("{{tmdb={}}}", safe_segment(tmdb)),
        (None, Some(imdb)) => format!("{{imdb={}}}", safe_segment(imdb)),
        (None, None) => format!("{{{}={}}}", safe_segment(&request.media.source), safe_segment(&request.media.id)),
    }
}

/// Library-relative destination of every selected file, keyed by download
/// file id.
pub(crate) fn library_relative_paths(
    request: &MediaRequest,
    candidate: &ReleaseCandidate,
    files: &[DownloadFile],
    movies_folder: &str,
    series_folder: &str,
) -> Result<HashMap<String, String>, String> {
    let title = safe_segment(&request.title);
    let mut identity = title.clone();
    // Only films carry the year: release names of a show mention it now and then, and
    // one show must not end up in two folders.
    if request.scope.kind == ScopeKind::Movie && candidate.parsed.year > 0 {
        identity.push_str(&format!(" ({})", candidate.parsed.year));
    }
    identity.push(' ');
    identity.push_str(&identity_tag(request));
    let quality = quality_suffix(&candidate.parsed);
    let mut result = HashMap::with_capacity(files.len());
    match request.scope.kind {
        ScopeKind::Movie => {
            let [file] = files else {
                return Err(format!("movie import requires exactly one selected video, got {}", files.len()));
            };
            let extension = safe_video_extension(&file.path)?;
            result.insert(file.id.clone(), format!("{movies_folder}/{identity}/{identity}{quality}.{extension}"));
        }
        ScopeKind::Episode | ScopeKind::Season | ScopeKind::Show => {
            let mut seen: HashMap<(i32, i32), &str> = HashMap::new();
            for file in files {
                let extension = safe_video_extension(&file.path)?;
                let (season, episodes) = episode_identity(request, file)?;
                for episode in &episodes {
                    if let Some(previous) = seen.insert((season, *episode), &file.path) {
                        return Err(format!("episode S{season:02}E{episode:02} occurs in both {previous:?} and {:?}", file.path));
                    }
                }
                let (first, last) = (episodes[0], episodes[episodes.len() - 1]);
                let (token, episode_title) = if episodes.len() > 1 {
                    (format!("S{season:02}E{first:02}-E{last:02}"), format!("Episodes {first:02}-{last:02}"))
                } else {
                    (format!("S{season:02}E{first:02}"), format!("Episode {first:02}"))
                };
                let file_name = format!("{title} - {token} - {episode_title}{quality}.{extension}");
                result.insert(file.id.clone(), format!("{series_folder}/{identity}/Season {season:02}/{file_name}"));
            }
        }
    }
    Ok(result)
}

/// Season and episode numbers of one TV file.
fn episode_identity(request: &MediaRequest, file: &DownloadFile) -> Result<(i32, Vec<i32>), String> {
    let base = file.path.rsplit('/').next().unwrap_or(&file.path);
    let parsed = releasekit::releases::parse(base);
    if let (ScopeKind::Episode, Some(season), Some(episode)) = (request.scope.kind, request.scope.season, request.scope.episode) {
        if !parsed.episodes.is_empty() && (parsed.season != season || !parsed.episodes.contains(&episode)) {
            return Err(format!("selected file {:?} does not match requested S{season:02}E{episode:02}", file.path));
        }
        return Ok((season, vec![episode]));
    }
    if parsed.episodes.is_empty() {
        return Err(format!("selected TV file {:?} has no season/episode identity", file.path));
    }
    if let (ScopeKind::Season, Some(season)) = (request.scope.kind, request.scope.season)
        && parsed.season != season
    {
        return Err(format!("selected file {:?} belongs to season {}, expected season {season}", file.path, parsed.season));
    }
    Ok((parsed.season, parsed.episodes))
}

fn quality_suffix(parsed: &ParsedRelease) -> String {
    let parts: Vec<String> = [safe_segment_or_empty(&parsed.resolution), safe_segment_or_empty(&parsed.source).to_uppercase()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() { String::new() } else { format!(" [{}]", parts.join(" ")) }
}

fn safe_segment_or_empty(value: &str) -> String {
    if value.trim().is_empty() { String::new() } else { safe_segment(value) }
}

/// The lower-case extension (without the dot) of a supported video file.
fn safe_video_extension(path: &str) -> Result<String, String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()) {
        Some(extension) if VIDEO_EXTENSIONS.contains(&extension.as_str()) => Ok(extension),
        _ => Err(format!("selected file {path:?} is not a supported video")),
    }
}

/// A single path segment that is valid on every common filesystem: no
/// separators, control or reserved characters, no leading/trailing dots or
/// spaces, at most 120 characters and 180 bytes, never a Windows device name.
pub(crate) fn safe_segment(value: &str) -> String {
    let mapped: String = value
        .trim()
        .chars()
        .map(|character| {
            if character.is_control() || character.is_whitespace() || r#"<>:"/\|?*"#.contains(character) { ' ' } else { character }
        })
        .collect();
    let collapsed = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut value = collapsed.trim_matches([' ', '.']).to_string();
    if value.is_empty() {
        value = "Untitled".to_string();
    }
    if WINDOWS_RESERVED_NAME.is_match(&value) {
        value.insert(0, '_');
    }
    // Filesystems allow 255 bytes in a name. The year, the id, the episode and
    // the quality still have to fit behind a title.
    let mut end = value.char_indices().nth(120).map_or(value.len(), |(index, _)| index);
    if end > 180 {
        end = value.floor_char_boundary(180);
    }
    if end < value.len() {
        value = value[..end].trim_end_matches([' ', '.']).to_string();
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::*, testutil::blank_request};

    fn file(id: &str, path: &str) -> DownloadFile {
        DownloadFile { id: id.into(), download_id: "d".into(), path: path.into(), length: 1, completed_bytes: 1, selected: true }
    }

    fn candidate(year: i32, resolution: &str, source: &str) -> ReleaseCandidate {
        ReleaseCandidate { parsed: ParsedRelease { year, resolution: resolution.into(), source: source.into(), ..Default::default() }, ..Default::default() }
    }

    #[test]
    fn rejects_duplicate_episode_files_and_sanitizes_titles() {
        let request = MediaRequest {
            media: MediaRef::new("tmdb", MediaType::Tv, "42"),
            external_ids: ExternalIds::from([("tmdb".into(), "42".into())]),
            title: "CON: A / Show?".into(),
            scope: RequestScope::season(1),
            ..blank_request()
        };
        let files = [file("one", "Show.S01E02.2160p.mkv"), file("two", "Show.S01E02.REPACK.2160p.mkv")];
        let duplicate = library_relative_paths(&request, &candidate(2024, "2160p", ""), &files, "movies", "series").unwrap_err();
        assert!(duplicate.contains("occurs in both"), "{duplicate}");
        let paths = library_relative_paths(&request, &candidate(2024, "2160p", ""), &files[..1], "movies", "series").unwrap();
        assert_eq!(paths["one"], "series/CON A Show {tmdb=42}/Season 01/CON A Show - S01E02 - Episode 02 [2160p].mkv");
        assert!(!paths["one"].contains(['<', '>', ':', '"', '\\', '|', '?', '*']));
    }

    #[test]
    fn movie_and_episode_names_use_the_known_external_id() {
        let mut movie = MediaRequest { title: "Arrival".into(), ..blank_request() };
        movie.media = MediaRef::new("tmdb", MediaType::Movie, "329865");
        movie.external_ids = ExternalIds::from([("tmdb".into(), "329865".into()), ("imdb".into(), "tt2543164".into())]);
        let paths = library_relative_paths(&movie, &candidate(2016, "1080p", "web-dl"), &[file("f", "Arrival.2016/Arrival.MKV")], "Movies", "TV Shows").unwrap();
        assert_eq!(paths["f"], "Movies/Arrival (2016) {tmdb=329865}/Arrival (2016) {tmdb=329865} [1080p WEB-DL].mkv");

        // Requested through the keyless catalog: only the IMDb id is known.
        movie.media = MediaRef::new("imdb", MediaType::Movie, "tt2543164");
        movie.external_ids = ExternalIds::from([("imdb".into(), "tt2543164".into())]);
        let paths = library_relative_paths(&movie, &candidate(0, "", ""), &[file("f", "Arrival.mp4")], "Movies", "TV Shows").unwrap();
        assert_eq!(paths["f"], "Movies/Arrival {imdb=tt2543164}/Arrival {imdb=tt2543164}.mp4");
        // … and the TMDB id wins once the catalog supplied it.
        movie.external_ids.insert("tmdb".into(), "329865".into());
        assert_eq!(identity_tag(&movie), "{tmdb=329865}");

        assert!(library_relative_paths(&movie, &candidate(0, "", ""), &[file("a", "a.mkv"), file("b", "b.mkv")], "M", "T").unwrap_err().contains("exactly one"));
        assert!(library_relative_paths(&movie, &candidate(0, "", ""), &[file("a", "a.exe")], "M", "T").unwrap_err().contains("not a supported video"));

        let mut episode = MediaRequest { title: "Severance".into(), scope: RequestScope::episode(1, 2), ..blank_request() };
        episode.media = MediaRef::new("imdb", MediaType::Tv, "tt11280740");
        episode.external_ids = ExternalIds::from([("imdb".into(), "tt11280740".into())]);
        let paths = library_relative_paths(&episode, &candidate(2022, "1080p", "web-dl"), &[file("e", "Severance.S01E02.1080p.mkv")], "Movies", "TV Shows").unwrap();
        assert_eq!(paths["e"], "TV Shows/Severance {imdb=tt11280740}/Season 01/Severance - S01E02 - Episode 02 [1080p WEB-DL].mkv");
        // A file without numbering is accepted for an explicit episode request.
        assert!(library_relative_paths(&episode, &candidate(0, "", ""), &[file("e", "video.mkv")], "M", "T").is_ok());
        let mismatch = library_relative_paths(&episode, &candidate(0, "", ""), &[file("e", "Severance.S01E03.mkv")], "M", "T").unwrap_err();
        assert!(mismatch.contains("does not match requested S01E02"), "{mismatch}");

        let season = MediaRequest { title: "Severance".into(), scope: RequestScope::season(1), ..episode.clone() };
        let files = [file("a", "Severance.S01E01E02.mkv"), file("b", "Severance.S01E03.mkv")];
        let paths = library_relative_paths(&season, &candidate(0, "", ""), &files, "M", "T").unwrap();
        assert!(paths["a"].ends_with("Season 01/Severance - S01E01-E02 - Episodes 01-02.mkv"), "{}", paths["a"]);
        assert!(library_relative_paths(&season, &candidate(0, "", ""), &[file("x", "Severance.S02E01.mkv")], "M", "T").unwrap_err().contains("belongs to season 2"));
        assert!(library_relative_paths(&season, &candidate(0, "", ""), &[file("x", "video.mkv")], "M", "T").unwrap_err().contains("no season/episode identity"));
    }

    #[test]
    fn segments_are_safe() {
        assert_eq!(safe_segment("  A:  B/C\\D\t?  "), "A B C D");
        assert_eq!(safe_segment("..."), "Untitled");
        assert_eq!(safe_segment("nul.txt"), "_nul.txt");
        assert_eq!(safe_segment("Trailing dot. "), "Trailing dot");
        assert_eq!(safe_segment(&"e".repeat(200)).len(), 120);
        assert_eq!(safe_segment(&"é".repeat(200)).chars().count(), 90);
        assert_eq!(safe_segment(&"映".repeat(119)).chars().count(), 60);
        assert_eq!(safe_segment(".."), "Untitled");
        assert_eq!(quality_suffix(&ParsedRelease { source: "../x".into(), ..Default::default() }), " [X]");
    }
}
