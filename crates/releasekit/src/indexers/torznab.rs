//! The Torznab release-search protocol.

use std::collections::BTreeMap;

use async_trait::async_trait;
use http::{Method, StatusCode, header};
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use time::{
    Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset,
    format_description::well_known::Rfc3339,
};
use url::Url;
use vpnnet::{HttpClient, HttpResponse};

use super::{
    Indexer, IndexerError, MediaType, Query, Release, external_id, info_hash_from_magnet,
    normalize_info_hash,
};

const DEFAULT_MAX_RESPONSE_BYTES: usize = 8 << 20;
const SEARCH_ACCEPT: &str = "application/rss+xml, application/xml, text/xml";
const CAPS_ACCEPT: &str = "application/xml, text/xml";
/// Query namespaces and the Torznab parameter each one maps to.
const EXTERNAL_ID_PARAMETERS: [(&str, &str); 5] = [
    ("imdb", "imdbid"),
    ("tmdb", "tmdbid"),
    ("tvdb", "tvdbid"),
    ("tvmaze", "tvmazeid"),
    ("trakt", "traktid"),
];

/// Searches one Torznab endpoint.
#[derive(Clone)]
pub struct Client {
    http: HttpClient,
    name: String,
    base_url: Url,
    api_key: String,
    max_response_bytes: usize,
}

impl Client {
    /// `base_url` must be an absolute HTTP(S) URL without credentials, query
    /// or fragment. An empty `name` falls back to the URL's host.
    pub fn new(
        http: HttpClient,
        name: String,
        base_url: &str,
        api_key: Option<String>,
    ) -> Result<Self, IndexerError> {
        let invalid = || {
            IndexerError::Config("Torznab base URL must be an absolute HTTP(S) URL without credentials, query or fragment".into())
        };
        let parsed = Url::parse(base_url.trim()).map_err(|_| invalid())?;
        if !safe_http_url(&parsed) || parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(invalid());
        }
        let mut name = name.trim().to_string();
        if name.is_empty() {
            name = match (parsed.host_str(), parsed.port()) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (Some(host), None) => host.to_string(),
                (None, _) => return Err(invalid()),
            };
        }
        Ok(Self {
            http: http.with_max_body(DEFAULT_MAX_RESPONSE_BYTES),
            name,
            base_url: parsed,
            api_key: api_key.unwrap_or_default().trim().to_string(),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        })
    }

    /// Caps the size of an accepted response document (8 MiB by default).
    pub fn with_max_response_bytes(mut self, maximum: usize) -> Self {
        self.max_response_bytes = maximum.max(1);
        self.http = self.http.with_max_body(self.max_response_bytes);
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn request_url(&self, parameters: &BTreeMap<&str, String>) -> String {
        let mut url = self.base_url.clone();
        url.query_pairs_mut().extend_pairs(parameters);
        url.into()
    }

    fn search_url(&self, query: &Query, with_external_ids: bool) -> String {
        let mut parameters = BTreeMap::new();
        parameters.insert(
            "t",
            if query.media_type == MediaType::Tv {
                "tvsearch"
            } else {
                "movie"
            }
            .to_string(),
        );
        parameters.insert("extended", "1".to_string());
        if !self.api_key.is_empty() {
            parameters.insert("apikey", self.api_key.clone());
        }
        let title = query.title.trim();
        if !title.is_empty() {
            parameters.insert("q", title.to_string());
        }
        if query.year > 0 {
            parameters.insert("year", query.year.to_string());
        }
        if let Some(season) = query.season {
            parameters.insert("season", season.to_string());
        }
        if let Some(episode) = query.episode {
            parameters.insert("ep", episode.to_string());
        }
        let categories: Vec<String> = query
            .categories
            .iter()
            .filter(|c| **c > 0)
            .map(i32::to_string)
            .collect();
        if !categories.is_empty() {
            parameters.insert("cat", categories.join(","));
        }
        if query.limit > 0 {
            parameters.insert("limit", query.limit.to_string());
        }
        if query.offset > 0 {
            parameters.insert("offset", query.offset.to_string());
        }
        if with_external_ids {
            for (namespace, parameter) in EXTERNAL_ID_PARAMETERS {
                let value = external_id(&query.external_ids, namespace);
                if !value.is_empty() {
                    parameters.insert(parameter, value.to_string());
                }
            }
        }
        self.request_url(&parameters)
    }

    async fn get(&self, url: &str, accept: &str) -> Result<HttpResponse, IndexerError> {
        self.http
            .request(Method::GET, url, &[("Accept", accept)], None)
            .await
            .map_err(|error| self.redact_error(self.transport_error(error)))
    }

    fn transport_error(&self, error: vpnnet::HttpError) -> IndexerError {
        match error {
            vpnnet::HttpError::TooLarge => IndexerError::Parse(format!(
                "Torznab document exceeds {} bytes",
                self.max_response_bytes
            )),
            other => match IndexerError::from(other) {
                IndexerError::Http(message) => {
                    IndexerError::Http(format!("Torznab indexer {:?}: {message}", self.name))
                }
                error => error,
            },
        }
    }

    /// Removes the API key from text that may echo the request URL.
    fn redact(&self, text: &str) -> String {
        if self.api_key.is_empty() {
            return text.to_string();
        }
        let encoded: String =
            url::form_urlencoded::byte_serialize(self.api_key.as_bytes()).collect();
        let percent = percent_encoding::utf8_percent_encode(
            &self.api_key,
            percent_encoding::NON_ALPHANUMERIC,
        )
        .to_string();
        let mut out = text.replace(&self.api_key, "[redacted]");
        for form in [encoded, percent] {
            if form != self.api_key {
                out = out.replace(&form, "[redacted]");
            }
        }
        out
    }

    fn redact_error(&self, error: IndexerError) -> IndexerError {
        match error {
            IndexerError::Http(m) => IndexerError::Http(self.redact(&m)),
            IndexerError::Parse(m) => IndexerError::Parse(self.redact(&m)),
            IndexerError::Config(m) => IndexerError::Config(self.redact(&m)),
            IndexerError::InvalidQuery(m) => IndexerError::InvalidQuery(self.redact(&m)),
            other => other,
        }
    }

    /// The error for a non-success response, keeping at most 1 KiB of the
    /// untrusted body.
    fn status_error(&self, status: StatusCode, body: &str) -> IndexerError {
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return IndexerError::Unauthorized,
            StatusCode::TOO_MANY_REQUESTS => return IndexerError::RateLimited,
            _ => {}
        }
        if let Ok(Document::Error { code, description }) = parse_document(body) {
            return provider_error(&code, &description);
        }
        if matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT
        ) {
            return IndexerError::Timeout;
        }
        if body.is_empty() {
            IndexerError::Http(format!("Torznab request failed: {status}"))
        } else {
            IndexerError::Http(format!("Torznab request failed: {status}: {body}"))
        }
    }

    fn parse(&self, body: &str) -> Result<Vec<Release>, IndexerError> {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return Err(IndexerError::Parse("empty Torznab document".into()));
        }
        if contains_html_or_dtd(trimmed) {
            return Err(IndexerError::Parse(
                "HTML or DTD documents are not accepted".into(),
            ));
        }
        match parse_document(trimmed)
            .map_err(|e| IndexerError::Parse(format!("decode XML: {e}")))?
        {
            Document::Error { code, description } => Err(provider_error(&code, &description)),
            Document::Other(root) => Err(IndexerError::Parse(format!(
                "expected rss root, got {root:?}"
            ))),
            Document::Caps => Err(IndexerError::Parse(
                "expected rss root, got \"caps\"".into(),
            )),
            Document::Rss(items) => {
                // One malformed item must not cost the whole answer; only an answer
                // with nothing usable in it is an error.
                let total = items.len();
                let mut first_problem = None;
                let releases: Vec<Release> = items
                    .into_iter()
                    .enumerate()
                    .filter_map(|(position, item)| match self.release(item) {
                        Ok(release) => Some(release),
                        Err(problem) => {
                            first_problem.get_or_insert(format!("item {}: {problem}", position + 1));
                            None
                        }
                    })
                    .collect();
                match first_problem {
                    Some(problem) if releases.is_empty() && total > 0 => Err(IndexerError::Parse(problem)),
                    _ => Ok(releases),
                }
            }
        }
    }

    fn release(&self, item: Item) -> Result<Release, String> {
        let title = item.title.trim().to_string();
        if title.is_empty() {
            return Err("title is required".into());
        }
        let mut attributes: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, value) in &item.attributes {
            let name = name.trim().to_lowercase();
            if !name.is_empty() {
                attributes
                    .entry(name)
                    .or_default()
                    .push(value.trim().to_string());
            }
        }
        let first = |name: &str| {
            attributes
                .get(name)
                .and_then(|values| values.first())
                .map_or("", String::as_str)
        };

        // Torznab normally puts an HTTP(S) details URL here, but some
        // indexers return the magnet URI directly in the link element.
        let link = self
            .resolve_url(&item.link)
            .map_err(|e| format!("link: {e}"))?;
        let guid = item.guid.trim().to_string();
        // A GUID is only treated as a URL when it looks like one; opaque
        // identifiers are never resolved against the base URL.
        let guid_url = if looks_like_url(&guid) {
            self.resolve_url(&guid).map_err(|e| format!("guid: {e}"))?
        } else {
            String::new()
        };
        let mut download_url = String::new();
        for enclosure in &item.enclosures {
            let resolved = self
                .resolve_url(enclosure)
                .map_err(|e| format!("enclosure: {e}"))?;
            if !resolved.is_empty() {
                download_url = resolved;
                break;
            }
        }
        if download_url.is_empty() && is_magnet(&guid_url) {
            download_url = guid_url.clone();
        }
        if download_url.is_empty() {
            download_url = link.clone();
        }
        if download_url.is_empty() {
            download_url = guid_url;
        }

        let mut info_hash = normalize_info_hash(first("infohash"));
        if info_hash.is_empty() {
            info_hash = info_hash_from_magnet(&download_url);
        }
        if download_url.is_empty() && !info_hash.is_empty() {
            download_url = format!("magnet:?xt=urn:btih:{info_hash}");
        }
        if download_url.is_empty() {
            return Err("download URL or infohash is required".into());
        }

        let mut size = parse_i64(&item.size);
        if size == 0 {
            size = parse_i64(first("size"));
        }
        let seeders = parse_i32(first("seeders"));
        let mut peers = parse_i32(first("peers"));
        if peers == 0 {
            peers = seeders.saturating_add(parse_i32(first("leechers")));
        }
        // The date is decoration; a format this parser does not know is not a reason to drop the release.
        let published_at = parse_time(&item.pub_date).unwrap_or(None);
        let mut categories = Vec::new();
        for value in item
            .categories
            .iter()
            .chain(attributes.get("category").into_iter().flatten())
        {
            let category = parse_i32(value);
            if category > 0 && !categories.contains(&category) {
                categories.push(category);
            }
        }
        // The id is shown to clients, and a download link can carry a passkey: it only
        // ever stands in as a fingerprint.
        let id = [&guid, &info_hash]
            .into_iter()
            .find(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| if download_url.is_empty() { String::new() } else { fingerprint(&download_url) });
        Ok(Release {
            indexer: self.name.clone(),
            id,
            title,
            guid,
            link,
            download_url,
            info_hash,
            size,
            seeders,
            peers,
            published_at,
            categories,
            attributes,
        })
    }

    /// Resolves a feed URL against the base URL. Accepts magnet URIs and
    /// HTTP(S) URLs without credentials; everything else is an error. Empty
    /// input resolves to an empty string.
    fn resolve_url(&self, raw: &str) -> Result<String, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Ok(String::new());
        }
        let parsed = match Url::parse(raw) {
            Ok(parsed) => parsed,
            Err(url::ParseError::RelativeUrlWithoutBase) => self
                .base_url
                .join(raw)
                .map_err(|_| "malformed URL".to_string())?,
            Err(_) => return Err("malformed URL".into()),
        };
        if parsed.scheme() == "magnet" {
            if parsed.path().is_empty() && parsed.query().unwrap_or_default().is_empty() {
                return Err("empty magnet URI".into());
            }
            return Ok(parsed.into());
        }
        if !safe_http_url(&parsed) {
            return Err("only absolute HTTP(S) URLs without credentials are accepted".into());
        }
        Ok(parsed.into())
    }
}

#[async_trait]
impl Indexer for Client {
    async fn search(&self, query: &Query) -> Result<Vec<Release>, IndexerError> {
        query.validate()?;
        let mut with_external_ids = true;
        loop {
            let response = self
                .get(&self.search_url(query, with_external_ids), SEARCH_ACCEPT)
                .await?;
            if !response.status.is_success() {
                let body = snippet(&response);
                if with_external_ids
                    && unsupported_external_id(response.status, &body, &query.external_ids)
                {
                    with_external_ids = false;
                    continue;
                }
                return Err(self.redact_error(self.status_error(response.status, &body)));
            }
            if content_type(&response).contains("text/html") {
                return Err(IndexerError::Parse("unexpected HTML content type".into()));
            }
            return self
                .parse(&response.text())
                .map_err(|e| self.redact_error(e));
        }
    }

    /// Verifies credentials and protocol compatibility using the lightweight
    /// capabilities document instead of performing a real media search.
    async fn test(&self) -> Result<(), IndexerError> {
        let mut parameters = BTreeMap::new();
        parameters.insert("t", "caps".to_string());
        if !self.api_key.is_empty() {
            parameters.insert("apikey", self.api_key.clone());
        }
        let response = self
            .get(&self.request_url(&parameters), CAPS_ACCEPT)
            .await?;
        if !response.status.is_success() {
            return Err(self.redact_error(self.status_error(response.status, &snippet(&response))));
        }
        let text = response.text();
        let trimmed = text.trim();
        if trimmed.is_empty() || contains_html_or_dtd(trimmed) {
            return Err(IndexerError::Parse("invalid capabilities document".into()));
        }
        let document = parse_document(trimmed).map_err(|e| {
            self.redact_error(IndexerError::Parse(format!("decode capabilities XML: {e}")))
        })?;
        match document {
            Document::Caps => Ok(()),
            Document::Error { code, description } => {
                Err(self.redact_error(provider_error(&code, &description)))
            }
            Document::Rss(_) => Err(IndexerError::Parse(
                "expected caps root, got \"rss\"".into(),
            )),
            Document::Other(root) => Err(self.redact_error(IndexerError::Parse(format!(
                "expected caps root, got {root:?}"
            )))),
        }
    }
}

/// Maps a Torznab/Newznab error document onto the indexer error kinds.
fn provider_error(code: &str, description: &str) -> IndexerError {
    match code.trim() {
        "100" | "101" | "102" => IndexerError::Unauthorized,
        "500" | "501" => IndexerError::RateLimited,
        "" => IndexerError::Http(format!("Torznab provider error: {description}")),
        code => IndexerError::Http(format!("Torznab provider error {code}: {description}")),
    }
}

/// True when a 400 response says one of the external ID parameters we sent
/// is not supported, so the search is worth retrying by title alone.
fn unsupported_external_id(
    status: StatusCode,
    body: &str,
    external_ids: &BTreeMap<String, String>,
) -> bool {
    if external_ids.is_empty() || status != StatusCode::BAD_REQUEST {
        return false;
    }
    let body = body.to_lowercase();
    if !body.contains(r#"code="203""#) && !body.contains("code='203'") {
        return false;
    }
    EXTERNAL_ID_PARAMETERS.iter().any(|(namespace, parameter)| {
        !external_id(external_ids, namespace).is_empty() && body.contains(parameter)
    })
}

fn snippet(response: &HttpResponse) -> String {
    let body = &response.body[..response.body.len().min(1024)];
    String::from_utf8_lossy(body).trim().to_string()
}

fn content_type(response: &HttpResponse) -> String {
    response
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_lowercase()
}

fn contains_html_or_dtd(document: &str) -> bool {
    let lower = document.to_lowercase();
    lower.contains("<!doctype") || lower.contains("<html")
}

fn safe_http_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
}

fn is_magnet(value: &str) -> bool {
    value
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("magnet:"))
}

fn looks_like_url(value: &str) -> bool {
    value.contains("://") || is_magnet(value)
}

fn parse_i32(value: &str) -> i32 {
    value.trim().parse::<i32>().unwrap_or(0).max(0)
}

fn parse_i64(value: &str) -> i64 {
    value.trim().parse::<i64>().unwrap_or(0).max(0)
}

/// Parses an RSS publication date (RFC 822/1123 style, or RFC 3339) into
/// UTC. Empty input is `None`; anything unparseable is an error.
/// A stable, non-reversible stand-in for a value that must not be shown (FNV-1a).
fn fingerprint(value: &str) -> String {
    let hash = value.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    format!("link-{hash:016x}")
}

fn parse_time(value: &str) -> Result<Option<OffsetDateTime>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    parse_rfc822(value)
        .or_else(|| OffsetDateTime::parse(value, &Rfc3339).ok())
        .map(|t| Some(t.to_offset(UtcOffset::UTC)))
        .ok_or_else(|| format!("invalid publication date {value:?}"))
}

/// `[Mon, ]02 Jan 2006 15:04[:05] [-0700|GMT]`, with two- or four-digit
/// years. Named zones other than numeric offsets are read as UTC.
fn parse_rfc822(value: &str) -> Option<OffsetDateTime> {
    let mut tokens = value.split_whitespace().peekable();
    if tokens.peek()?.ends_with(',') {
        tokens.next();
    }
    let day: u8 = tokens.next()?.parse().ok()?;
    let month = match tokens.next()?.to_ascii_lowercase().as_str() {
        "jan" => Month::January,
        "feb" => Month::February,
        "mar" => Month::March,
        "apr" => Month::April,
        "may" => Month::May,
        "jun" => Month::June,
        "jul" => Month::July,
        "aug" => Month::August,
        "sep" => Month::September,
        "oct" => Month::October,
        "nov" => Month::November,
        "dec" => Month::December,
        _ => return None,
    };
    let year_text = tokens.next()?;
    let mut year: i32 = year_text.parse().ok()?;
    if year_text.len() == 2 {
        year += if year >= 69 { 1900 } else { 2000 };
    }
    let mut clock = tokens.next()?.split(':');
    let hour: u8 = clock.next()?.parse().ok()?;
    let minute: u8 = clock.next()?.parse().ok()?;
    let second: u8 = match clock.next() {
        Some(second) => second.parse().ok()?,
        None => 0,
    };
    let offset = match tokens.next() {
        Some(zone) if zone.starts_with(['+', '-']) => {
            let digits = zone.get(1..)?;
            if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let hours: i8 = digits[..2].parse().ok()?;
            let minutes: i8 = digits[2..].parse().ok()?;
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            UtcOffset::from_hms(sign * hours, sign * minutes, 0).ok()?
        }
        Some(zone) if zone.bytes().all(|b| b.is_ascii_alphabetic()) => UtcOffset::UTC,
        Some(_) => return None,
        None => UtcOffset::UTC,
    };
    if tokens.next().is_some() {
        return None;
    }
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let time = Time::from_hms(hour, minute, second).ok()?;
    Some(PrimitiveDateTime::new(date, time).assume_offset(offset))
}

#[derive(Default)]
struct Item {
    title: String,
    guid: String,
    link: String,
    pub_date: String,
    size: String,
    categories: Vec<String>,
    enclosures: Vec<String>,
    attributes: Vec<(String, String)>,
}

enum Document {
    Rss(Vec<Item>),
    Caps,
    Error { code: String, description: String },
    Other(String),
}

/// Reads the parts of a Torznab document this client uses. Elements are
/// matched by local name, so any namespace prefix on `attr` is accepted.
fn parse_document(text: &str) -> Result<Document, String> {
    let mut reader = Reader::from_str(text);
    let mut stack: Vec<String> = Vec::new();
    let mut root: Option<String> = None;
    let mut error = (String::new(), String::new());
    let mut items = Vec::new();
    let mut item: Option<Item> = None;
    let mut text_buffer = String::new();

    let in_item_field =
        |stack: &[String]| stack.len() == 4 && stack[..3] == ["rss", "channel", "item"];

    loop {
        let event = reader.read_event().map_err(|e| e.to_string())?;
        let (start, self_closing) = match &event {
            Event::Start(start) => (Some(start), false),
            Event::Empty(start) => (Some(start), true),
            _ => (None, false),
        };
        if let Some(start) = start {
            let name = String::from_utf8_lossy(start.local_name().as_ref()).into_owned();
            if stack.is_empty() {
                if root.is_some() {
                    return Err("document has more than one root element".into());
                }
                if name == "error" {
                    error = (attribute(start, "code")?, attribute(start, "description")?);
                }
                root = Some(name.clone());
            }
            stack.push(name);
            if stack == ["rss", "channel", "item"] {
                item = Some(Item::default());
            } else if in_item_field(&stack)
                && let Some(item) = item.as_mut()
            {
                text_buffer.clear();
                match stack[3].as_str() {
                    "enclosure" => item.enclosures.push(attribute(start, "url")?),
                    "attr" => item
                        .attributes
                        .push((attribute(start, "name")?, attribute(start, "value")?)),
                    _ => {}
                }
            }
        }
        let closing = self_closing || matches!(event, Event::End(_));
        if closing {
            if in_item_field(&stack)
                && let Some(item) = item.as_mut()
            {
                let value = std::mem::take(&mut text_buffer);
                match stack[3].as_str() {
                    "title" => item.title = value,
                    "guid" => item.guid = value,
                    "link" => item.link = value,
                    "pubDate" => item.pub_date = value,
                    "size" => item.size = value,
                    "category" => item.categories.push(value),
                    _ => {}
                }
            } else if stack == ["rss", "channel", "item"]
                && let Some(done) = item.take()
            {
                items.push(done);
            }
            stack.pop();
        }
        match event {
            Event::Text(text) if in_item_field(&stack) => {
                text_buffer.push_str(&text.decode().map_err(|e| e.to_string())?);
            }
            Event::CData(data) if in_item_field(&stack) => {
                text_buffer.push_str(&data.decode().map_err(|e| e.to_string())?);
            }
            Event::GeneralRef(reference) if in_item_field(&stack) => {
                if let Some(c) = reference.resolve_char_ref().map_err(|e| e.to_string())? {
                    text_buffer.push(c);
                } else {
                    let name = reference.decode().map_err(|e| e.to_string())?;
                    let resolved = quick_xml::escape::resolve_predefined_entity(&name)
                        .ok_or_else(|| format!("unknown entity &{name};"))?;
                    text_buffer.push_str(resolved);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("unexpected end of document".into());
    }
    match root.as_deref() {
        None => Err("document has no root element".into()),
        Some("rss") => Ok(Document::Rss(items)),
        Some("caps") => Ok(Document::Caps),
        Some("error") => Ok(Document::Error {
            code: error.0,
            description: error.1,
        }),
        Some(other) => Ok(Document::Other(other.to_string())),
    }
}

/// The unescaped value of the attribute with this local name, or empty.
fn attribute(element: &BytesStart<'_>, name: &str) -> Result<String, String> {
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|e| e.to_string())?;
        if attribute.key.local_name().as_ref() == name.as_bytes() {
            return attribute
                .unescape_value()
                .map(|value| value.into_owned())
                .map_err(|e| e.to_string());
        }
    }
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use axum::{
        Router,
        extract::{Query as UrlQuery, RawQuery},
        http::{HeaderMap, StatusCode, header},
        routing::get,
    };

    use super::*;
    use crate::testutil::{client as http_client, serve};

    const MOVIE_FIXTURE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:torznab="http://torznab.com/schemas/2015/feed">
  <channel>
    <item>
      <title>Arrival.2016.1080p.BluRay.x264</title>
      <guid isPermaLink="false">release-42</guid>
      <link>/api?t=get&amp;id=42</link>
      <enclosure url="/download/42.torrent" length="7340032000" type="application/x-bittorrent" />
      <size>7340032000</size>
      <pubDate>Thu, 10 Nov 2016 20:00:00 +0000</pubDate>
      <category>2000</category>
      <torznab:attr name="category" value="2040" />
      <torznab:attr name="seeders" value="37" />
      <torznab:attr name="peers" value="45" />
      <torznab:attr name="infohash" value="0123456789ABCDEF0123456789abcdef01234567" />
      <torznab:attr name="language" value="en" />
      <torznab:attr name="language" value="de" />
    </item>
  </channel>
</rss>"#;

    type Params = UrlQuery<HashMap<String, String>>;

    fn client(name: &str, base: &str, key: Option<&str>) -> Client {
        Client::new(
            http_client(),
            name.to_string(),
            base,
            key.map(str::to_string),
        )
        .unwrap()
    }
    fn movie(title: &str) -> Query {
        Query {
            title: title.into(),
            ..Query::default()
        }
    }
    fn ids(values: &[(&str, &str)]) -> BTreeMap<String, String> {
        values
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }
    fn mismatches(params: &HashMap<String, String>, expected: &[(&str, &str)]) -> Vec<String> {
        expected
            .iter()
            .filter(|(key, want)| params.get(*key).map(String::as_str) != Some(*want))
            .map(|(key, want)| format!("query[{key}] = {:?}, want {want:?}", params.get(*key)))
            .collect()
    }
    /// A server answering every request with one body.
    async fn fixed(status: StatusCode, content_type: &'static str, body: &'static str) -> String {
        serve(Router::new().fallback(move || async move {
            (status, [(header::CONTENT_TYPE, content_type)], body)
        }))
        .await
    }

    #[tokio::test]
    async fn search_movie_builds_query_and_parses_extended_feed() {
        let base = serve(Router::new().route(
            "/api",
            get(|UrlQuery(params): Params, headers: HeaderMap| async move {
                let mut problems = mismatches(
                    &params,
                    &[
                        ("t", "movie"),
                        ("q", "Arrival"),
                        ("year", "2016"),
                        ("imdbid", "tt2543164"),
                        ("cat", "2000,2040"),
                        ("extended", "1"),
                        ("apikey", "secret"),
                        ("limit", "25"),
                        ("offset", "5"),
                    ],
                );
                let accept: Vec<_> = headers
                    .get_all(header::ACCEPT)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .collect();
                if !accept.iter().any(|v| v.contains("application/rss+xml"))
                    || !headers.contains_key(header::USER_AGENT)
                {
                    problems.push("expected protocol headers".into());
                }
                if problems.is_empty() {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/rss+xml")],
                        MOVIE_FIXTURE.to_string(),
                    )
                } else {
                    (
                        StatusCode::IM_A_TEAPOT,
                        [(header::CONTENT_TYPE, "text/plain")],
                        problems.join("; "),
                    )
                }
            }),
        ))
        .await;
        let api = format!("{base}/api");
        let results = client("fixture", &api, Some("secret"))
            .search(&Query {
                title: "Arrival".into(),
                year: 2016,
                external_ids: ids(&[("IMDb", "tt2543164")]),
                categories: vec![2000, 2040],
                limit: 25,
                offset: 5,
                ..Query::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        let release = &results[0];
        assert_eq!(
            (
                release.indexer.as_str(),
                release.id.as_str(),
                release.guid.as_str()
            ),
            ("fixture", "release-42", "release-42")
        );
        assert_eq!(release.link, format!("{base}/api?t=get&id=42"));
        assert_eq!(release.download_url, format!("{base}/download/42.torrent"));
        assert_eq!(
            release.info_hash,
            "0123456789abcdef0123456789abcdef01234567"
        );
        assert_eq!(release.size, 7_340_032_000);
        assert_eq!((release.seeders, release.peers), (37, 45));
        assert_eq!(release.categories, [2000, 2040]);
        assert_eq!(release.attributes["language"], ["en", "de"]);
        assert_eq!(
            release.published_at.unwrap().format(&Rfc3339).unwrap(),
            "2016-11-10T20:00:00Z"
        );
    }

    #[tokio::test]
    async fn search_tv_uses_tv_parameters_and_magnet() {
        let base = serve(Router::new().fallback(|UrlQuery(params): Params| async move {
            let problems = mismatches(
                &params,
                &[("t", "tvsearch"), ("q", "Severance"), ("season", "2"), ("ep", "7"), ("tvdbid", "371980"), ("tvmazeid", "47887")],
            );
            if !problems.is_empty() {
                return (StatusCode::IM_A_TEAPOT, problems.join("; "));
            }
            (
                StatusCode::OK,
                r#"<rss><channel><item>
          <title>Severance.S02E07.1080p.WEB-DL</title>
          <guid isPermaLink="true">magnet:?xt=urn:btih:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA</guid>
          <torznab:attr xmlns:torznab="urn:torznab" name="seeders" value="10" />
          <torznab:attr xmlns:torznab="urn:torznab" name="leechers" value="3" />
        </item></channel></rss>"#
                    .to_string(),
            )
        }))
        .await;
        let c = client("", &base, None);
        assert_eq!(c.name(), base.trim_start_matches("http://"));
        let results = c
            .search(&Query {
                media_type: MediaType::Tv,
                title: "Severance".into(),
                season: Some(2),
                episode: Some(7),
                external_ids: ids(&[("tvdb", "371980"), ("tvmaze", "47887")]),
                ..Query::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert!(results[0].download_url.starts_with("magnet:"));
        assert_eq!(results[0].info_hash, "a".repeat(40));
        assert_eq!(results[0].peers, 13);
    }

    #[tokio::test]
    async fn search_accepts_magnet_in_link() {
        let base = fixed(
            StatusCode::OK,
            "application/xml",
            r#"<rss><channel><item>
			<title>Arrival.2016.1080p.BluRay.x264</title>
			<guid isPermaLink="false">release-magnet-link</guid>
			<link>magnet:?xt=urn:btih:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB</link>
		</item></channel></rss>"#,
        )
        .await;
        let results = client("fixture", &base, None)
            .search(&movie("Arrival"))
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].download_url,
            format!("magnet:?xt=urn:btih:{}", "B".repeat(40))
        );
        assert_eq!(results[0].info_hash, "b".repeat(40));
        assert_eq!(results[0].id, "release-magnet-link");
    }

    #[tokio::test]
    async fn opaque_guid_is_never_used_as_a_download_url() {
        let with_hash = r#"<rss><channel><item><title>T</title><guid>opaque-1</guid>
            <attr name="infohash" value="CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC" /></item></channel></rss>"#;
        let base = fixed(StatusCode::OK, "application/xml", with_hash).await;
        let results = client("fixture", &base, None)
            .search(&movie("T"))
            .await
            .unwrap();
        assert_eq!(
            results[0].download_url,
            format!("magnet:?xt=urn:btih:{}", "c".repeat(40))
        );

        let base = fixed(
            StatusCode::OK,
            "application/xml",
            "<rss><channel><item><title>T</title><guid>opaque-1</guid></item></channel></rss>",
        )
        .await;
        let error = client("fixture", &base, None)
            .search(&movie("T"))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, IndexerError::Parse(m) if m.contains("item 1") && m.contains("download URL")),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn search_times_out() {
        let base = serve(Router::new().fallback(|| async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            "late"
        }))
        .await;
        let c = Client::new(
            http_client().with_timeout(Duration::from_millis(200)),
            String::new(),
            &base,
            None,
        )
        .unwrap();
        assert_eq!(
            c.search(&movie("Arrival")).await,
            Err(IndexerError::Timeout)
        );
    }

    #[tokio::test]
    async fn search_reports_non_success_status() {
        let base = fixed(StatusCode::TOO_MANY_REQUESTS, "text/plain", "rate limited").await;
        assert_eq!(
            client("", &base, None).search(&movie("Arrival")).await,
            Err(IndexerError::RateLimited)
        );

        let base = fixed(StatusCode::UNAUTHORIZED, "text/plain", "no").await;
        assert_eq!(
            client("", &base, None).search(&movie("Arrival")).await,
            Err(IndexerError::Unauthorized)
        );

        let base = fixed(StatusCode::BAD_GATEWAY, "text/plain", " upstream is down ").await;
        let error = client("", &base, None)
            .search(&movie("Arrival"))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, IndexerError::Http(m) if m.contains("502") && m.ends_with("upstream is down")),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn search_retries_without_unsupported_external_id() {
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        let base = serve(Router::new().fallback(move |UrlQuery(params): Params| {
            let counter = counter.clone();
            async move {
                if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    if params.get("tmdbid").map(String::as_str) != Some("329865") {
                        return (StatusCode::IM_A_TEAPOT, "first request lacks tmdbid".to_string());
                    }
                    return (
                        StatusCode::BAD_REQUEST,
                        r#"<?xml version="1.0"?><error code="203" description="Function Not Available: tmdbid is not supported for movie search by this indexer" />"#.to_string(),
                    );
                }
                if params.contains_key("tmdbid") || params.get("q").map(String::as_str) != Some("Arrival") || params.get("year").map(String::as_str) != Some("2016") {
                    return (StatusCode::IM_A_TEAPOT, "bad fallback query".to_string());
                }
                (StatusCode::OK, MOVIE_FIXTURE.to_string())
            }
        }))
        .await;
        let query = Query {
            title: "Arrival".into(),
            year: 2016,
            external_ids: ids(&[("tmdb", "329865")]),
            ..Query::default()
        };
        let results = client("fixture", &base, None).search(&query).await.unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        assert_eq!(results.len(), 1);
    }

    #[tokio::test]
    async fn search_does_not_retry_unrelated_bad_request() {
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        let base = serve(Router::new().fallback(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async {
                (
                    StatusCode::BAD_REQUEST,
                    r#"<error code="100" description="Incorrect user credentials" />"#,
                )
            }
        }))
        .await;
        let query = Query {
            title: "Arrival".into(),
            external_ids: ids(&[("tmdb", "329865")]),
            ..Query::default()
        };
        assert_eq!(
            client("fixture", &base, None).search(&query).await,
            Err(IndexerError::Unauthorized)
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn search_maps_torznab_error_documents() {
        for (code, want) in [
            ("100", IndexerError::Unauthorized),
            ("101", IndexerError::Unauthorized),
            ("500", IndexerError::RateLimited),
            (
                "201",
                IndexerError::Http("Torznab provider error 201: Incorrect parameter".into()),
            ),
        ] {
            let body: &'static str = Box::leak(
                format!(r#"<error code="{code}" description="Incorrect parameter" />"#)
                    .into_boxed_str(),
            );
            let base = fixed(StatusCode::OK, "application/xml", body).await;
            assert_eq!(
                client("", &base, None).search(&movie("Arrival")).await,
                Err(want),
                "code {code}"
            );
        }
    }

    #[tokio::test]
    async fn search_rejects_unsafe_and_invalid_responses() {
        let cases: [(&str, &'static str, &'static str, usize); 9] = [
            (
                "HTML content type",
                "text/html",
                "<rss><channel /></rss>",
                0,
            ),
            ("HTML body", "", "<html><body>login</body></html>", 0),
            ("DTD", "", "<!DOCTYPE rss><rss><channel /></rss>", 0),
            ("malformed XML", "", "<rss><channel>", 0),
            ("mismatched XML", "", "<rss><channel></rss></channel>", 0),
            ("wrong root", "", "<feed />", 0),
            ("empty", "", "  ", 0),
            (
                "unsafe URL",
                "",
                "<rss><channel><item><title>bad</title><link>file:///etc/passwd</link></item></channel></rss>",
                0,
            ),
            ("oversized", "", "<rss><channel /></rss>", 4),
        ];
        for (name, content_type, body, max_bytes) in cases {
            let content_type = if content_type.is_empty() {
                "application/xml"
            } else {
                content_type
            };
            let base = fixed(StatusCode::OK, content_type, body).await;
            let mut c = client("", &base, None);
            if max_bytes > 0 {
                c = c.with_max_response_bytes(max_bytes);
            }
            let result = c.search(&movie("test")).await;
            assert!(
                matches!(result, Err(IndexerError::Parse(_))),
                "{name}: {result:?}"
            );
        }
        let base = fixed(StatusCode::OK, "application/xml", "<rss><channel /></rss>").await;
        assert_eq!(
            client("", &base, None).search(&movie("test")).await,
            Ok(vec![])
        );
    }

    #[tokio::test]
    async fn item_urls_must_be_http_without_credentials() {
        for link in [
            "https://user:pw@example.invalid/x",
            "ftp://example.invalid/x",
            "magnet:",
        ] {
            let body: &'static str = Box::leak(
                format!("<rss><channel><item><title>bad</title><enclosure url=\"{link}\" /></item></channel></rss>").into_boxed_str(),
            );
            let base = fixed(StatusCode::OK, "application/xml", body).await;
            let result = client("", &base, None).search(&movie("test")).await;
            assert!(
                matches!(&result, Err(IndexerError::Parse(m)) if m.contains("enclosure")),
                "{link}: {result:?}"
            );
        }
    }

    #[test]
    fn new_rejects_unsafe_base_urls() {
        for value in [
            "",
            "file:///tmp/indexer",
            "https://user:secret@example.com/api",
            "https://example.com/api?q=x",
            "https://example.com/api#f",
            "/api",
        ] {
            let result = Client::new(http_client(), String::new(), value, None);
            assert!(
                matches!(result, Err(IndexerError::Config(_))),
                "accepted unsafe URL {value:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_requests_only_the_caps_document() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let base = serve(Router::new().fallback(move |RawQuery(query): RawQuery| {
            log.lock().unwrap().push(query.unwrap_or_default());
            async {
                (
                    [(header::CONTENT_TYPE, "application/xml")],
                    r#"<caps><server title="fixture" /><searching /></caps>"#,
                )
            }
        }))
        .await;
        client("fixture", &format!("{base}/api"), Some("secret"))
            .test()
            .await
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), ["apikey=secret&t=caps"]);
    }

    #[tokio::test]
    async fn test_reports_bad_capabilities() {
        for (status, body, want_unauthorized) in [
            (
                StatusCode::OK,
                r#"<error code="100" description="Incorrect user credentials" />"#,
                true,
            ),
            (StatusCode::FORBIDDEN, "", true),
            (StatusCode::OK, "<html>login</html>", false),
            (StatusCode::OK, "", false),
            (StatusCode::OK, "<rss><channel /></rss>", false),
            (StatusCode::OK, "<caps>", false),
        ] {
            let base = fixed(status, "application/xml", body).await;
            let result = client("", &base, None).test().await;
            if want_unauthorized {
                assert_eq!(result, Err(IndexerError::Unauthorized), "{body}");
            } else {
                assert!(
                    matches!(result, Err(IndexerError::Parse(_))),
                    "{body}: {result:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn api_key_never_appears_in_errors() {
        const KEY: &str = "s3cr3t key/+";
        // Echoes the raw and decoded query, as a careless proxy might.
        let echo = |status: StatusCode| {
            Router::new().fallback(move |RawQuery(raw): RawQuery, UrlQuery(params): Params| async move {
                let raw = raw.unwrap_or_default();
                let key = params.get("apikey").cloned().unwrap_or_default();
                if status == StatusCode::OK {
                    let raw = raw.replace('&', "&amp;");
                    (status, format!(r#"<error code="900" description="bad request {raw} for key {key}" />"#))
                } else {
                    (status, format!("failed: {raw} key={key}"))
                }
            })
        };
        for status in [StatusCode::OK, StatusCode::INTERNAL_SERVER_ERROR] {
            let base = serve(echo(status)).await;
            let c = client("fixture", &base, Some(KEY));
            for error in [
                c.search(&movie("Arrival")).await.unwrap_err(),
                c.test().await.unwrap_err(),
            ] {
                let text = format!("{error} {error:?}");
                assert!(text.contains("[redacted]"), "{text}");
                for form in [KEY, "s3cr3t+key%2F%2B", "s3cr3t%20key%2F%2B"] {
                    assert!(!text.contains(form), "{text}");
                }
            }
        }
        // Nothing listens on port 1: the transport error must not leak the key either.
        let c = client("fixture", "http://127.0.0.1:1/api", Some(KEY));
        let error = c.search(&movie("Arrival")).await.unwrap_err();
        assert!(
            !format!("{error} {error:?}").contains("s3cr3t"),
            "{error:?}"
        );
    }

    #[test]
    fn publication_dates() {
        let utc = |value: &str| {
            parse_time(value)
                .unwrap()
                .unwrap()
                .format(&Rfc3339)
                .unwrap()
        };
        assert_eq!(
            utc("Thu, 10 Nov 2016 20:00:00 +0000"),
            "2016-11-10T20:00:00Z"
        );
        assert_eq!(utc("Thu, 10 Nov 2016 20:00:00 GMT"), "2016-11-10T20:00:00Z");
        assert_eq!(
            utc("Thu, 10 Nov 2016 21:30:00 +0130"),
            "2016-11-10T20:00:00Z"
        );
        assert_eq!(utc("10 Nov 16 20:00 -0500"), "2016-11-11T01:00:00Z");
        assert_eq!(utc("10 Nov 16 20:00 UTC"), "2016-11-10T20:00:00Z");
        assert_eq!(utc("2016-11-10T21:00:00+01:00"), "2016-11-10T20:00:00Z");
        assert_eq!(parse_time("  "), Ok(None));
        for bad in [
            "yesterday",
            "31 Feb 2016 20:00:00 +0000",
            "10 Nov 2016",
            "Thu, 10 Nov 2016 20:00:00 +00é0",
            "10 Nov 2016 25:00 GMT",
        ] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
    }
}
