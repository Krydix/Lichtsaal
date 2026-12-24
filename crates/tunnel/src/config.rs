use std::net::{Ipv4Addr, SocketAddr};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;

/// Everything needed to bring up one WireGuard peer.
#[derive(Clone)]
pub struct WgConfig {
    pub private_key: [u8; 32],
    pub peer_public_key: [u8; 32],
    pub preshared_key: Option<[u8; 32]>,
    /// Host name or IP with port. Resolving this is the only lookup that uses
    /// the operating system, because it has to happen before the tunnel exists.
    pub endpoint: String,
    pub address: Ipv4Addr,
    pub dns: Vec<Ipv4Addr>,
    pub keepalive_secs: u16,
    pub mtu: usize,
}

impl std::fmt::Debug for WgConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WgConfig")
            .field("endpoint", &self.endpoint)
            .field("address", &self.address)
            .field("dns", &self.dns)
            .finish_non_exhaustive()
    }
}

pub fn decode_key(value: &str) -> Result<[u8; 32]> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .map_err(|_| anyhow!("WireGuard key is not valid base64"))?;
    bytes.try_into().map_err(|_| anyhow!("WireGuard key must be 32 bytes"))
}

impl WgConfig {
    /// Parses a standard `wg-quick` configuration file, as exported by
    /// Mullvad, Proton VPN, IVPN, AirVPN and most other providers.
    pub fn parse(text: &str) -> Result<Self> {
        if text.len() > 64 * 1024
            || !text
                .trim_start_matches('\u{feff}')
                .to_ascii_lowercase()
                .contains("[interface]")
        {
            bail!("Choose a WireGuard .conf file under 64 KB. OpenVPN profiles are unsupported.");
        }
        let mut peer = false;
        let mut full_route = false;
        let mut section = String::new();
        let (mut private_key, mut public_key, mut preshared) = (None, None, None);
        let (mut endpoint, mut address, mut dns) = (None, None, Vec::new());
        let (mut keepalive, mut mtu) = (25u16, 1420usize);
        for raw in text.trim_start_matches('\u{feff}').lines() {
            let line = raw.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') {
                section = line.trim_matches(['[', ']']).to_ascii_lowercase();
                match section.as_str() {
                    "interface" if !peer => {}
                    "peer" if !peer => peer = true,
                    _ => bail!("Use one WireGuard peer per file. Select separate files for fallback servers."),
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                bail!("Invalid WireGuard setting")
            };
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            match (section.as_str(), key.as_str()) {
                ("interface", "privatekey") => private_key = Some(decode_key(value)?),
                ("interface", "address") => {
                    address = value
                        .split(',')
                        .filter_map(|part| part.trim().split('/').next()?.parse::<Ipv4Addr>().ok())
                        .next()
                        .or(address);
                }
                ("interface", "dns") => {
                    dns.extend(value.split(',').filter_map(|part| part.trim().parse::<Ipv4Addr>().ok()));
                }
                ("interface", "mtu") => mtu = value.parse().context("invalid MTU")?,
                ("peer", "publickey") => public_key = Some(decode_key(value)?),
                ("peer", "presharedkey") => preshared = Some(decode_key(value)?),
                ("peer", "endpoint") => endpoint = Some(value.to_string()),
                ("peer", "persistentkeepalive") => keepalive = value.parse().context("invalid PersistentKeepalive")?,
                ("peer", "allowedips") => full_route |= value.split(',').any(|v| v.trim() == "0.0.0.0/0"),
                ("interface", "postup" | "preup" | "postdown" | "predown") => {
                    bail!("Choose a WireGuard profile without shell hooks.")
                }
                // Obfuscated servers do not answer a standard handshake.
                ("interface", "s1" | "s2" | "s3" | "s4" | "h1" | "h2" | "h3" | "h4" | "i1") => {
                    bail!("This profile is for AmneziaWG. Export a standard WireGuard profile.")
                }
                // Everything else configures the system's own WireGuard client,
                // such as ListenPort, Table, FwMark or SaveConfig.
                ("interface" | "peer", _) => {}
                _ => bail!("Unsupported WireGuard setting. Export a standard client profile."),
            }
        }
        if !(576..=1500).contains(&mtu) {
            bail!("MTU must be between 576 and 1500");
        }
        if !full_route {
            bail!("AllowedIPs must include 0.0.0.0/0. Split routing is unsupported.");
        }
        if dns.is_empty() {
            bail!("Include an IPv4 DNS server in the WireGuard profile.");
        }
        let endpoint = endpoint.context("[Peer] Endpoint is missing")?;
        if !endpoint.rsplit_once(':').is_some_and(|(host, port)| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
                && port.parse::<u16>().is_ok_and(|p| p > 0)
        }) {
            bail!("Endpoint must be an IPv4 address or host name followed by a port.");
        }
        Ok(Self {
            private_key: private_key.context("[Interface] PrivateKey is missing")?,
            peer_public_key: public_key.context("[Peer] PublicKey is missing")?,
            preshared_key: preshared,
            endpoint,
            address: address.context("[Interface] Address needs an IPv4 address")?,
            dns,
            keepalive_secs: if keepalive == 0 { 25 } else { keepalive },
            mtu,
        })
    }

    pub(crate) async fn resolve_endpoint(&self) -> Result<SocketAddr> {
        tokio::net::lookup_host(self.endpoint.as_str())
            .await
            .with_context(|| format!("resolve VPN endpoint {}", self.endpoint))?
            .find(SocketAddr::is_ipv4)
            .with_context(|| format!("VPN endpoint {} has no IPv4 address", self.endpoint))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wg_quick_file() {
        let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        let text = format!(
            "[Interface]\nPrivateKey = {key}\nAddress = fd00::2/128, 10.5.0.2/32\nDNS = 103.86.96.100, 2001::1\n\n[Peer]\nPublicKey = {key}\nAllowedIPs = 0.0.0.0/0\nEndpoint = example.net:51820 # comment\n"
        );
        for bad in [
            text.replace("0.0.0.0/0", "10.0.0.0/8"),
            text.replace("103.86.96.100", "::1"),
            text.replace(":51820", ":0"),
            format!("{text}[Peer]"),
            text.replace("[Peer]", "PostUp = ignored\n[Peer]"),
        ] {
            assert!(WgConfig::parse(&bad).is_err());
        }
        assert!(WgConfig::parse(&text.replace("[Peer]", "ListenPort = 51820\nTable = off\nSaveConfig = true\n[Peer]")).is_ok());
        assert!(WgConfig::parse(&text.replace("[Peer]", "H1 = 1234567\n[Peer]")).is_err());
        let config = WgConfig::parse(&text).unwrap();
        assert_eq!(config.address, Ipv4Addr::new(10, 5, 0, 2));
        assert_eq!(config.dns, vec![Ipv4Addr::new(103, 86, 96, 100)]);
        assert_eq!(config.endpoint, "example.net:51820");
        assert!(WgConfig::parse("[Interface]\nAddress = 10.0.0.2\n").is_err());
    }
}
