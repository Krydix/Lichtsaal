//! BitTorrent peer wire protocol (BEP 3) with the extension protocol (BEP 10).

use std::io;

use bytes::{BufMut, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const PROTOCOL: &[u8; 19] = b"BitTorrent protocol";
const MAX_MESSAGE: usize = (1 << 20) + 64;

pub struct Handshake {
    pub info_hash: [u8; 20],
    pub peer_id: [u8; 20],
    pub extensions: bool,
}

pub async fn write_handshake<W: AsyncWrite + Unpin>(io: &mut W, info_hash: &[u8; 20], peer_id: &[u8; 20]) -> io::Result<()> {
    let mut out = [0u8; 68];
    out[0] = 19;
    out[1..20].copy_from_slice(PROTOCOL);
    out[25] = 0x10; // extension protocol
    out[28..48].copy_from_slice(info_hash);
    out[48..68].copy_from_slice(peer_id);
    io.write_all(&out).await?;
    io.flush().await
}

pub async fn read_handshake<R: AsyncRead + Unpin>(io: &mut R) -> io::Result<Handshake> {
    let mut buf = [0u8; 68];
    io.read_exact(&mut buf).await?;
    if buf[0] != 19 || &buf[1..20] != PROTOCOL {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a BitTorrent peer"));
    }
    Ok(Handshake {
        info_hash: buf[28..48].try_into().unwrap(),
        peer_id: buf[48..68].try_into().unwrap(),
        extensions: buf[25] & 0x10 != 0,
    })
}

#[derive(Debug, Clone)]
pub enum Msg {
    KeepAlive,
    Choke,
    Unchoke,
    Interested,
    NotInterested,
    Have(u32),
    Bitfield(Bytes),
    Request { index: u32, begin: u32, length: u32 },
    Piece { index: u32, begin: u32, data: Bytes },
    Cancel { index: u32, begin: u32, length: u32 },
    Extended { id: u8, payload: Bytes },
    Other,
}

pub async fn read_msg<R: AsyncRead + Unpin>(io: &mut R) -> io::Result<Msg> {
    let len = io.read_u32().await? as usize;
    if len == 0 {
        return Ok(Msg::KeepAlive);
    }
    if len > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "peer message is too large"));
    }
    let mut body = BytesMut::zeroed(len);
    io.read_exact(&mut body).await?;
    let body = body.freeze();
    let id = body[0];
    let payload = body.slice(1..);
    let u32_at = |at: usize| payload.get(at..at + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()));
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "malformed peer message");
    Ok(match id {
        0 => Msg::Choke,
        1 => Msg::Unchoke,
        2 => Msg::Interested,
        3 => Msg::NotInterested,
        4 => Msg::Have(u32_at(0).ok_or_else(bad)?),
        5 => Msg::Bitfield(payload),
        6 | 8 => {
            let (index, begin, length) = (u32_at(0).ok_or_else(bad)?, u32_at(4).ok_or_else(bad)?, u32_at(8).ok_or_else(bad)?);
            if id == 6 { Msg::Request { index, begin, length } } else { Msg::Cancel { index, begin, length } }
        }
        7 => Msg::Piece { index: u32_at(0).ok_or_else(bad)?, begin: u32_at(4).ok_or_else(bad)?, data: payload.slice(8..) },
        20 => Msg::Extended { id: *payload.first().ok_or_else(bad)?, payload: payload.slice(1..) },
        _ => Msg::Other,
    })
}

pub fn encode_msg(msg: &Msg, out: &mut BytesMut) {
    let mut put = |id: u8, parts: &[&[u8]]| {
        let len: usize = 1 + parts.iter().map(|p| p.len()).sum::<usize>();
        out.put_u32(len as u32);
        out.put_u8(id);
        for part in parts {
            out.put_slice(part);
        }
    };
    match msg {
        Msg::KeepAlive | Msg::Other => out.put_u32(0),
        Msg::Choke => put(0, &[]),
        Msg::Unchoke => put(1, &[]),
        Msg::Interested => put(2, &[]),
        Msg::NotInterested => put(3, &[]),
        Msg::Have(index) => put(4, &[&index.to_be_bytes()]),
        Msg::Bitfield(bits) => put(5, &[bits]),
        Msg::Request { index, begin, length } => put(6, &[&index.to_be_bytes(), &begin.to_be_bytes(), &length.to_be_bytes()]),
        Msg::Piece { index, begin, data } => put(7, &[&index.to_be_bytes(), &begin.to_be_bytes(), data]),
        Msg::Cancel { index, begin, length } => put(8, &[&index.to_be_bytes(), &begin.to_be_bytes(), &length.to_be_bytes()]),
        Msg::Extended { id, payload } => put(20, &[&[*id], payload]),
    }
}

/// Fixed-size bit set in wire order (most significant bit first).
#[derive(Clone, Default, Debug)]
pub struct Bits {
    bytes: Vec<u8>,
    len: usize,
}

impl Bits {
    pub fn new(len: usize) -> Self {
        Self { bytes: vec![0; len.div_ceil(8)], len }
    }
    pub fn from_wire(data: &[u8], len: usize) -> Self {
        let mut bits = Self::new(len);
        let n = bits.bytes.len().min(data.len());
        bits.bytes[..n].copy_from_slice(&data[..n]);
        if len % 8 != 0 && let Some(last) = bits.bytes.last_mut() {
            *last &= 0xFFu8 << (8 - len % 8);
        }
        bits
    }
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn get(&self, index: usize) -> bool {
        index < self.len && self.bytes[index / 8] & (0x80 >> (index % 8)) != 0
    }
    pub fn set(&mut self, index: usize, value: bool) {
        if index < self.len {
            if value {
                self.bytes[index / 8] |= 0x80 >> (index % 8);
            } else {
                self.bytes[index / 8] &= !(0x80 >> (index % 8));
            }
        }
    }
    pub fn count(&self) -> usize {
        self.bytes.iter().map(|b| b.count_ones() as usize).sum()
    }
    pub fn all(&self) -> bool {
        self.len > 0 && self.count() == self.len
    }
    pub fn wire(&self) -> &[u8] {
        &self.bytes
    }
    pub fn ones(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.len).filter(|i| self.get(*i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn messages_round_trip() {
        let messages = [
            Msg::Have(7),
            Msg::Request { index: 1, begin: 16384, length: 16384 },
            Msg::Piece { index: 2, begin: 0, data: Bytes::from_static(b"abc") },
            Msg::Extended { id: 3, payload: Bytes::from_static(b"d1:ai1ee") },
            Msg::KeepAlive,
        ];
        let mut buf = BytesMut::new();
        for msg in &messages {
            encode_msg(msg, &mut buf);
        }
        let mut reader = &buf[..];
        assert!(matches!(read_msg(&mut reader).await.unwrap(), Msg::Have(7)));
        assert!(matches!(read_msg(&mut reader).await.unwrap(), Msg::Request { index: 1, begin: 16384, length: 16384 }));
        assert!(matches!(read_msg(&mut reader).await.unwrap(), Msg::Piece { index: 2, begin: 0, data } if &data[..] == b"abc"));
        assert!(matches!(read_msg(&mut reader).await.unwrap(), Msg::Extended { id: 3, .. }));
        assert!(matches!(read_msg(&mut reader).await.unwrap(), Msg::KeepAlive));
    }

    #[test]
    fn bits_mask_spare_wire_bits() {
        let bits = Bits::from_wire(&[0xFF, 0xFF], 10);
        assert_eq!(bits.count(), 10);
        assert!(bits.all());
        assert!(!bits.get(10));
    }
}
