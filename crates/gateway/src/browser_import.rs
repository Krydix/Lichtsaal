//! Reads the YouTube sign-in from a browser that is already installed, so
//! connecting the account needs no separate sign-in window.
//!
//! Only cookies for youtube.com and google.com are read. They stay on this
//! computer: they go to the local YouTube session store and to a private
//! cookie file used for stream lookups.

use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::browser::is_session_cookie_domain;

/// Cookies that only exist while signed in.
const LOGIN_COOKIES: [&str; 3] = ["SAPISID", "__Secure-3PAPISID", "LOGIN_INFO"];
/// Seconds between 1601-01-01 (Chrome's epoch) and 1970-01-01.
const CHROME_EPOCH_OFFSET: i64 = 11_644_473_600;

struct Browser {
    id: &'static str,
    name: &'static str,
    /// Folder under `~/Library/Application Support`. Firefox is found on every system.
    folder: &'static str,
    /// Keychain entry holding the cookie key; `None` for Firefox, which stores cookies in the clear.
    keychain: Option<(&'static str, &'static str)>,
}

const BROWSERS: [Browser; 4] = [
    Browser { id: "firefox", name: "Firefox", folder: "", keychain: None },
    Browser { id: "chrome", name: "Chrome", folder: "Google/Chrome", keychain: Some(("Chrome Safe Storage", "Chrome")) },
    Browser { id: "brave", name: "Brave", folder: "BraveSoftware/Brave-Browser", keychain: Some(("Brave Safe Storage", "Brave")) },
    Browser { id: "edge", name: "Edge", folder: "Microsoft Edge", keychain: Some(("Microsoft Edge Safe Storage", "Microsoft Edge")) },
];

impl Browser {
    /// Cookie stores of every profile. Chrome and its relatives protect their
    /// cookies differently on each system, and Windows ties them to the browser
    /// itself. They are only read on a Mac; elsewhere the separate sign-in
    /// window does the same job.
    fn stores(&self) -> Vec<PathBuf> {
        let firefox = self.keychain.is_none();
        let roots = if firefox {
            platform::firefox_profiles()
        } else if cfg!(target_os = "macos") {
            platform::data_base().map(|base| base.join(self.folder)).into_iter().collect()
        } else {
            Vec::new()
        };
        roots.iter().flat_map(|root| cookie_stores(root, firefox)).collect()
    }
}

/// Cookie stores of every profile of a browser.
fn cookie_stores(root: &Path, firefox: bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            if firefox {
                return Some(dir.join("cookies.sqlite")).filter(|path| path.is_file());
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != "Default" && !name.starts_with("Profile ") {
                return None;
            }
            [dir.join("Cookies"), dir.join("Network/Cookies")].into_iter().find(|path| path.is_file())
        })
        .collect()
}

/// Browsers on this computer that have a cookie store, as `[{id, name}]`.
pub fn installed() -> Vec<Value> {
    BROWSERS
        .iter()
        .filter(|browser| !browser.stores().is_empty())
        .map(|browser| json!({ "id": browser.id, "name": browser.name }))
        .collect()
}

/// Opens a copy of the store, because the browser keeps the original locked while it runs.
fn open_copy(store: &Path) -> Result<(tempfile::TempDir, rusqlite::Connection)> {
    let dir = tempfile::tempdir()?;
    let copy = dir.path().join("cookies.db");
    std::fs::copy(store, &copy).context("Unable to read the browser's cookie store.")?;
    let wal = PathBuf::from(format!("{}-wal", store.display()));
    if wal.is_file() {
        let _ = std::fs::copy(wal, dir.path().join("cookies.db-wal"));
    }
    let connection = rusqlite::Connection::open(&copy).context("Unable to open the browser's cookie store.")?;
    Ok((dir, connection))
}

fn cookie(name: String, value: String, domain: String, path: String, expires: i64, secure: bool, http_only: bool) -> Value {
    json!({ "name": name, "value": value, "domain": domain, "path": path, "expires": expires.max(0), "secure": secure, "httpOnly": http_only })
}

fn read_firefox(store: &Path) -> Result<Vec<Value>> {
    let (_dir, connection) = open_copy(store)?;
    let mut statement = connection.prepare("SELECT name, value, host, path, expiry, isSecure, isHttpOnly FROM moz_cookies")?;
    let rows = statement.query_map([], |row| {
        let expiry: i64 = row.get(4)?;
        // Newer Firefox versions store milliseconds.
        let expiry = if expiry > 100_000_000_000 { expiry / 1000 } else { expiry };
        Ok((row.get::<_, String>(2)?, cookie(row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, expiry, row.get::<_, i64>(5)? != 0, row.get::<_, i64>(6)? != 0)))
    })?;
    Ok(rows.flatten().filter(|(host, _)| is_session_cookie_domain(host.trim_start_matches('.'))).map(|(_, cookie)| cookie).collect())
}

/// Chrome's cookie key on macOS, derived from the Keychain password.
fn chrome_key(password: &str) -> [u8; 16] {
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password.as_bytes(), b"saltysalt", 1003, &mut key);
    key
}

fn decrypt_chrome(encrypted: &[u8], key: &[u8; 16], strip_host_hash: bool) -> Option<String> {
    let data = encrypted.strip_prefix(b"v10")?;
    let mut buffer = data.to_vec();
    let plain = cbc::Decryptor::<aes::Aes128>::new(key.into(), &[b' '; 16].into()).decrypt_padded_mut::<Pkcs7>(&mut buffer).ok()?;
    // Since store version 24 the value is preceded by a hash of the host.
    let plain = if strip_host_hash { plain.get(32..)? } else { plain };
    String::from_utf8(plain.to_vec()).ok()
}

fn read_chrome(store: &Path, key: &[u8; 16]) -> Result<Vec<Value>> {
    let (_dir, connection) = open_copy(store)?;
    let version: i64 = connection
        .query_row("SELECT value FROM meta WHERE key = 'version'", [], |row| row.get::<_, String>(0))
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut statement = connection.prepare("SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly FROM cookies")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Vec<u8>>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, i64>(6)? != 0,
            row.get::<_, i64>(7)? != 0,
        ))
    })?;
    let mut cookies = Vec::new();
    for (host, name, value, encrypted, path, expires_utc, secure, http_only) in rows.flatten() {
        if !is_session_cookie_domain(host.trim_start_matches('.')) {
            continue;
        }
        let value = if value.is_empty() && !encrypted.is_empty() {
            match decrypt_chrome(&encrypted, key, version >= 24) {
                Some(value) => value,
                None => continue,
            }
        } else {
            value
        };
        let expires = if expires_utc == 0 { 0 } else { expires_utc / 1_000_000 - CHROME_EPOCH_OFFSET };
        cookies.push(cookie(name, value, host, path, expires, secure, http_only));
    }
    Ok(cookies)
}

fn signed_in(cookies: &[Value]) -> bool {
    cookies.iter().any(|cookie| cookie["name"].as_str().is_some_and(|name| LOGIN_COOKIES.contains(&name)) && cookie["value"].as_str().is_some_and(|value| !value.is_empty()))
}

/// The signed-in cookies of the most recently used profile that has any.
fn best_profile(stores: Vec<PathBuf>, read: impl Fn(&Path) -> Result<Vec<Value>>, browser: &str) -> Result<Vec<Value>> {
    let mut stores: Vec<(SystemTime, PathBuf)> =
        stores.into_iter().map(|path| (std::fs::metadata(&path).and_then(|meta| meta.modified()).unwrap_or(SystemTime::UNIX_EPOCH), path)).collect();
    stores.sort_by(|a, b| b.0.cmp(&a.0));
    let mut failure = None;
    for (_, store) in stores {
        match read(&store) {
            Ok(cookies) if signed_in(&cookies) => return Ok(cookies),
            Ok(_) => {}
            Err(error) => failure = Some(error),
        }
    }
    match failure {
        Some(error) => Err(error),
        None => bail!("You are not signed in to YouTube in {browser}. Sign in at youtube.com there, then try again."),
    }
}

/// Asks the Keychain for the browser's cookie key. macOS shows its own prompt
/// and the user decides there.
fn keychain_password(service: &str, account: &str, browser: &str) -> Result<String> {
    let mut child = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-w", "-s", service, "-a", account])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("Unable to ask the Keychain.")?;
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            bail!("macOS is still waiting for you to allow access to the {browser} cookie key. Allow it in the Keychain prompt, then try again.");
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let output = child.wait_with_output()?;
    let password = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() || password.is_empty() {
        bail!("macOS did not release the {browser} cookie key. Choose Allow in the Keychain prompt, or use another browser.");
    }
    Ok(password)
}

fn read_blocking(id: &str) -> Result<Vec<Value>> {
    let browser = BROWSERS.iter().find(|browser| browser.id == id).ok_or_else(|| anyhow!("Unknown browser."))?;
    let stores = browser.stores();
    if stores.is_empty() {
        bail!("{} has no cookie store on this computer.", browser.name);
    }
    match browser.keychain {
        None => best_profile(stores, read_firefox, browser.name),
        Some((service, account)) => {
            let key = chrome_key(&keychain_password(service, account, browser.name)?);
            best_profile(stores, |store| read_chrome(store, &key), browser.name)
        }
    }
}

/// Reads the YouTube and Google cookies of `browser` (an id from [`installed`]).
pub async fn read(browser: &str) -> Result<Vec<Value>> {
    let id = browser.to_string();
    tokio::task::spawn_blocking(move || read_blocking(&id)).await.map_err(|_| anyhow!("Reading the browser session failed."))?
}

/// Netscape cookie file text for yt-dlp.
pub fn netscape(cookies: &[Value]) -> String {
    let mut out = String::from("# Netscape HTTP Cookie File\n");
    for cookie in cookies {
        let (Some(name), Some(value), Some(domain)) = (cookie["name"].as_str(), cookie["value"].as_str(), cookie["domain"].as_str()) else { continue };
        if name.is_empty() || [name, value, domain].iter().any(|text| text.contains(['\t', '\n', '\r'])) {
            continue;
        }
        let flag = |on: bool| if on { "TRUE" } else { "FALSE" };
        let prefix = if cookie["httpOnly"].as_bool().unwrap_or(false) { "#HttpOnly_" } else { "" };
        let expires = cookie["expires"].as_f64().unwrap_or(0.0).max(0.0) as i64;
        out.push_str(&format!(
            "{prefix}{domain}\t{}\t{}\t{}\t{expires}\t{name}\t{value}\n",
            flag(domain.starts_with('.')),
            cookie["path"].as_str().unwrap_or("/"),
            flag(cookie["secure"].as_bool().unwrap_or(false)),
        ));
    }
    out
}

/// Writes the cookie file readable by this user only.
pub fn write_cookie_file(path: &Path, cookies: &[Value]) -> Result<()> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    let mut file = platform::private_file().open(path)?;
    file.write_all(netscape(cookies).as_bytes())?;
    Ok(())
}

/// Cookies for youtube.com from a stored `Cookie` header (`a=1; b=2`).
pub fn cookies_from_header(header: &str) -> Vec<Value> {
    let expires = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|now| now.as_secs() as i64).unwrap_or(0) + 365 * 24 * 60 * 60;
    header
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, value)| cookie(name.to_string(), value.to_string(), ".youtube.com".into(), "/".into(), expires, true, false))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncryptMut;

    fn firefox_store(dir: &Path, rows: &[(&str, &str, &str, i64)]) -> PathBuf {
        let path = dir.join("cookies.sqlite");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE moz_cookies (name TEXT, value TEXT, host TEXT, path TEXT, expiry INTEGER, isSecure INTEGER, isHttpOnly INTEGER)").unwrap();
        for (name, value, host, expiry) in rows {
            db.execute("INSERT INTO moz_cookies VALUES (?1, ?2, ?3, '/', ?4, 1, 1)", rusqlite::params![name, value, host, expiry]).unwrap();
        }
        path
    }

    #[test]
    fn firefox_cookies_are_read_and_limited_to_youtube_and_google() {
        let dir = tempfile::tempdir().unwrap();
        let store = firefox_store(
            dir.path(),
            &[("SAPISID", "abc", ".youtube.com", 1_900_000_000), ("PREF", "x", ".google.com", 1_900_000_000_000), ("secret", "no", ".example.com", 1), ("x", "no", "notyoutube.com", 1)],
        );
        let cookies = read_firefox(&store).unwrap();
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0]["name"], "SAPISID");
        assert_eq!(cookies[1]["expires"], 1_900_000_000i64);
        assert!(signed_in(&cookies));
    }

    #[test]
    fn a_signed_out_profile_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = firefox_store(dir.path(), &[("PREF", "x", ".youtube.com", 1_900_000_000)]);
        let error = best_profile(vec![store], read_firefox, "Firefox").unwrap_err().to_string();
        assert!(error.contains("not signed in"), "{error}");
    }

    #[test]
    fn chrome_cookies_are_decrypted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Cookies");
        let key = chrome_key("fixture-password");
        let encrypt = |plain: &[u8]| {
            let mut out = b"v10".to_vec();
            out.extend(cbc::Encryptor::<aes::Aes128>::new((&key).into(), &[b' '; 16].into()).encrypt_padded_vec_mut::<Pkcs7>(plain));
            out
        };
        let mut hashed = vec![7u8; 32];
        hashed.extend_from_slice(b"login-value");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE meta (key TEXT, value TEXT); INSERT INTO meta VALUES ('version', '24');
             CREATE TABLE cookies (host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT, expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER)",
        )
        .unwrap();
        let expires = (1_900_000_000i64 + CHROME_EPOCH_OFFSET) * 1_000_000;
        db.execute("INSERT INTO cookies VALUES ('.youtube.com', 'LOGIN_INFO', '', ?1, '/', ?2, 1, 1)", rusqlite::params![encrypt(&hashed), expires]).unwrap();
        db.execute("INSERT INTO cookies VALUES ('.bank.example', 'sid', '', ?1, '/', 0, 1, 1)", rusqlite::params![encrypt(&hashed)]).unwrap();
        drop(db);

        let cookies = read_chrome(&path, &key).unwrap();
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0]["value"], "login-value");
        assert_eq!(cookies[0]["expires"], 1_900_000_000i64);
        // A wrong key yields nothing rather than garbage.
        assert!(read_chrome(&path, &chrome_key("wrong")).unwrap().is_empty());
    }

    #[test]
    fn a_stored_header_becomes_youtube_cookies() {
        let cookies = cookies_from_header("SID=a=b; PREF=x;  ; =y");
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0]["value"], "a=b");
        assert_eq!(cookies[1]["domain"], ".youtube.com");
    }

    #[test]
    fn cookie_file_is_private_and_well_formed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cookies.txt");
        let cookies = vec![
            cookie("SID".into(), "v".into(), ".youtube.com".into(), "/".into(), 5, true, true),
            cookie("bad".into(), "a\tb".into(), ".youtube.com".into(), "/".into(), 5, true, false),
        ];
        write_cookie_file(&path, &cookies).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "# Netscape HTTP Cookie File\n#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t5\tSID\tv\n");
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        #[cfg(unix)]
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
