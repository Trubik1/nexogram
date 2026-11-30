use anyhow::{Context, Result};
use std::env;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind_addr: String,
    pub database_url: String,
    pub sync_auth_token: String,
    pub tg_api_id: Option<i32>,
    pub tg_api_hash: Option<String>,
    pub tg_session_path: String,
    pub tg_session_b64: Option<String>,
    pub vault_channel_id: Option<i64>,
    pub vault_archive_all: bool,
    pub keep_alive_url: Option<String>,
}

impl ServerConfig {
    pub fn from_env() -> Result<Self> {
        let bind_addr = env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".to_string());
        let database_url =
            env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://gram_sync.db?mode=rwc".to_string());
        let sync_auth_token = env::var("SYNC_AUTH_TOKEN")
            .unwrap_or_else(|_| "dev-token-change-me".to_string());

        let tg_api_id = env::var("TG_API_ID")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|v| v.parse::<i32>())
            .transpose()
            .context("TG_API_ID must be a valid integer")?;

        let tg_api_hash = env::var("TG_API_HASH")
            .ok()
            .filter(|v| !v.trim().is_empty());

        let tg_session_path =
            env::var("TG_SESSION_PATH").unwrap_or_else(|_| "gram_watcher.session".to_string());

        let tg_session_b64 = env::var("TG_SESSION_B64")
            .ok()
            .filter(|v| !v.trim().is_empty());

        let vault_channel_id = env::var("VAULT_CHANNEL_ID")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|v| v.parse::<i64>())
            .transpose()
            .context("VAULT_CHANNEL_ID must be a valid integer")?;

        let vault_archive_all = env::var("VAULT_ARCHIVE_ALL")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let keep_alive_url = env::var("KEEP_ALIVE_URL")
            .or_else(|_| env::var("RENDER_EXTERNAL_URL"))
            .ok()
            .filter(|v| !v.trim().is_empty());

        Ok(Self {
            bind_addr,
            database_url,
            sync_auth_token,
            tg_api_id,
            tg_api_hash,
            tg_session_path,
            tg_session_b64,
            vault_channel_id,
            vault_archive_all,
            keep_alive_url,
        })
    }
}
