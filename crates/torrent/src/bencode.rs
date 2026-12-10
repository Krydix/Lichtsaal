//! Bencode decoding that keeps the raw byte span of every dictionary, which
//! is what the info-hash is computed from.

use anyhow::{Result, bail};

#[derive(Debug, Clone)]
pub enum Value<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    List(Vec<Value<'a>>),
    Dict(Vec<(&'a [u8], Value<'a>)>, &'a [u8]),
}

impl<'a> Value<'a> {
    pub fn get(&self, key: &str) -> Option<&Value<'a>> {
        match self {
            Value::Dict(entries, _) => entries.iter().find(|(k, _)| *k == key.as_bytes()).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn int(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            _ => None,
        }
    }
    pub fn bytes(&self) -> Option<&'a [u8]> {
        match self {
            Value::Bytes(v) => Some(v),
            _ => None,
        }
    }
    pub fn str(&self) -> Option<&'a str> {
        self.bytes().and_then(|b| std::str::from_utf8(b).ok())
    }
    pub fn list(&self) -> Option<&[Value<'a>]> {
        match self {
            Value::List(v) => Some(v),
            _ => None,
        }
    }
    pub fn raw(&self) -> Option<&'a [u8]> {
        match self {
            Value::Dict(_, raw) => Some(raw),
            _ => None,
        }
    }
}

/// Decodes one value and returns it with the number of bytes consumed.
pub fn decode_prefix(input: &[u8]) -> Result<(Value<'_>, usize)> {
    let mut pos = 0;
    let value = parse(input, &mut pos, 0)?;
    Ok((value, pos))
}

pub fn decode(input: &[u8]) -> Result<Value<'_>> {
    Ok(decode_prefix(input)?.0)
}

fn parse<'a>(input: &'a [u8], pos: &mut usize, depth: usize) -> Result<Value<'a>> {
    if depth > 64 {
        bail!("bencode nesting is too deep");
    }
    match input.get(*pos) {
        Some(b'i') => {
            let end = find(input, *pos, b'e')?;
            let number = std::str::from_utf8(&input[*pos + 1..end])?.parse()?;
            *pos = end + 1;
            Ok(Value::Int(number))
        }
        Some(b'l') => {
            *pos += 1;
            let mut items = Vec::new();
            while *input.get(*pos).ok_or_else(|| anyhow::anyhow!("unterminated bencode list"))? != b'e' {
                items.push(parse(input, pos, depth + 1)?);
            }
            *pos += 1;
            Ok(Value::List(items))
        }
        Some(b'd') => {
            let start = *pos;
            *pos += 1;
            let mut entries = Vec::new();
            while *input.get(*pos).ok_or_else(|| anyhow::anyhow!("unterminated bencode dictionary"))? != b'e' {
                let key = parse_bytes(input, pos)?;
                entries.push((key, parse(input, pos, depth + 1)?));
            }
            *pos += 1;
            Ok(Value::Dict(entries, &input[start..*pos]))
        }
        Some(b'0'..=b'9') => Ok(Value::Bytes(parse_bytes(input, pos)?)),
        _ => bail!("invalid bencode data"),
    }
}

fn find(input: &[u8], from: usize, byte: u8) -> Result<usize> {
    input[from..]
        .iter()
        .position(|b| *b == byte)
        .map(|offset| from + offset)
        .ok_or_else(|| anyhow::anyhow!("truncated bencode data"))
}

fn parse_bytes<'a>(input: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let colon = find(input, *pos, b':')?;
    let len: usize = std::str::from_utf8(&input[*pos..colon])?.parse()?;
    let start = colon + 1;
    let end = start.checked_add(len).filter(|end| *end <= input.len());
    let Some(end) = end else { bail!("truncated bencode string") };
    *pos = end;
    Ok(&input[start..end])
}

/// Minimal encoder. Dictionary keys must be added in sorted order.
#[derive(Default)]
pub struct Encoder(pub Vec<u8>);

impl Encoder {
    pub fn int(&mut self, value: i64) -> &mut Self {
        self.0.extend_from_slice(format!("i{value}e").as_bytes());
        self
    }
    pub fn bytes(&mut self, value: &[u8]) -> &mut Self {
        self.0.extend_from_slice(format!("{}:", value.len()).as_bytes());
        self.0.extend_from_slice(value);
        self
    }
    pub fn str(&mut self, value: &str) -> &mut Self {
        self.bytes(value.as_bytes())
    }
    pub fn raw(&mut self, value: &[u8]) -> &mut Self {
        self.0.extend_from_slice(value);
        self
    }
    pub fn dict(&mut self) -> &mut Self {
        self.0.push(b'd');
        self
    }
    pub fn list(&mut self) -> &mut Self {
        self.0.push(b'l');
        self
    }
    pub fn end(&mut self) -> &mut Self {
        self.0.push(b'e');
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_nested_values_and_keeps_raw_spans() {
        let data = b"d4:infod6:lengthi5e4:name1:ae4:listl1:xi-3eee";
        let value = decode(data).unwrap();
        assert_eq!(value.get("info").unwrap().raw().unwrap(), b"d6:lengthi5e4:name1:ae");
        assert_eq!(value.get("info").unwrap().get("length").unwrap().int(), Some(5));
        assert_eq!(value.get("list").unwrap().list().unwrap()[1].int(), Some(-3));
        assert!(decode(b"d3:abc").is_err());
        assert!(decode(b"5:abc").is_err());
    }
}
