//! Tunes the automatic release picker on real searches.
//!
//! `record` asks the running Lichtsaal on this computer to search releases
//! for every title in a list, through its VPN and enabled sources, without
//! requesting or downloading anything, and saves each answer. `report`
//! then shows what each picking policy would take for every title, so the
//! weights in `media::app::autopick` can be compared and tuned offline.
//!
//! ```text
//! cargo run -p media --example pickbench -- record [--shows FILE] [--out DIR] [--data-dir DIR]
//! cargo run -p media --example pickbench -- report [--dir DIR] [--markdown FILE]
//! ```
//!
//! Lichtsaal must be open, with the VPN connected, for `record`.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use media::app::{
    ReleaseCandidate, ReleaseSearchResult,
    autopick::{self, PickPolicy},
    ranked_release,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const DEFAULT_SHOWS: &str = include_str!("shows.json");

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Show {
    title: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    year: i32,
    #[serde(default)]
    season: Option<i32>,
    #[serde(default)]
    episode: Option<i32>,
    #[serde(default)]
    quality: Option<String>,
}

impl Show {
    fn label(&self) -> String {
        let mut label = self.title.clone();
        match (self.season, self.episode) {
            (Some(season), Some(episode)) => write!(label, " S{season:02}E{episode:02}").unwrap(),
            (Some(season), None) => write!(label, " S{season:02}").unwrap(),
            _ if self.year > 0 => write!(label, " ({})", self.year).unwrap(),
            _ => {}
        }
        write!(label, " [{}]", self.quality()).unwrap();
        label
    }

    fn quality(&self) -> &str {
        self.quality.as_deref().unwrap_or("1080p")
    }

    fn scope(&self) -> Value {
        match (self.kind.as_str(), self.season, self.episode) {
            ("movie", ..) => json!({"kind": "movie"}),
            (_, Some(season), Some(episode)) => json!({"kind": "episode", "season": season, "episode": episode}),
            (_, Some(season), None) => json!({"kind": "season", "season": season}),
            _ => json!({"kind": "show"}),
        }
    }

    fn file_name(&self, index: usize) -> String {
        let slug: String = self.label().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let slug: Vec<&str> = slug.split('-').filter(|part| !part.is_empty()).collect();
        format!("{:02}-{}.json", index + 1, slug.join("-"))
    }
}

#[derive(Serialize, Deserialize)]
struct Recording {
    show: Show,
    media: Value,
    result: ReleaseSearchResult,
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let mut options: BTreeMap<String, String> = BTreeMap::new();
    while let Some(flag) = args.next() {
        let Some(name) = flag.strip_prefix("--") else { bail!("unexpected argument {flag:?}") };
        options.insert(name.to_string(), args.next().with_context(|| format!("--{name} needs a value"))?);
    }
    let dir = PathBuf::from(options.get("dir").or(options.get("out")).cloned().unwrap_or_else(|| "target/pickbench".into()));
    match command.as_str() {
        "record" => record(&options, &dir).await,
        "report" => report(&dir, options.get("markdown").map(PathBuf::from)),
        _ => bail!("usage: pickbench record [--shows FILE] [--out DIR] [--data-dir DIR] | report [--dir DIR] [--markdown FILE]"),
    }
}

/// Where the running app says it listens, and the token for assistants on this computer.
fn connection(options: &BTreeMap<String, String>) -> Result<(String, String)> {
    let data = match options.get("data-dir") {
        Some(dir) => PathBuf::from(dir),
        None => match std::env::var_os("LICHTSAAL_DATA_DIR").filter(|dir| !dir.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => platform::data_base().context("no data folder on this system; pass --data-dir")?.join("Lichtsaal"),
        },
    };
    let file = data.join("agent.json");
    let stored: Value = serde_json::from_slice(&std::fs::read(&file).with_context(|| format!("read {}; open Lichtsaal first", file.display()))?)?;
    let url = stored["url"].as_str().unwrap_or_default();
    let base = url.strip_suffix("/api/mcp").context("unexpected address in agent.json")?.to_string();
    Ok((base, stored["token"].as_str().unwrap_or_default().to_string()))
}

async fn record(options: &BTreeMap<String, String>, out: &Path) -> Result<()> {
    let shows: Vec<Show> = match options.get("shows") {
        Some(file) => serde_json::from_slice(&std::fs::read(file)?)?,
        None => serde_json::from_str(DEFAULT_SHOWS)?,
    };
    let (base, token) = connection(options)?;
    let http = reqwest::Client::builder().timeout(Duration::from_secs(60)).build()?;
    std::fs::create_dir_all(out)?;
    let api = |path: &str| format!("{base}/api/media/v1{path}");
    for (index, show) in shows.iter().enumerate() {
        let kind = if show.kind == "movie" { "movie" } else { "tv" };
        let found: Value = http
            .get(api("/catalog/search"))
            .bearer_auth(&token)
            .query(&[("q", show.title.as_str()), ("type", kind), ("limit", "10")])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let items = found["items"].as_array().cloned().unwrap_or_default();
        let same = |item: &&Value| item["title"].as_str().is_some_and(|title| title.eq_ignore_ascii_case(&show.title));
        let year = |item: &&Value| show.year == 0 || item["year"].as_i64() == Some(i64::from(show.year));
        let Some(item) = items.iter().find(|item| same(item) && year(item)).or_else(|| items.iter().find(year)).or(items.first()) else {
            println!("{:<48} not in the catalog", show.label());
            continue;
        };
        let body = json!({
            "media": item["media"], "title": item["title"], "scope": show.scope(),
            "qualityProfile": show.quality(), "requestedBy": "tool:pickbench",
        });
        let response = http.post(api("/requests/preview")).bearer_auth(&token).json(&body).send().await?;
        if !response.status().is_success() {
            let status = response.status();
            println!("{:<48} search failed: {status} {}", show.label(), response.text().await.unwrap_or_default());
            continue;
        }
        let result: ReleaseSearchResult = response.json().await?;
        let accepted = result.items.iter().filter(|candidate| candidate.decision.accepted).count();
        println!("{:<48} {:>3} releases, {:>3} fit", show.label(), result.items.len(), accepted);
        let recording = Recording { show: show.clone(), media: item["media"].clone(), result };
        std::fs::write(out.join(show.file_name(index)), serde_json::to_vec_pretty(&recording)?)?;
        // Be gentle with the sources.
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    println!("\nSaved to {}. Next: pickbench report --dir {}", out.display(), out.display());
    Ok(())
}

/// A way to pick: the old ranked rule, or a policy from `autopick`.
enum Picker {
    Ranked { streaming: bool },
    Policy(PickPolicy),
}

impl Picker {
    fn name(&self) -> String {
        match self {
            Self::Ranked { streaming: false } => "ranked (old)".into(),
            Self::Ranked { streaming: true } => "ranked streaming (old)".into(),
            Self::Policy(policy) => policy.name.into(),
        }
    }

    fn pick<'a>(&self, items: &'a [ReleaseCandidate]) -> Option<&'a ReleaseCandidate> {
        match self {
            Self::Ranked { streaming } => ranked_release(items, *streaming),
            Self::Policy(policy) => autopick::auto_pick(items, policy).map(|pick| pick.candidate),
        }
    }
}

#[derive(Default)]
struct Tally {
    picks: usize,
    seeders: Vec<i32>,
    quality: Vec<i32>,
    gigabytes: Vec<f64>,
    thin: usize,
    differs: usize,
}

fn median<T: Copy + PartialOrd>(values: &[T]) -> Option<T> {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    sorted.get(sorted.len() / 2).copied()
}

fn summary(item: &ReleaseCandidate) -> String {
    let parsed = &item.parsed;
    let tags: Vec<&str> = [parsed.resolution.as_str(), parsed.source.as_str(), parsed.video_codec.as_str()].into_iter().filter(|tag| !tag.is_empty()).collect();
    format!("{:<24} {:>6.1} GB {:>5} seeders  q{:<4} {}", tags.join(" "), item.size as f64 / 1e9, item.seeders, autopick::quality_points(item), item.title)
}

fn report(dir: &Path, markdown: Option<PathBuf>) -> Result<()> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("read {}; run pickbench record first", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    let pickers: Vec<Picker> = [Picker::Ranked { streaming: false }, Picker::Ranked { streaming: true }]
        .into_iter()
        .chain(autopick::POLICIES.into_iter().map(Picker::Policy))
        .collect();
    let mut tallies: Vec<Tally> = pickers.iter().map(|_| Tally::default()).collect();
    let mut text = String::new();
    let mut table = String::from("| Title | Fit | ");
    table += &pickers.iter().map(Picker::name).collect::<Vec<_>>().join(" | ");
    table += " |\n|---|---|";
    table += &"---|".repeat(pickers.len());
    table += "\n";

    for file in &files {
        let recording: Recording = serde_json::from_slice(&std::fs::read(file)?).with_context(|| format!("parse {}", file.display()))?;
        let mut items = recording.result.items;
        // Links are not saved; every recorded release could be downloaded.
        for item in &mut items {
            item.download_url = "recorded".into();
        }
        let accepted = items.iter().filter(|item| item.decision.accepted).count();
        writeln!(text, "\n{}  ({} releases, {} fit)", recording.show.label(), items.len(), accepted)?;
        let mut row = format!("| {} | {accepted}/{} |", recording.show.label(), items.len());
        let baseline = pickers[0].pick(&items).map(|item| item.id.clone());
        for (picker, tally) in pickers.iter().zip(&mut tallies) {
            match picker.pick(&items) {
                Some(item) => {
                    writeln!(text, "  {:<24} {}", picker.name(), summary(item))?;
                    write!(row, " {} {} · {} seeders · {:.1} GB |", item.parsed.resolution, item.parsed.source, item.seeders, item.size as f64 / 1e9)?;
                    tally.picks += 1;
                    tally.seeders.push(item.seeders);
                    tally.quality.push(autopick::quality_points(item));
                    tally.gigabytes.push(item.size as f64 / 1e9);
                    tally.thin += usize::from(item.seeders < 10);
                    tally.differs += usize::from(baseline.as_deref() != Some(item.id.as_str()));
                }
                None => {
                    writeln!(text, "  {:<24} nothing", picker.name())?;
                    row += " — |";
                }
            }
        }
        table += &row;
        table += "\n";
    }

    let mut totals = format!("\n{} titles\n{:<24} {:>5} {:>8} {:>8} {:>8} {:>6} {:>8}\n", files.len(), "policy", "picks", "seeders", "quality", "GB", "<10", "differs");
    let mut totals_md = String::from("| Policy | Picks | Median seeders | Median quality | Median GB | Under 10 seeders | Differs from old |\n|---|---|---|---|---|---|---|\n");
    for (picker, tally) in pickers.iter().zip(&tallies) {
        let (seeders, quality, gigabytes) = (median(&tally.seeders).unwrap_or(0), median(&tally.quality).unwrap_or(0), median(&tally.gigabytes).unwrap_or(0.0));
        writeln!(totals, "{:<24} {:>5} {:>8} {:>8} {:>8.1} {:>6} {:>8}", picker.name(), tally.picks, seeders, quality, gigabytes, tally.thin, tally.differs)?;
        writeln!(totals_md, "| {} | {} | {seeders} | {quality} | {gigabytes:.1} | {} | {} |", picker.name(), tally.picks, tally.thin, tally.differs)?;
    }
    print!("{text}{totals}");
    if let Some(path) = markdown {
        std::fs::write(&path, format!("# Release picker comparison\n\n{totals_md}\n{table}"))?;
        println!("\nWrote {}", path.display());
    }
    Ok(())
}
