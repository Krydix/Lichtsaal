//! Preferences owned by the native window. No settings path is exposed via HTTP.
use super::*;
use std::io::Write;

fn read(data: &Path) -> anyhow::Result<Value> {
    match std::fs::read(data.join("preferences.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn language() -> String {
    static LANGUAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LANGUAGE.get_or_init(system_language).clone()
}

fn system_language() -> String {
    #[cfg(target_os = "macos")]
    if let Ok(out) = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
    {
        let locale = String::from_utf8_lossy(&out.stdout);
        if let Some(first) = locale
            .split('"')
            .nth(1)
            .filter(|s| s.len() <= 16 && s.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-'))
        {
            return first.to_string();
        }
    }
    "en-US".into()
}

pub(super) fn configure(data: &Path, config: &mut MediaConfig) {
    let v = read(data).unwrap_or_default();
    if let Some(hours @ (1 | 6 | 24 | 72)) = v["seedHours"].as_u64() {
        config.seed_duration = std::time::Duration::from_secs(hours * 3600);
    }
    if let Some(gib @ (2 | 5 | 10 | 25 | 50)) = v["reserve"].as_u64() {
        config.min_free_bytes = gib << 30;
    }
    config.tmdb_language = match v["language"].as_str() {
        Some(l @ ("en-US" | "de-DE" | "fr-FR" | "es-ES" | "it-IT" | "ja-JP")) => l.into(),
        _ => language(),
    };
}

impl DesktopApi {
    pub fn preferences(&self) -> Value {
        read(&self.library.data).unwrap_or_default()
    }

    pub fn preference(&self, key: &str, value: Value) -> Result<()> {
        let mut data = read(&self.library.data)?;
        anyhow::ensure!(data.is_object(), "Could not read settings");
        data[key] = value;
        let mut file = tempfile::NamedTempFile::new_in(&self.library.data)?;
        file.write_all(&serde_json::to_vec_pretty(&data)?)?;
        file.persist(self.library.data.join("preferences.json"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_preferences_are_bounded_and_never_seed_indefinitely() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let mut config = MediaConfig::defaults(data.into(), data.join("media"));
        for (hours, expected) in [(0, 24), (6, 6)] {
            std::fs::write(
                data.join("preferences.json"),
                json!({"seedHours":hours,"reserve":10,"language":"fr-FR"}).to_string(),
            )
            .unwrap();
            configure(data, &mut config);
            assert_eq!(config.seed_duration.as_secs(), expected * 3600);
            assert_eq!(config.min_free_bytes, 10 << 30);
            assert_eq!(config.tmdb_language, "fr-FR");
        }
    }
}
