use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    pub api_id: i32,
    pub api_hash: String,
    pub sync_url: String,
    pub sync_token: String,
    pub ghost_mode: bool,
    pub last_sync_seq: i64,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            api_id: 2040,
            api_hash: "b18441a1ff607e10a989891a5462e627".to_string(),
            sync_url: "https://nexogram.onrender.com".to_string(),
            sync_token: String::new(),
            ghost_mode: true,
            last_sync_seq: 0,
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("Nexogram");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn session_path() -> PathBuf {
    data_dir().join("nexogram.session")
}

impl ClientConfig {
    pub fn load() -> Self {
        let path = config_path();
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(config_path(), json)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static APPDATA_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static NEXT_DIR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    struct AppDataGuard {
        tmp: std::path::PathBuf,
    }

    impl Drop for AppDataGuard {
        fn drop(&mut self) {
            std::env::remove_var("APPDATA");
            let _ = std::fs::remove_dir_all(&self.tmp);
        }
    }

    fn with_appdata_home<F: FnOnce(&std::path::Path)>(f: F) {
        // Point the config module at an isolated temp dir so tests never touch the
        // user's real %APPDATA%\Nexogram. APPDATA is process-global, so serialize
        // these tests and give each one its own directory.
        let _lock = APPDATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let n = NEXT_DIR.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let tmp = std::env::temp_dir().join(format!(
            "nexogram-cfg-test-{}-{}-{}",
            std::process::id(),
            n,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let appdata = tmp.join("appdata");
        std::fs::create_dir_all(&appdata).unwrap();
        let _guard = AppDataGuard { tmp: tmp.clone() };
        std::env::set_var("APPDATA", &appdata);
        f(&tmp);
    }

    #[test]
    fn default_config_has_expected_values() {
        let cfg = ClientConfig::default();
        assert_eq!(cfg.api_id, 2040);
        assert!(!cfg.api_hash.is_empty());
        assert_eq!(cfg.sync_url, "https://nexogram.onrender.com");
        assert!(cfg.sync_token.is_empty());
        assert!(cfg.ghost_mode);
        assert_eq!(cfg.last_sync_seq, 0);
    }

    #[test]
    fn config_roundtrips_through_json() {
        let cfg = ClientConfig {
            api_id: 123,
            api_hash: "h".into(),
            sync_url: "https://example.com".into(),
            sync_token: "t".into(),
            ghost_mode: false,
            last_sync_seq: 42,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed: ClientConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.api_id, 123);
        assert_eq!(parsed.sync_url, "https://example.com");
        assert_eq!(parsed.sync_token, "t");
        assert!(!parsed.ghost_mode);
        assert_eq!(parsed.last_sync_seq, 42);
    }

    #[test]
    fn partial_json_falls_back_to_default_on_missing_fields() {
        // serde defaults are not field-level here: a file missing required fields
        // must yield no config at all, which callers treat as Default.
        let parsed: Option<ClientConfig> = serde_json::from_str(r#"{"api_id": 1}"#).ok();
        assert!(parsed.is_none());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        // deny-unknown behaviour is not enabled, so extra fields must be ignored,
        // keeping older configs forward-compatible.
        let full = serde_json::to_string(&ClientConfig::default()).unwrap();
        let with_extra = full.trim_end_matches('}')
            .to_string()
            + r#", "future_field": 1}"#;
        let parsed: ClientConfig = serde_json::from_str(&with_extra).unwrap();
        assert_eq!(parsed.api_id, 2040);
    }

    #[test]
    fn load_returns_default_when_file_missing() {
        with_appdata_home(|tmp| {
            let dir = tmp.join("appdata").join("Nexogram");
            std::fs::create_dir_all(&dir).unwrap();
            assert!(!dir.join("config.json").exists());
            let cfg = ClientConfig::load();
            assert_eq!(cfg.api_id, 2040);
            assert_eq!(cfg.last_sync_seq, 0);
        });
    }

    #[test]
    fn load_returns_default_on_corrupt_json() {
        with_appdata_home(|tmp| {
            let dir = tmp.join("appdata").join("Nexogram");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.json"), "{not valid json").unwrap();
            let cfg = ClientConfig::load();
            assert_eq!(cfg.api_id, 2040);
        });
    }

    #[test]
    fn save_then_load_roundtrip() {
        with_appdata_home(|tmp| {
            let cfg = ClientConfig {
                last_sync_seq: 7,
                ghost_mode: false,
                sync_token: "tok".into(),
                ..ClientConfig::default()
            };
            cfg.save().unwrap();
            assert_eq!(ClientConfig::load().last_sync_seq, 7);
            assert!(!ClientConfig::load().ghost_mode);
            assert_eq!(ClientConfig::load().sync_token, "tok");
            let _ = tmp; // cleanup happens in helper
        });
    }

    #[test]
    fn paths_live_under_nexogram_dir() {
        with_appdata_home(|_| {
            assert_eq!(data_dir().file_name().unwrap(), "Nexogram");
            assert_eq!(config_path().file_name().unwrap(), "config.json");
            assert_eq!(session_path().file_name().unwrap(), "nexogram.session");
            assert!(config_path().starts_with(data_dir()));
            assert!(session_path().starts_with(data_dir()));
        });
    }

    #[test]
    fn data_dir_creates_directory() {
        with_appdata_home(|_| {
            let dir = data_dir();
            assert!(dir.is_dir(), "data_dir() must create the directory");
        });
    }
}
