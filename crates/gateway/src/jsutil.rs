//! Small helpers that reproduce the JavaScript coercion semantics the Node
//! server relied on, so the JSON contract stays identical.

use serde_json::{Number, Value};

/// `Number(value)` for JSON values. Returns NaN where JavaScript would.
pub fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() { 0.0 } else { trimmed.parse::<f64>().unwrap_or(f64::NAN) }
        }
        Value::Array(_) | Value::Object(_) => f64::NAN,
    }
}

/// `Number(value ?? 0) || 0`: a finite number or zero.
pub fn js_number_or_zero(value: Option<&Value>) -> f64 {
    let number = value.map(js_number).unwrap_or(0.0);
    if number.is_finite() { number } else { 0.0 }
}

/// `String(value)` for JSON scalars.
pub fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// JavaScript truthiness for JSON values.
pub fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// The first key whose value is neither missing nor null (`a ?? b ?? c`).
pub fn first_present<'a>(item: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().filter_map(|key| item.get(key)).find(|value| !value.is_null())
}

/// Serialize a float the way `JSON.stringify` would: integral values without
/// a fractional part, non-finite values as null.
pub fn num(value: f64) -> Value {
    if !value.is_finite() {
        return Value::Null;
    }
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        return Value::Number(Number::from(value as i64));
    }
    Number::from_f64(value).map(Value::Number).unwrap_or(Value::Null)
}

fn is_word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// `/^[\w-]{11}$/`
pub fn is_video_id(value: &str) -> bool {
    value.len() == 11 && value.bytes().all(is_word_char)
}

/// `/^[\w-]{3,64}$/`
pub fn is_channel_id(value: &str) -> bool {
    (3..=64).contains(&value.len()) && value.bytes().all(is_word_char)
}

/// `/[?&]v=([\w-]{11})/` capture group.
pub fn video_id_from_url(url: &str) -> Option<String> {
    let bytes = url.as_bytes();
    for (index, window) in bytes.windows(3).enumerate() {
        if (window[0] == b'?' || window[0] == b'&') && window[1] == b'v' && window[2] == b'=' {
            let rest = &bytes[index + 3..];
            if rest.len() >= 11 && rest[..11].iter().copied().all(is_word_char) {
                return Some(String::from_utf8_lossy(&rest[..11]).into_owned());
            }
        }
    }
    None
}

const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// `encodeURIComponent`
pub fn encode_uri_component(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// `decodeURIComponent`, returning None where JavaScript would throw.
pub fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            let text = std::str::from_utf8(hex).ok()?;
            if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(text, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn number_coercion_matches_javascript() {
        assert_eq!(js_number(&json!("12.5")), 12.5);
        assert_eq!(js_number(&json!("")), 0.0);
        assert!(js_number(&json!("abc")).is_nan());
        assert_eq!(js_number_or_zero(Some(&json!("abc"))), 0.0);
        assert_eq!(js_number_or_zero(None), 0.0);
        assert_eq!(num(3.0), json!(3));
        assert_eq!(num(3.5), json!(3.5));
        assert_eq!(num(f64::NAN), Value::Null);
    }

    #[test]
    fn video_id_helpers() {
        assert!(is_video_id("dQw4w9WgXcQ"));
        assert!(!is_video_id("dQw4w9WgXc"));
        assert!(!is_video_id("dQw4w9WgXc/"));
        assert_eq!(video_id_from_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=1").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(video_id_from_url("/watch?x=1&v=abc_def-123").as_deref(), Some("abc_def-123"));
        assert_eq!(video_id_from_url("/watch?v=short"), None);
    }

    #[test]
    fn uri_component_round_trip() {
        assert_eq!(encode_uri_component("image://a b/ü.jpg"), "image%3A%2F%2Fa%20b%2F%C3%BC.jpg");
        assert_eq!(decode_uri_component("a%20b").as_deref(), Some("a b"));
        assert_eq!(decode_uri_component("100%.mkv"), None);
        assert_eq!(decode_uri_component("%ff"), None);
    }
}
