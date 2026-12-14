use super::*;
use mdns_sd::{ServiceDaemon, ServiceInfo};

pub fn addresses(addr: SocketAddr) -> Vec<String> {
    if !addr.ip().is_unspecified() {
        return vec![format!("http://{addr}")];
    }
    let mut interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    interfaces.sort_by_key(|i| (!i.name.starts_with("en"), i.name.clone()));
    let mut urls = Vec::new();
    for interface in interfaces {
        if let IpAddr::V4(ip) = interface.ip()
            && ip.is_private()
            && !["utun", "tun", "tap", "wg", "bridge", "docker"]
                .iter()
                .any(|prefix| interface.name.starts_with(prefix))
        {
            let url = format!("http://{ip}:{}", addr.port());
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
    }
    if urls.is_empty() {
        urls.push(format!("http://localhost:{}", addr.port()));
    }
    urls
}

pub(super) fn announce(addr: SocketAddr) -> Result<ServiceDaemon> {
    let ips = addresses(addr)
        .into_iter()
        .filter_map(|s| s.trim_start_matches("http://").parse::<SocketAddr>().ok())
        .filter_map(|s| match s.ip() {
            IpAddr::V4(ip) if ip.is_private() => Some(ip.to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(",");
    anyhow::ensure!(!ips.is_empty(), "No local network");
    let host = format!("lichtsaal-{:08x}.local.", rand::random::<u32>());
    let info = ServiceInfo::new(
        "_lichtsaal._tcp.local.",
        "Lichtsaal",
        &host,
        ips.as_str(),
        addr.port(),
        &[("path", "/")][..],
    )?;
    let daemon = ServiceDaemon::new()?;
    daemon.register(info)?;
    Ok(daemon)
}
