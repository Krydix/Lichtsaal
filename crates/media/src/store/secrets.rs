//! Encryption at rest for secrets kept in SQLite: the TMDB token, indexer API
//! keys, candidate links/download URLs and torrent metainfo.

use std::{
    fs,
    io::Write,
    path::Path,
};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};

use crate::error::{AppError, AppResult};

pub(crate) const ENCRYPTED_VALUE_PREFIX: &str = "enc:v1:";
const NONCE_LEN: usize = 24;

pub(crate) struct SecretBox {
    cipher: XChaCha20Poly1305,
}

impl SecretBox {
    /// Loads the 32-byte key stored next to the database, creating it with
    /// mode 0600 on Unix or user-bound DPAPI on Windows.
    pub(crate) fn open(key_path: &Path) -> AppResult<Self> {
        let key = load_or_create_key(key_path)?;
        Ok(Self { cipher: XChaCha20Poly1305::new_from_slice(&key).map_err(|_| AppError::invalid("create secret cipher"))? })
    }

    /// Encrypts `value`, binding it to `purpose` so a ciphertext cannot be
    /// replayed into a different column. Empty values stay empty.
    pub(crate) fn seal(&self, purpose: &str, value: &[u8]) -> AppResult<String> {
        if value.is_empty() {
            return Ok(String::new());
        }
        let mut nonce = [0u8; NONCE_LEN];
        rand::fill(&mut nonce);
        let sealed = self
            .cipher
            .encrypt(XNonce::from_slice(&nonce), Payload { msg: value, aad: purpose.as_bytes() })
            .map_err(|_| AppError::invalid("encrypt secret"))?;
        let mut combined = nonce.to_vec();
        combined.extend_from_slice(&sealed);
        Ok(format!("{ENCRYPTED_VALUE_PREFIX}{}", URL_SAFE_NO_PAD.encode(combined)))
    }

    pub(crate) fn seal_str(&self, purpose: &str, value: &str) -> AppResult<String> {
        self.seal(purpose, value.as_bytes())
    }

    pub(crate) fn open_value(&self, purpose: &str, value: &str) -> AppResult<Vec<u8>> {
        if value.is_empty() {
            return Ok(Vec::new());
        }
        let Some(encoded) = value.strip_prefix(ENCRYPTED_VALUE_PREFIX) else {
            return Err(AppError::invalid("stored secret is malformed"));
        };
        let sealed = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| AppError::invalid("stored secret is malformed"))?;
        if sealed.len() < NONCE_LEN {
            return Err(AppError::invalid("stored secret is malformed"));
        }
        let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
        self.cipher
            .decrypt(XNonce::from_slice(nonce), Payload { msg: ciphertext, aad: purpose.as_bytes() })
            .map_err(|_| AppError::invalid("stored secret could not be decrypted"))
    }

    pub(crate) fn open_str(&self, purpose: &str, value: &str) -> AppResult<String> {
        String::from_utf8(self.open_value(purpose, value)?).map_err(|_| AppError::invalid("stored secret is malformed"))
    }
}

fn load_or_create_key(path: &Path) -> AppResult<Vec<u8>> {
    match fs::read(path) {
        Ok(key) => {
            #[cfg(windows)]
            let key = platform::dpapi::unprotect(&key)
                .map_err(|error| AppError::Invalid(format!("unlock media key: {error}")))?;
            if key.len() != 32 {
                return Err(AppError::invalid("secret key file must contain exactly 32 bytes"));
            }
            #[cfg(unix)]
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .map_err(|error| AppError::Invalid(format!("secure secret key file: {error}")))?;
            Ok(key)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut key = [0u8; 32];
            rand::fill(&mut key);
            #[cfg(windows)]
            let stored = platform::dpapi::protect(&key)
                .map_err(|error| AppError::Invalid(format!("protect media key: {error}")))?;
            #[cfg(not(windows))]
            let stored = key;
            match platform::private_file().open(path) {
                Ok(mut file) => {
                    if let Err(error) = file.write_all(&stored).and_then(|_| file.sync_all()) {
                        let _ = fs::remove_file(path);
                        return Err(AppError::Invalid(format!("write secret key file: {error}")));
                    }
                    Ok(key.to_vec())
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => load_or_create_key(path),
                Err(error) => Err(AppError::Invalid(format!("create secret key file: {error}"))),
            }
        }
        Err(error) => Err(AppError::Invalid(format!("read secret key file: {error}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_round_trip_and_are_bound_to_their_purpose() {
        let directory = tempfile::tempdir().unwrap();
        let key_path = directory.path().join("media.db.key");
        let secrets = SecretBox::open(&key_path).unwrap();
        let sealed = secrets.seal_str("setting:a", "token-value").unwrap();
        assert!(sealed.starts_with(ENCRYPTED_VALUE_PREFIX) && !sealed.contains("token-value"));
        assert_eq!(secrets.open_str("setting:a", &sealed).unwrap(), "token-value");
        assert!(secrets.open_str("setting:b", &sealed).is_err());
        assert!(secrets.open_str("setting:a", "plain").is_err());
        assert_eq!(secrets.seal_str("setting:a", "").unwrap(), "");

        // A second process reads the same key and can decrypt.
        let reopened = SecretBox::open(&key_path).unwrap();
        assert_eq!(reopened.open_str("setting:a", &sealed).unwrap(), "token-value");
        #[cfg(unix)]
        assert_eq!(fs::metadata(&key_path).unwrap().permissions().mode() & 0o777, 0o600);

        fs::write(directory.path().join("short.key"), b"short").unwrap();
        assert!(SecretBox::open(&directory.path().join("short.key")).is_err());
    }
}
