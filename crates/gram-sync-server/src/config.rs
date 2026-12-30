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
        let bind_addr = env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_string());
        let database_url =
            env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://gram_sync.db?mode=rwc".to_string());
        let sync_auth_token = env::var("SYNC_AUTH_TOKEN")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .context("SYNC_AUTH_TOKEN must be set and non-empty")?;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Environment variables are process-global, so config tests take this lock
    /// and restore every variable they touch.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    const CLEARED: [(&str, Option<&str>); 11] = [
        ("BIND_ADDR", None),
        ("DATABASE_URL", None),
        ("SYNC_AUTH_TOKEN", None),
        ("TG_API_ID", None),
        ("TG_API_HASH", None),
        ("TG_SESSION_PATH", None),
        ("TG_SESSION_B64", None),
        ("VAULT_CHANNEL_ID", None),
        ("VAULT_ARCHIVE_ALL", None),
        ("KEEP_ALIVE_URL", None),
        ("RENDER_EXTERNAL_URL", None),
    ];

    /// Applies `vars` on top of a cleared environment, runs `f`, then restores.
    fn with_env<T>(vars: &[(&str, Option<&str>)], f: impl FnOnce() -> T) -> T {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        let mut overrides: Vec<(&str, Option<&str>)> = CLEARED.to_vec();
        for (key, value) in vars {
            match overrides.iter_mut().find(|(existing, _)| existing == key) {
                Some(slot) => slot.1 = *value,
                None => overrides.push((key, *value)),
            }
        }

        let saved: Vec<(String, Option<String>)> = overrides
            .iter()
            .map(|(key, _)| (key.to_string(), env::var(key).ok()))
            .collect();

        for (key, value) in &overrides {
            match value {
                Some(v) => env::set_var(key, v),
                None => env::remove_var(key),
            }
        }

        let out = f();

        for (key, value) in saved {
            match value {
                Some(v) => env::set_var(&key, v),
                None => env::remove_var(&key),
            }
        }

        out
    }

    fn parse_empty() -> Result<ServerConfig> {
        with_env(&[], ServerConfig::from_env)
    }

    #[test]
    fn missing_sync_auth_token_is_rejected() {
        let err = parse_empty().expect_err("missing SYNC_AUTH_TOKEN must fail");
        assert!(err.to_string().contains("SYNC_AUTH_TOKEN"));
    }

    #[test]
    fn defaults_apply_when_only_auth_token_is_set() {
        let cfg = with_env(&[("SYNC_AUTH_TOKEN", Some("secret-token"))], ServerConfig::from_env)
            .expect("defaults must parse");

        assert_eq!(cfg.bind_addr, "127.0.0.1:8080");
        assert_eq!(cfg.database_url, "sqlite://gram_sync.db?mode=rwc");
        assert_eq!(cfg.sync_auth_token, "secret-token");
        assert_eq!(cfg.tg_api_id, None);
        assert_eq!(cfg.tg_api_hash, None);
        assert!(!cfg.tg_session_path.is_empty());
        assert_eq!(cfg.tg_session_b64, None);
        assert_eq!(cfg.vault_channel_id, None);
        assert!(!cfg.vault_archive_all);
        assert_eq!(cfg.keep_alive_url, None);
    }

    #[test]
    fn explicit_values_override_defaults() {
        let cfg = with_env(
            &[
                ("BIND_ADDR", Some("127.0.0.1:9000")),
                ("DATABASE_URL", Some("sqlite://test.db?mode=rwc")),
                ("SYNC_AUTH_TOKEN", Some("token-123")),
                ("TG_API_ID", Some("123456")),
                ("TG_API_HASH", Some("abcdef0123456789")),
                ("TG_SESSION_PATH", Some("sessions/test.session")),
                ("TG_SESSION_B64", Some("c2Vzc2lvbg==")),
                ("VAULT_CHANNEL_ID", Some("-1009999999999")),
                ("VAULT_ARCHIVE_ALL", Some("true")),
                ("KEEP_ALIVE_URL", Some("https://example.test/ping")),
                ("RENDER_EXTERNAL_URL", Some("https://render.test")),
            ],
            ServerConfig::from_env,
        )
        .expect("explicit config must parse");

        assert_eq!(cfg.bind_addr, "127.0.0.1:9000");
        assert_eq!(cfg.database_url, "sqlite://test.db?mode=rwc");
        assert_eq!(cfg.sync_auth_token, "token-123");
        assert_eq!(cfg.tg_api_id, Some(123456));
        assert_eq!(cfg.tg_api_hash.as_deref(), Some("abcdef0123456789"));
        assert_eq!(cfg.tg_session_path, "sessions/test.session");
        assert_eq!(cfg.tg_session_b64.as_deref(), Some("c2Vzc2lvbg=="));
        assert_eq!(cfg.vault_channel_id, Some(-1009999999999));
        assert!(cfg.vault_archive_all);
        assert_eq!(
            cfg.keep_alive_url.as_deref(),
            Some("https://example.test/ping")
        );
    }

    #[test]
    fn blank_optional_values_are_treated_as_unset() {
        let cfg = with_env(
            &[
                ("SYNC_AUTH_TOKEN", Some("test-token")),
                ("TG_API_ID", Some("")),
                ("TG_API_HASH", Some("   ")),
                ("TG_SESSION_B64", Some("")),
                ("VAULT_CHANNEL_ID", Some(" ")),
                ("KEEP_ALIVE_URL", Some("  ")),
            ],
            ServerConfig::from_env,
        )
        .expect("blank values must not fail parsing");

        assert_eq!(cfg.tg_api_id, None);
        assert_eq!(cfg.tg_api_hash, None);
        assert_eq!(cfg.tg_session_b64, None);
        assert_eq!(cfg.vault_channel_id, None);
        assert_eq!(cfg.keep_alive_url, None);
    }

    #[test]
    fn vault_archive_all_accepts_one_and_true_spellings() {
        for raw in ["1", "true", "TRUE", "True"] {
            let cfg = with_env(
                &[
                    ("SYNC_AUTH_TOKEN", Some("test-token")),
                    ("VAULT_ARCHIVE_ALL", Some(raw)),
                ],
                ServerConfig::from_env,
            )
            .expect("parse");
            assert!(cfg.vault_archive_all, "expected {raw:?} to enable archiving");
        }

        for raw in ["0", "yes", "false", ""] {
            let cfg = with_env(
                &[
                    ("SYNC_AUTH_TOKEN", Some("test-token")),
                    ("VAULT_ARCHIVE_ALL", Some(raw)),
                ],
                ServerConfig::from_env,
            )
            .expect("parse");
            assert!(!cfg.vault_archive_all, "expected {raw:?} to disable archiving");
        }
    }

    #[test]
    fn invalid_integers_are_rejected_with_context() {
        let err = with_env(
            &[
                ("SYNC_AUTH_TOKEN", Some("test-token")),
                ("TG_API_ID", Some("not-a-number")),
            ],
            ServerConfig::from_env,
        )
        .expect_err("TG_API_ID must be validated");
        assert!(
            format!("{err}").contains("TG_API_ID must be a valid integer"),
            "unexpected error: {err}"
        );

        let err = with_env(
            &[
                ("SYNC_AUTH_TOKEN", Some("test-token")),
                ("TG_API_ID", Some("12")),
                ("VAULT_CHANNEL_ID", Some("12.5")),
            ],
            ServerConfig::from_env,
        )
        .expect_err("VAULT_CHANNEL_ID must be validated");
        assert!(
            format!("{err}").contains("VAULT_CHANNEL_ID must be a valid integer"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn keep_alive_url_falls_back_to_render_external_url() {
        let cfg = with_env(
            &[
                ("SYNC_AUTH_TOKEN", Some("test-token")),
                ("RENDER_EXTERNAL_URL", Some("https://render.test")),
            ],
            ServerConfig::from_env,
        )
        .expect("parse");
        assert_eq!(cfg.keep_alive_url.as_deref(), Some("https://render.test"));

        let cfg = with_env(
            &[
                ("SYNC_AUTH_TOKEN", Some("test-token")),
                ("RENDER_EXTERNAL_URL", Some("https://render.test")),
                ("KEEP_ALIVE_URL", Some("https://explicit.test")),
            ],
            ServerConfig::from_env,
        )
        .expect("parse");
        assert_eq!(cfg.keep_alive_url.as_deref(), Some("https://explicit.test"));
    }
}
