//! Cookie import parsing: raw `Cookie` headers, Netscape cookie files and JSON
//! cookie exports are reduced to one forwardable `Cookie` header.

use anyhow::{Result, bail};
use serde_json::Value;

use crate::js::{js_length, to_js_string};

const ALLOWED_COOKIE_DOMAINS: [&str; 4] =
    ["youtube.com", ".youtube.com", "google.com", ".google.com"];
const PREFERRED_COOKIE_NAMES: [&str; 18] = [
    "SID",
    "HSID",
    "SSID",
    "APISID",
    "SAPISID",
    "LOGIN_INFO",
    "PREF",
    "SOCS",
    "YSC",
    "SIDCC",
    "VISITOR_INFO1_LIVE",
    "VISITOR_PRIVACY_METADATA",
    "__Secure-1PSID",
    "__Secure-3PSID",
    "__Secure-1PAPISID",
    "__Secure-3PAPISID",
    "__Secure-1PSIDCC",
    "__Secure-3PSIDCC",
];

const TOO_LARGE: &str = "The exported YouTube cookies are too large to forward as one header. Export only YouTube/Google account cookies or use a smaller cookie export.";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cookie {
    name: String,
    value: String,
    domain: String,
}

fn normalize_cookie_input(raw: &str) -> String {
    raw.split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn should_keep_cookie_domain(domain: &str) -> bool {
    let normalized = domain.to_lowercase();
    ALLOWED_COOKIE_DOMAINS
        .iter()
        .any(|allowed| match allowed.strip_prefix('.') {
            Some(bare) => normalized == bare || normalized.ends_with(allowed),
            None => normalized == *allowed || normalized.ends_with(&format!(".{allowed}")),
        })
}

fn cookie_priority(cookie: &Cookie) -> u8 {
    u8::from(PREFERRED_COOKIE_NAMES.contains(&cookie.name.as_str()))
}

/// Last value wins, first position is kept (JavaScript `Map` semantics).
fn dedupe_cookies(cookies: Vec<Cookie>) -> Vec<Cookie> {
    let mut deduped: Vec<Cookie> = Vec::new();
    for cookie in cookies {
        if cookie.name.is_empty() || cookie.value.is_empty() {
            continue;
        }
        match deduped
            .iter_mut()
            .find(|existing| existing.name == cookie.name)
        {
            Some(existing) => *existing = cookie,
            None => deduped.push(cookie),
        }
    }
    deduped
}

fn serialize_cookies(cookies: &[&Cookie], max_header_length: usize) -> Result<String> {
    let header = cookies
        .iter()
        .map(|cookie| format!("{}={}", cookie.name, cookie.value))
        .collect::<Vec<_>>()
        .join("; ");
    if js_length(&header) > max_header_length {
        bail!(TOO_LARGE);
    }
    Ok(header)
}

fn select_cookies_for_forwarding(cookies: Vec<Cookie>, max_header_length: usize) -> Result<String> {
    let mut sorted = dedupe_cookies(cookies);
    sorted.sort_by_key(|cookie| std::cmp::Reverse(cookie_priority(cookie)));
    let mut selected: Vec<&Cookie> = Vec::new();

    for cookie in &sorted {
        selected.push(cookie);
        if serialize_cookies(&selected, max_header_length).is_err() {
            selected.pop();
            if selected.is_empty() {
                bail!(
                    "The exported YouTube cookies are too large to forward as one header. Export only youtube.com cookies or use a smaller cookie export."
                );
            }
        }
    }

    if selected.is_empty() {
        bail!("No cookies could be selected for the YouTube session import.");
    }

    serialize_cookies(&selected, max_header_length)
}

fn json_field(cookie: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| cookie.get(*key).filter(|value| !value.is_null()))
        .map(to_js_string)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn parse_json_cookie_input(input: &str, max_header_length: usize) -> Result<Option<String>> {
    if !(input.starts_with('[') || input.starts_with('{')) {
        return Ok(None);
    }
    let Ok(parsed) = serde_json::from_str::<Value>(input) else {
        return Ok(None);
    };
    let cookies = match &parsed {
        Value::Array(items) => Some(items),
        Value::Object(map) => ["cookies", "data", "entries"]
            .iter()
            .find_map(|key| map.get(*key).and_then(Value::as_array)),
        _ => None,
    };
    let Some(cookies) = cookies.filter(|items| !items.is_empty()) else {
        return Ok(None);
    };

    let normalized = dedupe_cookies(
        cookies
            .iter()
            .filter(|cookie| cookie.is_object())
            .map(|cookie| Cookie {
                name: json_field(cookie, &["name"]),
                value: json_field(cookie, &["value"]),
                domain: json_field(cookie, &["domain", "host", "hostname"]),
            })
            .collect(),
    );
    if normalized.is_empty() {
        return Ok(None);
    }

    let filtered: Vec<Cookie> = normalized
        .into_iter()
        .filter(|cookie| cookie.domain.is_empty() || should_keep_cookie_domain(&cookie.domain))
        .collect();
    if filtered.is_empty() {
        bail!(
            "No supported YouTube account cookies were found in the pasted JSON. Export youtube.com cookies while signed in."
        );
    }

    select_cookies_for_forwarding(filtered, max_header_length).map(Some)
}

/// Turns any supported cookie export into a single `Cookie` header value.
pub fn parse_cookie_input(raw: &str, max_header_length: usize) -> Result<String> {
    let input = normalize_cookie_input(raw);
    if input.is_empty() {
        bail!("Provide a YouTube cookie header or Netscape cookie export.");
    }

    if let Some(header) = parse_json_cookie_input(&input, max_header_length)? {
        return Ok(header);
    }

    if !input.contains('\t') {
        let cookies = input
            .split(';')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .filter_map(|part| {
                let (name, value) = part.split_once('=')?;
                Some(Cookie {
                    name: name.trim().to_owned(),
                    value: value.trim().to_owned(),
                    domain: String::new(),
                })
            })
            .collect();
        return select_cookies_for_forwarding(cookies, max_header_length);
    }

    let mut cookies = Vec::new();
    for line in input.split('\n') {
        // Browsers export HttpOnly cookies (the sign-in ones) behind a `#HttpOnly_` prefix.
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 7 {
            continue;
        }
        let (domain, name, value) = (parts[0], parts[5], parts[6]);
        if name.is_empty() || value.is_empty() {
            continue;
        }
        cookies.push(Cookie {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: domain.to_owned(),
        });
    }
    if cookies.is_empty() {
        bail!("No valid cookies found in Netscape export.");
    }

    let filtered: Vec<Cookie> = cookies
        .into_iter()
        .filter(|cookie| should_keep_cookie_domain(&cookie.domain))
        .collect();
    if dedupe_cookies(filtered.clone()).is_empty() {
        bail!(
            "No supported YouTube account cookies were found. Export cookies for youtube.com while signed in."
        );
    }

    select_cookies_for_forwarding(filtered, max_header_length)
}

/// Cookie names only (never values), capped at 30, for the session summary.
pub fn extract_cookie_names(cookie_header: &str) -> Vec<String> {
    cookie_header
        .split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| entry.split('=').next().unwrap_or_default().to_owned())
        .filter(|name| !name.is_empty())
        .take(30)
        .collect()
}

/// Reads one cookie value out of a `Cookie` header.
pub fn cookie_value<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    cookie_header
        .split(';')
        .map(str::trim_start)
        .find_map(|cookie| cookie.strip_prefix(prefix.as_str()))
}

/// Builds the temporary Netscape cookie file handed to `yt-dlp --cookies`.
pub fn create_netscape_cookie_file(cookie_header: &str) -> Result<String> {
    let rows: Vec<String> = cookie_header
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .filter_map(|part| {
            let (name, value) = part.split_once('=')?;
            let (name, value) = (name.trim(), value.trim());
            let valid_name = !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&byte));
            if !valid_name || value.contains(['\t', '\r', '\n']) {
                return None;
            }
            Some(format!(".youtube.com\tTRUE\t/\tTRUE\t0\t{name}\t{value}"))
        })
        .collect();

    if rows.is_empty() {
        bail!("The YouTube session contains no usable cookies.");
    }
    Ok(format!(
        "# Netscape HTTP Cookie File\n{}\n",
        rows.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: usize = 7000;

    #[test]
    fn plain_header_is_deduped_and_preferred_names_come_first() {
        let header =
            parse_cookie_input("foo=1; SID=abc; foo=2; SAPISID=x=y;; broken", MAX).unwrap();
        assert_eq!(header, "SID=abc; SAPISID=x=y; foo=2");
    }

    #[test]
    fn empty_input_is_rejected() {
        let error = parse_cookie_input(" \r\n ", MAX).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Provide a YouTube cookie header or Netscape cookie export."
        );
    }

    #[test]
    fn netscape_export_keeps_only_google_and_youtube_domains() {
        let input = "# Netscape HTTP Cookie File\r\n.youtube.com\tTRUE\t/\tTRUE\t0\tPREF\tf6=1\r\n.example.com\tTRUE\t/\tTRUE\t0\tevil\t1\r\n.google.com\tTRUE\t/\tTRUE\t0\tother\t2\n";
        assert_eq!(
            parse_cookie_input(input, MAX).unwrap(),
            "PREF=f6=1; other=2"
        );

        let foreign = ".example.com\tTRUE\t/\tTRUE\t0\tevil\t1";
        assert_eq!(
            parse_cookie_input(foreign, MAX).unwrap_err().to_string(),
            "No supported YouTube account cookies were found. Export cookies for youtube.com while signed in."
        );
        let short = "a\tb\tc";
        assert_eq!(
            parse_cookie_input(short, MAX).unwrap_err().to_string(),
            "No valid cookies found in Netscape export."
        );
    }

    #[test]
    fn json_exports_are_supported_in_all_wrappers() {
        let array = r#"[{"name":"x","value":"1","domain":".youtube.com"},{"name":"SID","value":"s","host":"accounts.google.com"},{"name":"t","value":"9","domain":"tracker.example"}]"#;
        assert_eq!(parse_cookie_input(array, MAX).unwrap(), "SID=s; x=1");
        let wrapped = r#"{"cookies":[{"name":"a","value":2}]}"#;
        assert_eq!(parse_cookie_input(wrapped, MAX).unwrap(), "a=2");
        let foreign = r#"[{"name":"a","value":"1","domain":"example.org"}]"#;
        assert!(
            parse_cookie_input(foreign, MAX)
                .unwrap_err()
                .to_string()
                .contains("pasted JSON")
        );
    }

    #[test]
    fn oversized_cookies_are_skipped_but_a_single_oversized_cookie_fails() {
        let header =
            parse_cookie_input("SID=abc; big=0123456789012345678901234567890; z=1", 20).unwrap();
        assert_eq!(header, "SID=abc; z=1");
        assert!(parse_cookie_input("big=0123456789012345678901234567890", 20).is_err());
    }

    #[test]
    fn cookie_names_never_include_values() {
        assert_eq!(
            extract_cookie_names("SID=secret; PREF=a=b; =x"),
            vec!["SID", "PREF"]
        );
        assert_eq!(
            cookie_value("SID=1; SAPISID=abc/def; X=2", "SAPISID"),
            Some("abc/def")
        );
        assert_eq!(cookie_value("XSAPISID=1", "SAPISID"), None);
    }

    #[test]
    fn netscape_file_for_yt_dlp_drops_unusable_cookies() {
        let file = create_netscape_cookie_file("SID=abc; bad name=1; PREF=a=b").unwrap();
        assert_eq!(
            file,
            "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tabc\n.youtube.com\tTRUE\t/\tTRUE\t0\tPREF\ta=b\n"
        );
        assert!(create_netscape_cookie_file("=x").is_err());
    }
}
