//! The tools an assistant can call. Results are trimmed to what a model
//! needs to decide or to say aloud: no artwork blobs, paths or internals.

use super::Mcp;
use crate::{
    pairing::Caller,
    screen::{Browse, Card},
};
use anyhow::{Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;

struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    /// JSON Schema `properties` and the names of the required ones.
    properties: fn() -> Value,
    required: &'static [&'static str],
    read_only: bool,
    needs: Needs,
}

/// Parts of Lichtsaal that not every build or setup has.
#[derive(Clone, Copy, PartialEq)]
enum Needs {
    Nothing,
    /// Lichtsaal's own window.
    Screen,
    /// Playing a download before it is complete.
    Watch,
}

const fn tool(name: &'static str, title: &'static str, description: &'static str, properties: fn() -> Value, required: &'static [&'static str]) -> Tool {
    Tool { name, title, description, properties, required, read_only: false, needs: Needs::Nothing }
}

const fn read(name: &'static str, title: &'static str, description: &'static str, properties: fn() -> Value, required: &'static [&'static str]) -> Tool {
    Tool { name, title, description, properties, required, read_only: true, needs: Needs::Nothing }
}

fn none() -> Value {
    json!({})
}

fn catalog_type() -> Value {
    json!({"type": "string", "enum": ["movie", "tv"], "description": "Film or series."})
}

const A2UI: &str = "view a2ui: A2UI v1.0 messages, each with \"version\": \"1.0\", applied in order. createSurface, with components and dataModel inline, \
replaces whatever you showed before. updateComponents and updateDataModel change the surface on the TV in place, so a later call with only \
updateDataModel refreshes it, for example new departure times. deleteSurface takes it off. Use the basic catalog (catalogId \
https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json, or leave it out) with display components only: Text, Image, Icon, Row, \
Column, List, Card and Divider. Nobody can tap the TV, so Button, TextField, CheckBox, ChoicePicker, Slider, DateTimeInput, Tabs, Modal, Video, \
AudioPlayer, actions and checks are refused. Bindings {\"@path\"}, templates {\"path\", \"componentId\"} with relative paths, and the functions \
formatString, formatNumber, formatCurrency, formatDate, pluralize, and, or, not and @index work. Text is Markdown: # is a huge display title or number, \
## and ### smaller serif headlines, #### a spaced capital section label, ##### a small grey label; **bold**, *italic*, and `code` prints as an \
inverted chip, for line numbers such as `U8`. variant caption is a grey italic note. Icons are black silhouettes: the basic catalog's names plus \
sun, cloud, rain, snow, storm, fog, wind, moon, train, bus, tram, subway and clock, or {\"svgPath\": \"M...\"} on a 24x24 grid. Images print in \
greyscale and load only from poster and thumbnail links in tool results. Lichtsaal draws the header itself, with the date and \"as of\" the \
time of your last update, and a ground along the bottom, so leave out date and time. The page is 16:9 with about 1750 by 800 pixels for your \
tree and does not scroll; a Row of Columns with weights makes newspaper columns, and a vertical Divider between them draws a column rule. \
Invalid messages change nothing and come back as A2UI validation errors with a path into messages.";

/// In a fixed order, so clients can cache the list.
const TOOLS: &[Tool] = &[
    read("now_playing", "Now playing", "What is on the TV right now: title, position, duration, paused, volume, and the YouTube queue.", none, &[]),
    tool(
        "control_playback",
        "Control playback",
        "Pause, resume, stop, skip, seek or set the volume of what is playing.",
        || {
            json!({
                "action": {"type": "string", "enum": ["pause", "resume", "toggle", "stop", "next", "previous", "seek", "seek_by", "volume"]},
                "seconds": {"type": "number", "description": "seek: position from the start. seek_by: offset, negative to go back."},
                "volume": {"type": "number", "minimum": 0, "maximum": 100, "description": "volume: percent."},
            })
        },
        &["action"],
    ),
    read(
        "search_library",
        "Search the library",
        "Films and series that are already on disk and play instantly. Without a query it lists the library. Shows carry nextEpisode, the episode to continue with.",
        || {
            json!({
                "query": {"type": "string", "description": "Words from the title. Leave out to list everything."},
                "kind": {"type": "string", "enum": ["movies", "tvshows"], "description": "Leave out for both."},
                "unwatched": {"type": "boolean", "description": "Only titles nobody has finished."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 25},
            })
        },
        &[],
    ),
    read(
        "get_library_item",
        "Library details",
        "Details of one library film or series. A series lists its episodes with the ids play_library_item needs.",
        || json!({"type": {"type": "string", "enum": ["movies", "tvshows"]}, "id": {"type": "integer"}}),
        &["type", "id"],
    ),
    tool(
        "play_library_item",
        "Play from the library",
        "Starts a library film or episode on the TV. To continue a series, play its nextEpisode.",
        || {
            json!({
                "type": {"type": "string", "enum": ["movies", "episodes"]},
                "id": {"type": "integer"},
                "resume": {"type": "boolean", "default": true, "description": "Continue where it was left. false starts from the beginning."},
            })
        },
        &["type", "id"],
    ),
    tool(
        "set_watched",
        "Mark watched",
        "Marks a library film or episode as watched or unwatched.",
        || json!({"type": {"type": "string", "enum": ["movies", "episodes"]}, "id": {"type": "integer"}, "watched": {"type": "boolean"}}),
        &["type", "id", "watched"],
    ),
    read(
        "search_youtube",
        "Search YouTube",
        "Finds YouTube videos to play or queue. A channel whose name matches the query comes back as channel, for youtube_channel.",
        || {
            json!({
                "query": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 25, "description": "Preferred size for a final page. If there is a continuation, returns the full upstream page so no items are skipped."},
                "offset": {"type": "integer", "minimum": 0, "description": "nextOffset of the previous answer, for more results."},
            })
        },
        &["query"],
    ),
    read(
        "youtube_home",
        "YouTube Home feed",
        "The household's YouTube Home recommendations when an account is connected (personalized is true), otherwise popular videos.",
        || {
            json!({
                "limit": {"type": "integer", "minimum": 1, "maximum": 25, "description": "Preferred size for a final page. If there is a continuation, returns the full upstream page so no items are skipped."},
                "page": {"type": "string", "description": "nextPage of the previous answer, for more recommendations."},
            })
        },
        &[],
    ),
    read(
        "youtube_channel",
        "A YouTube channel's videos",
        "The latest videos of a channel, newest first, with the channel's name and description.",
        || {
            json!({
                "channel": {"type": "string", "description": "channelId of a video or search result, or a handle such as @name."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 25, "description": "Preferred size for a final page. If there is a continuation, returns the full upstream page so no items are skipped."},
                "offset": {"type": "integer", "minimum": 0, "description": "nextOffset of the previous answer, for older videos."},
            })
        },
        &["channel"],
    ),
    read(
        "youtube_video",
        "Related videos and comments",
        "What YouTube recommends next to a video, and its top comments. Needs a connected YouTube account.",
        || {
            json!({
                "video_id": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 25, "default": 10, "description": "Maximum related videos and preferred final comment page size. If there is a comment continuation, returns the full upstream comment page."},
                "comments_page": {"type": "string", "description": "nextCommentsPage of the previous answer: returns only more comments."},
            })
        },
        &["video_id"],
    ),
    tool(
        "play_youtube",
        "Play a YouTube video",
        "Plays a YouTube video on the TV now, or adds it to the queue.",
        || {
            json!({
                "video_id": {"type": "string", "description": "The id from search_youtube, or a YouTube link."},
                "title": {"type": "string", "description": "The title from search_youtube, shown while it loads."},
                "queue": {"type": "string", "enum": ["now", "next", "last"], "default": "now", "description": "now replaces what is playing."},
            })
        },
        &["video_id"],
    ),
    tool(
        "remove_from_queue",
        "Remove from the queue",
        "Takes a video out of the YouTube queue.",
        || json!({"queue_id": {"type": "string", "description": "queueId of the entry in now_playing."}}),
        &["queue_id"],
    ),
    read(
        "search_catalog",
        "Search all films and series",
        "Looks up any film or series, in the library or not. inLibrary titles play with play_library_item; others need request_title. Without a query it returns what is popular now.",
        || json!({"query": {"type": "string"}, "type": catalog_type(), "limit": {"type": "integer", "minimum": 1, "maximum": 40, "default": 12}}),
        &["type"],
    ),
    read(
        "get_catalog_title",
        "Catalog details",
        "Overview, genres, runtime and seasons of a catalog title. With season it lists that season's episodes.",
        || {
            json!({
                "type": catalog_type(),
                "id": {"type": "string", "description": "media.id from search_catalog."},
                "season": {"type": "integer", "minimum": 0},
            })
        },
        &["type", "id"],
    ),
    tool(
        "request_title",
        "Request a title",
        "Asks Lichtsaal to get a film, a season or an episode that is not in the library. Lichtsaal then finds the best release and downloads it on its own; follow it with list_activity. With choose, or when the person picks releases themselves in settings, it returns the releases instead, best first, and nothing downloads until choose_release.",
        || {
            json!({
                "type": catalog_type(),
                "id": {"type": "string", "description": "media.id from search_catalog."},
                "title": {"type": "string"},
                "season": {"type": "integer", "minimum": 0, "description": "Series only. Alone it requests the whole season."},
                "episode": {"type": "integer", "minimum": 1, "description": "Series only, together with season."},
                "quality": {"type": "string", "enum": ["1080p", "4k", "any"], "default": "1080p"},
                "choose": {"type": "boolean", "default": false, "description": "List the releases to pick one with choose_release, instead of downloading the best one automatically."},
            })
        },
        &["type", "id", "title"],
    ),
    tool(
        "find_releases",
        "Find releases",
        "The releases found for a request, best first. refresh searches the indexers again.",
        || json!({"request_id": {"type": "string"}, "refresh": {"type": "boolean", "default": false}}),
        &["request_id"],
    ),
    tool(
        "choose_release",
        "Choose a release",
        "Starts downloading the release you picked for a request. Only accepted releases can be chosen.",
        || json!({"request_id": {"type": "string"}, "release_id": {"type": "string", "description": "id of a release from request_title or find_releases."}}),
        &["request_id", "release_id"],
    ),
    read(
        "list_activity",
        "Requests and downloads",
        "Every request with its status and, while downloading, progress, speed, seeders and the estimated seconds left.",
        || json!({"request_id": {"type": "string", "description": "Leave out for all requests."}}),
        &[],
    ),
    tool("cancel_request", "Cancel a request", "Cancels a request and its download.", || json!({"request_id": {"type": "string"}}), &["request_id"]),
    tool("retry_request", "Try a failed request again", "Continues a request that failed, from the step that went wrong.", || json!({"request_id": {"type": "string"}}), &["request_id"]),
    Tool {
        needs: Needs::Watch,
        ..tool(
            "watch_request",
            "Watch a request now",
            "\"Play this film\" for a title that is still downloading or not downloaded yet: it starts on the TV as soon as enough is there. Without a chosen release Lichtsaal picks one made for streaming. The answer says when it can start; say its message, and its warning when there is one, since too few seeders mean it is better to wait.",
            || json!({"request_id": {"type": "string"}, "auto_play": {"type": "boolean", "default": true, "description": "false only reports when it could start."}}),
            &["request_id"],
        )
    },
    Tool {
        needs: Needs::Watch,
        read_only: true,
        ..tool("watch_status", "Watch progress", "How far the title you asked to watch is: phase, a sentence to say, buffer and download progress, seeders, and when it starts and completes.", none, &[])
    },
    Tool {
        needs: Needs::Watch,
        ..tool(
            "watch_control",
            "Start or stop waiting",
            "play_now starts the waiting title despite a warning. stop gives up waiting; the download continues for later.",
            || json!({"action": {"type": "string", "enum": ["play_now", "stop"]}}),
            &["action"],
        )
    },
    Tool {
        needs: Needs::Screen,
        ..tool(
            "show_on_screen",
            "Show on the TV",
            "Puts a view on the TV for the room to look at while you talk. view titles shows the films you suggest: the first item is featured large with its description; the others form a row below. Name an item by catalog or library reference and Lichtsaal fills in title, year, overview and poster. view a2ui shows a page you compose with A2UI v1.0, such as tonight's weather, the next departures and what plays next; Lichtsaal prints it as a newspaper page. It stays until clear_screen, a timeout, or until something plays.",
            || {
                json!({
                    "view": {"type": "string", "enum": ["titles", "a2ui"], "default": "titles", "description": "titles: suggested films and series, with items. a2ui: your own page, with messages."},
                    "heading": {"type": "string", "description": "Short line above the featured item, such as 'Short films the kids have not seen'."},
                    "items": {
                        "type": "array", "minItems": 1, "maxItems": 8, "description": "view titles: what to show.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "catalog": {"type": "object", "properties": {"type": catalog_type(), "id": {"type": "string"}}, "required": ["type", "id"]},
                                "library": {"type": "object", "properties": {"type": {"type": "string", "enum": ["movies", "tvshows"]}, "id": {"type": "integer"}}, "required": ["type", "id"]},
                                "title": {"type": "string"},
                                "subtitle": {"type": "string", "description": "One line, such as year and runtime, or why you suggest it."},
                                "description": {"type": "string"},
                                "image": {"type": "string", "description": "Poster link from a tool result. Other links are not shown."},
                            },
                        },
                    },
                    "wide": {"type": "boolean", "default": false, "description": "Landscape pictures, for YouTube videos and episodes. For a video, pass its thumbnail as image."},
                    "messages": {"type": "array", "minItems": 1, "items": {"type": "object"}, "description": A2UI},
                    "seconds": {"type": "integer", "minimum": 10, "maximum": 3600, "default": 600, "description": "How long it stays. Every call restarts it."},
                })
            },
            &[],
        )
    },
    Tool { needs: Needs::Screen, ..tool("clear_screen", "Clear the TV", "Takes your view off the TV.", none, &[]) },
];

fn offered(mcp: &Mcp) -> impl Iterator<Item = &'static Tool> {
    let (screen, watch) = (mcp.screen.is_some(), mcp.watch);
    TOOLS.iter().filter(move |tool| match tool.needs {
        Needs::Nothing => true,
        Needs::Screen => screen,
        Needs::Watch => watch,
    })
}

pub(super) fn known(mcp: &Mcp, name: &str) -> bool {
    offered(mcp).any(|tool| tool.name == name)
}

pub(super) fn list(mcp: &Mcp) -> Vec<Value> {
    offered(mcp)
        .map(|tool| {
            json!({
                "name": tool.name,
                "title": tool.title,
                "description": tool.description,
                "inputSchema": {"type": "object", "properties": (tool.properties)(), "required": tool.required},
                "annotations": {"readOnlyHint": tool.read_only, "destructiveHint": tool.name == "cancel_request", "openWorldHint": false},
            })
        })
        .collect()
}

fn encode(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut short: String = text.chars().take(max - 1).collect();
    short.push('…');
    short
}

/// Keeps the listed keys that carry a value.
fn pick(item: &Value, keys: &[&str]) -> Value {
    let mut out = serde_json::Map::new();
    for key in keys {
        match item.get(*key) {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) if text.is_empty() => {}
            Some(Value::String(text)) if matches!(*key, "plot" | "overview") => {
                out.insert((*key).into(), json!(clip(text, 400)));
            }
            Some(value) => {
                out.insert((*key).into(), value.clone());
            }
        }
    }
    Value::Object(out)
}

fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key].as_str().map(str::trim).filter(|value| !value.is_empty()).ok_or_else(|| anyhow!("{key} is required."))
}

fn whole(args: &Value, key: &str) -> Result<i64> {
    args[key].as_i64().ok_or_else(|| anyhow!("{key} must be a whole number."))
}

fn limit(args: &Value, default: usize, max: usize) -> usize {
    args["limit"].as_u64().map_or(default, |n| (n as usize).clamp(1, max))
}

const EPISODE: &[&str] = &["id", "type", "season", "episode", "title", "showtitle", "runtime", "watched", "progress"];
const LIBRARY: &[&str] = &["id", "type", "title", "year", "plot", "runtime", "watched", "progress", "poster", "offline"];
const CATALOG: &[&str] = &["media", "title", "year", "overview", "posterUrl", "inLibrary", "requestId"];
const REQUEST: &[&str] = &["id", "title", "media", "scope", "qualityProfile", "status", "error", "selectedReleaseId"];

fn library_item(item: &Value) -> Value {
    let mut out = pick(item, LIBRARY);
    if item["type"] == "tvshows" {
        out["seasons"] = item["season"].clone();
        out["episodes"] = item["episode"].clone();
        out["watchedEpisodes"] = item["watchedepisodes"].clone();
        if item["nextEpisode"].is_object() {
            out["nextEpisode"] = pick(&item["nextEpisode"], EPISODE);
        }
    }
    out
}

// The cursor belongs to the provider, so publishing it after cutting the page
// would silently drop the remainder. Bound a complete page without skipping.
fn youtube_page_size(items: &Value, preferred: usize, cursor: &Value) -> Result<usize> {
    const MAX_UPSTREAM_PAGE: usize = 100;
    let size = items.as_array().map_or(0, Vec::len);
    if cursor.is_null() {
        return Ok(preferred);
    }
    ensure!(size <= MAX_UPSTREAM_PAGE, "YouTube returned a continuation page larger than {MAX_UPSTREAM_PAGE} items.");
    Ok(size)
}

fn videos(items: &Value, count: usize) -> Value {
    let keys = ["id", "title", "channelName", "channelId", "duration", "viewCount", "publishedText", "thumbnail"];
    items.as_array().map(Vec::as_slice).unwrap_or_default().iter().take(count).map(|video| pick(video, &keys)).collect()
}

fn release(candidate: &Value) -> Value {
    let parsed = &candidate["parsed"];
    let decision = &candidate["decision"];
    let mut out = pick(candidate, &["id", "title", "indexerName", "seeders", "peers", "publishedAt"]);
    out["sizeGb"] = json!((candidate["size"].as_f64().unwrap_or(0.0) / 1e9 * 100.0).round() / 100.0);
    for (name, key) in [
        ("resolution", "Resolution"),
        ("source", "Source"),
        ("videoCodec", "VideoCodec"),
        ("dynamicRange", "DynamicRange"),
        ("audio", "AudioCodec"),
        ("languages", "Languages"),
        ("group", "ReleaseGroup"),
    ] {
        let value = &parsed[key];
        if value.as_str().is_some_and(|text| !text.is_empty()) || value.as_array().is_some_and(|list| !list.is_empty()) {
            out[name] = value.clone();
        }
    }
    out["accepted"] = json!(decision["accepted"] == true);
    out["score"] = decision["score"].clone();
    if decision["accepted"] != true {
        let reasons = decision["reasons"].as_array().map(Vec::as_slice).unwrap_or_default();
        let rejected: Vec<&str> = reasons.iter().filter(|reason| reason["kind"] == "rejection").filter_map(|reason| reason["message"].as_str()).collect();
        let shown: Vec<&str> = if rejected.is_empty() { reasons.iter().filter_map(|reason| reason["message"].as_str()).take(3).collect() } else { rejected };
        out["rejectedBecause"] = json!(shown);
    }
    out
}

/// Accepted releases by score, then a few rejected ones so the assistant can explain them.
fn releases(search: &Value) -> Value {
    let all = search["items"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut accepted: Vec<&Value> = all.iter().filter(|c| c["decision"]["accepted"] == true).collect();
    accepted.sort_by_key(|c| std::cmp::Reverse(c["decision"]["score"].as_i64().unwrap_or(0)));
    let rejected = all.iter().filter(|c| c["decision"]["accepted"] != true);
    let total = accepted.len();
    let failed: Vec<Value> = search["indexers"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|indexer| indexer["error"].as_str().is_some_and(|error| !error.is_empty()))
        .map(|indexer| pick(indexer, &["indexerName", "error"]))
        .collect();
    json!({
        "acceptedCount": total,
        "foundCount": all.len(),
        "releases": accepted.into_iter().take(15).chain(rejected.take(5)).map(release).collect::<Vec<_>>(),
        "failedIndexers": failed,
    })
}

impl Mcp {
    async fn get(&self, path: &str) -> Result<Value> {
        crate::dispatch(&self.routes, "GET", path, Value::Null).await
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> Result<Value> {
        crate::dispatch(&self.routes, method, path, body).await
    }

    async fn now_playing(&self) -> Result<Value> {
        let state = self.get("/api/queue").await?;
        let playing = &state["nowPlaying"];
        let mut playback = pick(&state["playback"], &["paused", "buffering", "currentTime", "duration", "volume", "speed", "error"]);
        if state["playback"]["nextEpisode"].is_object() {
            playback["nextEpisode"] = state["playback"]["nextEpisode"].clone();
        }
        let queue = state["queue"].as_array().map(Vec::as_slice).unwrap_or_default();
        Ok(json!({
            "playing": !playing.is_null(),
            "nowPlaying": pick(playing, &["id", "source", "type", "title", "showtitle", "season", "episode", "channelName", "year", "duration"]),
            "playback": playback,
            "queue": queue.iter().map(|video| pick(video, &["queueId", "id", "title", "channelName", "duration"])).collect::<Vec<_>>(),
        }))
    }

    async fn control(&self, args: &Value) -> Result<Value> {
        let action = text(args, "action")?;
        let control = |body: Value| self.send("POST", "/api/playback/control", body);
        match action {
            "pause" | "resume" => {
                let paused = self.get("/api/queue").await?["playback"]["paused"] == true;
                if paused != (action == "pause") {
                    control(json!({"action": "playpause"})).await?;
                }
            }
            "toggle" => drop(control(json!({"action": "playpause"})).await?),
            "stop" | "next" | "previous" => drop(self.send("POST", "/api/kodi/input", json!({"action": action})).await?),
            "seek" | "seek_by" => {
                let seconds = args["seconds"].as_f64().ok_or_else(|| anyhow!("seconds is required to seek."))?;
                control(json!({"action": if action == "seek" { "seek" } else { "seekBy" }, "seconds": seconds})).await?;
            }
            "volume" => {
                let volume = args["volume"].as_f64().filter(|v| (0.0..=100.0).contains(v)).ok_or_else(|| anyhow!("volume must be between 0 and 100."))?;
                control(json!({"action": "volume", "volume": volume})).await?;
            }
            _ => bail!("Unknown action {action:?}."),
        }
        self.now_playing().await
    }

    async fn library(&self, kind: &str) -> Result<Vec<Value>> {
        let mut list = self.get(&format!("/api/kodi/library/{kind}")).await?;
        Ok(list["items"].as_array_mut().map(std::mem::take).unwrap_or_default())
    }

    async fn search_library(&self, args: &Value) -> Result<Value> {
        let words: Vec<String> = args["query"].as_str().unwrap_or_default().to_lowercase().split_whitespace().map(str::to_string).collect();
        let mut found = Vec::new();
        for kind in ["movies", "tvshows"] {
            if args["kind"].as_str().is_some_and(|only| only != kind) {
                continue;
            }
            for item in self.library(kind).await? {
                let title = item["title"].as_str().unwrap_or_default().to_lowercase();
                if words.iter().all(|word| title.contains(word)) && !(args["unwatched"] == true && item["watched"] == true) {
                    found.push(library_item(&item));
                }
            }
        }
        let total = found.len();
        found.truncate(limit(args, 25, 100));
        Ok(json!({"total": total, "items": found}))
    }

    async fn library_details(&self, args: &Value) -> Result<Value> {
        let kind = text(args, "type")?;
        ensure!(matches!(kind, "movies" | "tvshows"), "type must be movies or tvshows.");
        let details = self.get(&format!("/api/kodi/library/{kind}/{}", whole(args, "id")?)).await?;
        let mut out = library_item(&details);
        if let Some(episodes) = details["episodes"].as_array() {
            out["episodeList"] = episodes.iter().map(|episode| pick(episode, EPISODE)).collect();
        }
        Ok(out)
    }

    async fn search_youtube(&self, args: &Value) -> Result<Value> {
        let offset = args["offset"].as_u64().unwrap_or(0);
        let found = self.get(&format!("/api/catalog/search?q={}&offset={offset}", encode(text(args, "query")?))).await?;
        let count = youtube_page_size(&found["items"], limit(args, 10, 25), &found["nextOffset"])?;
        let mut out = json!({"items": videos(&found["items"], count)});
        for key in ["channel", "nextOffset"] {
            if !found[key].is_null() {
                out[key] = found[key].clone();
            }
        }
        Ok(out)
    }

    async fn youtube_home(&self, args: &Value) -> Result<Value> {
        let page = args["page"].as_str().unwrap_or_default();
        let home = self.get(&format!("/api/catalog/home?continuation={}", encode(page))).await?;
        let count = youtube_page_size(&home["items"], limit(args, 12, 25), &home["nextPageToken"])?;
        let mut out = json!({"personalized": home["personalized"] == true, "items": videos(&home["items"], count)});
        if !home["nextPageToken"].is_null() {
            out["nextPage"] = home["nextPageToken"].clone();
        }
        Ok(out)
    }

    async fn youtube_channel(&self, args: &Value) -> Result<Value> {
        let offset = args["offset"].as_u64().unwrap_or(0);
        let channel = self.get(&format!("/api/catalog/channel/{}?offset={offset}", encode(text(args, "channel")?))).await?;
        let mut out = pick(&channel, &["id", "title", "nextOffset"]);
        out["description"] = json!(clip(channel["description"].as_str().unwrap_or_default(), 400));
        let count = youtube_page_size(&channel["items"], limit(args, 12, 25), &channel["nextOffset"])?;
        out["items"] = videos(&channel["items"], count);
        Ok(out)
    }

    async fn youtube_video(&self, args: &Value) -> Result<Value> {
        let id = text(args, "video_id")?;
        let count = limit(args, 10, 25);
        let comments = |page: &Value| -> Result<Value> {
            let count = youtube_page_size(&page["comments"], count, &page["nextPageToken"])?;
            let list = page["comments"].as_array().map(Vec::as_slice).unwrap_or_default();
            let mut out = json!({"comments": list.iter().take(count).map(|comment| {
                let mut comment = pick(comment, &["author", "text", "publishedText", "likeCount", "replyCount"]);
                comment["text"] = json!(clip(comment["text"].as_str().unwrap_or_default(), 500));
                comment
            }).collect::<Vec<_>>()});
            if !page["nextPageToken"].is_null() {
                out["nextCommentsPage"] = page["nextPageToken"].clone();
            }
            Ok(out)
        };
        if let Some(page) = args["comments_page"].as_str() {
            let path = format!("/api/catalog/watch/{}/continuation", encode(id));
            return comments(&self.send("POST", &path, json!({"continuation": page})).await?);
        }
        let context = self.get(&format!("/api/catalog/watch/{}", encode(id))).await?;
        let mut out = comments(&context)?;
        out["related"] = videos(&context["recommendations"], count);
        out["commentsDisabled"] = json!(context["commentsDisabled"] == true);
        Ok(out)
    }

    async fn play_youtube(&self, args: &Value) -> Result<Value> {
        let id = text(args, "video_id")?;
        let mut video = if id.contains('/') { json!({"url": id}) } else { json!({"id": id}) };
        if let Some(title) = args["title"].as_str() {
            video["title"] = json!(title);
        }
        match args["queue"].as_str().unwrap_or("now") {
            "now" => drop(self.send("POST", "/api/playback/play", video).await?),
            place @ ("next" | "last") => {
                video["playNext"] = json!(place == "next");
                self.send("POST", "/api/queue", video).await?;
            }
            other => bail!("queue must be now, next or last, not {other:?}."),
        }
        self.now_playing().await
    }

    async fn search_catalog(&self, args: &Value) -> Result<Value> {
        let kind = text(args, "type")?;
        let count = limit(args, 12, 40);
        let query = args["query"].as_str().map(str::trim).unwrap_or_default();
        let path = if query.is_empty() {
            format!("/api/media/v1/catalog/discover?type={}&limit={count}", encode(kind))
        } else {
            format!("/api/media/v1/catalog/search?q={}&type={}&limit={count}", encode(query), encode(kind))
        };
        let found = self.get(&path).await?;
        let items = found["items"].as_array().map(Vec::as_slice).unwrap_or_default();
        Ok(json!({"items": items.iter().map(|item| pick(item, CATALOG)).collect::<Vec<_>>()}))
    }

    async fn catalog_details(&self, kind: &str, id: &str) -> Result<Value> {
        self.get(&format!("/api/media/v1/catalog/{}/{}", encode(kind), encode(id))).await
    }

    async fn catalog_title(&self, args: &Value) -> Result<Value> {
        let (kind, id) = (text(args, "type")?, text(args, "id")?);
        if let Some(season) = args["season"].as_i64() {
            ensure!(kind == "tv", "Only a series has seasons.");
            let details = self.get(&format!("/api/media/v1/catalog/tv/{}/seasons/{season}", encode(id))).await?;
            let mut out = pick(&details, &["media", "number", "name", "overview", "posterUrl"]);
            let episodes = details["episodes"].as_array().map(Vec::as_slice).unwrap_or_default();
            out["episodes"] = episodes.iter().map(|e| pick(e, &["number", "name", "overview", "airDate", "inLibrary", "requestId"])).collect();
            return Ok(out);
        }
        let details = self.catalog_details(kind, id).await?;
        let keys = ["media", "title", "year", "overview", "genres", "releaseDate", "runtimeMinutes", "originalLanguage", "posterUrl", "inLibrary"];
        let mut out = pick(&details, &keys);
        if let Some(seasons) = details["seasons"].as_array().filter(|seasons| !seasons.is_empty()) {
            out["seasons"] = seasons.iter().map(|s| pick(s, &["number", "name", "episodeCount", "airDate", "inLibrary"])).collect();
        }
        Ok(out)
    }

    async fn search_releases(&self, request_id: &str) -> Result<Value> {
        self.send("POST", &format!("/api/media/v1/requests/{}/releases/search", encode(request_id)), Value::Null).await
    }

    async fn request_title(&self, args: &Value) -> Result<Value> {
        let (kind, id) = (text(args, "type")?, text(args, "id")?);
        let scope = match (kind, args["season"].as_i64(), args["episode"].as_i64()) {
            ("movie", None, None) => json!({"kind": "movie"}),
            ("movie", ..) => bail!("A film has no season or episode."),
            ("tv", Some(season), Some(episode)) => json!({"kind": "episode", "season": season, "episode": episode}),
            ("tv", Some(season), None) => json!({"kind": "season", "season": season}),
            ("tv", ..) => bail!("Name the season, or the season and episode, to request from a series."),
            _ => bail!("type must be movie or tv."),
        };
        let mut body = json!({
            "media": {"source": if id.starts_with("tt") { "imdb" } else { "tmdb" }, "type": kind, "id": id},
            "title": text(args, "title")?,
            "scope": scope,
            "qualityProfile": args["quality"].as_str().unwrap_or("1080p"),
            "requestedBy": "assistant:mcp",
        });
        // By default the whole way to the download is automatic, as for a
        // request made in the app. Only on request does the assistant list
        // the releases and choose one with the person.
        let choose = args["choose"] == true;
        if choose {
            body["autoDownload"] = json!(false);
        }
        let request = self.send("POST", "/api/media/v1/requests", body).await?;
        let mut out = json!({"request": pick(&request, REQUEST)});
        let manual = choose
            || self.get("/api/media/v1/settings/downloads").await.is_ok_and(|settings| settings["releasePicker"] == "manual");
        if !manual {
            out["download"] = json!("Lichtsaal picks the best release and downloads it automatically. list_activity shows the progress.");
            return Ok(out);
        }
        // The request stands even when no indexer answers; the assistant can retry the search.
        match self.search_releases(request["id"].as_str().unwrap_or_default()).await {
            Ok(search) => out.as_object_mut().unwrap().extend(releases(&search).as_object().cloned().unwrap_or_default()),
            Err(problem) => out["releaseSearchFailed"] = json!(format!("{problem:#}")),
        }
        Ok(out)
    }

    async fn find_releases(&self, args: &Value) -> Result<Value> {
        let id = text(args, "request_id")?;
        let latest = format!("/api/media/v1/requests/{}/releases", encode(id));
        let search = match args["refresh"] == true {
            true => self.search_releases(id).await?,
            // A request nobody searched for yet has no stored result.
            false => match self.get(&latest).await {
                Ok(search) => search,
                Err(_) => self.search_releases(id).await?,
            },
        };
        Ok(releases(&search))
    }

    async fn choose_release(&self, args: &Value) -> Result<Value> {
        let path = format!("/api/media/v1/requests/{}/releases/{}/select", encode(text(args, "request_id")?), encode(text(args, "release_id")?));
        let selection = self.send("POST", &path, Value::Null).await?;
        Ok(json!({"request": pick(&selection["request"], REQUEST), "chosen": release(&selection["candidate"])}))
    }

    async fn activity(&self, args: &Value) -> Result<Value> {
        let only = args["request_id"].as_str();
        let snapshot = self.get("/api/media/v1/activity").await?;
        let rows = |key: &str| snapshot[key].as_array().map(Vec::as_slice).unwrap_or_default().to_vec();
        let downloads = rows("downloads");
        let mut requests = Vec::new();
        for request in rows("requests") {
            if only.is_some_and(|id| request["id"] != id) {
                continue;
            }
            let mut out = pick(&request, REQUEST);
            if let Some(download) = downloads.iter().find(|download| download["requestId"] == request["id"]) {
                let mut progress = pick(download, &["state", "name", "progress", "totalBytes", "completedBytes", "downloadRate", "peers", "seeders", "error"]);
                let left = download["totalBytes"].as_f64().unwrap_or(0.0) - download["completedBytes"].as_f64().unwrap_or(0.0);
                let rate = download["downloadRate"].as_f64().unwrap_or(0.0);
                if left > 0.0 && rate > 0.0 {
                    progress["secondsLeft"] = json!((left / rate).round());
                }
                // Whatever the downloader reports about watching before it finishes.
                for key in ["stream", "streaming", "playable"] {
                    if let Some(value) = download.get(key) {
                        progress[key] = value.clone();
                    }
                }
                out["download"] = progress;
            }
            requests.push(out);
        }
        ensure!(only.is_none() || !requests.is_empty(), "No request has this id.");
        Ok(json!({"requests": requests}))
    }

    async fn watch_status(&self) -> Result<Value> {
        let status = self.get("/api/media/v1/watch").await?;
        Ok(json!({"watch": status["watch"]}))
    }

    /// Fills what the assistant left out from the catalog or the library.
    async fn card(&self, item: &Value) -> Result<Card> {
        let given = |key: &str| item[key].as_str().map(str::trim).filter(|value| !value.is_empty()).map(str::to_string);
        let mut known = (String::new(), String::new(), String::new(), String::new());
        if item["catalog"].is_object() {
            let details = self.catalog_details(text(&item["catalog"], "type")?, text(&item["catalog"], "id")?).await?;
            let field = |key: &str| details[key].as_str().unwrap_or_default().to_string();
            let mut facts = Vec::new();
            if let Some(year) = details["year"].as_i64().filter(|year| *year > 0) {
                facts.push(year.to_string());
            }
            if let Some(minutes) = details["runtimeMinutes"].as_i64().filter(|minutes| *minutes > 0) {
                facts.push(format!("{minutes} min"));
            }
            facts.extend(details["genres"].as_array().into_iter().flatten().filter_map(Value::as_str).take(2).map(str::to_string));
            known = (field("title"), facts.join(" · "), field("overview"), field("posterUrl"));
        } else if item["library"].is_object() {
            let (kind, id) = (text(&item["library"], "type")?, whole(&item["library"], "id")?);
            ensure!(matches!(kind, "movies" | "tvshows"), "A library item is movies or tvshows.");
            let details = self.library(kind).await?.into_iter().find(|entry| entry["id"] == id).ok_or_else(|| anyhow!("The library has no {kind} item {id}."))?;
            let field = |key: &str| details[key].as_str().unwrap_or_default().to_string();
            let year = details["year"].as_i64().filter(|year| *year > 0).map(|year| year.to_string()).unwrap_or_default();
            known = (field("title"), year, field("plot"), field("poster"));
        }
        let card = Card {
            title: clip(&given("title").unwrap_or(known.0), 200),
            meta: clip(&given("subtitle").unwrap_or(known.1), 200),
            description: clip(&given("description").unwrap_or(known.2), 600),
            art: given("image").unwrap_or(known.3),
        };
        ensure!(!card.title.is_empty(), "Every item needs a title, or a catalog or library reference.");
        // Too long to be a picture link; show the card without art.
        Ok(Card { art: if card.art.len() > 2048 { String::new() } else { card.art }, ..card })
    }

    async fn show(&self, args: &Value) -> Result<Value> {
        let screen = self.screen.as_ref().ok_or_else(|| anyhow!("Lichtsaal runs without its own screen here."))?;
        let seconds = args["seconds"].as_u64().unwrap_or(600).clamp(10, 3600);
        let mut out = match args["view"].as_str().unwrap_or("titles") {
            "titles" => self.titles(screen, args, seconds).await?,
            "a2ui" => {
                let messages = args["messages"].as_array().ok_or_else(|| anyhow!("view a2ui needs messages: an array of A2UI v1.0 messages."))?;
                match screen.project(messages, Duration::from_secs(seconds)) {
                    Ok(Some((surface, components))) => json!({"shown": {"surfaceId": surface, "components": components}, "seconds": seconds}),
                    Ok(None) => return Ok(json!({"cleared": true})),
                    Err(problems) => {
                        let errors: Vec<Value> = problems.iter().map(|problem| json!({"error": problem})).collect();
                        bail!("Nothing changed on the TV. Fix these and send the messages again:\n{}", serde_json::to_string_pretty(&errors)?);
                    }
                }
            }
            view => bail!("Unknown view {view:?}. Use titles or a2ui."),
        };
        let playing = !self.get("/api/queue").await?["nowPlaying"].is_null();
        out["visible"] = json!(!playing);
        if playing {
            out["note"] = json!("Something is playing, and playback keeps the screen. The view appears when it stops.");
        }
        Ok(out)
    }

    async fn titles(&self, screen: &crate::screen::Screen, args: &Value, seconds: u64) -> Result<Value> {
        let items = args["items"].as_array().filter(|items| !items.is_empty()).ok_or_else(|| anyhow!("items needs at least one entry."))?;
        ensure!(items.len() <= 8, "The TV shows at most 8 items at once.");
        let mut cards = Vec::new();
        for item in items {
            cards.push(self.card(item).await?);
        }
        let shown: Vec<&str> = cards.iter().map(|card| card.title.as_str()).collect();
        let shown = json!(shown);
        let page = Browse { section: clip(args["heading"].as_str().unwrap_or("Suggested for you"), 120), wide: args["wide"] == true, detail: false, cards };
        screen.present(page, Duration::from_secs(seconds)).map_err(|_| anyhow!("That is too much text for the TV."))?;
        Ok(json!({"shown": shown, "seconds": seconds}))
    }
}

pub(super) async fn call(mcp: &Mcp, caller: Caller, name: &str, args: &Value) -> Result<Value> {
    // The same line the remote draws: guests watch, the household downloads.
    if matches!(name, "request_title" | "find_releases" | "choose_release" | "cancel_request" | "retry_request" | "watch_request" | "watch_control") {
        ensure!(caller.household, "Only a household member can request and download. Pair this assistant with the household code.");
    }
    let library_target = || Ok::<_, anyhow::Error>(json!({"type": text(args, "type")?, "id": whole(args, "id")?}));
    match name {
        "now_playing" => mcp.now_playing().await,
        "control_playback" => mcp.control(args).await,
        "search_library" => mcp.search_library(args).await,
        "get_library_item" => mcp.library_details(args).await,
        "play_library_item" => {
            let mut body = library_target()?;
            ensure!(matches!(body["type"].as_str(), Some("movies" | "episodes")), "type must be movies or episodes.");
            body["resume"] = json!(args["resume"] != false);
            mcp.send("POST", "/api/kodi/play", body).await?;
            mcp.now_playing().await
        }
        "set_watched" => {
            let mut body = library_target()?;
            body["watched"] = json!(args["watched"] == true);
            mcp.send("POST", "/api/kodi/watched", body).await?;
            Ok(json!({"ok": true}))
        }
        "search_youtube" => mcp.search_youtube(args).await,
        "youtube_home" => mcp.youtube_home(args).await,
        "youtube_channel" => mcp.youtube_channel(args).await,
        "youtube_video" => mcp.youtube_video(args).await,
        "play_youtube" => mcp.play_youtube(args).await,
        "remove_from_queue" => {
            mcp.send("DELETE", &format!("/api/queue/{}", encode(text(args, "queue_id")?)), Value::Null).await?;
            mcp.now_playing().await
        }
        "search_catalog" => mcp.search_catalog(args).await,
        "get_catalog_title" => mcp.catalog_title(args).await,
        "request_title" => mcp.request_title(args).await,
        "find_releases" => mcp.find_releases(args).await,
        "choose_release" => mcp.choose_release(args).await,
        "list_activity" => mcp.activity(args).await,
        "cancel_request" => {
            let request = mcp.send("DELETE", &format!("/api/media/v1/requests/{}", encode(text(args, "request_id")?)), Value::Null).await?;
            Ok(json!({"request": pick(&request, REQUEST)}))
        }
        "retry_request" => {
            let request = mcp.send("POST", &format!("/api/media/v1/requests/{}/retry", encode(text(args, "request_id")?)), Value::Null).await?;
            Ok(json!({"request": pick(&request, REQUEST)}))
        }
        "watch_request" => {
            let path = format!("/api/media/v1/requests/{}/watch", encode(text(args, "request_id")?));
            mcp.send("POST", &path, json!({"autoPlay": args["auto_play"] != false})).await?;
            mcp.watch_status().await
        }
        "watch_status" => mcp.watch_status().await,
        "watch_control" => {
            match text(args, "action")? {
                "play_now" => mcp.send("POST", "/api/media/v1/watch/play", Value::Null).await?,
                "stop" => mcp.send("DELETE", "/api/media/v1/watch", Value::Null).await?,
                other => bail!("action must be play_now or stop, not {other:?}."),
            };
            mcp.watch_status().await
        }
        "show_on_screen" => mcp.show(args).await,
        "clear_screen" => {
            let screen = mcp.screen.as_ref().ok_or_else(|| anyhow!("Lichtsaal runs without its own screen here."))?;
            Ok(json!({"cleared": screen.dismiss()}))
        }
        _ => bail!("Unknown tool {name}."),
    }
}
