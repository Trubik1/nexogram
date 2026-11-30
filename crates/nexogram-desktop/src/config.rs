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
