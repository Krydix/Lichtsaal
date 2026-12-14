use super::Stored;
use anyhow::Result;
use std::{io::Write, path::Path};

#[cfg(all(target_os = "macos", not(test)))]
mod vault {
    use super::*;
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};
    use sha2::{Digest, Sha256};
    const SERVICE: &str = "Lichtsaal Download VPN";
    pub const MARKER: &[u8] = br#"{"keychain":true}"#;

    fn account(path: &Path) -> Result<String> {
        Ok(format!(
            "{:x}",
            Sha256::digest(path.parent().unwrap().canonicalize()?.as_os_str().as_encoded_bytes())
        ))
    }
    pub fn get(path: &Path) -> Result<Vec<u8>> {
        Ok(get_generic_password(SERVICE, &account(path)?)?)
    }
    pub fn put(path: &Path, data: &[u8]) -> Result<()> {
        Ok(set_generic_password(SERVICE, &account(path)?, data)?)
    }
    pub fn remove(path: &Path) -> Result<()> {
        if let Err(e) = delete_generic_password(SERVICE, &account(path)?) {
            if e.code() != -25300 {
                return Err(e.into());
            } // errSecItemNotFound
        }
        Ok(())
    }
}

pub(super) fn load(path: &Path) -> Result<Option<Stored>> {
    let data = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[cfg(all(target_os = "macos", not(test)))]
    if data == vault::MARKER {
        return Ok(Some(serde_json::from_slice(&vault::get(path)?)?));
    }
    #[cfg(windows)]
    let data = platform::dpapi::unprotect(&data)?;
    let stored = serde_json::from_slice(&data)?;
    // Replace a legacy file only once Keychain has accepted the credential.
    #[cfg(all(target_os = "macos", not(test)))]
    save(path, Some(&stored))?;
    Ok(Some(stored))
}

pub(super) fn save(path: &Path, stored: Option<&Stored>) -> Result<()> {
    if let Some(stored) = stored {
        let data = serde_json::to_vec(stored)?;
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        #[cfg(all(target_os = "macos", not(test)))]
        let data = {
            vault::put(path, &data)?;
            vault::MARKER
        };
        #[cfg(windows)]
        let data = platform::dpapi::protect(&data)?;
        file.write_all(data.as_ref())?;
        file.persist(path)?;
    } else {
        #[cfg(all(target_os = "macos", not(test)))]
        vault::remove(path)?;
        if let Err(e) = std::fs::remove_file(path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e.into());
            }
        }
    }
    Ok(())
}
