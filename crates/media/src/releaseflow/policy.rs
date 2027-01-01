//! Quality profiles, identity checks and the conversion between releasekit
//! types and the application's persisted representation.

use std::collections::BTreeMap;

use releasekit::{indexers, releases, scoring};

use crate::{
    app::{DecisionReason, MediaType, ParsedRelease, REASON_LOWER_RESOLUTION, REASON_REJECTION, REASON_SCORE, REASON_UNKNOWN_RESOLUTION, ReleaseDecision, ReleaseSearchQuery, ScopeKind},
    error::{AppError, AppResult},
};

pub(super) fn parsed_release(release: releases::Release) -> ParsedRelease {
    ParsedRelease {
        raw: release.raw,
        title: release.title,
        kind: release.kind.as_str().to_string(),
        year: release.year,
        season: release.season,
        episodes: release.episodes,
        absolute_episode: release.absolute_episode,
        resolution: release.resolution,
        source: release.source,
        video_codec: release.video_codec,
        dynamic_range: release.dynamic_range,
        audio_codec: release.audio_codec,
        audio_channels: release.audio_channels,
        languages: release.languages,
        release_group: release.release_group,
        proper: release.proper,
        repack: release.repack,
    }
}

pub(super) fn release_decision(decision: scoring::Decision) -> ReleaseDecision {
    ReleaseDecision {
        accepted: decision.accepted,
        score: decision.score,
        reasons: decision
            .reasons
            .into_iter()
            .map(|reason| DecisionReason {
                code: reason.code,
                kind: match reason.kind {
                    scoring::ReasonKind::Score => REASON_SCORE.to_string(),
                    scoring::ReasonKind::Rejection => REASON_REJECTION.to_string(),
                    #[allow(unreachable_patterns)]
                    _ => crate::app::REASON_INFORMATION.to_string(),
                },
                field: reason.field,
                value: reason.value,
                points: reason.points,
                message: reason.message,
            })
            .collect(),
    }
}

/// The provider-neutral query for a request. Every external id known for
/// the request is passed on (`imdb`, `tmdb`).
pub(super) fn provider_query(query: &ReleaseSearchQuery) -> AppResult<indexers::Query> {
    let request = &query.request;
    let mut external_ids: BTreeMap<String, String> = request
        .external_ids
        .iter()
        .filter(|(namespace, value)| !namespace.trim().is_empty() && !value.trim().is_empty())
        .map(|(namespace, value)| (namespace.trim().to_lowercase(), value.trim().to_string()))
        .collect();
    if !request.media.source.trim().is_empty() && !request.media.id.trim().is_empty() {
        external_ids.entry(request.media.source.trim().to_lowercase()).or_insert_with(|| request.media.id.trim().to_string());
    }
    let result = indexers::Query {
        media_type: match request.media.media_type {
            MediaType::Movie => indexers::MediaType::Movie,
            MediaType::Tv => indexers::MediaType::Tv,
        },
        title: request.title.clone(),
        year: query.year,
        season: request.scope.season,
        episode: request.scope.episode,
        external_ids,
        categories: Vec::new(),
        limit: 100,
        offset: 0,
    };
    result.validate().map_err(|error| AppError::invalid(error.to_string()))?;
    Ok(result)
}

fn scores(entries: &[(&str, i32)]) -> BTreeMap<String, i32> {
    entries.iter().map(|(name, points)| (name.to_string(), *points)).collect()
}

fn names(entries: &[&str]) -> Vec<String> {
    entries.iter().map(|name| name.to_string()).collect()
}

/// The scoring profile behind a request's `qualityProfile` (`4k`, `1080p`,
/// `any`; anything else behaves like `1080p`).
pub(super) fn profile(name: &str) -> scoring::Profile {
    let mut base = scoring::Profile {
        allowed_sources: names(&["remux", "web-dl", "web-rip", "blu-ray", "hdtv", "dvd"]),
        // Camera recordings are kept out by the allowed sources above; listing "cam" here
        // as a plain word would also reject the film "Cam".
        rejected_terms: names(&["sample"]),
        resolution_scores: scores(&[("2160p", 400), ("1080p", 300), ("1080i", 220), ("720p", 150), ("576p", 50), ("480p", 25)]),
        source_scores: scores(&[("remux", 180), ("blu-ray", 140), ("web-dl", 120), ("web-rip", 80), ("hdtv", 40), ("dvd", 10)]),
        video_codec_scores: scores(&[("av1", 40), ("h265", 35), ("h264", 20)]),
        proper_score: 20,
        repack_score: 20,
        ..scoring::Profile::default()
    };
    match name.trim().to_lowercase().as_str() {
        "1080p-only" => {
            base.allowed_resolutions = names(&["1080p"]);
            base.reject_unknown_resolution = true;
        }
        "4k" => {
            base.allowed_resolutions = names(&["2160p", "1080p", "1080i", "720p", "576p", "480p"]);
        }
        "any" => {}
        _ => {
            base.allowed_resolutions = names(&["1080p", "1080i", "720p", "576p", "480p"]);
        }
    }
    base
}

/// The resolutions a request really asks for. Lower ones and releases that do
/// not name theirs are allowed too, but only taken when none of these exist.
fn preferred_resolutions(name: &str) -> Option<&'static [&'static str]> {
    match name.trim().to_lowercase().as_str() {
        "4k" => Some(&["2160p"]),
        "any" => None,
        _ => Some(&["1080p", "1080i", "720p"]),
    }
}

/// Larger than all other points together, so that a fallback always ranks
/// below a release in the requested quality.
const FALLBACK_PENALTY: i32 = 1_000;

/// Marks releases below the requested quality, and those that do not say what
/// they are, as fallbacks. `autopick` takes them only when nothing better exists.
pub(super) fn apply_resolution_fallback(decision: &mut ReleaseDecision, profile_name: &str, parsed: &releases::Release) {
    let Some(preferred) = preferred_resolutions(profile_name) else { return };
    let (code, points, message) = if parsed.resolution.is_empty() {
        (REASON_UNKNOWN_RESOLUTION, -2 * FALLBACK_PENALTY, "release does not say its resolution, used only as a last resort".to_string())
    } else if preferred.contains(&parsed.resolution.as_str()) || !decision.accepted {
        return;
    } else {
        (REASON_LOWER_RESOLUTION, -FALLBACK_PENALTY, format!("{} is below the requested quality, used only when nothing better exists", parsed.resolution))
    };
    decision.score = decision.score.saturating_add(points);
    decision.reasons.push(DecisionReason {
        code: code.to_string(),
        kind: REASON_SCORE.to_string(),
        field: "resolution".to_string(),
        value: parsed.resolution.clone(),
        points,
        message,
    });
}

fn reject(decision: &mut ReleaseDecision, code: &str, field: &str, value: String, message: String) {
    decision.accepted = false;
    decision.reasons.insert(
        0,
        DecisionReason { code: code.to_string(), kind: REASON_REJECTION.to_string(), field: field.to_string(), value, points: 0, message },
    );
}

/// Worth more than a healthy swarm or a better codec, so that a release with
/// the exact year usually wins.
const YEAR_PENALTY: i32 = 150;

/// Rejects releases that are not the requested title, year, season or
/// episode, whatever their quality.
pub(super) fn apply_identity(decision: &mut ReleaseDecision, query: &ReleaseSearchQuery, parsed: &releases::Release) {
    let request = &query.request;
    if !same_title(&parsed.title, &request.title) {
        let message = format!("parsed title {:?} does not match requested title {:?}", parsed.title, request.title);
        reject(decision, "title_mismatch", "title", parsed.title.clone(), message);
    }
    let years_apart = if query.year > 0 && parsed.year > 0 { parsed.year.abs_diff(query.year) } else { 0 };
    // Festival and cinema dates of one film are often a year apart. The title
    // already has to match, so such a release only ranks lower.
    if years_apart == 1 {
        decision.score = decision.score.saturating_sub(YEAR_PENALTY);
        decision.reasons.push(DecisionReason {
            code: "year_nearby".to_string(),
            kind: REASON_SCORE.to_string(),
            field: "year".to_string(),
            value: parsed.year.to_string(),
            points: -YEAR_PENALTY,
            message: format!("release year {} is one year from the requested year {}", parsed.year, query.year),
        });
    }
    if years_apart > 1 {
        let message = format!("release year {} does not match requested year {}", parsed.year, query.year);
        reject(decision, "year_mismatch", "year", parsed.year.to_string(), message);
    }
    let (season, episode) = (request.scope.season.unwrap_or(0), request.scope.episode.unwrap_or(0));
    match request.scope.kind {
        ScopeKind::Movie => {
            if parsed.kind != releases::Kind::Movie {
                reject(decision, "media_kind_mismatch", "kind", parsed.kind.as_str().to_string(), "release was not recognized as a movie".to_string());
            }
        }
        ScopeKind::Season => {
            if SEVERAL_SEASONS.is_match(&parsed.raw) {
                reject(decision, "several_seasons", "season", parsed.season.to_string(), format!("release holds several seasons, not just season {season}"));
            } else if parsed.kind != releases::Kind::SeasonPack || parsed.season != season {
                reject(decision, "season_mismatch", "season", parsed.season.to_string(), format!("release is not a complete season {season} pack"));
            }
        }
        ScopeKind::Episode => {
            if parsed.kind != releases::Kind::Episode || parsed.season != season || !parsed.episodes.contains(&episode) {
                let value = format!("S{:02}E{:02}", parsed.season, parsed.episodes.first().copied().unwrap_or(0));
                reject(decision, "episode_mismatch", "episode", value, format!("release does not contain requested S{season:02}E{episode:02}"));
            }
        }
        ScopeKind::Show => {}
    }
}

/// Prefers healthy swarms: one point per reported seeder, at most 100.
pub(super) fn apply_swarm_score(decision: &mut ReleaseDecision, seeders: i32) {
    let points = seeders.clamp(0, 100);
    decision.score = decision.score.saturating_add(points);
    decision.reasons.push(DecisionReason {
        code: "swarm_seeders".to_string(),
        kind: REASON_SCORE.to_string(),
        field: "seeders".to_string(),
        value: seeders.to_string(),
        points,
        message: format!("healthy swarm preference from {seeders} reported seeders"),
    });
}

/// Identifies the same release across indexers (by info hash) or within one
/// indexer (by GUID, else by title and size).
pub(super) fn candidate_key(indexer_id: &str, release: &indexers::Release) -> String {
    if !release.info_hash.is_empty() {
        format!("hash:{}", release.info_hash.to_uppercase())
    } else if !release.guid.is_empty() {
        format!("{indexer_id}:guid:{}", release.guid)
    } else {
        format!("{indexer_id}:title:{}:{}", release.title.to_lowercase(), release.size)
    }
}

/// "S01-S05", "Season 1-3", "Seasons 1 to 4", "Complete Series".
static SEVERAL_SEASONS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?i)(?:^|[^a-z0-9])(?:s[0-9]{1,2}[ ._]*-[ ._]*s?[0-9]{1,2}(?:[^0-9]|$)|seasons?[ ._]*[0-9]{1,2}[ ._]*(?:-|to|&|and)[ ._]*[0-9]{1,2}|complete[ ._]series)")
        .expect("static regex is valid")
});

/// True when a release name's title is the requested title. Accents, punctuation
/// and "&"/"and" do not matter, and release names may add a country or year
/// ("The Office US", "Castle 2009").
pub(super) fn same_title(parsed: &str, requested: &str) -> bool {
    let (parsed, requested) = (title_words(parsed), title_words(requested));
    if parsed.is_empty() || requested.is_empty() {
        return false;
    }
    let extra = |longer: &[String], shorter: &[String]| {
        longer.len() == shorter.len() + 1
            && longer[..shorter.len()] == *shorter
            && longer.last().is_some_and(|word| {
                matches!(word.as_str(), "us" | "uk" | "au" | "nz" | "ca") || (word.len() == 4 && word.starts_with(['1', '2']) && word.bytes().all(|b| b.is_ascii_digit()))
            })
    };
    // Only the release may carry the extra word: "Blade Runner" is not "Blade Runner 2049".
    parsed.concat() == requested.concat() || extra(&parsed, &requested)
}

fn title_words(value: &str) -> Vec<String> {
    let folded: String = value.to_lowercase().replace('&', " and ").chars().map(fold_accent).collect();
    folded
        .split(|character: char| !character.is_alphanumeric() && character != '\'' && character != '’')
        .map(|word| word.chars().filter(|character| character.is_alphanumeric()).collect::<String>())
        .filter(|word| !word.is_empty())
        .collect()
}

/// Release names are written without accents: "Amélie" is "Amelie".
fn fold_accent(character: char) -> char {
    match character {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
        'ñ' | 'ń' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' => 'u',
        'ý' | 'ÿ' => 'y',
        'š' | 'ś' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        'ł' => 'l',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::*, testutil::blank_request};

    fn query(scope: RequestScope, media_type: MediaType, title: &str, year: i32) -> ReleaseSearchQuery {
        let mut request = blank_request();
        request.media = MediaRef::new("imdb", media_type, "tt1");
        request.external_ids = ExternalIds::from([("imdb".into(), "tt1".into()), ("TMDB ".into(), " 42 ".into())]);
        request.title = title.into();
        request.scope = scope;
        ReleaseSearchQuery { request, year }
    }

    fn decide(query: &ReleaseSearchQuery, title: &str) -> ReleaseDecision {
        let parsed = releases::parse(title);
        let mut decision = release_decision(scoring::evaluate(&profile(&query.request.quality_profile), &parsed));
        apply_identity(&mut decision, query, &parsed);
        apply_resolution_fallback(&mut decision, &query.request.quality_profile, &parsed);
        decision
    }

    fn codes(decision: &ReleaseDecision) -> Vec<&str> {
        decision.reasons.iter().filter(|reason| reason.kind == REASON_REJECTION).map(|reason| reason.code.as_str()).collect()
    }

    #[test]
    fn provider_query_carries_all_external_ids() {
        let built = provider_query(&query(RequestScope::episode(1, 2), MediaType::Tv, "Severance", 2022)).unwrap();
        assert_eq!(built.media_type, indexers::MediaType::Tv);
        assert_eq!((built.season, built.episode, built.year, built.limit), (Some(1), Some(2), 2022, 100));
        assert_eq!(built.external_id("imdb"), "tt1");
        assert_eq!(built.external_id("tmdb"), "42");
        let movie = provider_query(&query(RequestScope::movie(), MediaType::Movie, "Arrival", 0)).unwrap();
        assert_eq!((movie.season, movie.episode), (None, None));
        // A scope that contradicts the media type is refused by releasekit.
        assert!(provider_query(&query(RequestScope::season(1), MediaType::Movie, "Arrival", 0)).is_err());
    }

    #[test]
    fn identity_rules() {
        let movie = query(RequestScope::movie(), MediaType::Movie, "Blade Runner 2049", 2017);
        let good = decide(&movie, "Blade.Runner.2049.2017.1080p.BluRay.x265-GROUP");
        assert!(good.accepted, "{good:?}");
        assert!(good.score > 0);
        assert_eq!(codes(&decide(&movie, "Blade.Runner.1982.1080p.BluRay.x264-GROUP")), ["year_mismatch", "title_mismatch"]);
        let nearby = decide(&movie, "Blade.Runner.2049.2018.1080p.BluRay.x264-GROUP");
        assert!(codes(&nearby).is_empty() && nearby.score < decide(&movie, "Blade.Runner.2049.2017.1080p.BluRay.x264-GROUP").score);
        assert!(codes(&decide(&movie, "Blade.Runner.2049.S01E01.1080p.WEB-DL")).contains(&"media_kind_mismatch"));
        assert!(!decide(&movie, "Blade.Runner.2049.2017.2160p.WEB-DL.x265-GROUP").accepted, "the 1080p profile accepts 4K");
        assert!(!decide(&movie, "Blade.Runner.2049.2017.1080p.CAM-GROUP").accepted);

        // Accents, "&" and an added country do not make it another title; a hyphen in the title is no release group.
        assert!(same_title("Amelie", "Amélie") && same_title("Fast and Furious", "Fast & Furious"));
        assert!(same_title("The Office US", "The Office") && !same_title("The Office Party", "The Office"));
        let xmen = query(RequestScope::movie(), MediaType::Movie, "X-Men", 2000);
        assert!(decide(&xmen, "X-Men.2000.1080p.BluRay.x264").accepted);
        let cam = query(RequestScope::movie(), MediaType::Movie, "Cam", 2018);
        assert!(decide(&cam, "Cam.2018.1080p.WEB-DL.x264-GROUP").accepted);
        let season = query(RequestScope::season(1), MediaType::Tv, "Breaking Bad", 0);
        assert!(decide(&season, "Breaking.Bad.S01.1080p.BluRay.x265-GROUP").accepted);
        assert!(codes(&decide(&season, "Breaking.Bad.S01-S05.1080p.BluRay.x265-GROUP")).contains(&"several_seasons"));

        let episode = query(RequestScope::episode(1, 2), MediaType::Tv, "Severance", 0);
        assert!(decide(&episode, "Severance.S01E02.1080p.WEB-DL.x265-GROUP").accepted);
        assert_eq!(codes(&decide(&episode, "Severance.S01E03.1080p.WEB-DL.x265-GROUP")), ["episode_mismatch"]);
        assert_eq!(codes(&decide(&episode, "Severance.S01.1080p.WEB-DL.x265-GROUP")), ["episode_mismatch"]);
        let season = query(RequestScope::season(1), MediaType::Tv, "Severance", 0);
        assert!(decide(&season, "Severance.S01.1080p.WEB-DL.x265-GROUP").accepted);
        assert_eq!(codes(&decide(&season, "Severance.S02.1080p.WEB-DL.x265-GROUP")), ["season_mismatch"]);
        assert_eq!(codes(&decide(&season, "Severance.S01E02.1080p.WEB-DL.x265-GROUP")), ["season_mismatch"]);

        assert!(same_title("Blade.Runner: 2049!", "blade runner 2049"));
        assert!(!same_title("", ""));
    }

    #[test]
    fn lower_and_unknown_resolutions_are_fallbacks() {
        let mut show = query(RequestScope::season(1), MediaType::Tv, "Example Show", 0);
        let score = |query: &ReleaseSearchQuery, title: &str| {
            let decision = decide(query, title);
            assert!(decision.accepted, "{title}: {decision:?}");
            decision.score
        };
        // The best unlabelled and lower releases still rank below the plainest wanted one.
        let wanted = score(&show, "Example.Show.S01.720p.HDTV-GROUP");
        let lower = score(&show, "Example.Show.S01.480p.BluRay.REMUX.x265.PROPER-GROUP");
        let unknown = score(&show, "Example.Show.S01.BluRay.REMUX.x265.PROPER-GROUP");
        assert!(wanted > lower + 100 && lower > unknown + 100, "{wanted} {lower} {unknown}");
        assert_eq!(codes(&decide(&show, "Example.Show.S01.2160p.WEB-DL.x265-GROUP")), ["disallowed_resolution"]);
        // The other checks hold for fallbacks as well.
        assert_eq!(codes(&decide(&show, "Example.Show.S02.480p.WEB-DL-GROUP")), ["season_mismatch"]);
        assert_eq!(codes(&decide(&show, "Other.Show.S01.WEB-DL-GROUP")), ["title_mismatch"]);
        assert!(!decide(&show, "Example.Show.S01.CAM-GROUP").accepted);

        show.request.quality_profile = "4k".into();
        assert!(score(&show, "Example.Show.S01.2160p.HDTV-GROUP") > score(&show, "Example.Show.S01.1080p.BluRay.x265-GROUP") + 100);
        show.request.quality_profile = "any".into();
        assert!(score(&show, "Example.Show.S01.480p.WEB-DL-GROUP") > 0);
    }

    #[test]
    fn profiles_swarm_and_keys() {
        assert_eq!(profile("1080p-only").allowed_resolutions, ["1080p"]);
        assert!(profile("any").allowed_resolutions.is_empty() && !profile("any").reject_unknown_resolution);
        assert_eq!(profile(" 1080P "), profile("unknown profile"));
        let mut decision = ReleaseDecision { accepted: true, score: 10, reasons: Vec::new() };
        apply_swarm_score(&mut decision, 250);
        apply_swarm_score(&mut decision, -5);
        assert_eq!(decision.score, 110);
        assert_eq!((decision.reasons[0].points, decision.reasons[0].value.as_str(), decision.reasons[1].points), (100, "250", 0));

        let by_hash = indexers::Release { info_hash: "abc".into(), guid: "g".into(), ..Default::default() };
        assert_eq!(candidate_key("a", &by_hash), candidate_key("b", &by_hash));
        let by_guid = indexers::Release { guid: "g".into(), ..Default::default() };
        assert_ne!(candidate_key("a", &by_guid), candidate_key("b", &by_guid));
        let by_title = indexers::Release { title: "Movie".into(), size: 5, ..Default::default() };
        assert_eq!(candidate_key("a", &by_title), "a:title:movie:5");
    }
}
