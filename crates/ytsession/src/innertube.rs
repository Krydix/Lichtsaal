//! HTTP access to youtube.com: page fetches, innertube (`youtubei/v1`) calls and
//! playback tracking pings, all carrying the session cookie.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::header::{self, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use url::Url;

use crate::cookies::cookie_value;
use crate::js::js_length;
use crate::normalize::{InnertubeConfig, ensure_authenticated_page};

pub const YOUTUBE_HOME_URL: &str = "https://www.youtube.com/";
pub const YOUTUBE_WATCH_URL: &str = "https://www.youtube.com/watch";
const YOUTUBE_ORIGIN: &str = "https://www.youtube.com";
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";

/// `SAPISIDHASH <ts>_<sha1("<ts> <SAPISID> https://www.youtube.com")>`.
pub fn sapisid_hash_header(timestamp_seconds: i64, sapisid: &str) -> String {
    let digest = Sha1::digest(format!("{timestamp_seconds} {sapisid} {YOUTUBE_ORIGIN}").as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("SAPISIDHASH {timestamp_seconds}_{hex}")
}

pub fn watch_url(video_id: &str) -> Url {
    let mut url = Url::parse(YOUTUBE_WATCH_URL).expect("static URL");
    url.query_pairs_mut().append_pair("v", video_id);
    url
}

fn set_header(headers: &mut HeaderMap, name: HeaderName, value: &str) -> Result<()> {
    // Never echo the value: it may be the cookie.
    let value = HeaderValue::from_str(value)
        .map_err(|_| anyhow!("Invalid characters in the {name} header."))?;
    headers.insert(name, value);
    Ok(())
}

fn innertube_context(config: &InnertubeConfig, include_visitor_data: bool) -> Value {
    let mut client = json!({ "clientName": "WEB", "clientVersion": config.client_version });
    if include_visitor_data && let Some(visitor_data) = &config.visitor_data {
        client["visitorData"] = json!(visitor_data);
    }
    client["hl"] = json!("en");
    client["gl"] = json!("US");
    json!({ "client": client })
}

#[derive(Clone)]
pub struct YouTubeClient {
    http: reqwest::Client,
    accept_language: String,
}

impl YouTubeClient {
    pub fn new(accept_language: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::limited(20))
            .build()
            .context("Unable to create the YouTube HTTP client.")?;
        Ok(Self {
            http,
            accept_language: accept_language.to_owned(),
        })
    }

    /// `getYouTubeHeaders`.
    fn headers(&self, cookie_header: &str, extra: &[(HeaderName, &str)]) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        set_header(
            &mut headers,
            header::ACCEPT,
            "text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.8",
        )?;
        set_header(&mut headers, header::ACCEPT_LANGUAGE, &self.accept_language)?;
        if !cookie_header.is_empty() {
            let mut cookie = HeaderValue::from_str(cookie_header).map_err(|_| {
                anyhow!("The YouTube session contains characters that cannot be sent as a cookie.")
            })?;
            cookie.set_sensitive(true);
            headers.insert(header::COOKIE, cookie);
        }
        set_header(&mut headers, header::REFERER, YOUTUBE_HOME_URL)?;
        set_header(&mut headers, header::USER_AGENT, USER_AGENT)?;
        for (name, value) in extra {
            set_header(&mut headers, name.clone(), value)?;
        }
        Ok(headers)
    }

    /// `getYouTubeApiHeaders`: adds SAPISIDHASH authorization when the cookie allows it.
    fn api_headers(&self, cookie_header: &str, extra: &[(HeaderName, &str)]) -> Result<HeaderMap> {
        let sapisid = cookie_value(cookie_header, "SAPISID")
            .or_else(|| cookie_value(cookie_header, "__Secure-3PAPISID"));
        let Some(sapisid) = sapisid else {
            return self.headers(cookie_header, extra);
        };
        let authorization = sapisid_hash_header(crate::js::now_ms() / 1000, sapisid);
        let mut all: Vec<(HeaderName, &str)> = vec![
            (header::AUTHORIZATION, authorization.as_str()),
            (header::ORIGIN, YOUTUBE_ORIGIN),
            (HeaderName::from_static("x-goog-authuser"), "0"),
            (HeaderName::from_static("x-origin"), YOUTUBE_ORIGIN),
        ];
        all.extend(extra.iter().cloned());
        self.headers(cookie_header, &all)
    }

    /// `fetchYouTubePage`: GET a page and fail when it reports a signed-out session.
    pub async fn fetch_page(&self, url: Url, cookie_header: &str) -> Result<String> {
        let response = self
            .http
            .get(url)
            .headers(self.headers(cookie_header, &[])?)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!(
                "YouTube request failed with {}.",
                response.status().as_u16()
            );
        }
        let html = response.text().await?;
        ensure_authenticated_page(&html)?;
        Ok(html)
    }

    fn client_headers(config: &InnertubeConfig) -> [(HeaderName, &str); 3] {
        [
            (header::CONTENT_TYPE, "application/json"),
            (HeaderName::from_static("x-youtube-client-name"), "1"),
            (
                HeaderName::from_static("x-youtube-client-version"),
                config.client_version.as_str(),
            ),
        ]
    }

    fn api_url(endpoint: &str, config: &InnertubeConfig) -> Url {
        let mut url =
            Url::parse(&format!("{YOUTUBE_ORIGIN}/youtubei/v1/{endpoint}")).expect("static URL");
        url.query_pairs_mut().append_pair("key", &config.api_key);
        url
    }

    /// Home feed continuation (`youtubei/v1/browse`).
    pub async fn browse_continuation(
        &self,
        cookie_header: &str,
        config: &InnertubeConfig,
        continuation: &str,
    ) -> Result<Value> {
        let headers = self.api_headers(cookie_header, &Self::client_headers(config))?;
        let body =
            json!({ "context": innertube_context(config, true), "continuation": continuation });
        let response = self
            .http
            .post(Self::api_url("browse", config))
            .headers(headers)
            .json(&body)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!(
                "YouTube continuation request failed with {}.",
                response.status().as_u16()
            );
        }
        Ok(response.json().await?)
    }

    /// Comment / reply continuation (`youtubei/v1/next`). `continuation` is client supplied.
    pub async fn next_continuation(
        &self,
        cookie_header: &str,
        video_id: &str,
        continuation: Option<&str>,
        config: &InnertubeConfig,
    ) -> Result<Value> {
        let continuation = continuation
            .filter(|token| !token.is_empty() && js_length(token) <= 16_000)
            .ok_or_else(|| anyhow!("Invalid YouTube continuation."))?;
        let referer = format!("{YOUTUBE_WATCH_URL}?v={video_id}");
        let mut extra = Self::client_headers(config).to_vec();
        extra.push((header::REFERER, referer.as_str()));
        let headers = self.headers(cookie_header, &extra)?;
        let body =
            json!({ "context": innertube_context(config, false), "continuation": continuation });
        let response = self
            .http
            .post(Self::api_url("next", config))
            .headers(headers)
            .json(&body)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!(
                "YouTube comments request failed with {}.",
                response.status().as_u16()
            );
        }
        Ok(response.json().await?)
    }

    /// `dispatchTrackingRequest`: best-effort stats ping, never an error.
    pub async fn dispatch_tracking(&self, url: Url, cookie_header: &str) -> bool {
        let doc_id = url
            .query_pairs()
            .find(|(key, _)| key == "docid")
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default();
        let referer = format!("{YOUTUBE_WATCH_URL}?v={doc_id}");
        let extra = [
            (header::ACCEPT, "*/*"),
            (header::ORIGIN, YOUTUBE_ORIGIN),
            (header::REFERER, referer.as_str()),
        ];
        let headers = match self.headers(cookie_header, &extra) {
            Ok(headers) => headers,
            Err(error) => {
                tracing::error!(%error, "Unable to dispatch YouTube tracking request.");
                return false;
            }
        };
        match self.http.get(url).headers(headers).send().await {
            Ok(response) if response.status().is_success() => true,
            Ok(response) => {
                tracing::warn!(
                    status = response.status().as_u16(),
                    "YouTube tracking request returned an HTTP error."
                );
                false
            }
            Err(error) => {
                // reqwest errors can carry the URL; the tracking URL holds no cookie, but keep logs terse anyway.
                tracing::error!(error = %error.without_url(), "Unable to dispatch YouTube tracking request.");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sapisid_hash_matches_the_node_implementation() {
        // Expected digest computed with node:crypto.
        assert_eq!(
            sapisid_hash_header(1_700_000_000, "SAPISIDVALUE/abc"),
            "SAPISIDHASH 1700000000_57e35bf3b0e5fd777cd30c46eab78e5443cdaad5"
        );
    }

    #[test]
    fn api_headers_add_authorization_only_with_a_sapisid_cookie() {
        let client = YouTubeClient::new("en-US,en;q=0.9").unwrap();
        let extra = [(header::CONTENT_TYPE, "application/json")];
        let plain = client.api_headers("SID=abc", &extra).unwrap();
        assert!(plain.get(header::AUTHORIZATION).is_none());
        assert_eq!(plain.get(header::COOKIE).unwrap(), "SID=abc");
        assert_eq!(plain.get(header::REFERER).unwrap(), YOUTUBE_HOME_URL);

        for cookie in ["SID=abc; SAPISID=xyz", "SID=abc; __Secure-3PAPISID=xyz"] {
            let authorized = client.api_headers(cookie, &extra).unwrap();
            let authorization = authorized
                .get(header::AUTHORIZATION)
                .unwrap()
                .to_str()
                .unwrap();
            assert!(authorization.starts_with("SAPISIDHASH "));
            assert_eq!(authorized.get("x-goog-authuser").unwrap(), "0");
            assert_eq!(authorized.get("x-origin").unwrap(), YOUTUBE_ORIGIN);
            assert_eq!(authorized.get(header::ORIGIN).unwrap(), YOUTUBE_ORIGIN);
            assert_eq!(
                authorized.get(header::CONTENT_TYPE).unwrap(),
                "application/json"
            );
        }
        assert!(
            client
                .headers("", &[])
                .unwrap()
                .get(header::COOKIE)
                .is_none()
        );
        assert!(client.headers("bad\nvalue", &[]).is_err());
    }

    #[test]
    fn innertube_context_matches_the_node_body_shape() {
        let config = InnertubeConfig {
            api_key: "k y".into(),
            client_version: "2.1".into(),
            visitor_data: Some("vd".into()),
        };
        assert_eq!(
            innertube_context(&config, true).to_string(),
            r#"{"client":{"clientName":"WEB","clientVersion":"2.1","visitorData":"vd","hl":"en","gl":"US"}}"#
        );
        assert_eq!(
            innertube_context(&config, false).to_string(),
            r#"{"client":{"clientName":"WEB","clientVersion":"2.1","hl":"en","gl":"US"}}"#
        );
        assert_eq!(
            YouTubeClient::api_url("next", &config).as_str(),
            "https://www.youtube.com/youtubei/v1/next?key=k+y"
        );
        assert_eq!(
            watch_url("dQw4w9WgXcQ").as_str(),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }
}
