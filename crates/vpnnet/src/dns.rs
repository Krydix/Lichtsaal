//! Minimal IPv4 DNS resolver that sends its queries through a [`Net`].

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
    time::{Duration, Instant},
};

use parking_lot::Mutex;

use crate::SharedNet;

const CACHE_TTL: Duration = Duration::from_secs(300);
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub struct Resolver {
    net: SharedNet,
    cache: Arc<Mutex<HashMap<String, (Instant, Vec<Ipv4Addr>)>>>,
}

impl Resolver {
    pub fn new(net: SharedNet) -> Self {
        Self { net, cache: Arc::default() }
    }

    pub async fn resolve(&self, host: &str) -> io::Result<Vec<Ipv4Addr>> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if let Ok(ip) = host.parse::<IpAddr>() {
            return match ip {
                IpAddr::V4(v4) => Ok(vec![v4]),
                IpAddr::V6(_) => Err(io::Error::new(io::ErrorKind::Unsupported, "IPv6 is disabled inside the tunnel")),
            };
        }
        if let Some((at, addrs)) = self.cache.lock().get(&host)
            && at.elapsed() < CACHE_TTL
        {
            return Ok(addrs.clone());
        }
        let servers = self.net.dns_servers();
        if servers.is_empty() {
            if host == "localhost" {
                return Ok(vec![Ipv4Addr::LOCALHOST]);
            }
            return Err(io::Error::new(io::ErrorKind::NotFound, "no tunnel DNS server is configured"));
        }
        let mut last = io::Error::new(io::ErrorKind::TimedOut, "DNS lookup timed out");
        for attempt in 0..3 {
            let server = servers[attempt % servers.len()];
            let id: u16 = rand::random();
            let query = encode_query(id, &host)?;
            let socket = self.net.udp_bind().await?;
            socket.send_to(&query, server).await?;
            let mut buf = [0u8; 1500];
            let reply = tokio::time::timeout(ATTEMPT_TIMEOUT, async {
                loop {
                    let (n, from) = socket.recv_from(&mut buf).await?;
                    if from == server && n >= 12 && u16::from_be_bytes([buf[0], buf[1]]) == id {
                        return io::Result::Ok(n);
                    }
                }
            })
            .await;
            match reply {
                Ok(Ok(n)) => match decode_answers(&buf[..n]) {
                    Ok(addrs) if !addrs.is_empty() => {
                        self.cache.lock().insert(host.clone(), (Instant::now(), addrs.clone()));
                        return Ok(addrs);
                    }
                    Ok(_) => return Err(io::Error::new(io::ErrorKind::NotFound, format!("no A record for {host}"))),
                    Err(e) => last = e,
                },
                Ok(Err(e)) => last = e,
                Err(_) => {}
            }
        }
        Err(last)
    }
}

fn encode_query(id: u16, host: &str) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(32 + host.len());
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]); // RD, 1 question
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid host name"));
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.extend_from_slice(&[0, 0, 1, 0, 1]); // root, A, IN
    Ok(out)
}

fn skip_name(msg: &[u8], mut pos: usize) -> io::Result<usize> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "malformed DNS reply");
    loop {
        let len = *msg.get(pos).ok_or_else(bad)? as usize;
        if len & 0xC0 == 0xC0 {
            return Ok(pos + 2);
        }
        if len == 0 {
            return Ok(pos + 1);
        }
        pos += 1 + len;
    }
}

fn decode_answers(msg: &[u8]) -> io::Result<Vec<Ipv4Addr>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "malformed DNS reply");
    if msg.len() < 12 {
        return Err(bad());
    }
    let rcode = msg[3] & 0x0F;
    if rcode == 3 {
        return Ok(Vec::new());
    }
    if rcode != 0 {
        return Err(io::Error::other(format!("DNS server returned rcode {rcode}")));
    }
    let questions = u16::from_be_bytes([msg[4], msg[5]]);
    let answers = u16::from_be_bytes([msg[6], msg[7]]);
    let mut pos = 12;
    for _ in 0..questions {
        pos = skip_name(msg, pos)? + 4;
    }
    let mut out = Vec::new();
    for _ in 0..answers {
        pos = skip_name(msg, pos)?;
        let header = msg.get(pos..pos + 10).ok_or_else(bad)?;
        let rtype = u16::from_be_bytes([header[0], header[1]]);
        let rdlen = u16::from_be_bytes([header[8], header[9]]) as usize;
        pos += 10;
        let data = msg.get(pos..pos + rdlen).ok_or_else(bad)?;
        if rtype == 1 && rdlen == 4 {
            out.push(Ipv4Addr::new(data[0], data[1], data[2], data[3]));
        }
        pos += rdlen;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_record() {
        let query = encode_query(7, "example.com").unwrap();
        let mut reply = query.clone();
        reply[2] = 0x81;
        reply[3] = 0x80;
        reply[7] = 2;
        // CNAME answer followed by an A answer, both using name compression.
        reply.extend_from_slice(&[0xC0, 0x0C, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xC0, 0x0C]);
        reply.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 93, 184, 216, 34]);
        assert_eq!(decode_answers(&reply).unwrap(), vec![Ipv4Addr::new(93, 184, 216, 34)]);
    }
}
