//! Picks the release to download when nobody chooses one.
//!
//! The search already ranks releases by quality (the request's profile) with
//! a small bonus for seeders. Picking needs a different trade: a slightly
//! better encode that few people share downloads slowly or never, and a
//! release far smaller than its peers is usually a fake or a very poor
//! encode. A [`PickPolicy`] weighs these; `pickbench` compares policies on
//! real searches so the weights can be tuned.

use super::types::{REASON_LOWER_RESOLUTION, REASON_UNKNOWN_RESOLUTION, ReleaseCandidate};

/// How much the swarm, the size and the quality each count.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PickPolicy {
    pub name: &'static str,
    /// Releases with fewer seeders are only taken when no release has as many.
    pub min_seeders: i32,
    /// Points for each doubling of seeders above `min_seeders`, up to `seeder_cap`.
    /// The quality profile gives 150 points between 720p and 1080p and 40
    /// between WEB-DL and WEBRip, so this is the exchange rate.
    pub seeder_points: f64,
    pub seeder_cap: i32,
    /// A release smaller than this share of the median size of its
    /// resolution is left out, once there are three to compare.
    pub min_size_ratio: f64,
    /// Points taken for each doubling above that median size: a remux of an
    /// episode takes long to fetch and the profile already pays for it.
    pub oversize_points: f64,
}

/// The default: quality first, but a well shared release beats a slightly
/// better one that hardly anyone seeds.
pub const BALANCED: PickPolicy =
    PickPolicy { name: "balanced", min_seeders: 5, seeder_points: 40.0, seeder_cap: 200, min_size_ratio: 0.25, oversize_points: 20.0 };

/// For watching while it downloads: the swarm must keep up with playback.
pub const STREAMING: PickPolicy =
    PickPolicy { name: "streaming", min_seeders: 15, seeder_points: 70.0, seeder_cap: 400, min_size_ratio: 0.25, oversize_points: 40.0 };

/// Comparison points for `pickbench`.
pub const QUALITY_FIRST: PickPolicy =
    PickPolicy { name: "quality-first", min_seeders: 3, seeder_points: 15.0, seeder_cap: 100, min_size_ratio: 0.25, oversize_points: 0.0 };
pub const SWARM_FIRST: PickPolicy =
    PickPolicy { name: "swarm-first", min_seeders: 10, seeder_points: 90.0, seeder_cap: 500, min_size_ratio: 0.25, oversize_points: 30.0 };

pub const POLICIES: [PickPolicy; 4] = [BALANCED, STREAMING, QUALITY_FIRST, SWARM_FIRST];

/// The chosen release and a sentence on why.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoPick<'a> {
    pub candidate: &'a ReleaseCandidate,
    pub value: f64,
    pub reason: String,
}

/// The policy for a download that will be watched while it loads, or not.
pub fn policy_for(streaming: bool) -> &'static PickPolicy {
    if streaming { &STREAMING } else { &BALANCED }
}

/// The candidate's points from the quality profile, without the search's own seeder bonus.
pub fn quality_points(candidate: &ReleaseCandidate) -> i32 {
    let swarm: i32 = candidate.decision.reasons.iter().filter(|reason| reason.code == "swarm_seeders").map(|reason| reason.points).sum();
    candidate.decision.score.saturating_sub(swarm)
}

/// 0 for the requested quality, 1 for a lower resolution, 2 for a release that
/// does not say its resolution.
pub fn fallback_level(candidate: &ReleaseCandidate) -> u8 {
    let has = |code: &str| candidate.decision.reasons.iter().any(|reason| reason.code == code);
    if has(REASON_UNKNOWN_RESOLUTION) {
        2
    } else {
        u8::from(has(REASON_LOWER_RESOLUTION))
    }
}

/// Picks among the accepted releases that can be downloaded, and among the
/// fallbacks only when none has the requested quality. `items` are in
/// the search's ranking, which breaks ties.
pub fn auto_pick<'a>(items: &'a [ReleaseCandidate], policy: &PickPolicy) -> Option<AutoPick<'a>> {
    let usable: Vec<&ReleaseCandidate> = items.iter().filter(|item| item.decision.accepted && !item.download_url.trim().is_empty()).collect();
    let level = usable.iter().map(|item| fallback_level(item)).min()?;
    let usable: Vec<&ReleaseCandidate> = usable.into_iter().filter(|item| fallback_level(item) == level).collect();
    let plausible: Vec<&ReleaseCandidate> = usable.iter().copied().filter(|item| !undersized(item, &usable, policy)).collect();
    let pool = if plausible.is_empty() { usable.clone() } else { plausible };

    let shared: Vec<&ReleaseCandidate> = pool.iter().copied().filter(|item| item.seeders >= policy.min_seeders).collect();
    if shared.is_empty() {
        // Nothing is well shared: the most shared release has the best chance to finish.
        let best = pool.iter().copied().reduce(|best, item| if item.seeders > best.seeders { item } else { best })?;
        let reason = format!(
            "{}; no release had {} or more seeders, so the most shared of {} was taken",
            describe(best),
            policy.min_seeders,
            pool.len()
        );
        return Some(AutoPick { candidate: best, value: f64::from(quality_points(best)), reason });
    }

    let mut best: Option<(&ReleaseCandidate, f64)> = None;
    for item in &shared {
        let value = value(item, &pool, policy);
        if best.is_none_or(|(_, top)| value > top + f64::EPSILON) {
            best = Some((item, value));
        }
    }
    let (candidate, value) = best?;
    let top_quality = shared.iter().map(|item| quality_points(item)).max().unwrap_or_default();
    let reason = if quality_points(candidate) < top_quality {
        format!("{}; better shared than the higher quality releases among {}", describe(candidate), shared.len())
    } else {
        format!("{}; the best quality among {} well shared releases", describe(candidate), shared.len())
    };
    Some(AutoPick { candidate, value, reason })
}

fn value(item: &ReleaseCandidate, pool: &[&ReleaseCandidate], policy: &PickPolicy) -> f64 {
    let seeders = f64::from(item.seeders.clamp(policy.min_seeders.max(1), policy.seeder_cap.max(1)));
    let floor = f64::from(policy.min_seeders.max(1));
    let swarm = policy.seeder_points * (seeders / floor).log2();
    let oversize = match median_size(item, pool) {
        Some(median) if item.size > median => policy.oversize_points * (item.size as f64 / median as f64).log2(),
        _ => 0.0,
    };
    f64::from(quality_points(item)) + swarm - oversize
}

fn undersized(item: &ReleaseCandidate, pool: &[&ReleaseCandidate], policy: &PickPolicy) -> bool {
    item.size > 0 && median_size(item, pool).is_some_and(|median| (item.size as f64) < median as f64 * policy.min_size_ratio)
}

/// The median size of releases with the same resolution, once there are three.
fn median_size(item: &ReleaseCandidate, pool: &[&ReleaseCandidate]) -> Option<i64> {
    let mut sizes: Vec<i64> =
        pool.iter().filter(|other| other.size > 0 && other.parsed.resolution == item.parsed.resolution).map(|other| other.size).collect();
    if sizes.len() < 3 {
        return None;
    }
    sizes.sort_unstable();
    Some(sizes[sizes.len() / 2])
}

fn describe(item: &ReleaseCandidate) -> String {
    let mut parts: Vec<String> = Vec::new();
    for value in [&item.parsed.resolution, &item.parsed.source, &item.parsed.video_codec] {
        if !value.is_empty() {
            parts.push(value.clone());
        }
    }
    if item.size > 0 {
        parts.push(format!("{:.1} GB", item.size as f64 / 1e9));
    }
    parts.push(format!("{} seeders", item.seeders));
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{DecisionReason, ParsedRelease, ReleaseDecision};

    fn release(id: &str, resolution: &str, quality: i32, seeders: i32, gigabytes: f64) -> ReleaseCandidate {
        let swarm = seeders.clamp(0, 100);
        ReleaseCandidate {
            id: id.into(),
            seeders,
            size: (gigabytes * 1e9) as i64,
            download_url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".into(),
            parsed: ParsedRelease { resolution: resolution.into(), ..ParsedRelease::default() },
            decision: ReleaseDecision {
                accepted: true,
                score: quality + swarm,
                reasons: vec![DecisionReason { code: "swarm_seeders".into(), points: swarm, ..DecisionReason::default() }],
            },
            ..ReleaseCandidate::default()
        }
    }

    fn pick(items: &[ReleaseCandidate], policy: &PickPolicy) -> Option<String> {
        auto_pick(items, policy).map(|pick| pick.candidate.id.clone())
    }

    #[test]
    fn quality_wins_until_the_swarm_is_thin() {
        // 1080p WEB-DL (420) against 1080p remux (480): remux wins only while both are shared alike.
        let alike = [release("remux", "1080p", 480, 60, 12.0), release("web", "1080p", 420, 60, 3.0), release("rip", "1080p", 380, 50, 2.5)];
        assert_eq!(pick(&alike, &QUALITY_FIRST).as_deref(), Some("remux"));
        let thin = [release("remux", "1080p", 480, 7, 12.0), release("web", "1080p", 420, 150, 3.0), release("rip", "1080p", 380, 50, 2.5)];
        assert_eq!(pick(&thin, &BALANCED).as_deref(), Some("web"));
        // 720p with a huge swarm does not beat 1080p that is shared well enough.
        let resolutions = [release("1080", "1080p", 420, 25, 3.0), release("720", "720p", 270, 900, 1.2)];
        assert_eq!(pick(&resolutions, &BALANCED).as_deref(), Some("1080"));
    }

    #[test]
    fn unshared_and_implausible_releases_are_avoided() {
        let rare = [release("a", "1080p", 420, 1, 3.0), release("b", "1080p", 400, 3, 3.0), release("c", "720p", 270, 2, 1.0)];
        let picked = auto_pick(&rare, &BALANCED).unwrap();
        assert_eq!(picked.candidate.id, "b");
        assert!(picked.reason.contains("most shared"), "{}", picked.reason);
        // A tiny "1080p" file among 3 GB peers is a fake, however many seeders it claims.
        let fake = [release("fake", "1080p", 440, 900, 0.3), release("a", "1080p", 420, 40, 3.0), release("b", "1080p", 400, 30, 2.8)];
        assert_eq!(pick(&fake, &BALANCED).as_deref(), Some("a"));
        // Streaming needs more seeders than downloading.
        let modest = [release("best", "1080p", 540, 8, 3.0), release("shared", "1080p", 400, 60, 3.0)];
        assert_eq!(pick(&modest, &BALANCED).as_deref(), Some("best"));
        assert_eq!(pick(&modest, &STREAMING).as_deref(), Some("shared"));
    }

    #[test]
    fn fallbacks_are_only_taken_when_nothing_better_exists() {
        let fallback = |id: &str, resolution: &str, code: &str| {
            let mut item = release(id, resolution, 400, 900, 3.0);
            item.decision.reasons.push(DecisionReason { code: code.into(), ..DecisionReason::default() });
            item
        };
        let (lower, unknown) = (fallback("lower", "480p", REASON_LOWER_RESOLUTION), fallback("unknown", "", REASON_UNKNOWN_RESOLUTION));
        let wanted = release("wanted", "720p", 200, 1, 1.0);
        assert_eq!(pick(&[unknown.clone(), lower.clone(), wanted], &BALANCED).as_deref(), Some("wanted"));
        assert_eq!(pick(&[unknown.clone(), lower], &BALANCED).as_deref(), Some("lower"));
        assert_eq!(pick(&[unknown], &BALANCED).as_deref(), Some("unknown"));
    }

    #[test]
    fn rejected_and_linkless_releases_are_never_picked() {
        let mut rejected = release("rejected", "1080p", 900, 900, 3.0);
        rejected.decision.accepted = false;
        let mut hidden = release("hidden", "1080p", 900, 900, 3.0);
        hidden.download_url.clear();
        assert_eq!(pick(&[rejected.clone(), hidden.clone()], &BALANCED), None);
        assert_eq!(pick(&[rejected, hidden, release("ok", "720p", 200, 9, 1.0)], &BALANCED).as_deref(), Some("ok"));
        assert_eq!(quality_points(&release("q", "1080p", 420, 250, 3.0)), 420);
    }
}
