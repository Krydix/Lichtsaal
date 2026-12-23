//! Preferences owned by the native window. No settings path is exposed via HTTP.
use super::*;

fn read(data: &Path) -> anyhow::Result<Value> {
    let read = platform::files::read_private(&data.join("preferences.json"), |bytes| serde_json::from_slice(bytes));
    Ok(read?.unwrap_or_else(|| json!({})))
}

pub(super) fn language() -> String {
    static LANGUAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LANGUAGE.get_or_init(platform::system_language).clone()
}

/// TV mode off keeps phones, other devices and assistants out.
pub(super) fn remote_access(data: &Path) -> bool {
    read(data).map(|v| v["tvMode"] != false).unwrap_or(true)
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
        let remote = (key == "tvMode").then(|| value != false);
        data[key] = value;
        platform::files::write_private(&self.library.data.join("preferences.json"), &serde_json::to_vec_pretty(&data)?)?;
        if let Some(open) = remote {
            self.access.set(open);
        }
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
