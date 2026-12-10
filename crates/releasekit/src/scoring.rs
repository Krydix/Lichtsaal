//! Applies a deterministic, explainable quality profile to a release.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::releases::Release;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasonKind {
    #[default]
    Score,
    Rejection,
    Information,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    pub code: String,
    pub kind: ReasonKind,
    pub field: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
    pub points: i32,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub accepted: bool,
    pub score: i32,
    pub reasons: Vec<Reason>,
}

/// Hard constraints and soft preferences. Empty allowed lists permit any
/// value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub allowed_resolutions: Vec<String>,
    pub allowed_sources: Vec<String>,
    pub allowed_video_codecs: Vec<String>,
    pub allowed_audio_codecs: Vec<String>,
    pub allowed_languages: Vec<String>,
    pub required_languages: Vec<String>,
    pub reject_unknown_resolution: bool,
    pub reject_unknown_source: bool,
    pub reject_hdr: bool,
    pub reject_dolby_vision: bool,
    pub resolution_scores: BTreeMap<String, i32>,
    pub source_scores: BTreeMap<String, i32>,
    pub video_codec_scores: BTreeMap<String, i32>,
    pub audio_codec_scores: BTreeMap<String, i32>,
    pub language_scores: BTreeMap<String, i32>,
    pub dynamic_range_scores: BTreeMap<String, i32>,
    pub preferred_terms: BTreeMap<String, i32>,
    pub rejected_terms: Vec<String>,
    pub proper_score: i32,
    pub repack_score: i32,
}

struct Builder {
    decision: Decision,
}

impl Builder {
    fn reject(&mut self, code: &str, field: &str, value: &str, message: String) {
        self.decision.accepted = false;
        self.decision.reasons.push(Reason {
            code: code.to_string(),
            kind: ReasonKind::Rejection,
            field: field.to_string(),
            value: value.to_string(),
            points: 0,
            message,
        });
    }

    fn score(&mut self, code: &str, field: &str, value: &str, points: i32, message: String) {
        if points == 0 {
            return;
        }
        self.decision.score = self.decision.score.saturating_add(points);
        self.decision.reasons.push(Reason {
            code: code.to_string(),
            kind: ReasonKind::Score,
            field: field.to_string(),
            value: value.to_string(),
            points,
            message,
        });
    }

    fn check_allowed(
        &mut self,
        field: &str,
        value: &str,
        allowed: &[String],
        reject_unknown: bool,
    ) {
        if value.is_empty() {
            if reject_unknown {
                self.reject(
                    &format!("unknown_{field}"),
                    field,
                    value,
                    format!("release does not declare {field}"),
                );
            }
            return;
        }
        if !allowed.is_empty() && !contains_fold(allowed, value) {
            self.reject(
                &format!("disallowed_{field}"),
                field,
                value,
                format!("{field} {value:?} is not allowed"),
            );
        }
    }

    fn score_map(&mut self, field: &str, value: &str, values: &BTreeMap<String, i32>) {
        if !value.is_empty() {
            self.score(
                &format!("preferred_{field}"),
                field,
                value,
                lookup_fold(values, value),
                format!("{field} preference for {value:?}"),
            );
        }
    }
}

/// Returns every applicable reason in a stable order. Hard rejections do not
/// suppress scoring explanations.
pub fn evaluate(profile: &Profile, release: &Release) -> Decision {
    let p = profile;
    let r = release;
    let mut b = Builder {
        decision: Decision {
            accepted: true,
            score: 0,
            reasons: Vec::new(),
        },
    };

    b.check_allowed(
        "resolution",
        &r.resolution,
        &p.allowed_resolutions,
        p.reject_unknown_resolution,
    );
    b.check_allowed(
        "source",
        &r.source,
        &p.allowed_sources,
        p.reject_unknown_source,
    );
    b.check_allowed(
        "video_codec",
        &r.video_codec,
        &p.allowed_video_codecs,
        false,
    );
    b.check_allowed(
        "audio_codec",
        &r.audio_codec,
        &p.allowed_audio_codecs,
        false,
    );
    for lang in sorted(&p.required_languages) {
        if !contains_fold(&r.languages, lang) {
            b.reject(
                "missing_language",
                "language",
                lang,
                format!("required language {lang:?} was not detected"),
            );
        }
    }
    if !p.allowed_languages.is_empty() {
        for lang in &r.languages {
            if lang != "multi" && lang != "dual" && !contains_fold(&p.allowed_languages, lang) {
                b.reject(
                    "disallowed_language",
                    "language",
                    lang,
                    format!("language {lang:?} is not allowed"),
                );
            }
        }
    }
    if p.reject_hdr && has_hdr(&r.dynamic_range) {
        b.reject(
            "hdr_rejected",
            "dynamic_range",
            &r.dynamic_range.join(","),
            "HDR releases are not allowed".into(),
        );
    }
    if p.reject_dolby_vision && contains_fold(&r.dynamic_range, "dolby-vision") {
        b.reject(
            "dolby_vision_rejected",
            "dynamic_range",
            "dolby-vision",
            "Dolby Vision releases are not allowed".into(),
        );
    }
    let upper_raw = format!(" {} ", normalize(&r.raw));
    for term in sorted(&p.rejected_terms) {
        if phrase_match(&upper_raw, term) {
            b.reject(
                "rejected_term",
                "term",
                term,
                format!("title contains rejected term {term:?}"),
            );
        }
    }

    b.score_map("resolution", &r.resolution, &p.resolution_scores);
    b.score_map("source", &r.source, &p.source_scores);
    b.score_map("video_codec", &r.video_codec, &p.video_codec_scores);
    b.score_map("audio_codec", &r.audio_codec, &p.audio_codec_scores);
    for value in sorted(&r.languages) {
        let points = lookup_fold(&p.language_scores, value);
        b.score(
            "preferred_language",
            "language",
            value,
            points,
            format!("language preference for {value:?}"),
        );
    }
    for value in sorted(&r.dynamic_range) {
        let points = lookup_fold(&p.dynamic_range_scores, value);
        b.score(
            "preferred_dynamic_range",
            "dynamic_range",
            value,
            points,
            format!("dynamic range preference for {value:?}"),
        );
    }
    for (term, points) in sorted_entries(&p.preferred_terms) {
        if phrase_match(&upper_raw, term) {
            b.score(
                "preferred_term",
                "term",
                term,
                points,
                format!("title contains preferred term {term:?}"),
            );
        }
    }
    if r.proper {
        b.score(
            "proper",
            "proper",
            "true",
            p.proper_score,
            "release is marked PROPER".into(),
        );
    }
    if r.repack {
        b.score(
            "repack",
            "repack",
            "true",
            p.repack_score,
            "release is marked REPACK or RERIP".into(),
        );
    }
    if b.decision.reasons.is_empty() {
        b.decision.reasons.push(Reason {
            code: "no_rules_matched".into(),
            kind: ReasonKind::Information,
            message: "release passed without matching a scored preference".into(),
            ..Reason::default()
        });
    }
    b.decision
}

fn has_hdr(values: &[String]) -> bool {
    values
        .iter()
        .any(|v| v == "hdr" || v.starts_with("hdr10") || v == "hlg")
}

fn equal_fold(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

fn contains_fold(values: &[String], wanted: &str) -> bool {
    values.iter().any(|v| equal_fold(v, wanted))
}

fn lookup_fold(map: &BTreeMap<String, i32>, wanted: &str) -> i32 {
    if let Some(points) = map.get(wanted) {
        return *points;
    }
    sorted_entries(map)
        .into_iter()
        .find(|(key, _)| equal_fold(key, wanted))
        .map_or(0, |(_, points)| points)
}

/// Case-insensitive, stable ordering.
fn sorted(values: &[String]) -> Vec<&str> {
    let mut out: Vec<&str> = values.iter().map(String::as_str).collect();
    out.sort_by_key(|v| v.to_lowercase());
    out
}

fn sorted_entries(map: &BTreeMap<String, i32>) -> Vec<(&str, i32)> {
    let mut out: Vec<(&str, i32)> = map.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    out.sort_by_key(|(k, _)| k.to_lowercase());
    out
}

/// Upper-cases and reduces the value to ASCII letter and digit runs joined
/// by single spaces.
fn normalize(value: &str) -> String {
    value
        .to_uppercase()
        .split(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit()))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn phrase_match(normalized: &str, term: &str) -> bool {
    normalized.contains(&format!(" {} ", normalize(term)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::releases::parse;

    fn list(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }
    fn map(values: &[(&str, i32)]) -> BTreeMap<String, i32> {
        values.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }
    fn codes(decision: &Decision) -> Vec<&str> {
        decision.reasons.iter().map(|r| r.code.as_str()).collect()
    }

    #[test]
    fn evaluate_accepts_and_explains_score() {
        let r = parse("Movie.2024.2160p.WEB-DL.DDP5.1.HDR.x265.REPACK-GROUP");
        let p = Profile {
            allowed_resolutions: list(&["1080p", "2160p"]),
            allowed_sources: list(&["web-dl"]),
            resolution_scores: map(&[("2160p", 100)]),
            source_scores: map(&[("web-dl", 40)]),
            video_codec_scores: map(&[("h265", 20)]),
            audio_codec_scores: map(&[("eac3", 10)]),
            dynamic_range_scores: map(&[("hdr", 15)]),
            preferred_terms: map(&[("group", 5)]),
            repack_score: 25,
            ..Profile::default()
        };
        let got = evaluate(&p, &r);
        assert!(got.accepted, "{got:?}");
        assert_eq!(got.score, 215);
        assert_eq!(
            codes(&got),
            [
                "preferred_resolution",
                "preferred_source",
                "preferred_video_codec",
                "preferred_audio_codec",
                "preferred_dynamic_range",
                "preferred_term",
                "repack"
            ]
        );
    }

    #[test]
    fn evaluate_returns_every_rejection() {
        let r = parse("Film.2024.720p.CAM.GERMAN.DV.HDR.xvid-BAD");
        let p = Profile {
            allowed_resolutions: list(&["1080p"]),
            allowed_sources: list(&["web-dl"]),
            allowed_video_codecs: list(&["h264", "h265"]),
            allowed_languages: list(&["en"]),
            required_languages: list(&["en"]),
            reject_hdr: true,
            reject_dolby_vision: true,
            rejected_terms: list(&["BAD"]),
            ..Profile::default()
        };
        let got = evaluate(&p, &r);
        assert!(!got.accepted);
        assert_eq!(
            codes(&got),
            [
                "disallowed_resolution",
                "disallowed_source",
                "disallowed_video_codec",
                "missing_language",
                "disallowed_language",
                "hdr_rejected",
                "dolby_vision_rejected",
                "rejected_term"
            ]
        );
    }

    #[test]
    fn evaluate_is_deterministic_and_explains_no_match() {
        let r = parse("Odd.Release");
        let p = Profile::default();
        let a = evaluate(&p, &r);
        let b = evaluate(&p, &r);
        assert_eq!(a, b);
        assert_eq!(codes(&a), ["no_rules_matched"]);
    }

    #[test]
    fn json_matches_go_tags() {
        let decision = evaluate(
            &Profile {
                allowed_resolutions: list(&["1080p"]),
                repack_score: 5,
                ..Profile::default()
            },
            &parse("Film.2024.720p.REPACK-GRP"),
        );
        assert_eq!(
            serde_json::to_value(&decision).unwrap(),
            serde_json::json!({
                "accepted": false,
                "score": 5,
                "reasons": [
                    {"code": "disallowed_resolution", "kind": "rejection", "field": "resolution", "value": "720p", "points": 0, "message": "resolution \"720p\" is not allowed"},
                    {"code": "repack", "kind": "score", "field": "repack", "value": "true", "points": 5, "message": "release is marked REPACK or RERIP"}
                ]
            })
        );
        let none = evaluate(&Profile::default(), &parse("Odd.Release"));
        assert_eq!(
            serde_json::to_string(&none.reasons[0]).unwrap(),
            r#"{"code":"no_rules_matched","kind":"information","field":"","points":0,"message":"release passed without matching a scored preference"}"#
        );
    }
}
