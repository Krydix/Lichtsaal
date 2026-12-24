//! Parses media release names into normalized facts.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Unknown,
    Movie,
    Episode,
    SeasonPack,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Movie => "movie",
            Self::Episode => "episode",
            Self::SeasonPack => "season-pack",
        }
    }
}

/// A best-effort, policy-free description of a release name. Zero and empty
/// values mean "unknown".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Release {
    pub raw: String,
    pub title: String,
    pub kind: Kind,
    pub year: i32,
    pub season: i32,
    pub episodes: Vec<i32>,
    pub absolute_episode: i32,
    pub resolution: String,
    pub source: String,
    pub video_codec: String,
    pub dynamic_range: Vec<String>,
    pub audio_codec: String,
    pub audio_channels: String,
    pub languages: Vec<String>,
    pub release_group: String,
    pub proper: bool,
    pub repack: bool,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static regex is valid")
}

static YEAR_RE: LazyLock<Regex> = LazyLock::new(|| re(r"((?:19|20)[0-9]{2})"));
static EPISODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|[^A-Z0-9])S([0-9]{1,2})[ ._-]*E([0-9]{1,3})(?:[ ._-]*(?:-?[ ._-]*E?)([0-9]{1,3}))?",
    )
});
static NEXT_EPISODE_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^[ ._-]*E([0-9]{1,3})"));
static X_EPISODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:^|[^A-Z0-9])([0-9]{1,2})X([0-9]{1,3})(?:[ ._-]*-[ ._-]*([0-9]{1,3}))?")
});
static SEASON_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:^|[^A-Z0-9])S(?:EASON[ ._-]*)?([0-9]{1,2})(?:$|[^A-Z0-9]|E[0-9])")
});
static ABSOLUTE_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:[ ]-[ ]|[._])((?:0?[1-9]|[1-9][0-9]{1,2}))(?:V[0-9]+)?[ ._()\[\]-]+(?:480P|576P|720P|1080[PI]|2160P|4K)(?-u:\b)",
    )
});
static RESOLUTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:^|[^A-Z0-9])(2160P|1080[PI]|720P|576P|480P|4K|UHD)(?:$|[^A-Z0-9])")
});
static CHANNELS_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:^|[^0-9])([257])[ ._-]([01])(?:$|[^0-9])"));
static GROUP_RE: LazyLock<Regex> =
    // No dots: otherwise the tail of a hyphenated title ("X-Men.2000.1080p…") reads as a group.
    LazyLock::new(|| re(r"-([A-Za-z][A-Za-z0-9_]{1,31})(?:\[[^\]]+\])?$"));
static LEADING_TAG_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^\[[^\]]+\][ ._-]*"));
static SOURCE_CUT_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|[^A-Z0-9])(?:WEB[ ._-]?(?:DL|RIP)|BLU[ ._-]?RAY|BDRIP|BRRIP|REMUX|HDTV|DVDRIP|CAMRIP)(?:$|[^A-Z0-9])",
    )
});
static CODEC_CUT_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:^|[^A-Z0-9])(?:X26[45]|H[ ._-]?26[45]|HEVC|AVC|AV1|XVID)(?:$|[^A-Z0-9])")
});

type Marker = (&'static str, &'static [&'static str]);

const SOURCE_MARKERS: &[Marker] = &[
    ("remux", &["REMUX"]),
    ("web-dl", &["WEB DL", "WEBDL"]),
    ("web-rip", &["WEB RIP", "WEBRIP", "WEB"]),
    ("blu-ray", &["BLU RAY", "BLURAY", "BDRIP", "BRRIP", "BDMV"]),
    ("hdtv", &["HDTV", "PDTV"]),
    ("dvd", &["DVDRIP", "DVD RIP", "DVD"]),
    ("cam", &["TELESYNC", "HDTS", "CAMRIP", "CAM"]),
];
const CODEC_MARKERS: &[Marker] = &[
    ("av1", &["AV1"]),
    ("h265", &["H 265", "H265", "X265", "HEVC"]),
    ("h264", &["H 264", "H264", "X264", "AVC"]),
    ("xvid", &["XVID"]),
];
const AUDIO_MARKERS: &[Marker] = &[
    ("truehd", &["TRUEHD"]),
    ("dts-x", &["DTS X"]),
    ("dts-hd-ma", &["DTS HD MA", "DTSHD MA"]),
    ("dts-hd", &["DTS HD", "DTSHD"]),
    (
        "eac3",
        &["EAC3", "E AC 3", "DDP", "DDP5", "DDP7", "DD PLUS"],
    ),
    ("ac3", &["AC3", "AC 3", "DOLBY DIGITAL", "DD"]),
    ("aac", &["AAC"]),
    ("flac", &["FLAC"]),
    ("opus", &["OPUS"]),
    ("mp3", &["MP3"]),
];
const LANGUAGE_MARKERS: &[Marker] = &[
    ("de", &["GERMAN", "GER DUB", "DEUTSCH"]),
    ("en", &["ENGLISH", "ENG DUB", "ENG SUB"]),
    ("ja", &["JAPANESE", "JPN", "JAP DUB"]),
    ("fr", &["FRENCH", "TRUEFRENCH", "VFF", "VFQ"]),
    ("es", &["SPANISH", "CASTILIAN", "LATINO"]),
    ("it", &["ITALIAN"]),
    ("multi", &["MULTI"]),
    ("dual", &["DUAL AUDIO", "DUAL", "GERMAN DL"]),
];

/// Derives identity and quality facts from a scene-style release name.
pub fn parse(raw: &str) -> Release {
    let mut r = Release {
        raw: raw.to_string(),
        ..Release::default()
    };
    let mut name = raw.trim();
    if let Some(ext) = extension(name)
        && media_extension(ext)
    {
        name = &name[..name.len() - ext.len()];
    }
    let (group, name) = parse_group(name);
    r.release_group = group.to_string();
    let words = normalized_words(name);
    r.resolution = parse_resolution(name);
    r.source = find_marker(&words, SOURCE_MARKERS).to_string();
    r.video_codec = find_marker(&words, CODEC_MARKERS).to_string();
    r.dynamic_range = parse_dynamic_range(&words);
    r.audio_codec = find_marker(&words, AUDIO_MARKERS).to_string();
    r.audio_channels = parse_channels(name);
    r.languages = LANGUAGE_MARKERS
        .iter()
        .filter(|(_, patterns)| patterns.iter().any(|p| has_word(&words, p)))
        .map(|(value, _)| value.to_string())
        .collect();
    r.proper = has_word(&words, "PROPER");
    r.repack = has_word(&words, "REPACK") || has_word(&words, "RERIP");

    let mut cut = name.len();
    if let Some((start, year)) = last_year(name) {
        r.year = year;
        cut = cut.min(start);
    }
    if let Some(c) = EPISODE_RE.captures(name) {
        r.season = int(&c[1]);
        r.episodes = episodes(name, &c);
        r.kind = Kind::Episode;
        cut = cut.min(marker_start(name, c.get(0).map_or(0, |m| m.start())));
    } else if let Some(c) = X_EPISODE_RE.captures(name) {
        r.season = int(&c[1]);
        r.episodes = episodes(name, &c);
        r.kind = Kind::Episode;
        cut = cut.min(marker_start(name, c.get(0).map_or(0, |m| m.start())));
    } else if let Some(c) = SEASON_RE.captures(name) {
        r.season = int(&c[1]);
        r.kind = Kind::SeasonPack;
        cut = cut.min(marker_start(name, c.get(0).map_or(0, |m| m.start())));
    } else if let Some(c) = ABSOLUTE_RE.captures(name)
        && let Some(m) = c.get(1)
    {
        r.absolute_episode = int(m.as_str());
        r.kind = Kind::Episode;
        cut = cut.min(m.start());
    }
    if r.kind == Kind::Unknown && (r.year != 0 || !r.resolution.is_empty() || !r.source.is_empty())
    {
        r.kind = Kind::Movie;
    }
    cut = cut.min(technical_cut(name));
    r.title = clean_title(&name[..cut]);
    r
}

fn int(value: &str) -> i32 {
    value.parse().unwrap_or(0)
}

/// Episode list for a match of [`EPISODE_RE`] or [`X_EPISODE_RE`]: group 2 is
/// the first episode, optional group 3 the end of a range. Files that list
/// every episode (`E01E02E03`) go on behind the match.
///
/// The range end is ignored when it runs straight into more letters or
/// digits. Without that check the `108` of `S02E07.1080p` would be read as
/// the end of an episode range.
fn episodes(name: &str, captures: &regex::Captures<'_>) -> Vec<i32> {
    let first = int(&captures[2]);
    let Some(second) = captures.get(3) else {
        return vec![first];
    };
    let (mut last, mut end) = (int(second.as_str()), second.end());
    while let Some(next) = NEXT_EPISODE_RE.captures(&name[end..]) {
        last = int(&next[1]);
        end += next[0].len();
    }
    if name[end..].starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return vec![first];
    }
    expand_episodes(first, last)
}

/// Start offset and value of the last four-digit year that is not part of a
/// longer run of digits. A year that starts the name ("1917") or lies in the
/// future ("Blade Runner 2049") belongs to the title.
fn last_year(name: &str) -> Option<(usize, i32)> {
    let bytes = name.as_bytes();
    let next_year = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(i32::MAX, |now| (now.as_secs() / 31_556_952) as i32 + 1971);
    YEAR_RE
        .find_iter(name)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .find_map(|m| {
            let before = m.start() > 0 && bytes[m.start() - 1].is_ascii_digit();
            let after = m.end() < bytes.len() && bytes[m.end()].is_ascii_digit();
            let titled = name[..m.start()].contains(|c: char| c.is_alphanumeric());
            let year = int(m.as_str());
            (!before && !after && titled && year <= next_year).then_some((m.start(), year))
        })
}

fn parse_group(name: &str) -> (&str, &str) {
    let Some(c) = GROUP_RE.captures(name) else {
        return ("", name);
    };
    let (Some(whole), Some(group)) = (c.get(0), c.get(1)) else {
        return ("", name);
    };
    match group.as_str().to_ascii_uppercase().as_str() {
        "DL" | "RIP" | "DTS" | "HD" | "MA" | "HDR" | "DV" | "PROPER" | "REPACK" => ("", name),
        _ => (group.as_str(), name[..whole.start()].trim()),
    }
}

fn parse_resolution(name: &str) -> String {
    let Some(c) = RESOLUTION_RE.captures(name) else {
        return String::new();
    };
    match c[1].to_ascii_uppercase().as_str() {
        "4K" | "UHD" | "2160P" => "2160p".into(),
        "1080I" => "1080i".into(),
        other => other.to_ascii_lowercase(),
    }
}

fn parse_dynamic_range(words: &str) -> Vec<String> {
    let mut out = Vec::new();
    if has_word(words, "DOLBY VISION") || has_word(words, "DOVI") || has_word(words, "DV") {
        out.push("dolby-vision".to_string());
    }
    if has_word(words, "HDR10+") || has_word(words, "HDR10 PLUS") {
        out.push("hdr10+".to_string());
    } else if has_word(words, "HDR10") {
        out.push("hdr10".to_string());
    } else if has_word(words, "HDR") {
        out.push("hdr".to_string());
    }
    if has_word(words, "HLG") {
        out.push("hlg".to_string());
    }
    out
}

fn parse_channels(name: &str) -> String {
    CHANNELS_RE
        .captures(name)
        .map(|c| format!("{}.{}", &c[1], &c[2]))
        .unwrap_or_default()
}

fn find_marker(words: &str, markers: &[Marker]) -> &'static str {
    markers
        .iter()
        .find(|(_, patterns)| patterns.iter().any(|p| has_word(words, p)))
        .map_or("", |(value, _)| value)
}

/// Upper-cases the name and collapses every run of non-alphanumeric
/// characters (other than `+`) into one space, with a space at both ends.
fn normalized_words(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push(' ');
    let mut space = true;
    for c in value.to_uppercase().chars() {
        if c.is_alphanumeric() || c == '+' {
            out.push(c);
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    if !space {
        out.push(' ');
    }
    out
}

fn has_word(words: &str, pattern: &str) -> bool {
    format!(" {} ", words.trim()).contains(&format!(" {} ", pattern.trim()))
}

fn technical_cut(name: &str) -> usize {
    [&*RESOLUTION_RE, &*SOURCE_CUT_RE, &*CODEC_CUT_RE]
        .into_iter()
        .filter_map(|p| p.find(name))
        .map(|m| marker_start(name, m.start()))
        .min()
        .unwrap_or(name.len())
}

/// Skips separators at `start`. Only ASCII is skipped, so the result is
/// always a character boundary.
fn marker_start(name: &str, mut start: usize) -> usize {
    let bytes = name.as_bytes();
    while start < bytes.len()
        && (bytes[start].is_ascii_whitespace() || matches!(bytes[start], b'.' | b'_' | b'-' | 0x0b))
    {
        start += 1;
    }
    start
}

fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '.' | '_' | '-')
}

fn clean_title(value: &str) -> String {
    let value = LEADING_TAG_RE.replace(value.trim(), "");
    let value = value.trim_matches(|c| matches!(c, ' ' | '.' | '_' | '-' | '(' | ')' | '[' | ']'));
    let mut out = String::with_capacity(value.len());
    let mut space = false;
    for c in value.chars() {
        if is_separator(c) {
            if !space && !out.is_empty() {
                out.push(' ');
                space = true;
            }
            continue;
        }
        out.push(c);
        space = false;
    }
    out.trim().to_string()
}

fn expand_episodes(first: i32, last: i32) -> Vec<i32> {
    if last <= first || last - first > 100 {
        if last > 0 && last != first {
            return vec![first, last];
        }
        return vec![first];
    }
    (first..=last).collect()
}

/// The extension of the final path element, including the dot.
fn extension(name: &str) -> Option<&str> {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rfind('.').map(|dot| &base[dot..])
}

fn media_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        ".torrent" | ".mkv" | ".mp4" | ".avi" | ".m4v" | ".ts" | ".mov" | ".wmv"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn parse_representative_names() {
        let cases = [
            (
                "Dune.Part.Two.2024.2160p.WEB-DL.DDP5.1.Atmos.DV.HDR.H.265-FLUX.mkv",
                Release {
                    title: "Dune Part Two".into(),
                    kind: Kind::Movie,
                    year: 2024,
                    resolution: "2160p".into(),
                    source: "web-dl".into(),
                    video_codec: "h265".into(),
                    dynamic_range: strings(&["dolby-vision", "hdr"]),
                    audio_codec: "eac3".into(),
                    audio_channels: "5.1".into(),
                    release_group: "FLUX".into(),
                    ..Release::default()
                },
            ),
            (
                "The.Bear.S03E01-E03.1080p.WEB.H264-GROUP",
                Release {
                    title: "The Bear".into(),
                    kind: Kind::Episode,
                    season: 3,
                    episodes: vec![1, 2, 3],
                    resolution: "1080p".into(),
                    source: "web-rip".into(),
                    video_codec: "h264".into(),
                    release_group: "GROUP".into(),
                    ..Release::default()
                },
            ),
            (
                "Dark.S02.GERMAN.DUAL.1080p.BluRay.x265.REPACK-GROUP",
                Release {
                    title: "Dark".into(),
                    kind: Kind::SeasonPack,
                    season: 2,
                    resolution: "1080p".into(),
                    source: "blu-ray".into(),
                    video_codec: "h265".into(),
                    languages: strings(&["de", "dual"]),
                    release_group: "GROUP".into(),
                    repack: true,
                    ..Release::default()
                },
            ),
            (
                "[SubsPlease] Frieren - 28 (1080p) [ABC123].mkv",
                Release {
                    title: "Frieren".into(),
                    kind: Kind::Episode,
                    absolute_episode: 28,
                    resolution: "1080p".into(),
                    ..Release::default()
                },
            ),
            (
                "Doctor.Who.2005.1x02.720p.HDTV.x264-LOL",
                Release {
                    title: "Doctor Who".into(),
                    kind: Kind::Episode,
                    year: 2005,
                    season: 1,
                    episodes: vec![2],
                    resolution: "720p".into(),
                    source: "hdtv".into(),
                    video_codec: "h264".into(),
                    release_group: "LOL".into(),
                    ..Release::default()
                },
            ),
            (
                "Blade.Runner.2049.2017.1080p.BluRay.x265-GROUP",
                Release {
                    title: "Blade Runner 2049".into(),
                    kind: Kind::Movie,
                    year: 2017,
                    resolution: "1080p".into(),
                    source: "blu-ray".into(),
                    video_codec: "h265".into(),
                    release_group: "GROUP".into(),
                    ..Release::default()
                },
            ),
        ];
        for (raw, want) in cases {
            let mut got = parse(raw);
            assert_eq!(got.raw, raw);
            got.raw.clear();
            assert_eq!(got, want, "{raw}");
        }
    }

    #[test]
    fn parse_unknown_does_not_invent_facts() {
        let got = parse("A.Strangely.Named.Release");
        assert_eq!(got.kind, Kind::Unknown);
        assert_eq!(got.year, 0);
        assert_eq!(got.resolution, "");
        assert_eq!(got.title, "A Strangely Named Release");
    }

    #[test]
    fn single_episode_is_not_extended_by_the_resolution() {
        for (raw, season, episode) in [
            ("Severance.S02E07.1080p.WEB-DL.H264-GRP", 2, 7),
            ("Show.S01E08.1080p.WEB.h264-GRP", 1, 8),
            ("Show.S01E02.720p.HDTV.x264-GRP", 1, 2),
            ("Show S03E04 2160p WEB H265-GRP", 3, 4),
            ("Show.S01E05.2024.1080p.WEB-GRP", 1, 5),
            ("Show.1x02.-.720p.HDTV", 1, 2),
        ] {
            let got = parse(raw);
            assert_eq!(
                (got.kind, got.season, got.episodes.as_slice()),
                (Kind::Episode, season, &[episode][..]),
                "{raw}"
            );
        }
        assert_eq!(parse("Show.S01E01E02.1080p.WEB").episodes, vec![1, 2]);
        assert_eq!(parse("Show.S01E01-03.1080p.WEB").episodes, vec![1, 2, 3]);
    }

    #[test]
    fn parse_never_panics_on_odd_input() {
        for raw in [
            "",
            " ",
            "-",
            ".mkv",
            "日本語タイトル 第01話 1080p",
            "é-ü.S01E01",
            "【S01E01】",
            "\u{a0}S01\u{a0}",
            "a/b.c/d",
        ] {
            let _ = parse(raw);
        }
    }

    #[test]
    fn kind_serializes_like_go() {
        let json: Vec<String> = [Kind::Unknown, Kind::Movie, Kind::Episode, Kind::SeasonPack]
            .iter()
            .map(|k| serde_json::to_string(k).unwrap())
            .collect();
        assert_eq!(
            json,
            [
                r#""unknown""#,
                r#""movie""#,
                r#""episode""#,
                r#""season-pack""#
            ]
        );
    }

    #[test]
    fn numbers_in_titles_and_lists_of_episodes() {
        for (name, title, year) in [
            ("Blade.Runner.2049.1080p.BluRay.x265-GROUP", "Blade Runner 2049", 0),
            ("1917.1080p.BluRay.x265-GROUP", "1917", 0),
            ("1917.2019.1080p.BluRay.x265-GROUP", "1917", 2019),
        ] {
            let parsed = parse(name);
            assert_eq!((parsed.title.as_str(), parsed.year), (title, year), "{name}");
        }
        assert_eq!(parse("Show.S01E02E03E04.1080p.WEB").episodes, [2, 3, 4]);
        assert_eq!(parse("Show.S01E02-E03-E04.1080p.WEB").episodes, [2, 3, 4]);
        assert_eq!(parse("Show.S01E02E03.1080p.WEB").episodes, [2, 3]);
        assert_eq!(parse("Show.S02E07.1080p.WEB").episodes, [7]);
    }
}
