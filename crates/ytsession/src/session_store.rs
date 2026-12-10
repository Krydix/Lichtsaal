//! On-disk session state, byte-compatible with the Node connector.
//!
//! File layout (pretty-printed JSON):
//! ```json
//! { "session": { "label": "...", "updatedAt": 0,
//!                "cookieHeader": { "mode": "aes-256-gcm", "iv": "<b64>", "tag": "<b64>", "value": "<b64>" },
//!                "cookieNames": ["..."] },
//!   "watchEvents": [ ... ] }
//! ```
//! Cipher: AES-256-GCM, key = SHA-256(passphrase as UTF-8), random 12-byte IV,
//! 16-byte tag, no AAD; IV, tag and ciphertext are stored as separate standard
//! base64 strings. `{ "mode": "plain", "value": "..." }` is what Node wrote when
//! no passphrase was configured and is still readable.

use std::path::{Path, PathBuf};

use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const COOKIE_FIELD: &str = "cookieHeader";
const SECRET_FILE_NAME: &str = "youtube-session.secret";

/// Passphrase the session cookie is encrypted with. Deliberately has no `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct Passphrase(String);

impl Passphrase {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    fn cipher(&self) -> Aes256Gcm {
        let key = Sha256::digest(self.0.as_bytes());
        Aes256Gcm::new(&key)
    }
}

impl std::fmt::Debug for Passphrase {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Passphrase(..)")
    }
}

/// `maybeEncrypt` with a passphrase.
pub fn encrypt(passphrase: &Passphrase, plaintext: &str) -> Result<Value> {
    let iv: [u8; 12] = rand::random();
    let mut sealed = passphrase
        .cipher()
        .encrypt(Nonce::from_slice(&iv), plaintext.as_bytes())
        .map_err(|_| anyhow!("Unable to encrypt the YouTube session."))?;
    let tag = sealed.split_off(sealed.len() - 16);
    Ok(json!({
        "mode": "aes-256-gcm",
        "iv": STANDARD.encode(iv),
        "tag": STANDARD.encode(tag),
        "value": STANDARD.encode(sealed),
    }))
}

fn decode_base64(record: &Value, field: &str) -> Result<Vec<u8>> {
    // Node's base64 decoder is lenient about padding and whitespace; accept the same.
    let text: String = record
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("The saved session record is missing its {field}."))?
        .chars()
        .filter(|character| !character.is_whitespace() && *character != '=')
        .collect();
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(text)
        .with_context(|| format!("The saved session {field} is not valid base64."))
}

/// `maybeDecrypt`: returns `None` for a missing record.
pub fn decrypt(
    passphrases: &[Passphrase],
    record: &Value,
) -> Result<Option<(String, Option<Passphrase>)>> {
    if record.is_null() {
        return Ok(None);
    }
    match record.get("mode").and_then(Value::as_str) {
        Some("plain") => {
            let value = record
                .get("value")
                .and_then(Value::as_str)
                .map(str::to_owned);
            return Ok(value.map(|value| (value, None)));
        }
        Some("aes-256-gcm") => {}
        _ => bail!("Unsupported session encryption mode."),
    }
    if passphrases.is_empty() {
        bail!("YT_SYNC_ENCRYPTION_KEY is required to decrypt the saved session.");
    }

    let iv = decode_base64(record, "iv")?;
    let tag = decode_base64(record, "tag")?;
    let mut sealed = decode_base64(record, "value")?;
    if tag.len() != 16 || iv.is_empty() {
        bail!("The saved session record has an unsupported IV or tag length.");
    }
    sealed.extend_from_slice(&tag);

    for passphrase in passphrases {
        let key = Sha256::digest(passphrase.0.as_bytes());
        let plaintext = if iv.len() == 12 {
            Aes256Gcm::new(&key).decrypt(Nonce::from_slice(&iv), sealed.as_slice())
        } else {
            // Node accepts other IV lengths; it never writes them, but stay compatible.
            decrypt_with_long_iv(&key, &iv, &sealed)
        };
        if let Ok(plaintext) = plaintext {
            let text = String::from_utf8_lossy(&plaintext).into_owned();
            return Ok(Some((text, Some(passphrase.clone()))));
        }
    }
    bail!("The saved YouTube session could not be decrypted with the configured key.")
}

fn decrypt_with_long_iv(key: &[u8], iv: &[u8], sealed: &[u8]) -> Result<Vec<u8>, aes_gcm::Error> {
    use aes_gcm::aead::consts::U16;
    use aes_gcm::aes::Aes256;
    if iv.len() != 16 {
        return Err(aes_gcm::Error);
    }
    aes_gcm::AesGcm::<Aes256, U16>::new(GenericArray::from_slice(key)).decrypt(
        GenericArray::from_slice(iv),
        Payload {
            msg: sealed,
            aad: &[],
        },
    )
}

/// In-memory connector state (`connectorState` in the Node code).
#[derive(Default, Clone)]
pub struct StoredState {
    /// The session object with `cookieHeader` held as plaintext. Unknown fields round-trip.
    pub session: Option<Map<String, Value>>,
    pub watch_events: Vec<Value>,
}

impl StoredState {
    pub fn cookie_header(&self) -> Option<&str> {
        self.session
            .as_ref()?
            .get(COOKIE_FIELD)?
            .as_str()
            .filter(|cookie| !cookie.is_empty())
    }
}

pub fn new_session(
    label: &str,
    updated_at: i64,
    cookie_header: &str,
    cookie_names: &[String],
) -> Map<String, Value> {
    let mut session = Map::new();
    session.insert("label".to_owned(), json!(label));
    session.insert("updatedAt".to_owned(), json!(updated_at));
    session.insert(COOKIE_FIELD.to_owned(), json!(cookie_header));
    session.insert("cookieNames".to_owned(), json!(cookie_names));
    session
}

/// Resolves where the state lives and which passphrase protects it.
pub struct SessionStore {
    path: PathBuf,
    /// Candidates tried when decrypting, in priority order.
    candidates: Vec<Passphrase>,
    /// The passphrase new writes use.
    active: std::sync::Mutex<Passphrase>,
    write_lock: tokio::sync::Mutex<()>,
}

impl SessionStore {
    /// `explicit_key` is `YT_SYNC_ENCRYPTION_KEY`. Without it the store falls back to the
    /// gateway's `installationSecret` in `<data_dir>/state.json` (what the Node gateway handed
    /// to the connector) and finally to a secret generated into `<data_dir>/youtube-session.secret`.
    pub async fn open(
        path: PathBuf,
        data_dir: &Path,
        explicit_key: Option<String>,
    ) -> Result<Self> {
        let mut candidates = Vec::new();
        if let Some(key) = explicit_key.filter(|key| !key.is_empty()) {
            candidates.push(Passphrase::new(key));
        }
        if let Some(secret) = read_installation_secret(&data_dir.join("state.json")).await {
            candidates.push(Passphrase::new(secret));
        }
        let secret_file = data_dir.join(SECRET_FILE_NAME);
        match tokio::fs::read_to_string(&secret_file).await {
            Ok(secret) if !secret.trim().is_empty() => {
                candidates.push(Passphrase::new(secret.trim()))
            }
            _ => {}
        }
        if candidates.is_empty() {
            candidates.push(Passphrase::new(generate_secret(&secret_file).await?));
        }
        candidates.dedup();
        let active = std::sync::Mutex::new(candidates[0].clone());
        Ok(Self {
            path,
            candidates,
            active,
            write_lock: tokio::sync::Mutex::new(()),
        })
    }

    #[cfg(test)]
    pub fn with_passphrase(path: PathBuf, passphrase: &str) -> Self {
        let passphrase = Passphrase::new(passphrase);
        Self {
            path,
            candidates: vec![passphrase.clone()],
            active: std::sync::Mutex::new(passphrase),
            write_lock: tokio::sync::Mutex::new(()),
        }
    }

    fn active(&self) -> Passphrase {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// `loadState`: a missing file is an empty state; an unreadable one is logged and ignored.
    pub async fn load(&self) -> StoredState {
        let mut state = StoredState::default();
        let raw = match tokio::fs::read_to_string(&self.path).await {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return state,
            Err(error) => {
                tracing::error!(%error, "Unable to load connector state.");
                return state;
            }
        };
        if let Err(error) = self.parse_into(&raw, &mut state) {
            tracing::error!(error = %error, "Unable to load connector state.");
        }
        state
    }

    fn parse_into(&self, raw: &str, state: &mut StoredState) -> Result<()> {
        let saved: Value = serde_json::from_str(raw)?;
        if let Some(events) = saved.get("watchEvents").and_then(Value::as_array) {
            state.watch_events = events.clone();
        }
        let Some(session) = saved.get("session").and_then(Value::as_object) else {
            return Ok(());
        };
        let mut session = session.clone();
        let record = session.get(COOKIE_FIELD).cloned().unwrap_or(Value::Null);
        let cookie = match decrypt(&self.candidates, &record)? {
            Some((cookie, used)) => {
                if let Some(used) = used {
                    *self
                        .active
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = used;
                }
                Value::String(cookie)
            }
            None => Value::Null,
        };
        session.insert(COOKIE_FIELD.to_owned(), cookie);
        state.session = Some(session);
        Ok(())
    }

    /// Serializes the state exactly like `persistState` (cookie header encrypted in place).
    pub fn serialize(&self, state: &StoredState) -> Result<String> {
        let session = match &state.session {
            Some(session) => {
                let mut record = session.clone();
                let cookie = record
                    .get(COOKIE_FIELD)
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let encrypted = encrypt(&self.active(), cookie)?;
                record.insert(COOKIE_FIELD.to_owned(), encrypted);
                Value::Object(record)
            }
            None => Value::Null,
        };
        Ok(serde_json::to_string_pretty(&json!({
            "session": session,
            "watchEvents": state.watch_events,
        }))?)
    }

    /// Writes the state returned by `snapshot`. The snapshot is taken under the write lock so
    /// concurrent persists can never leave an older state on disk.
    pub async fn persist(&self, snapshot: impl FnOnce() -> StoredState) -> Result<()> {
        let _guard = self.write_lock.lock().await;
        let contents = self.serialize(&snapshot())?;
        if let Some(parent) = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut temporary = self.path.clone().into_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        write_private(&temporary, contents.as_bytes()).await?;
        tokio::fs::rename(&temporary, &self.path).await?;
        Ok(())
    }
}

async fn write_private(path: &Path, contents: &[u8]) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await?;
    file.write_all(contents).await?;
    file.flush().await?;
    Ok(())
}

async fn read_installation_secret(state_file: &Path) -> Option<String> {
    let raw = tokio::fs::read_to_string(state_file).await.ok()?;
    let state: Value = serde_json::from_str(&raw).ok()?;
    state
        .get("installationSecret")?
        .as_str()
        .filter(|secret| !secret.is_empty())
        .map(str::to_owned)
}

async fn generate_secret(secret_file: &Path) -> Result<String> {
    let bytes: [u8; 32] = rand::random();
    let secret: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    if let Some(parent) = secret_file.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    write_private(secret_file, secret.as_bytes())
        .await
        .with_context(|| {
            format!(
                "Unable to store the generated session secret in {}",
                secret_file.display()
            )
        })?;
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ytsession-store-{name}-{}",
            crate::js::random_uuid()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn encrypt_then_decrypt_round_trips() {
        let passphrase = Passphrase::new("correct horse");
        let record = encrypt(&passphrase, "SID=abc; SAPISID=ü").unwrap();
        assert_eq!(record["mode"], "aes-256-gcm");
        assert_eq!(
            STANDARD
                .decode(record["iv"].as_str().unwrap())
                .unwrap()
                .len(),
            12
        );
        assert_eq!(
            STANDARD
                .decode(record["tag"].as_str().unwrap())
                .unwrap()
                .len(),
            16
        );
        assert!(!record.to_string().contains("SAPISID"));

        let (plaintext, used) = decrypt(std::slice::from_ref(&passphrase), &record)
            .unwrap()
            .unwrap();
        assert_eq!(plaintext, "SID=abc; SAPISID=ü");
        assert_eq!(used, Some(passphrase));
    }

    #[test]
    fn wrong_key_tampering_and_unknown_modes_fail() {
        let record = encrypt(&Passphrase::new("right"), "SID=abc").unwrap();
        assert!(decrypt(&[Passphrase::new("wrong")], &record).is_err());
        assert_eq!(
            decrypt(&[], &record).unwrap_err().to_string(),
            "YT_SYNC_ENCRYPTION_KEY is required to decrypt the saved session."
        );

        let mut tampered = record.clone();
        tampered["tag"] = json!(STANDARD.encode([0u8; 16]));
        assert!(decrypt(&[Passphrase::new("right")], &tampered).is_err());

        let unknown = json!({"mode": "rot13", "value": "x"});
        assert_eq!(
            decrypt(&[], &unknown).unwrap_err().to_string(),
            "Unsupported session encryption mode."
        );
    }

    #[test]
    fn plain_records_and_second_candidate_keys_decrypt() {
        let plain = json!({"mode": "plain", "value": "SID=abc"});
        assert_eq!(decrypt(&[], &plain).unwrap().unwrap().0, "SID=abc");
        assert!(decrypt(&[], &Value::Null).unwrap().is_none());

        let record = encrypt(&Passphrase::new("second"), "SID=abc").unwrap();
        let candidates = [Passphrase::new("first"), Passphrase::new("second")];
        let (_, used) = decrypt(&candidates, &record).unwrap().unwrap();
        assert_eq!(used, Some(Passphrase::new("second")));
    }

    #[tokio::test]
    async fn persist_and_load_round_trip_without_leaking_the_cookie() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested/youtube-session.json");
        let store = SessionStore::with_passphrase(path.clone(), "secret");
        let state = StoredState {
            session: Some(new_session(
                "Label",
                42,
                "SID=topsecretvalue",
                &["SID".to_owned()],
            )),
            watch_events: vec![json!({"videoId": "dQw4w9WgXcQ"})],
        };
        store.persist(|| state.clone()).await.unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("topsecretvalue"));
        assert!(raw.starts_with("{\n  \"session\": {\n    \"label\": \"Label\""));

        let loaded = store.load().await;
        assert_eq!(loaded.cookie_header(), Some("SID=topsecretvalue"));
        assert_eq!(loaded.session.unwrap()["updatedAt"], 42);
        assert_eq!(loaded.watch_events.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn key_resolution_prefers_env_then_gateway_secret_then_generated_secret() {
        let dir = temp_dir("keys");
        let path = dir.join("youtube-session.json");

        // Nothing configured: a secret is generated once and reused.
        let first = SessionStore::open(path.clone(), &dir, None).await.unwrap();
        let generated = std::fs::read_to_string(dir.join(SECRET_FILE_NAME)).unwrap();
        assert_eq!(generated.len(), 64);
        let state = StoredState {
            session: Some(new_session("L", 1, "SID=abc", &[])),
            ..Default::default()
        };
        first.persist(|| state.clone()).await.unwrap();

        // A gateway state file appearing later must not lock the user out.
        std::fs::write(
            dir.join("state.json"),
            r#"{"installationSecret":"gateway-secret"}"#,
        )
        .unwrap();
        let second = SessionStore::open(path.clone(), &dir, None).await.unwrap();
        assert_eq!(second.load().await.cookie_header(), Some("SID=abc"));
        assert!(second.active() == Passphrase::new(generated.clone()));

        // An explicit key is used for new writes when nothing else decrypts first.
        let third = SessionStore::open(dir.join("other.json"), &dir, Some("explicit".to_owned()))
            .await
            .unwrap();
        assert!(third.active() == Passphrase::new("explicit"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn corrupt_files_load_as_empty_state() {
        let dir = temp_dir("corrupt");
        let path = dir.join("youtube-session.json");
        std::fs::write(&path, "{not json").unwrap();
        let store = SessionStore::with_passphrase(path, "secret");
        assert!(store.load().await.session.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
