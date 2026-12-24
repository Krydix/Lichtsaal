//! Where the isolated sign-in browser listens for its owner.
//!
//! Without a configured port the browser picks a free one and writes it to
//! its own profile, so another program's debugging port is never used.

use std::{fs, io, path::Path};

const PORT_FILE: &str = "DevToolsActivePort";

/// A DevTools endpoint on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub port: u16,
    /// The socket path the browser announced, when it picked the port.
    path: Option<String>,
}

impl Endpoint {
    /// The configured port, or for port 0 the one the browser announced.
    pub fn find(configured: u16, profile: &Path) -> Option<Self> {
        if configured != 0 {
            return Some(Self { port: configured, path: None });
        }
        let text = fs::read_to_string(profile.join(PORT_FILE)).ok()?;
        let mut lines = text.lines();
        let port = lines.next()?.trim().parse().ok().filter(|port| *port != 0)?;
        let path = lines.next()?.trim();
        path.starts_with("/devtools/browser/").then(|| Self { port, path: Some(path.to_owned()) })
    }

    /// Whether a program that answers on the port is the browser that
    /// announced it. The file outlives a crash, and the port can be reused.
    pub fn is_browser(&self, socket_url: &str) -> bool {
        self.path.as_deref().is_none_or(|path| socket_url.ends_with(path))
    }

    /// Forgets the port of an earlier run before the browser starts again.
    pub fn forget(profile: &Path) -> io::Result<()> {
        match fs::remove_file(profile.join(PORT_FILE)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announced_port_belongs_to_one_browser() {
        let profile = tempfile::tempdir().unwrap();
        assert_eq!(Endpoint::find(9333, profile.path()).unwrap().port, 9333);
        assert!(Endpoint::find(0, profile.path()).is_none());
        fs::write(profile.path().join(PORT_FILE), "40123\n/devtools/browser/abc").unwrap();
        let found = Endpoint::find(0, profile.path()).unwrap();
        assert_eq!(found.port, 40123);
        assert!(found.is_browser("ws://127.0.0.1:40123/devtools/browser/abc"));
        assert!(!found.is_browser("ws://127.0.0.1:40123/devtools/browser/other"));
        fs::write(profile.path().join(PORT_FILE), "40123").unwrap();
        assert!(Endpoint::find(0, profile.path()).is_none(), "still being written");
        Endpoint::forget(profile.path()).unwrap();
        Endpoint::forget(profile.path()).unwrap();
    }
}
