use anyhow::{Context, Result, bail};
use sha1::{Digest, Sha1};

use crate::bencode::{self, Encoder};

pub const BLOCK: u32 = 16 * 1024;
/// Largest info dictionary accepted from peers or files.
pub const MAX_INFO_BYTES: usize = 16 << 20;

#[derive(Debug, Clone)]
pub struct FileEntry {
    /// Path relative to the torrent's storage directory, `/`-separated. For
    /// multi-file torrents it starts with the torrent name.
    pub path: String,
    pub length: u64,
    pub offset: u64,
    /// BEP 47 padding files are never stored or offered for download.
    pub padding: bool,
}

#[derive(Debug, Clone)]
pub struct Info {
    pub name: String,
    pub piece_length: u64,
    pub pieces: Vec<[u8; 20]>,
    pub files: Vec<FileEntry>,
    pub total_length: u64,
    pub raw: Vec<u8>,
}

impl Info {
    pub fn piece_len(&self, index: u32) -> u32 {
        let start = index as u64 * self.piece_length;
        (self.total_length - start).min(self.piece_length) as u32
    }
    pub fn num_pieces(&self) -> u32 {
        self.pieces.len() as u32
    }
    /// Inclusive piece range covered by a file, or `None` for empty files.
    pub fn file_pieces(&self, file: &FileEntry) -> Option<(u32, u32)> {
        if file.length == 0 {
            return None;
        }
        let first = file.offset / self.piece_length;
        let last = (file.offset + file.length - 1) / self.piece_length;
        Some((first as u32, last as u32))
    }
}

fn safe_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains(['/', '\\', '\0'])
        && !value.ends_with([' ', '.'])
        && value.len() <= 255
}

pub fn info_hash(raw_info: &[u8]) -> [u8; 20] {
    Sha1::digest(raw_info).into()
}

pub fn parse_info(raw: &[u8]) -> Result<Info> {
    if raw.len() > MAX_INFO_BYTES {
        bail!("torrent metadata is too large");
    }
    let (value, used) = bencode::decode_prefix(raw)?;
    if used != raw.len() {
        bail!("torrent metadata has trailing data");
    }
    let name = value.get("name").and_then(|v| v.str()).context("torrent has no valid name")?.to_string();
    if !safe_component(&name) {
        bail!("torrent name is not a safe path");
    }
    let piece_length = value.get("piece length").and_then(|v| v.int()).context("torrent has no piece length")?;
    if !(1 << 14..=1 << 26).contains(&piece_length) {
        bail!("unsupported piece length");
    }
    let piece_length = piece_length as u64;
    let hashes = value.get("pieces").and_then(|v| v.bytes()).context("torrent has no v1 piece hashes")?;
    if hashes.is_empty() || hashes.len() % 20 != 0 {
        bail!("invalid piece hashes");
    }
    let pieces: Vec<[u8; 20]> = hashes.chunks_exact(20).map(|c| c.try_into().unwrap()).collect();

    let mut files = Vec::new();
    let mut offset = 0u64;
    if let Some(list) = value.get("files").and_then(|v| v.list()) {
        for entry in list {
            let length = entry.get("length").and_then(|v| v.int()).filter(|l| *l >= 0).context("file has no length")? as u64;
            let parts = entry.get("path").and_then(|v| v.list()).context("file has no path")?;
            let mut path = name.clone();
            if parts.is_empty() {
                bail!("file has an empty path");
            }
            let padding = entry.get("attr").and_then(|v| v.str()).is_some_and(|attr| attr.contains('p'));
            for part in parts {
                let part = part.str().context("file path is not valid UTF-8")?;
                if !safe_component(part) && !padding {
                    bail!("torrent contains an unsafe file path");
                }
                path.push('/');
                path.push_str(part);
            }
            files.push(FileEntry { path, length, offset, padding });
            offset = offset.checked_add(length).context("torrent size overflows")?;
        }
    } else {
        let length = value.get("length").and_then(|v| v.int()).filter(|l| *l >= 0).context("torrent has no length")? as u64;
        files.push(FileEntry { path: name.clone(), length, offset: 0, padding: false });
        offset = length;
    }
    if files.is_empty() || offset == 0 {
        bail!("torrent has no content");
    }
    if offset.div_ceil(piece_length) != pieces.len() as u64 {
        bail!("piece count does not match the torrent size");
    }
    Ok(Info { name, piece_length, pieces, files, total_length: offset, raw: raw.to_vec() })
}

#[derive(Debug, Clone)]
pub struct Metainfo {
    pub info_hash: [u8; 20],
    pub info: Info,
    pub trackers: Vec<String>,
}

fn push_tracker(list: &mut Vec<String>, url: &str) {
    let url = url.trim();
    let supported = url.starts_with("http://") || url.starts_with("https://") || url.starts_with("udp://");
    if supported && !list.iter().any(|existing| existing == url) && list.len() < 40 {
        list.push(url.to_string());
    }
}

pub fn parse_torrent(bytes: &[u8]) -> Result<Metainfo> {
    let value = bencode::decode(bytes).context("not a valid .torrent file")?;
    let raw = value.get("info").and_then(|v| v.raw()).context(".torrent file has no info dictionary")?;
    let mut trackers = Vec::new();
    if let Some(url) = value.get("announce").and_then(|v| v.str()) {
        push_tracker(&mut trackers, url);
    }
    for tier in value.get("announce-list").and_then(|v| v.list()).unwrap_or_default() {
        for url in tier.list().unwrap_or_default() {
            if let Some(url) = url.str() {
                push_tracker(&mut trackers, url);
            }
        }
    }
    Ok(Metainfo { info_hash: info_hash(raw), info: parse_info(raw)?, trackers })
}

/// Rebuilds a `.torrent` file from an info dictionary, used to persist
/// metadata that was fetched from peers for a magnet link.
pub fn encode_torrent(raw_info: &[u8], trackers: &[String]) -> Vec<u8> {
    let mut out = Encoder::default();
    out.dict();
    if let Some(first) = trackers.first() {
        out.str("announce").str(first);
        out.str("announce-list").list();
        for tracker in trackers {
            out.list().str(tracker).end();
        }
        out.end();
    }
    out.str("info").raw(raw_info).end();
    out.0
}

#[derive(Debug, Clone)]
pub struct Magnet {
    pub info_hash: [u8; 20],
    pub name: Option<String>,
    pub trackers: Vec<String>,
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_hex(value: &str) -> Option<[u8; 20]> {
    if value.len() != 40 {
        return None;
    }
    let mut out = [0u8; 20];
    for (i, chunk) in value.as_bytes().chunks(2).enumerate() {
        out[i] = u8::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
    }
    Some(out)
}

fn decode_base32(value: &str) -> Option<[u8; 20]> {
    if value.len() != 32 {
        return None;
    }
    let mut out = [0u8; 20];
    let (mut buffer, mut bits, mut index) = (0u64, 0u32, 0usize);
    for ch in value.bytes() {
        let digit = match ch.to_ascii_uppercase() {
            c @ b'A'..=b'Z' => c - b'A',
            c @ b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        buffer = (buffer << 5) | digit as u64;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out[index] = (buffer >> bits) as u8;
            index += 1;
        }
    }
    Some(out)
}

pub fn parse_magnet(uri: &str) -> Result<Magnet> {
    let query = uri.trim().strip_prefix("magnet:?").context("not a magnet link")?;
    let (mut hash, mut name, mut trackers) = (None, None, Vec::new());
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else { continue };
        match key {
            "xt" => {
                if let Some(encoded) = value.strip_prefix("urn:btih:") {
                    hash = decode_hex(encoded).or_else(|| decode_base32(encoded)).or(hash);
                }
            }
            "dn" => name = Some(percent_decode(value)),
            "tr" => push_tracker(&mut trackers, &percent_decode(value)),
            _ => {}
        }
    }
    Ok(Magnet { info_hash: hash.context("magnet link has no BitTorrent v1 info-hash")?, name, trackers })
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a torrent for the given files with deterministic content.
    pub fn build(name: &str, piece_length: u64, files: &[(&str, &[u8])], tracker: Option<&str>) -> Vec<u8> {
        let mut all = Vec::new();
        for (_, data) in files {
            all.extend_from_slice(data);
        }
        let mut hashes = Vec::new();
        for chunk in all.chunks(piece_length as usize) {
            hashes.extend_from_slice(&Sha1::digest(chunk));
        }
        let mut info = Encoder::default();
        info.dict();
        if files.len() == 1 && files[0].0.is_empty() {
            info.str("length").int(files[0].1.len() as i64);
        } else {
            info.str("files").list();
            for (path, data) in files {
                info.dict().str("length").int(data.len() as i64).str("path").list();
                for part in path.split('/') {
                    info.str(part);
                }
                info.end().end();
            }
            info.end();
        }
        info.str("name").str(name).str("piece length").int(piece_length as i64).str("pieces").bytes(&hashes).end();
        encode_torrent(&info.0, &tracker.map(|t| vec![t.to_string()]).unwrap_or_default())
    }

    #[test]
    fn parses_multi_file_torrents_and_rejects_traversal() {
        let bytes = build("Show", 16384, &[("S01/e1.mkv", &[1u8; 20000]), ("S01/e2.mkv", &[2u8; 100])], Some("http://t.example/announce"));
        let meta = parse_torrent(&bytes).unwrap();
        assert_eq!(meta.info.files[1].path, "Show/S01/e2.mkv");
        assert_eq!(meta.info.files[1].offset, 20000);
        assert_eq!(meta.info.num_pieces(), 2);
        assert_eq!(meta.info.piece_len(1), 20100 - 16384);
        assert_eq!(meta.trackers, vec!["http://t.example/announce"]);
        assert_eq!(parse_torrent(&encode_torrent(&meta.info.raw, &meta.trackers)).unwrap().info_hash, meta.info_hash);

        let evil = build("Show", 16384, &[("../../etc/passwd", &[1u8; 10])], None);
        assert!(parse_torrent(&evil).is_err());
        let evil_name = build("..", 16384, &[("", &[1u8; 10])], None);
        assert!(parse_torrent(&evil_name).is_err());
    }

    #[test]
    fn parses_magnets_in_hex_and_base32() {
        let hex_link = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=My+File%21&tr=udp%3A%2F%2Ft.example%3A1337%2Fannounce&tr=wss://x";
        let magnet = parse_magnet(hex_link).unwrap();
        assert_eq!(hex(&magnet.info_hash), "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(magnet.name.as_deref(), Some("My File!"));
        assert_eq!(magnet.trackers, vec!["udp://t.example:1337/announce"]);
        let base32 = parse_magnet("magnet:?xt=urn:btih:AERUKZ4JVPG66AJDIVTYTK6N54ASGRLH").unwrap();
        assert_eq!(base32.info_hash, magnet.info_hash);
        assert!(parse_magnet("magnet:?xt=urn:btmh:1220abcd").is_err());
    }
}
