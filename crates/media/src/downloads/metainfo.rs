//! Fetching and identifying `.torrent` files. The fetch is acquisition
//! traffic, so it only ever uses a [`vpnnet::HttpClient`] built from the
//! gate's network.

use std::time::Duration;

use sha1::{Digest, Sha1};
use url::Url;
use vpnnet::{HttpClient, HttpError, SharedNet};

pub(crate) const MAX_METAINFO_BYTES: usize = 16 << 20;
const MAX_DEPTH: usize = 64;

/// Downloads a `.torrent` through the tunnel and returns its bytes with the
/// v1 info hash. Errors never contain the URL, which may carry a passkey.
pub(crate) async fn fetch_metainfo(net: SharedNet, source: &str) -> Result<(Vec<u8>, String), String> {
    let origin = match Url::parse(source.trim()) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !host.is_empty()) => url,
        _ => return Err("torrent source must be a magnet or HTTP(S) URL".to_string()),
    };
    let client = HttpClient::new(net).with_timeout(Duration::from_secs(30)).with_max_body(MAX_METAINFO_BYTES);
    let headers = [("Accept", "application/x-bittorrent, application/octet-stream;q=0.9")];
    let response = match client.request(http_method_get(), origin.as_str(), &headers, None).await {
        Ok(response) => response,
        Err(HttpError::TooLarge) => return Err(format!("torrent metainfo exceeds {MAX_METAINFO_BYTES} bytes")),
        Err(HttpError::Timeout) => return Err("fetch torrent metainfo request timed out".to_string()),
        Err(_) => return Err("fetch torrent metainfo request failed".to_string()),
    };
    // vpnnet follows redirects itself and offers no policy hook, so the
    // origin can only be checked afterwards: a body that was served from
    // another origin is discarded.
    if !same_origin(&origin, &response.url) {
        return Err("torrent-source redirect changed origin".to_string());
    }
    if !response.status.is_success() {
        return Err(format!("torrent source returned HTTP {}", response.status.as_u16()));
    }
    if response.body.len() > MAX_METAINFO_BYTES {
        return Err(format!("torrent metainfo exceeds {MAX_METAINFO_BYTES} bytes"));
    }
    let info_hash = info_hash(&response.body).map_err(|error| format!("decode torrent metainfo: {error}"))?;
    Ok((response.body.to_vec(), info_hash))
}

fn http_method_get() -> axum::http::Method {
    axum::http::Method::GET
}

pub(crate) fn same_origin(left: &Url, right: &Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str().map(str::to_ascii_lowercase) == right.host_str().map(str::to_ascii_lowercase)
        && left.port_or_known_default() == right.port_or_known_default()
}

/// The v1 info hash (lower-case hex SHA-1 of the bencoded `info`
/// dictionary) of a `.torrent` document.
pub(crate) fn info_hash(metainfo: &[u8]) -> Result<String, &'static str> {
    if metainfo.first() != Some(&b'd') {
        return Err("document is not a bencoded dictionary");
    }
    let mut position = 1;
    let mut info = None;
    while metainfo.get(position).is_some_and(|byte| *byte != b'e') {
        let (key, after_key) = byte_string(metainfo, position)?;
        let after_value = skip(metainfo, after_key, 1)?;
        if key == b"info" && info.is_none() {
            if metainfo[after_key] != b'd' {
                return Err("info is not a dictionary");
            }
            info = Some(&metainfo[after_key..after_value]);
        }
        position = after_value;
    }
    if metainfo.get(position) != Some(&b'e') {
        return Err("document is truncated");
    }
    let info = info.ok_or("info dictionary is missing")?;
    Ok(hex::encode(Sha1::digest(info)))
}

/// Parses `<length>:<bytes>` at `position`; returns the bytes and the
/// position after them.
fn byte_string(data: &[u8], position: usize) -> Result<(&[u8], usize), &'static str> {
    let mut cursor = position;
    let mut length = 0usize;
    while let Some(digit) = data.get(cursor).filter(|byte| byte.is_ascii_digit()) {
        length = length.checked_mul(10).and_then(|value| value.checked_add(usize::from(digit - b'0'))).ok_or("string length overflows")?;
        cursor += 1;
    }
    if cursor == position || data.get(cursor) != Some(&b':') {
        return Err("malformed string");
    }
    let start = cursor + 1;
    let end = start.checked_add(length).filter(|end| *end <= data.len()).ok_or("string is truncated")?;
    Ok((&data[start..end], end))
}

/// Returns the position after the bencoded value at `position`.
fn skip(data: &[u8], position: usize, depth: usize) -> Result<usize, &'static str> {
    if depth > MAX_DEPTH {
        return Err("document is nested too deeply");
    }
    match data.get(position) {
        Some(b'i') => {
            let end = data[position..].iter().position(|byte| *byte == b'e').ok_or("integer is truncated")? + position;
            let digits = &data[position + 1..end];
            let digits = digits.strip_prefix(b"-").unwrap_or(digits);
            if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
                return Err("malformed integer");
            }
            Ok(end + 1)
        }
        Some(b'l') | Some(b'd') => {
            let dictionary = data[position] == b'd';
            let mut cursor = position + 1;
            while data.get(cursor).is_some_and(|byte| *byte != b'e') {
                if dictionary {
                    cursor = byte_string(data, cursor)?.1;
                }
                cursor = skip(data, cursor, depth + 1)?;
            }
            if data.get(cursor) != Some(&b'e') {
                return Err("container is truncated");
            }
            Ok(cursor + 1)
        }
        Some(byte) if byte.is_ascii_digit() => Ok(byte_string(data, position)?.1),
        Some(_) => Err("unexpected byte"),
        None => Err("document is truncated"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use axum::{Router, http::StatusCode, response::Redirect, routing::get};
    use vpnnet::loopback::LoopbackNet;

    use super::*;

    pub(crate) const INFO: &[u8] = b"d6:lengthi1000e4:name16:Arrival.2016.mkv12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae";

    pub(crate) fn torrent() -> Vec<u8> {
        let mut document = b"d8:announce20:http://tracker.test/7:comment4:info4:info".to_vec();
        document.extend_from_slice(INFO);
        document.extend_from_slice(b"4:listl1:ai-3ed1:xleee");
        document.push(b'e');
        document
    }

    #[test]
    fn info_hash_is_sha1_of_the_raw_info_dictionary() {
        let expected = hex::encode(Sha1::digest(INFO));
        assert_eq!(info_hash(&torrent()).unwrap(), expected);
        assert_eq!(expected.len(), 40);
        for broken in [&b""[..], b"le", b"d4:infoi1ee", b"d3:fooi1ee", b"d4:info", b"d4:infod1:ai1e", b"d4:infodee", b"d99999999999999999999999:x", b"di1ei2ee", b"d1:ai-ee"] {
            if broken == b"d4:infodee" {
                assert!(info_hash(broken).is_ok());
            } else {
                assert!(info_hash(broken).is_err(), "{:?}", String::from_utf8_lossy(broken));
            }
        }
        let mut deep = b"d1:a".to_vec();
        deep.extend(std::iter::repeat_n(b'l', 100_000));
        assert_eq!(info_hash(&deep), Err("document is nested too deeply"));
    }

    #[test]
    fn origin_comparison() {
        let origin = Url::parse("https://indexer.test/download?passkey=secret").unwrap();
        assert!(same_origin(&origin, &Url::parse("https://INDEXER.test:443/torrent").unwrap()));
        assert!(!same_origin(&origin, &Url::parse("https://other.test/torrent").unwrap()));
        assert!(!same_origin(&origin, &Url::parse("http://indexer.test/torrent").unwrap()));
        assert!(!same_origin(&origin, &Url::parse("https://indexer.test:8443/torrent").unwrap()));
    }

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn fetch_goes_through_the_given_net_and_stays_on_origin() {
        let other = serve(Router::new().route("/file.torrent", get(|| async { torrent() }))).await;
        let cross = format!("{other}/file.torrent");
        let origin = serve(
            Router::new()
                .route("/download", get(|| async { torrent() }))
                .route("/moved", get(|| async { Redirect::temporary("/download") }))
                .route("/cross", get(move || async move { Redirect::temporary(&cross) }))
                .route("/denied", get(|| async { StatusCode::FORBIDDEN }))
                .route("/html", get(|| async { "<html>login</html>" })),
        )
        .await;
        let net: SharedNet = Arc::new(LoopbackNet::new());
        let expected = hex::encode(Sha1::digest(INFO));

        let (bytes, hash) = fetch_metainfo(net.clone(), &format!(" {origin}/download?passkey=secret ")).await.unwrap();
        assert_eq!((bytes, hash.as_str()), (torrent(), expected.as_str()));
        assert_eq!(fetch_metainfo(net.clone(), &format!("{origin}/moved")).await.unwrap().1, expected);

        let changed = fetch_metainfo(net.clone(), &format!("{origin}/cross?passkey=secret")).await.unwrap_err();
        assert_eq!(changed, "torrent-source redirect changed origin");
        assert_eq!(fetch_metainfo(net.clone(), &format!("{origin}/denied?passkey=secret")).await.unwrap_err(), "torrent source returned HTTP 403");
        let undecodable = fetch_metainfo(net.clone(), &format!("{origin}/html?passkey=secret")).await.unwrap_err();
        assert!(undecodable.starts_with("decode torrent metainfo") && !undecodable.contains("secret"), "{undecodable}");
        for invalid in ["magnet:?xt=urn:btih:abc", "ftp://indexer.test/file", "not a url", ""] {
            assert_eq!(fetch_metainfo(net.clone(), invalid).await.unwrap_err(), "torrent source must be a magnet or HTTP(S) URL");
        }
        // The loopback net refuses anything that is not this machine, so a
        // public host proves the request never used an OS socket directly.
        let refused = fetch_metainfo(net, "http://192.0.2.1/file.torrent?passkey=secret").await.unwrap_err();
        assert!(refused.starts_with("fetch torrent metainfo request") && !refused.contains("secret"), "{refused}");
    }
}
