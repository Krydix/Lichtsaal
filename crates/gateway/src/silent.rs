//! `/api/playback/silent.wav`: a generated silent WAV of a requested
//! duration with HTTP range support. The UI loops it in an <audio> element
//! so the browser exposes lock-screen media controls for the remote.

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;

const SAMPLE_RATE: u32 = 8000;
const MAX_DURATION_SECONDS: f64 = 60.0 * 60.0 * 12.0;
const CHUNK_SIZE: u64 = 64 * 1024;
const HEADER_LEN: u64 = 44;

pub fn sample_count(duration_param: Option<&str>) -> u32 {
    let requested = duration_param.map(str::trim).and_then(|text| text.parse::<f64>().ok()).unwrap_or(0.0);
    let duration = if requested.is_finite() && requested > 0.0 { requested.min(MAX_DURATION_SECONDS) } else { 1.0 };
    ((duration * f64::from(SAMPLE_RATE)).ceil() as u32).max(1)
}

pub fn wav_header(sample_count: u32) -> [u8; 44] {
    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36 + sample_count).to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    header[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    header[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    header[28..32].copy_from_slice(&SAMPLE_RATE.to_le_bytes()); // byte rate
    header[32..34].copy_from_slice(&1u16.to_le_bytes()); // block align
    header[34..36].copy_from_slice(&8u16.to_le_bytes()); // bits per sample
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&sample_count.to_le_bytes());
    header
}

#[derive(Debug, PartialEq, Eq)]
pub enum RangeOutcome {
    Full,
    Partial(u64, u64),
    Unsatisfiable,
}

/// Parse a single `bytes=a-b` range against a body of `total` bytes.
/// Anything that is not a single byte range is ignored (full response).
pub fn parse_range(range: Option<&str>, total: u64) -> RangeOutcome {
    let Some(spec) = range.and_then(|range| {
        let (unit, spec) = range.split_once('=')?;
        unit.eq_ignore_ascii_case("bytes").then_some(spec)
    }) else {
        return RangeOutcome::Full;
    };
    let Some((first, last)) = spec.split_once('-') else { return RangeOutcome::Full };
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(first) || !digits(last) || (first.is_empty() && last.is_empty()) {
        return RangeOutcome::Full;
    }
    // Absurdly long digit strings saturate, which lands out of range below.
    let number = |text: &str| text.parse::<u64>().unwrap_or(u64::MAX);
    let (start, end) = if first.is_empty() {
        (total.saturating_sub(number(last)), total - 1)
    } else {
        (number(first), if last.is_empty() { total - 1 } else { number(last).min(total - 1) })
    };
    if start < total && end >= start { RangeOutcome::Partial(start, end) } else { RangeOutcome::Unsatisfiable }
}

/// Bytes `start..=end` of the virtual file, produced lazily in chunks.
fn body(header: [u8; 44], start: u64, end: u64) -> Body {
    let stream = futures::stream::unfold(start, move |offset| async move {
        if offset > end {
            return None;
        }
        let chunk = if offset < HEADER_LEN {
            let stop = HEADER_LEN.min(end + 1);
            Bytes::copy_from_slice(&header[offset as usize..stop as usize])
        } else {
            Bytes::from(vec![128u8; CHUNK_SIZE.min(end - offset + 1) as usize])
        };
        let next = offset + chunk.len() as u64;
        Some((Ok::<_, std::io::Error>(chunk), next))
    });
    Body::from_stream(stream)
}

pub fn respond(head_only: bool, duration_param: Option<&str>, range: Option<&str>) -> Response {
    let samples = sample_count(duration_param);
    let total = HEADER_LEN + u64::from(samples);
    let (start, end, partial) = match parse_range(range, total) {
        RangeOutcome::Full => (0, total - 1, false),
        RangeOutcome::Partial(start, end) => (start, end, true),
        RangeOutcome::Unsatisfiable => {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            return response;
        }
    };
    let mut response =
        Response::new(if head_only { Body::empty() } else { body(wav_header(samples), start, end) });
    *response.status_mut() = if partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK };
    let headers = response.headers_mut();
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(end - start + 1));
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/wav"));
    if partial && let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) {
        headers.insert(header::CONTENT_RANGE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn bytes_of(response: Response) -> Vec<u8> {
        axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec()
    }

    #[test]
    fn durations_are_clamped() {
        assert_eq!(sample_count(None), 8000);
        assert_eq!(sample_count(Some("abc")), 8000);
        assert_eq!(sample_count(Some("-4")), 8000);
        assert_eq!(sample_count(Some("0.5")), 4000);
        assert_eq!(sample_count(Some("1e99")), 12 * 3600 * 8000);
        assert_eq!(sample_count(Some("NaN")), 8000);
    }

    #[test]
    fn range_parsing() {
        assert_eq!(parse_range(None, 100), RangeOutcome::Full);
        assert_eq!(parse_range(Some("bytes=0-9"), 100), RangeOutcome::Partial(0, 9));
        assert_eq!(parse_range(Some("BYTES=90-"), 100), RangeOutcome::Partial(90, 99));
        assert_eq!(parse_range(Some("bytes=90-500"), 100), RangeOutcome::Partial(90, 99));
        assert_eq!(parse_range(Some("bytes=-10"), 100), RangeOutcome::Partial(90, 99));
        assert_eq!(parse_range(Some("bytes=-500"), 100), RangeOutcome::Partial(0, 99));
        assert_eq!(parse_range(Some("bytes=100-"), 100), RangeOutcome::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=50-40"), 100), RangeOutcome::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-0"), 100), RangeOutcome::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=99999999999999999999999-"), 100), RangeOutcome::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-"), 100), RangeOutcome::Full);
        assert_eq!(parse_range(Some("bytes=0-1,5-6"), 100), RangeOutcome::Full);
        assert_eq!(parse_range(Some("items=0-1"), 100), RangeOutcome::Full);
    }

    #[tokio::test]
    async fn full_and_partial_bodies() {
        let full = respond(false, Some("0.01"), None);
        assert_eq!(full.status(), StatusCode::OK);
        assert_eq!(full.headers()[header::CONTENT_LENGTH], "124");
        let bytes = bytes_of(full).await;
        assert_eq!(bytes.len(), 124);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]), 36 + 80);
        assert_eq!(u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]), 80);
        assert!(bytes[44..].iter().all(|byte| *byte == 128));

        let partial = respond(false, Some("0.01"), Some("bytes=40-49"));
        assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(partial.headers()[header::CONTENT_RANGE], "bytes 40-49/124");
        assert_eq!(bytes_of(partial).await, [&bytes[40..44], &[128u8; 6][..]].concat());

        let head = respond(true, Some("30"), None);
        assert_eq!(head.headers()[header::CONTENT_LENGTH], "240044");
        assert!(bytes_of(head).await.is_empty());

        let invalid = respond(false, None, Some("bytes=999999-"));
        assert_eq!(invalid.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(invalid.headers()[header::CONTENT_RANGE], "bytes */8044");

        let large = respond(false, Some("20"), Some("bytes=100000-"));
        assert_eq!(bytes_of(large).await.len(), 160044 - 100000);
    }
}
