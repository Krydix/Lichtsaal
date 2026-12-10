//! Quality profiles, identity checks and the conversion between releasekit
//! types and the application's persisted representation.

use std::collections::BTreeMap;

use releasekit::{indexers, releases, scoring};

use crate::{
    app::{DecisionReason, MediaType, ParsedRelease, REASON_REJECTION, REASON_SCORE, ReleaseDecision, ReleaseSearchQuery, ScopeKind},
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
        rejected_terms: names(&["cam", "telesync", "sample"]),
        resolution_scores: scores(&[("2160p", 400), ("1080p", 300), ("1080i", 220), ("720p", 150), ("576p", 50), ("480p", 25)]),
        source_scores: scores(&[("remux", 180), ("blu-ray", 140), ("web-dl", 120), ("web-rip", 80), ("hdtv", 40), ("dvd", 10)]),
        video_codec_scores: scores(&[("av1", 40), ("h265", 35), ("h264", 20)]),
        proper_score: 20,
        repack_score: 20,
        ..scoring::Profile::default()
    };
    match name.trim().to_lowercase().as_str() {
        "4k" => {
            base.allowed_resolutions = names(&["2160p"]);
            base.reject_unknown_resolution = true;
        }
        "any" => {}
        _ => {
            base.allowed_resolutions = names(&["1080p", "1080i", "720p"]);
            base.reject_unknown_resolution = true;
        }
    }
    base
}

fn reject(decision: &mut ReleaseDecision, code: &str, field: &str, value: String, message: String) {
    decision.accepted = false;
    decision.reasons.insert(
        0,
        DecisionReason { code: code.to_string(), kind: REASON_REJECTION.to_string(), field: field.to_string(), value, points: 0, message },
    );
}

/// Rejects releases that are not the requested title, year, season or
/// episode, whatever their quality.
pub(super) fn apply_identity(decision: &mut ReleaseDecision, query: &ReleaseSearchQuery, parsed: &releases::Release) {
    let request = &query.request;
    if !same_title(&parsed.title, &request.title) {
        let message = format!("parsed title {:?} does not match requested title {:?}", parsed.title, request.title);
        reject(decision, "title_mismatch", "title", parsed.title.clone(), message);
    }
    if query.year > 0 && parsed.year > 0 && parsed.year != query.year {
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
            if parsed.kind != releases::Kind::SeasonPack || parsed.season != season {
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

pub(super) fn same_title(left: &str, right: &str) -> bool {
    let left = normalize_title(left);
    !left.is_empty() && left == normalize_title(right)
}

fn normalize_title(value: &str) -> String {
    value.to_lowercase().chars().filter(|character| character.is_alphanumeric()).collect()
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
        assert!(codes(&decide(&movie, "Blade.Runner.2049.S01E01.1080p.WEB-DL")).contains(&"media_kind_mismatch"));
        assert!(!decide(&movie, "Blade.Runner.2049.2017.2160p.WEB-DL.x265-GROUP").accepted, "the 1080p profile accepts 4K");
        assert!(!decide(&movie, "Blade.Runner.2049.2017.1080p.CAM-GROUP").accepted);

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
    fn profiles_swarm_and_keys() {
        assert_eq!(profile("4k").allowed_resolutions, ["2160p"]);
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
