//! Pure parsing/normalization of YouTube HTML and innertube JSON. No I/O here.
//!
//! Output shapes are consumed by the gateway and UI and must not change.

use std::sync::LazyLock;

use anyhow::{Result, anyhow, bail};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::js::{
    at, at_opt, number_to_json, random_uuid, string_to_number, to_js_number, to_js_string, truthy,
    truthy_at,
};

static LOGGED_IN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""LOGGED_IN":(true|false)"#).expect("valid regex"));
static SERVICE_LOGIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)accounts\.google\.com/ServiceLogin").expect("valid regex"));
static VIDEO_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{11}$").expect("valid regex"));
static FIRST_DIGITS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9]+").expect("valid regex"));

pub fn is_valid_video_id(video_id: &str) -> bool {
    VIDEO_ID.is_match(video_id)
}

pub fn extract_logged_in_state(html: &str) -> Option<bool> {
    LOGGED_IN
        .captures(html)
        .map(|captures| &captures[1] == "true")
}

/// Raises the "not authenticated anymore" error for signed-out pages.
pub fn ensure_authenticated_page(html: &str) -> Result<()> {
    let signed_out = match extract_logged_in_state(html) {
        Some(logged_in) => !logged_in,
        None => SERVICE_LOGIN.is_match(html),
    };
    if signed_out {
        bail!("The supplied YouTube session is not authenticated anymore.");
    }
    Ok(())
}

/// Finds `<marker>{...}` / `<marker>[...]` in a page and parses the balanced JSON literal.
fn extract_json_assignment(html: &str, markers: &[&str], error_message: &str) -> Result<Value> {
    let bytes = html.as_bytes();
    for marker in markers {
        let Some(marker_index) = html.find(marker) else {
            continue;
        };
        let start = marker_index + marker.len();
        if !matches!(bytes.get(start), Some(b'{' | b'[')) {
            continue;
        }

        let mut depth = 0usize;
        let mut string_quote: Option<u8> = None;
        let mut escaped = false;
        for (index, &byte) in bytes.iter().enumerate().skip(start) {
            if let Some(quote) = string_quote {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == quote {
                    string_quote = None;
                }
                continue;
            }
            match byte {
                b'"' | b'\'' => string_quote = Some(byte),
                b'{' | b'[' => depth += 1,
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Ok(serde_json::from_str(&html[start..=index])?);
                    }
                }
                _ => {}
            }
        }
    }
    Err(anyhow!("{error_message}"))
}

pub fn extract_initial_data(html: &str) -> Result<Value> {
    extract_json_assignment(
        html,
        &[
            "var ytInitialData = ",
            "window[\"ytInitialData\"] = ",
            "ytInitialData = ",
        ],
        "Unable to locate ytInitialData in the YouTube response.",
    )
}

pub fn extract_initial_player_response(html: &str) -> Result<Value> {
    extract_json_assignment(
        html,
        &[
            "var ytInitialPlayerResponse = ",
            "ytInitialPlayerResponse = ",
        ],
        "Unable to locate ytInitialPlayerResponse in the YouTube watch response.",
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnertubeConfig {
    pub api_key: String,
    pub client_version: String,
    pub visitor_data: Option<String>,
}

pub fn extract_innertube_config(html: &str) -> Result<InnertubeConfig> {
    let read = |key: &str| -> Option<String> {
        let marker = format!("\"{key}\":\"");
        let start = html.find(&marker)? + marker.len();
        let length = html[start..].find('"')?;
        (length > 0).then(|| html[start..start + length].to_owned())
    };
    match (read("INNERTUBE_API_KEY"), read("INNERTUBE_CLIENT_VERSION")) {
        (Some(api_key), Some(client_version)) => Ok(InnertubeConfig {
            api_key,
            client_version,
            visitor_data: read("VISITOR_DATA"),
        }),
        _ => bail!("Unable to locate the YouTube client configuration."),
    }
}

/// `simpleText` or the concatenated `runs[].text` of a text renderer.
pub fn extract_renderer_runs_text(value: Option<&Value>) -> String {
    let Some(value) = value.filter(|value| truthy(value)) else {
        return String::new();
    };
    if let Some(text) = value.get("simpleText").and_then(Value::as_str) {
        return text.to_owned();
    }
    if let Some(runs) = value.get("runs").and_then(Value::as_array) {
        return runs
            .iter()
            .map(|run| at(run, &["text"]).map(to_js_string).unwrap_or_default())
            .collect();
    }
    String::new()
}

/// URL of the last (largest) thumbnail, or `""`.
pub fn pick_thumbnail(thumbnails: Option<&Value>) -> Value {
    let Some(items) = thumbnails
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    else {
        return json!("");
    };
    at_opt(items.last(), &["url"])
        .or_else(|| at_opt(items.first(), &["url"]))
        .cloned()
        .unwrap_or_else(|| json!(""))
}

pub fn find_rich_grid_contents(payload: &Value) -> Vec<Value> {
    let Some(tabs) = at(
        payload,
        &["contents", "twoColumnBrowseResultsRenderer", "tabs"],
    )
    .and_then(Value::as_array) else {
        return Vec::new();
    };
    tabs.iter()
        .find_map(|tab| {
            at(
                tab,
                &["tabRenderer", "content", "richGridRenderer", "contents"],
            )
            .and_then(Value::as_array)
        })
        .cloned()
        .unwrap_or_default()
}

fn array_items(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub fn find_continuation_items(payload: &Value) -> Vec<Value> {
    let actions = array_items(at(payload, &["onResponseReceivedActions"]))
        .iter()
        .chain(array_items(at(payload, &["onResponseReceivedEndpoints"])));
    for action in actions {
        let items = at(
            action,
            &["appendContinuationItemsAction", "continuationItems"],
        )
        .or_else(|| {
            at(
                action,
                &["reloadContinuationItemsCommand", "continuationItems"],
            )
        });
        if let Some(items) = items.and_then(Value::as_array) {
            return items.clone();
        }
    }

    if let Some(continuations) = at(payload, &["continuationContents"]) {
        for continuation in children(continuations) {
            for key in ["contents", "items"] {
                if let Some(items) = continuation.get(key).and_then(Value::as_array) {
                    return items.clone();
                }
            }
        }
    }
    Vec::new()
}

pub fn find_continuation_token(contents: &[Value]) -> Value {
    contents
        .iter()
        .find_map(|content| {
            at(
                content,
                &[
                    "continuationItemRenderer",
                    "continuationEndpoint",
                    "continuationCommand",
                    "token",
                ],
            )
            .or_else(|| {
                at(
                    content,
                    &[
                        "continuationItemRenderer",
                        "button",
                        "buttonRenderer",
                        "command",
                        "continuationCommand",
                        "token",
                    ],
                )
            })
            .filter(|token| truthy(token))
        })
        .cloned()
        .unwrap_or(Value::Null)
}

/// `Object.values(value)` for objects and arrays, in document order.
fn children(value: &Value) -> Box<dyn Iterator<Item = &Value> + '_> {
    match value {
        Value::Object(map) => Box::new(map.values()),
        Value::Array(items) => Box::new(items.iter()),
        _ => Box::new(std::iter::empty()),
    }
}

fn entries(value: &Value) -> Box<dyn Iterator<Item = (Option<&str>, &Value)> + '_> {
    match value {
        Value::Object(map) => Box::new(map.iter().map(|(key, child)| (Some(key.as_str()), child))),
        Value::Array(items) => Box::new(items.iter().map(|child| (None, child))),
        _ => Box::new(std::iter::empty()),
    }
}

/// Every `rendererName` object anywhere in the payload, pre-order.
pub fn collect_renderers<'a>(value: &'a Value, renderer_name: &str) -> Vec<&'a Value> {
    fn walk<'a>(value: &'a Value, renderer_name: &str, results: &mut Vec<&'a Value>) {
        if let Some(renderer) = value.get(renderer_name).filter(|renderer| truthy(renderer)) {
            results.push(renderer);
        }
        for child in children(value) {
            walk(child, renderer_name, results);
        }
    }
    let mut results = Vec::new();
    walk(value, renderer_name, &mut results);
    results
}

fn first_continuation_item_token(value: &Value) -> Option<&Value> {
    collect_renderers(value, "continuationItemRenderer")
        .into_iter()
        .find_map(|renderer| {
            truthy_at(
                renderer,
                &["continuationEndpoint", "continuationCommand", "token"],
            )
        })
}

/// Continuation token of the watch page's (lazy) comments section.
pub fn find_comments_continuation(value: &Value) -> Option<&Value> {
    if !(value.is_object() || value.is_array()) {
        return None;
    }
    let identifies_comments = value.get("targetId").and_then(Value::as_str)
        == Some("comments-section")
        || value.get("sectionIdentifier").and_then(Value::as_str) == Some("comment-item-section");
    if identifies_comments && let Some(token) = first_continuation_item_token(value) {
        return Some(token);
    }
    children(value).find_map(find_comments_continuation)
}

/// Next-page token for top-level comments, ignoring per-thread reply continuations.
pub fn find_main_comments_continuation(value: &Value) -> Option<&Value> {
    for (key, child) in entries(value) {
        if key == Some("commentRepliesRenderer") {
            continue;
        }
        if key == Some("continuationItemRenderer")
            && let Some(token) = truthy_at(
                child,
                &["continuationEndpoint", "continuationCommand", "token"],
            )
        {
            return Some(token);
        }
        if let Some(token) = find_main_comments_continuation(child) {
            return Some(token);
        }
    }
    None
}

/// First `continuationCommand.token` string anywhere in the payload.
pub fn find_any_continuation(value: &Value) -> Option<&Value> {
    if !(value.is_object() || value.is_array()) {
        return None;
    }
    if let Some(token) =
        at(value, &["continuationCommand", "token"]).filter(|token| token.is_string())
    {
        return Some(token);
    }
    children(value).find_map(|child| find_any_continuation(child).filter(|token| truthy(token)))
}

/// comment id -> reply continuation token, for threads that have replies.
fn extract_reply_continuations(payload: &Value) -> Vec<(&Value, &Value)> {
    let mut result: Vec<(&Value, &Value)> = Vec::new();
    for thread in collect_renderers(payload, "commentThreadRenderer") {
        let comment_id = at(
            thread,
            &["commentViewModel", "commentViewModel", "commentId"],
        )
        .or_else(|| at(thread, &["comment", "commentRenderer", "commentId"]))
        .filter(|id| truthy(id));
        let token = at(thread, &["replies", "commentRepliesRenderer"])
            .filter(|replies| truthy(replies))
            .and_then(first_continuation_item_token);
        if let (Some(comment_id), Some(token)) = (comment_id, token) {
            match result.iter_mut().find(|(id, _)| *id == comment_id) {
                Some(entry) => entry.1 = token,
                None => result.push((comment_id, token)),
            }
        }
    }
    result
}

// In mixed metadata, match the number next to the view label only. Other
// numbers in the same string can be a duration, upload age or channel name.
const VIEW_NUMBER: &str = r"([0-9]+(?:[.,\x{a0}\x{202f}][0-9]+)*)\s*(tsd|mio|mrd|[kmb])?\.?";
static LABELED_VIEWS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)(?:^|[\s•·(]){VIEW_NUMBER}\s*(?:views?|aufrufe?)\b"
    ))
    .expect("valid regex")
});
static BARE_VIEWS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)^{VIEW_NUMBER}$")).expect("valid regex"));

fn labeled_views(text: &str) -> Option<Value> {
    view_number(LABELED_VIEWS.captures(text)?)
}

fn view_number(count: regex::Captures<'_>) -> Option<Value> {
    let unit = count.get(2).map_or("", |m| m.as_str());
    let scale = match unit.to_ascii_lowercase().as_str() {
        "k" | "tsd" => 1e3,
        "m" | "mio" => 1e6,
        "b" | "mrd" => 1e9,
        _ => {
            return count[1]
                .replace([',', '.', '\u{a0}', '\u{202f}'], "")
                .parse::<u64>()
                .ok()
                .map(Value::from);
        }
    };
    let n = count[1].replace(',', ".").parse::<f64>().ok()? * scale;
    n.is_finite().then(|| number_to_json(n.round()))
}

// Dedicated count fields may omit the label entirely.
fn parse_view_count(raw: &str) -> Value {
    labeled_views(raw)
        .or_else(|| BARE_VIEWS.captures(raw.trim()).and_then(view_number))
        .unwrap_or_else(|| json!(-1))
}

fn renderer_views(renderer: &Value) -> Value {
    ["viewCountText", "shortViewCountText"]
        .iter()
        .map(|key| parse_view_count(&extract_renderer_runs_text(renderer.get(*key))))
        .find(|views| *views != -1)
        .unwrap_or_else(|| json!(-1))
}

/// `"1:02:03"` / `"4:05"` -> seconds; anything else -> 0.
pub fn parse_duration_seconds(raw: &str) -> f64 {
    let parts: Vec<f64> = raw.trim().split(':').map(string_to_number).collect();
    if parts.len() < 2
        || parts.len() > 3
        || parts.iter().any(|part| !part.is_finite() || *part < 0.0)
    {
        return 0.0;
    }
    if parts.len() == 2 {
        parts[0] * 60.0 + parts[1]
    } else {
        parts[0] * 3600.0 + parts[1] * 60.0 + parts[2]
    }
}

fn watch_url(video_id: &Value) -> String {
    format!("/watch?v={}", to_js_string(video_id))
}

fn normalize_watch_recommendation(renderer: &Value) -> Option<Value> {
    let video_id = truthy_at(
        renderer,
        &["navigationEndpoint", "watchEndpoint", "videoId"],
    )?;
    let byline = at(renderer, &["shortBylineText"]).or_else(|| at(renderer, &["longBylineText"]));
    let uploader_url = truthy_at(
        renderer,
        &[
            "shortBylineText",
            "runs",
            "0",
            "navigationEndpoint",
            "browseEndpoint",
            "browseId",
        ],
    )
    .map(|browse_id| format!("/channel/{}", to_js_string(browse_id)))
    .unwrap_or_default();
    Some(json!({
        "type": "stream",
        "url": watch_url(video_id),
        "title": extract_renderer_runs_text(renderer.get("title")),
        "thumbnail": pick_thumbnail(at(renderer, &["thumbnail", "thumbnails"])),
        "uploaderName": extract_renderer_runs_text(byline),
        "uploaderUrl": uploader_url,
        "uploadedDate": extract_renderer_runs_text(renderer.get("publishedTimeText")),
        "duration": number_to_json(parse_duration_seconds(&extract_renderer_runs_text(renderer.get("lengthText")))),
        "views": renderer_views(renderer),
        "source": "youtube",
    }))
}

fn lockup_stats(rows: Option<&Value>) -> (Value, &str) {
    let mut views = None;
    let mut date = "";
    for row in array_items(rows) {
        for part in array_items(row.get("metadataParts")) {
            let text = at(part, &["text", "content"])
                .and_then(Value::as_str)
                .unwrap_or_default();
            // The accessibility label can give an exact count for a rounded display value.
            if let Some(exact) = part
                .get("accessibilityLabel")
                .and_then(Value::as_str)
                .and_then(labeled_views)
            {
                views = Some(exact);
            }
            views = views.or_else(|| labeled_views(text));
            for field in text.split(['•', '·']).map(str::trim) {
                if field.ends_with(" ago") || field.starts_with("vor ") {
                    date = field;
                }
            }
        }
    }
    // The traditional two-part stats row can also carry a bare count.
    if let Some([first, second]) = array_items(rows)
        .get(1)
        .map(|row| array_items(row.get("metadataParts")))
    {
        let content = |part| at(part, &["text", "content"]).and_then(Value::as_str);
        if views.is_none()
            && let Some(count) = content(first)
        {
            views = BARE_VIEWS.captures(count.trim()).and_then(view_number);
        }
        if date.is_empty()
            && let Some(value) = content(second)
            && !LABELED_VIEWS.is_match(value)
            && !BARE_VIEWS.is_match(value)
        {
            date = value;
        }
    }
    (views.unwrap_or_else(|| json!(-1)), date)
}

fn extract_lockup_duration(lockup: &Value) -> f64 {
    for overlay in array_items(at(
        lockup,
        &["contentImage", "thumbnailViewModel", "overlays"],
    )) {
        let text = at(
            overlay,
            &[
                "thumbnailBottomOverlayViewModel",
                "badges",
                "0",
                "thumbnailBadgeViewModel",
                "text",
            ],
        );
        let duration = text
            .and_then(Value::as_str)
            .map(parse_duration_seconds)
            .unwrap_or(0.0);
        if duration > 0.0 {
            return duration;
        }
    }
    0.0
}

/// New-style `lockupViewModel` video card (home grid and watch-page recommendations).
pub fn normalize_lockup_home_item(lockup: Option<&Value>) -> Option<Value> {
    let lockup = lockup?;
    if lockup.get("contentType").and_then(Value::as_str) != Some("LOCKUP_CONTENT_TYPE_VIDEO") {
        return None;
    }
    let video_id = at(
        lockup,
        &[
            "rendererContext",
            "commandContext",
            "onTap",
            "innertubeCommand",
            "watchEndpoint",
            "videoId",
        ],
    )
    .or_else(|| at(lockup, &["contentId"]))
    .filter(|id| truthy(id))?;

    let metadata = at(lockup, &["metadata", "lockupMetadataViewModel"]);
    let metadata_rows = at_opt(
        metadata,
        &["metadata", "contentMetadataViewModel", "metadataRows"],
    );
    let channel = at_opt(
        metadata_rows,
        &["0", "metadataParts", "0", "text", "content"],
    );
    let (mut views, date) = lockup_stats(metadata_rows);
    if views == -1 {
        views = at_opt(metadata, &["accessibilityText"])
            .and_then(Value::as_str)
            .and_then(labeled_views)
            .unwrap_or_else(|| json!(-1));
    }

    Some(json!({
        "type": "stream",
        "url": watch_url(video_id),
        "title": at_opt(metadata, &["title", "content"]).cloned().unwrap_or_else(|| json!("")),
        "thumbnail": pick_thumbnail(at(lockup, &["contentImage", "thumbnailViewModel", "image", "sources"])),
        "uploaderName": channel.cloned().unwrap_or_else(|| json!("")),
        "uploaderUrl": "",
        "uploaderAvatar": pick_thumbnail(at_opt(
            metadata,
            &["image", "decoratedAvatarViewModel", "avatar", "avatarViewModel", "image", "sources"],
        )),
        "uploadedDate": date,
        "duration": number_to_json(extract_lockup_duration(lockup)),
        "views": views,
        "watched": false,
        "isShort": false,
        "source": "youtube-sync",
    }))
}

/// One home-grid entry (`richItemRenderer` holding a `videoRenderer` or `lockupViewModel`).
pub fn normalize_home_item(content: &Value) -> Option<Value> {
    let Some(video) = truthy_at(content, &["richItemRenderer", "content", "videoRenderer"]) else {
        return normalize_lockup_home_item(at(
            content,
            &["richItemRenderer", "content", "lockupViewModel"],
        ));
    };
    let video_id = truthy_at(video, &["navigationEndpoint", "watchEndpoint", "videoId"])?;
    let uploader_url = truthy_at(
        video,
        &[
            "ownerText",
            "runs",
            "0",
            "navigationEndpoint",
            "browseEndpoint",
            "browseId",
        ],
    )
    .map(|browse_id| format!("/channel/{}", to_js_string(browse_id)))
    .unwrap_or_default();
    let duration_text = at(video, &["lengthText"]).or_else(|| {
        at(
            video,
            &[
                "thumbnailOverlays",
                "0",
                "thumbnailOverlayTimeStatusRenderer",
                "text",
            ],
        )
    });

    Some(json!({
        "type": "stream",
        "url": watch_url(video_id),
        "title": extract_renderer_runs_text(video.get("title")),
        "thumbnail": pick_thumbnail(at(video, &["thumbnail", "thumbnails"])),
        "uploaderName": extract_renderer_runs_text(video.get("ownerText")),
        "uploaderUrl": uploader_url,
        "uploaderAvatar": pick_thumbnail(at(
            video,
            &["channelThumbnailSupportedRenderers", "channelThumbnailWithLinkRenderer", "thumbnail", "thumbnails"],
        )),
        "uploadedDate": extract_renderer_runs_text(video.get("publishedTimeText")),
        // The Node connector returned the raw duration text here (e.g. "12:34"), not seconds.
        "duration": extract_renderer_runs_text(duration_text),
        "views": renderer_views(video),
        "watched": false,
        "isShort": false,
        "source": "youtube-sync",
    }))
}

/// Home feed page: `{ items, nextPageToken }` (the caller adds `fetchedAt`/`source`).
pub fn normalize_home_contents(contents: &[Value]) -> (Vec<Value>, Value) {
    (
        contents.iter().filter_map(normalize_home_item).collect(),
        find_continuation_token(contents),
    )
}

/// `extractRendererRunsText(x) || String(x ?? fallback)`.
fn text_or_string(value: Option<&Value>, fallback: &str) -> String {
    let text = extract_renderer_runs_text(value);
    if !text.is_empty() {
        return text;
    }
    value
        .map(to_js_string)
        .unwrap_or_else(|| fallback.to_owned())
}

fn normalize_comment_thread(thread: &Value) -> Option<Value> {
    let renderer = at(thread, &["comment", "commentRenderer"])
        .or_else(|| at(thread, &["commentViewModel", "commentViewModel"]))
        .filter(|renderer| truthy(renderer))?;
    let properties = at(renderer, &["commentViewModel", "commentViewModel"]).unwrap_or(renderer);
    let first = |paths: &[&[&str]]| paths.iter().find_map(|path| at(properties, path));

    let id = first(&[&["commentId"], &["commentKey"]])
        .cloned()
        .unwrap_or_else(|| json!(random_uuid()));
    let reply_count = at(properties, &["replyCount"])
        .map(to_js_number)
        .unwrap_or_else(|| {
            at(
                thread,
                &[
                    "replies",
                    "commentRepliesRenderer",
                    "viewReplies",
                    "buttonRenderer",
                    "text",
                    "simpleText",
                ],
            )
            .and_then(Value::as_str)
            .and_then(|text| FIRST_DIGITS.find(text))
            .map(|digits| string_to_number(digits.as_str()))
            .unwrap_or(0.0)
        });

    Some(json!({
        "id": id,
        "author": text_or_string(first(&[&["authorText"], &["author", "displayName"]]), "YouTube user"),
        "text": text_or_string(first(&[&["contentText"], &["commentText"]]), ""),
        "publishedText": text_or_string(first(&[&["publishedTimeText"], &["publishedTime"]]), ""),
        "likeCount": text_or_string_pair(at(properties, &["voteCount"]), at(properties, &["likeCount"])),
        "avatar": pick_thumbnail(first(&[&["authorThumbnail", "thumbnails"], &["author", "avatar", "image", "sources"]])),
        "replyCount": number_to_json(reply_count),
    }))
}

/// `extractRendererRunsText(primary) || String(secondary ?? "")`.
fn text_or_string_pair(primary: Option<&Value>, secondary: Option<&Value>) -> String {
    let text = extract_renderer_runs_text(primary);
    if !text.is_empty() {
        return text;
    }
    secondary.map(to_js_string).unwrap_or_default()
}

fn normalize_comment_entity(
    mutation: &Value,
    reply_continuations: &[(&Value, &Value)],
) -> Option<Value> {
    let entity = at(mutation, &["payload", "commentEntityPayload"])?;
    let properties = at(entity, &["properties"])?;
    let content = truthy_at(properties, &["content", "content"])?;
    let comment_id = at(properties, &["commentId"]);
    let reply_count = at(entity, &["toolbar", "replyCount"])
        .map(to_js_number)
        .unwrap_or(0.0);
    let replies_token = comment_id
        .and_then(|id| reply_continuations.iter().find(|(known, _)| *known == id))
        .map(|(_, token)| (*token).clone())
        .unwrap_or(Value::Null);

    Some(json!({
        "id": comment_id.or_else(|| at(entity, &["key"])).cloned().unwrap_or_else(|| json!(random_uuid())),
        "author": at(entity, &["author", "displayName"]).cloned().unwrap_or_else(|| json!("YouTube user")),
        "text": content,
        "publishedText": at(properties, &["publishedTime"]).cloned().unwrap_or_else(|| json!("")),
        "likeCount": at(entity, &["toolbar", "likeCountNotliked"])
            .or_else(|| at(entity, &["toolbar", "likeCountLiked"]))
            .cloned()
            .unwrap_or_else(|| json!("")),
        "avatar": at(entity, &["author", "avatarThumbnailUrl"])
            .cloned()
            .unwrap_or_else(|| pick_thumbnail(at(entity, &["avatar", "image", "sources"]))),
        "replyCount": if reply_count.is_nan() || reply_count == 0.0 { json!(0) } else { number_to_json(reply_count) },
        "repliesToken": replies_token,
    }))
}

/// Comments (entity-payload and legacy thread renderers, de-duplicated by id) plus the next token.
pub fn normalize_comments_payload(payload: &Value, replies: bool) -> (Vec<Value>, Value) {
    let reply_continuations = extract_reply_continuations(payload);
    let entity_comments = array_items(at(
        payload,
        &["frameworkUpdates", "entityBatchUpdate", "mutations"],
    ))
    .iter()
    .filter_map(|mutation| normalize_comment_entity(mutation, &reply_continuations));
    let thread_comments = collect_renderers(payload, "commentThreadRenderer")
        .into_iter()
        .filter_map(normalize_comment_thread);

    let mut comments: Vec<Value> = Vec::new();
    for comment in entity_comments.chain(thread_comments) {
        if !comment.get("text").is_some_and(truthy) {
            continue;
        }
        if !comments
            .iter()
            .any(|existing| existing["id"] == comment["id"])
        {
            comments.push(comment);
        }
    }

    let next = if replies {
        find_any_continuation(payload)
    } else {
        find_main_comments_continuation(payload)
    };
    (comments, next.cloned().unwrap_or(Value::Null))
}

/// Recommendations next to a watch page: legacy renderers first, then lockups; no self, no duplicates.
pub fn normalize_watch_recommendations(initial_data: &Value, video_id: &str) -> Vec<Value> {
    let legacy = collect_renderers(initial_data, "compactVideoRenderer")
        .into_iter()
        .chain(collect_renderers(initial_data, "videoRenderer"))
        .filter_map(normalize_watch_recommendation);
    let lockups = collect_renderers(initial_data, "lockupViewModel")
        .into_iter()
        .filter_map(|lockup| normalize_lockup_home_item(Some(lockup)));

    let own_url = format!("/watch?v={video_id}");
    let mut recommendations: Vec<Value> = Vec::new();
    for item in legacy.chain(lockups) {
        if item["url"] == own_url.as_str()
            || recommendations
                .iter()
                .any(|existing| existing["url"] == item["url"])
        {
            continue;
        }
        recommendations.push(item);
    }
    recommendations
}

/// The parts of a watch page the watch-context route needs.
pub struct WatchPage {
    pub initial_data: Value,
    /// Token to fetch comments with when the page itself carries none yet.
    pub comments_continuation: Option<String>,
    pub has_inline_comments: bool,
}

pub fn parse_watch_page(html: &str) -> Result<WatchPage> {
    let initial_data = extract_initial_data(html)?;
    let comments_continuation = find_comments_continuation(&initial_data).map(to_js_string);
    let has_inline_comments = !collect_renderers(&initial_data, "commentThreadRenderer").is_empty();
    Ok(WatchPage {
        initial_data,
        comments_continuation,
        has_inline_comments,
    })
}

/// Assembles the watch-context response body.
pub fn build_watch_context(
    source: &str,
    video_id: &str,
    initial_data: &Value,
    comment_payload: &Value,
    has_comments_continuation: bool,
) -> Value {
    let (comments, next_page_token) = normalize_comments_payload(comment_payload, false);
    let comments_disabled = !has_comments_continuation && comments.is_empty();
    let mut body = Map::new();
    body.insert("source".to_owned(), json!(source));
    body.insert(
        "recommendations".to_owned(),
        json!(normalize_watch_recommendations(initial_data, video_id)),
    );
    body.insert("comments".to_owned(), json!(comments));
    body.insert("nextPageToken".to_owned(), next_page_token);
    body.insert("commentsDisabled".to_owned(), json!(comments_disabled));
    Value::Object(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_data_is_extracted_with_braces_inside_strings() {
        let html = r#"<script>var ytInitialData = {"a":"} ]\" {","b":[1,{"c":'x'}]};</script><script>var other = {};</script>"#
            .replace("'x'", "\"x\"");
        let data = extract_initial_data(&html).unwrap();
        assert_eq!(data, json!({"a": "} ]\" {", "b": [1, {"c": "x"}]}));

        let fallback = r#"window["ytInitialData"] = [{"k":"ü"}];"#;
        assert_eq!(extract_initial_data(fallback).unwrap(), json!([{"k": "ü"}]));
        assert_eq!(
            extract_initial_data("<html></html>")
                .unwrap_err()
                .to_string(),
            "Unable to locate ytInitialData in the YouTube response."
        );
        let player = r#"var ytInitialPlayerResponse = {"playbackTracking":{}};"#;
        assert!(extract_initial_player_response(player).unwrap()["playbackTracking"].is_object());
    }

    #[test]
    fn login_state_and_client_config_are_detected() {
        assert_eq!(extract_logged_in_state(r#"{"LOGGED_IN":true}"#), Some(true));
        assert_eq!(extract_logged_in_state("nothing"), None);
        assert!(ensure_authenticated_page(r#""LOGGED_IN":true"#).is_ok());
        assert!(ensure_authenticated_page(r#""LOGGED_IN":false"#).is_err());
        assert!(ensure_authenticated_page("https://accounts.google.com/servicelogin?x").is_err());
        assert!(ensure_authenticated_page("<html>plain</html>").is_ok());

        let html = r#"{"INNERTUBE_API_KEY":"key123","INNERTUBE_CLIENT_VERSION":"2.2026","VISITOR_DATA":"vd%3D"}"#;
        let config = extract_innertube_config(html).unwrap();
        assert_eq!(
            config,
            InnertubeConfig {
                api_key: "key123".into(),
                client_version: "2.2026".into(),
                visitor_data: Some("vd%3D".into())
            }
        );
        assert_eq!(
            extract_innertube_config(r#"{"INNERTUBE_API_KEY":"k"}"#)
                .unwrap_err()
                .to_string(),
            "Unable to locate the YouTube client configuration."
        );
    }

    #[test]
    fn durations_and_view_counts_parse_independently() {
        assert_eq!(parse_duration_seconds("4:05"), 245.0);
        assert_eq!(parse_duration_seconds(" 1:02:03 "), 3723.0);
        assert_eq!(parse_duration_seconds("LIVE"), 0.0);
        assert_eq!(parse_duration_seconds("1:2:3:4"), 0.0);
        assert_eq!(parse_duration_seconds("59"), 0.0);
        assert_eq!(parse_view_count("1,234,567 views"), json!(1234567));
        assert_eq!(parse_view_count("No views"), json!(-1));
        assert_eq!(parse_view_count("5.6K views"), json!(5600));
        assert_eq!(parse_view_count("1,2 M views"), json!(1200000));
        assert_eq!(parse_view_count("12 views"), json!(12));
        assert_eq!(parse_view_count("3 Minutes ago"), json!(-1));
        assert_eq!(parse_view_count("1,2 Mio. Aufrufe"), json!(1200000));
        assert_eq!(parse_view_count("123.456 Aufrufe"), json!(123456));
        assert_eq!(parse_view_count("1,234 views • 5 days ago"), json!(1234));
        assert_eq!(parse_view_count(""), json!(-1));
        assert_eq!(parse_view_count("-1"), json!(-1));
        assert_eq!(parse_view_count("3B"), json!(3000000000u64));
    }

    #[test]
    fn cards_handle_reordered_stats_missing_views_and_short_counts() {
        let rows = json!([
            {"metadataParts": [{"text":{"content":"Channel 42"}}]},
            {"badges": []},
            {"metadataParts": [
                {"text":{"content":"3 days ago"}},
                {"text":{"content":"1.2K views"}, "accessibilityLabel":"1,234 views"}
            ]}
        ]);
        assert_eq!(lockup_stats(Some(&rows)), (json!(1234), "3 days ago"));
        let rows = json!([{"metadataParts": [{"text":{"content":"3 days ago"}}]}]);
        assert_eq!(lockup_stats(Some(&rows)), (json!(-1), "3 days ago"));
        let rows =
            json!([{"metadataParts": [{"text":{"content":"5,6 Tsd. Aufrufe • vor 2 Tagen"}}]}]);
        assert_eq!(lockup_stats(Some(&rows)), (json!(5600), "vor 2 Tagen"));
        let rows = json!([{}, {"metadataParts": [{"text":{"content":"1.2M"}}, {"text":{"content":"yesterday"}}]}]);
        assert_eq!(lockup_stats(Some(&rows)), (json!(1200000), "yesterday"));
        let card = json!({
            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO", "contentId": "abcdefghijk",
            "metadata": {"lockupMetadataViewModel": {"accessibilityText": "3 days ago, 1,550 views"}}
        });
        assert_eq!(
            normalize_lockup_home_item(Some(&card)).unwrap()["views"],
            1550
        );
        let video = json!({"shortViewCountText":{"runs":[{"text":"42K views"}]}});
        assert_eq!(renderer_views(&video), json!(42000));
    }

    fn home_fixture() -> Value {
        json!({"contents": {"twoColumnBrowseResultsRenderer": {"tabs": [
            {"tabRenderer": {"title": "empty"}},
            {"tabRenderer": {"content": {"richGridRenderer": {"contents": [
                {"richItemRenderer": {"content": {"videoRenderer": {
                    "navigationEndpoint": {"watchEndpoint": {"videoId": "aaaaaaaaaaa"}},
                    "title": {"runs": [{"text": "First "}, {"text": "video"}]},
                    "thumbnail": {"thumbnails": [{"url": "small.jpg"}, {"url": "large.jpg"}]},
                    "ownerText": {"runs": [{"text": "Channel A", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCaaa"}}}]},
                    "channelThumbnailSupportedRenderers": {"channelThumbnailWithLinkRenderer": {"thumbnail": {"thumbnails": [{"url": "avatar.jpg"}]}}},
                    "publishedTimeText": {"simpleText": "2 days ago"},
                    "lengthText": {"simpleText": "12:34"},
                    "viewCountText": {"simpleText": "1,234 views"}
                }}}},
                {"richItemRenderer": {"content": {"lockupViewModel": {
                    "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                    "contentId": "bbbbbbbbbbb",
                    "contentImage": {"thumbnailViewModel": {
                        "image": {"sources": [{"url": "lock-small.jpg"}, {"url": "lock-large.jpg"}]},
                        "overlays": [
                            {"thumbnailHoverOverlayViewModel": {}},
                            {"thumbnailBottomOverlayViewModel": {"badges": [{"thumbnailBadgeViewModel": {"text": "1:02:03"}}]}}
                        ]
                    }},
                    "metadata": {"lockupMetadataViewModel": {
                        "title": {"content": "Second video"},
                        "image": {"decoratedAvatarViewModel": {"avatar": {"avatarViewModel": {"image": {"sources": [{"url": "lock-avatar.jpg"}]}}}}},
                        "metadata": {"contentMetadataViewModel": {"metadataRows": [
                            {"metadataParts": [{"text": {"content": "Channel B"}}]},
                            {"metadataParts": [{"text": {"content": "5.6K views"}}, {"text": {"content": "1 hour ago"}}]}
                        ]}}
                    }}
                }}}},
                {"richItemRenderer": {"content": {"lockupViewModel": {"contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST", "contentId": "PLx"}}}},
                {"richSectionRenderer": {"content": {}}},
                {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "NEXT_HOME"}}}}
            ]}}}}
        ]}}})
    }

    #[test]
    fn home_grid_is_normalized_into_stream_items() {
        let contents = find_rich_grid_contents(&home_fixture());
        assert_eq!(contents.len(), 5);
        let (items, next) = normalize_home_contents(&contents);
        assert_eq!(next, json!("NEXT_HOME"));
        assert_eq!(
            items,
            vec![
                json!({
                    "type": "stream", "url": "/watch?v=aaaaaaaaaaa", "title": "First video",
                    "thumbnail": "large.jpg", "uploaderName": "Channel A", "uploaderUrl": "/channel/UCaaa",
                    "uploaderAvatar": "avatar.jpg", "uploadedDate": "2 days ago", "duration": "12:34",
                    "views": 1234, "watched": false, "isShort": false, "source": "youtube-sync"
                }),
                json!({
                    "type": "stream", "url": "/watch?v=bbbbbbbbbbb", "title": "Second video",
                    "thumbnail": "lock-large.jpg", "uploaderName": "Channel B", "uploaderUrl": "",
                    "uploaderAvatar": "lock-avatar.jpg", "uploadedDate": "1 hour ago", "duration": 3723,
                    "views": 5600, "watched": false, "isShort": false, "source": "youtube-sync"
                }),
            ]
        );
        // Key order is part of the contract with the UI snapshot tests.
        let keys: Vec<&String> = items[0].as_object().unwrap().keys().collect();
        assert_eq!(keys[..3], ["type", "url", "title"]);
    }

    #[test]
    fn home_continuations_are_found_in_every_known_envelope() {
        let appended = json!({"onResponseReceivedActions": [
            {"somethingElse": {}},
            {"appendContinuationItemsAction": {"continuationItems": [{"a": 1}, {"continuationItemRenderer": {"button": {"buttonRenderer": {"command": {"continuationCommand": {"token": "BTN"}}}}}}]}}
        ]});
        let items = find_continuation_items(&appended);
        assert_eq!(items.len(), 2);
        assert_eq!(find_continuation_token(&items), json!("BTN"));

        let reloaded = json!({"onResponseReceivedEndpoints": [{"reloadContinuationItemsCommand": {"continuationItems": [{"b": 2}]}}]});
        assert_eq!(find_continuation_items(&reloaded), vec![json!({"b": 2})]);

        let legacy =
            json!({"continuationContents": {"richGridContinuation": {"contents": [{"c": 3}]}}});
        assert_eq!(find_continuation_items(&legacy), vec![json!({"c": 3})]);
        assert!(find_continuation_items(&json!({})).is_empty());
        assert_eq!(find_continuation_token(&[]), Value::Null);
    }

    fn watch_fixture() -> Value {
        json!({"contents": {"twoColumnWatchNextResults": {
            "results": {"results": {"contents": [
                {"itemSectionRenderer": {"sectionIdentifier": "comment-item-section", "contents": [
                    {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "COMMENTS_TOKEN"}}}}
                ]}}
            ]}},
            "secondaryResults": {"secondaryResults": {"results": [
                {"compactVideoRenderer": {
                    "navigationEndpoint": {"watchEndpoint": {"videoId": "ccccccccccc"}},
                    "title": {"simpleText": "Related"},
                    "thumbnail": {"thumbnails": [{"url": "rel.jpg"}]},
                    "shortBylineText": {"runs": [{"text": "Channel C", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCccc"}}}]},
                    "publishedTimeText": {"simpleText": "1 year ago"},
                    "lengthText": {"simpleText": "3:21"},
                    "viewCountText": {"simpleText": "10 views"}
                }},
                {"compactVideoRenderer": {"navigationEndpoint": {"watchEndpoint": {"videoId": "selfselfsel"}}, "title": {"simpleText": "Self"}}},
                {"compactVideoRenderer": {"navigationEndpoint": {"watchEndpoint": {"videoId": "ccccccccccc"}}, "title": {"simpleText": "Duplicate"}}},
                {"compactVideoRenderer": {"title": {"simpleText": "No id"}}},
                {"lockupViewModel": {"contentType": "LOCKUP_CONTENT_TYPE_VIDEO", "contentId": "ddddddddddd",
                    "metadata": {"lockupMetadataViewModel": {"title": {"content": "Lockup related"}}}}}
            ]}}
        }}})
    }

    #[test]
    fn watch_page_recommendations_and_lazy_comment_token() {
        let data = watch_fixture();
        assert_eq!(
            find_comments_continuation(&data),
            Some(&json!("COMMENTS_TOKEN"))
        );
        let recommendations = normalize_watch_recommendations(&data, "selfselfsel");
        assert_eq!(recommendations.len(), 2);
        assert_eq!(
            recommendations[0],
            json!({
                "type": "stream", "url": "/watch?v=ccccccccccc", "title": "Related", "thumbnail": "rel.jpg",
                "uploaderName": "Channel C", "uploaderUrl": "/channel/UCccc", "uploadedDate": "1 year ago",
                "duration": 201, "views": 10, "source": "youtube"
            })
        );
        assert_eq!(recommendations[1]["url"], "/watch?v=ddddddddddd");
        assert_eq!(recommendations[1]["source"], "youtube-sync");
        assert_eq!(recommendations[1]["views"], -1);
    }

    fn comments_fixture() -> Value {
        json!({
            "frameworkUpdates": {"entityBatchUpdate": {"mutations": [
                {"payload": {"commentEntityPayload": {
                    "key": "entity-key-1",
                    "properties": {"commentId": "c1", "content": {"content": "Entity comment"}, "publishedTime": "3 days ago"},
                    "author": {"displayName": "@alice", "avatarThumbnailUrl": "alice.jpg"},
                    "toolbar": {"likeCountNotliked": "12", "likeCountLiked": "13", "replyCount": "4"}
                }}},
                {"payload": {"commentEntityPayload": {
                    "key": "entity-key-2",
                    "properties": {"content": {"content": "No id comment"}},
                    "avatar": {"image": {"sources": [{"url": "fallback.jpg"}]}},
                    "toolbar": {"replyCount": ""}
                }}},
                {"payload": {"commentEntityPayload": {"properties": {"commentId": "empty", "content": {"content": ""}}}}},
                {"payload": {"somethingElse": {}}}
            ]}},
            "onResponseReceivedEndpoints": [{"reloadContinuationItemsCommand": {"continuationItems": [
                {"commentThreadRenderer": {
                    "commentViewModel": {"commentViewModel": {"commentId": "c1"}},
                    "replies": {"commentRepliesRenderer": {"contents": [
                        {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "REPLIES_C1"}}}}
                    ]}}
                }},
                {"commentThreadRenderer": {
                    "comment": {"commentRenderer": {
                        "commentId": "c2",
                        "authorText": {"simpleText": "Bob"},
                        "contentText": {"runs": [{"text": "Legacy "}, {"text": "comment"}]},
                        "publishedTimeText": {"runs": [{"text": "1 day ago"}]},
                        "voteCount": {"simpleText": "7"},
                        "authorThumbnail": {"thumbnails": [{"url": "bob-s.jpg"}, {"url": "bob-l.jpg"}]}
                    }},
                    "replies": {"commentRepliesRenderer": {"viewReplies": {"buttonRenderer": {"text": {"simpleText": "View 23 replies"}}}}}
                }},
                {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "NEXT_COMMENTS"}}}}
            ]}}]
        })
    }

    #[test]
    fn comments_merge_entities_and_legacy_threads() {
        let (comments, next) = normalize_comments_payload(&comments_fixture(), false);
        // The reply continuation nested in the first thread must be skipped for the main token.
        assert_eq!(next, json!("NEXT_COMMENTS"));
        assert_eq!(comments.len(), 3);
        assert_eq!(
            comments[0],
            json!({
                "id": "c1", "author": "@alice", "text": "Entity comment", "publishedText": "3 days ago",
                "likeCount": "12", "avatar": "alice.jpg", "replyCount": 4, "repliesToken": "REPLIES_C1"
            })
        );
        assert_eq!(comments[1]["id"], "entity-key-2");
        assert_eq!(comments[1]["author"], "YouTube user");
        assert_eq!(comments[1]["avatar"], "fallback.jpg");
        assert_eq!(comments[1]["replyCount"], 0);
        assert_eq!(comments[1]["repliesToken"], Value::Null);
        assert_eq!(
            comments[2],
            json!({
                "id": "c2", "author": "Bob", "text": "Legacy comment", "publishedText": "1 day ago",
                "likeCount": "7", "avatar": "bob-l.jpg", "replyCount": 23
            })
        );
    }

    #[test]
    fn reply_pages_use_the_first_continuation_anywhere() {
        let (_, next) = normalize_comments_payload(&comments_fixture(), true);
        assert_eq!(next, json!("REPLIES_C1"));
        let (comments, next) = normalize_comments_payload(&json!({}), true);
        assert!(comments.is_empty());
        assert_eq!(next, Value::Null);
    }

    #[test]
    fn watch_context_body_has_the_expected_shape() {
        let data = watch_fixture();
        let body = build_watch_context(
            "youtube-auth",
            "selfselfsel",
            &data,
            &comments_fixture(),
            true,
        );
        let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "source",
                "recommendations",
                "comments",
                "nextPageToken",
                "commentsDisabled"
            ]
        );
        assert_eq!(body["commentsDisabled"], false);

        let disabled = build_watch_context("youtube", "selfselfsel", &json!({}), &json!({}), false);
        assert_eq!(
            disabled,
            json!({"source": "youtube", "recommendations": [], "comments": [], "nextPageToken": null, "commentsDisabled": true})
        );
    }

    #[test]
    fn video_ids_are_validated() {
        assert!(is_valid_video_id("dQw4w9WgXcQ"));
        assert!(!is_valid_video_id("short"));
        assert!(!is_valid_video_id("dQw4w9WgXc?"));
    }
}
