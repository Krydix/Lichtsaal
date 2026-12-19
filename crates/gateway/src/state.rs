//! Persistent product state. The on-disk format is the Node server's
//! `state.json` (pretty-printed, two-space indent, owner-only permissions).

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::jsutil::hex;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KodiConfig {
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
}

impl Default for KodiConfig {
    fn default() -> Self {
        Self { address: "http://127.0.0.1:8080/jsonrpc".into(), username: "kodi".into(), password: String::new() }
    }
}

impl KodiConfig {
    pub fn has_credentials(&self) -> bool {
        !self.username.is_empty() || !self.password.is_empty()
    }

    /// The client-visible view. The password never leaves the server.
    pub fn public(&self) -> Value {
        json!({
            "address": self.address,
            "username": self.username,
            "passwordConfigured": !self.password.is_empty(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    #[serde(default = "yes")]
    pub paused: bool,
    #[serde(default)]
    pub buffering: bool,
    #[serde(default, with = "js_f64")]
    pub current_time: f64,
    #[serde(default, with = "js_f64")]
    pub duration: f64,
    #[serde(default = "default_volume", with = "js_f64")]
    pub volume: f64,
    /// Absent until the first poll, then null or the last error message.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub error: Option<Option<String>>,
}

/// Distinguish an explicit null (`Some(None)`) from an absent key (`None`).
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(Some(value.as_str().map(str::to_string)))
}

fn yes() -> bool {
    true
}

fn default_volume() -> f64 {
    50.0
}

impl Default for Playback {
    fn default() -> Self {
        Self { paused: true, buffering: false, current_time: 0.0, duration: 0.0, volume: 50.0, error: None }
    }
}

/// Floats that serialize like `JSON.stringify` (integral values as integers)
/// and tolerate null on input.
mod js_f64 {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    pub fn serialize<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        crate::jsutil::num(*value).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(crate::jsutil::js_number_or_zero(Some(&value)))
    }
}

/// Which player the gateway drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerChoice {
    /// The built-in player (`crate::local::LocalPlayer`).
    Builtin,
    Kodi,
}

impl PlayerChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Kodi => "kodi",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "builtin" => Some(Self::Builtin),
            "kodi" => Some(Self::Kodi),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub installation_secret: String,
    pub kodi: KodiConfig,
    pub queue: Vec<Value>,
    pub now_playing: Option<Value>,
    pub sponsor_segments: Vec<Value>,
    pub playback: Playback,
    /// The `"player"` key: `"builtin"` or `"kodi"`. None until a choice is
    /// saved, which means the built-in player when the host provides one.
    pub player: Option<PlayerChoice>,
    /// The `"kodiConfigured"` key: true once Kodi settings were saved. Only a
    /// configured Kodi can be chosen as the player.
    pub kodi_configured: bool,
    /// Unknown top-level keys are preserved across load/save.
    pub extra: Map<String, Value>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            installation_secret: hex(&rand::random::<[u8; 32]>()),
            kodi: KodiConfig::default(),
            queue: Vec::new(),
            now_playing: None,
            sponsor_segments: Vec::new(),
            playback: Playback::default(),
            player: None,
            kodi_configured: false,
            extra: Map::new(),
        }
    }
}

const KNOWN_KEYS: [&str; 8] =
    ["installationSecret", "kodi", "queue", "nowPlaying", "sponsorSegments", "playback", "player", "kodiConfigured"];

impl AppState {
    /// Shallow-merge a parsed state file over the defaults, like the Node
    /// server's `{ ...state, ...JSON.parse(file) }`. Fields with an unusable
    /// shape keep their defaults instead of failing the whole load.
    pub fn merge(mut self, file: Value) -> Self {
        let Value::Object(mut object) = file else { return self };
        if let Some(Value::String(secret)) = object.remove("installationSecret")
            && !secret.is_empty()
        {
            self.installation_secret = secret;
        }
        if let Some(value) = object.remove("kodi")
            && let Ok(kodi) = serde_json::from_value::<KodiConfig>(value)
        {
            self.kodi = kodi;
        }
        if let Some(Value::Array(queue)) = object.remove("queue") {
            self.queue = queue.into_iter().filter(Value::is_object).collect();
        }
        if let Some(value) = object.remove("nowPlaying") {
            self.now_playing = value.is_object().then_some(value);
        }
        if let Some(Value::Array(segments)) = object.remove("sponsorSegments") {
            self.sponsor_segments = segments;
        }
        if let Some(value) = object.remove("playback")
            && let Ok(playback) = serde_json::from_value::<Playback>(value)
        {
            self.playback = playback;
        }
        if let Some(value) = object.remove("player") {
            self.player = value.as_str().and_then(PlayerChoice::parse);
        }
        // Files from before the flag count Kodi as configured once its
        // settings differ from the defaults.
        self.kodi_configured = match object.remove("kodiConfigured") {
            Some(Value::Bool(configured)) => configured,
            _ => self.kodi != KodiConfig::default(),
        };
        self.extra = object;
        self
    }

    pub fn to_file_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("installationSecret".into(), json!(self.installation_secret));
        object.insert("kodi".into(), json!(self.kodi));
        object.insert("queue".into(), json!(self.queue));
        object.insert("nowPlaying".into(), json!(self.now_playing));
        object.insert("sponsorSegments".into(), json!(self.sponsor_segments));
        object.insert("playback".into(), json!(self.playback));
        if let Some(player) = self.player {
            object.insert("player".into(), json!(player.as_str()));
        }
        // Only written where the settings alone would say otherwise.
        if self.kodi_configured != (self.kodi != KodiConfig::default()) {
            object.insert("kodiConfigured".into(), json!(self.kodi_configured));
        }
        for (key, value) in &self.extra {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                object.insert(key.clone(), value.clone());
            }
        }
        Value::Object(object)
    }

    /// What clients see. Never includes the Kodi password or the
    /// installation secret.
    pub fn snapshot(&self) -> Value {
        json!({
            "kodi": self.kodi.public(),
            "queue": self.queue,
            "nowPlaying": self.now_playing,
            "sponsorSegments": self.sponsor_segments,
            "youtubeProgress": self.extra.get("youtubeProgress").and_then(Value::as_object),
            "playback": self.playback,
        })
    }

    pub fn playback_value(&self) -> Value {
        json!(self.playback)
    }
}

pub fn state_file(data_dir: &Path) -> PathBuf {
    data_dir.join("state.json")
}

/// Load `state.json`. A missing file yields defaults; an unreadable or
/// corrupt one is logged and also yields defaults (as in the Node server).
pub async fn load(data_dir: &Path) -> AppState {
    let path = state_file(data_dir);
    let defaults = AppState::default();
    match tokio::fs::read(&path).await {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => defaults.merge(value),
            Err(error) => {
                tracing::error!(path = %path.display(), %error, "Unable to restore product state");
                defaults
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => defaults,
        Err(error) => {
            tracing::error!(path = %path.display(), %error, "Unable to restore product state");
            defaults
        }
    }
}

/// Write the serialized state with owner-only permissions. The write goes to
/// a temporary sibling first so a crash cannot leave a truncated state file.
pub async fn save(data_dir: &Path, serialized: String) -> anyhow::Result<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(data_dir).await.with_context(|| format!("Unable to create {}", data_dir.display()))?;

    let path = state_file(data_dir);
    let temporary = data_dir.join(format!(".state.json.{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let result = async {
        use tokio::io::AsyncWriteExt;
        let mut file = options.open(&temporary).await?;
        file.write_all(serialized.as_bytes()).await?;
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&temporary, &path).await
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&temporary).await;
    }
    result.with_context(|| format!("Unable to write {}", path.display()))
}

pub fn serialize(state: &AppState) -> String {
    serde_json::to_string_pretty(&state.to_file_value()).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn kodi_counts_as_configured_once_saved_or_changed() {
        let fresh = AppState::default().merge(json!({}));
        assert!(!fresh.kodi_configured);
        assert!(fresh.to_file_value().get("kodiConfigured").is_none());
        let changed = AppState::default().merge(json!({ "kodi": { "address": "http://tv.local:8080/jsonrpc" } }));
        assert!(changed.kodi_configured);
        assert!(changed.to_file_value().get("kodiConfigured").is_none());
        let saved_default = AppState { kodi_configured: true, ..AppState::default() };
        let file = saved_default.to_file_value();
        assert_eq!(file["kodiConfigured"], json!(true));
        assert!(AppState::default().merge(file).kodi_configured);
    }

    use super::*;

    /// A state file exactly as the Node server writes it.
    const NODE_STATE: &str = r#"{
  "installationSecret": "0f0e0d0c0b0a09080706050403020100f0e0d0c0b0a090807060504030201000",
  "kodi": {
    "address": "http://192.168.1.20:8080/jsonrpc",
    "username": "kodi",
    "password": "hunter2"
  },
  "queue": [
    {
      "id": "dQw4w9WgXcQ",
      "source": "youtube",
      "title": "Queued",
      "channelName": "Channel",
      "channelId": "UC123",
      "thumbnail": "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg",
      "duration": 212,
      "viewCount": 10,
      "publishedText": "20091025",
      "queueId": "5d0a7a54-0d0b-4d55-9d0c-3b8c2f0c1a11"
    }
  ],
  "nowPlaying": {
    "id": "abcdefghijk",
    "source": "youtube",
    "title": "Playing",
    "channelName": "",
    "channelId": null,
    "thumbnail": "",
    "duration": 60,
    "viewCount": 0,
    "publishedText": ""
  },
  "sponsorSegments": [
    {
      "category": "sponsor",
      "segment": [
        10.5,
        20
      ],
      "UUID": "x"
    }
  ],
  "playback": {
    "paused": false,
    "buffering": false,
    "currentTime": 12.25,
    "duration": 60,
    "volume": 80,
    "error": null
  }
}"#;

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("gateway-state-{}", uuid::Uuid::new_v4().simple()))
    }

    #[tokio::test]
    async fn loads_node_state_file_and_round_trips_it_byte_for_byte() {
        let dir = temp_dir();
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(state_file(&dir), NODE_STATE).await.unwrap();

        let state = load(&dir).await;
        assert_eq!(state.kodi.password, "hunter2");
        assert_eq!(state.queue.len(), 1);
        assert_eq!(state.playback.current_time, 12.25);
        assert_eq!(state.playback.volume, 80.0);
        assert_eq!(state.playback.error, Some(None));
        assert!(state.installation_secret.starts_with("0f0e"));

        save(&dir, serialize(&state)).await.unwrap();
        let written = tokio::fs::read_to_string(state_file(&dir)).await.unwrap();
        assert_eq!(written, NODE_STATE);
        assert_eq!(load(&dir).await, state);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(state_file(&dir)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn missing_or_corrupt_file_yields_defaults() {
        let dir = temp_dir();
        let state = load(&dir).await;
        assert_eq!(state.kodi, KodiConfig::default());
        assert_eq!(state.installation_secret.len(), 64);

        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(state_file(&dir), "{ not json").await.unwrap();
        assert!(load(&dir).await.queue.is_empty());
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[test]
    fn partial_file_keeps_defaults_and_unknown_keys() {
        let state = AppState::default().merge(json!({
            "kodi": { "address": "http://kodi.local/jsonrpc", "username": "", "password": "" },
            "queue": "broken",
            "future": { "kept": true }
        }));
        assert_eq!(state.kodi.address, "http://kodi.local/jsonrpc");
        assert!(state.queue.is_empty());
        assert_eq!(state.playback, Playback::default());
        assert_eq!(state.to_file_value()["future"]["kept"], json!(true));
    }

    #[test]
    fn snapshot_never_exposes_secrets() {
        let mut state = AppState::default();
        state.kodi.password = "hunter2".into();
        let text = state.snapshot().to_string();
        assert!(!text.contains("hunter2"));
        assert!(!text.contains(&state.installation_secret));
        assert_eq!(state.snapshot()["kodi"]["passwordConfigured"], json!(true));
        assert!(state.snapshot()["playback"].get("error").is_none());
    }
}
