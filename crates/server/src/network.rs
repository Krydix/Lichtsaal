use super::*;
use mdns_sd::{ServiceDaemon, ServiceInfo};

/// Adapters that lead into a tunnel; a phone on the same Wi-Fi is not there.
const TUNNELS: [&str; 14] = [
    "utun", "tun", "tap", "wg", "ppp", "ipsec", "wireguard", "openvpn", "nordlynx", "nordvpn", "proton", "mullvad", "tailscale", "zerotier",
];
/// Networks between this computer and its virtual machines or containers.
const VIRTUAL: [&str; 14] = [
    "bridge", "docker", "br-", "veth", "virbr", "vmnet", "vmenet", "vboxnet", "virtualbox", "vmware", "vethernet", "hyper-v", "wsl", "podman",
];

/// Lowest first: the adapter this computer reaches its network through, then
/// other real ones. `None` for those a phone cannot use.
fn rank(name: &str, default_route: bool) -> Option<u8> {
    let name = name.to_lowercase();
    let is = |kinds: &[&str]| kinds.iter().any(|kind| if kind.len() > 4 { name.contains(kind) } else { name.starts_with(kind) });
    if is(&TUNNELS) || (is(&VIRTUAL) && !default_route) {
        return None;
    }
    // macOS and Linux name real adapters en0, eth0, enp3s0 or wlan0; Windows spells them out.
    let real = ["en", "eth", "wl", "wi-fi", "wifi", "lan"].iter().any(|kind| name.starts_with(kind));
    Some(if default_route { 0 } else if real { 1 } else { 2 })
}

/// The address this computer would use to reach the internet. Nothing is sent.
fn default_route() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|addr| addr.ip())
}

/// Where other devices can reach the server, best first. Networks come and
/// go, so ask again instead of keeping the answer.
pub fn addresses(addr: SocketAddr) -> Vec<String> {
    if !addr.ip().is_unspecified() {
        return vec![format!("http://{addr}")];
    }
    let route = default_route();
    let mut found: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if ip.is_private() => Some((rank(&interface.name, route == Some(ip.into()))?, interface.name, ip)),
            _ => None,
        })
        .collect();
    found.sort();
    let mut urls = Vec::new();
    for (_, _, ip) in found {
        let url = format!("http://{ip}:{}", addr.port());
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    if urls.is_empty() {
        urls.push(format!("http://localhost:{}", addr.port()));
    }
    urls
}

pub(super) fn announce(addr: SocketAddr) -> Result<ServiceDaemon> {
    let host = format!("lichtsaal-{:08x}.local.", rand::random::<u32>());
    // Follows the computer from one network to the next.
    let info = ServiceInfo::new("_lichtsaal._tcp.local.", "Lichtsaal", &host, "", addr.port(), &[("path", "/")][..])?.enable_addr_auto();
    let daemon = ServiceDaemon::new()?;
    daemon.register(info)?;
    Ok(daemon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_get_the_address_of_a_real_adapter() {
        for tunnel in ["utun4", "tun0", "wg0", "NordLynx", "OpenVPN TAP-Windows6", "Tailscale", "ZeroTier One [8056c2e21c]"] {
            assert_eq!((rank(tunnel, true), rank(tunnel, false)), (None, None), "{tunnel}");
        }
        for host in ["docker0", "br-1a2b3c", "vEthernet (WSL)", "VirtualBox Host-Only Network", "VMware Network Adapter VMnet8", "bridge100"] {
            assert_eq!(rank(host, false), None, "{host}");
        }
        // A Hyper-V switch can be the way out, and then it is the right one.
        assert_eq!(rank("vEthernet (External Switch)", true), Some(0));
        for real in ["en0", "eth0", "enp3s0", "wlan0", "wlp2s0", "Ethernet 2", "Wi-Fi", "WLAN"] {
            assert_eq!((rank(real, true), rank(real, false)), (Some(0), Some(1)), "{real}");
        }
        assert_eq!(rank("br0", false), Some(2));
    }
}
