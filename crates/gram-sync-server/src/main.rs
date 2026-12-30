mod api;
mod config;
mod db;
mod tg_watcher;

use anyhow::Result;
use api::{build_router, AppState};
use config::ServerConfig;
use db::SyncDb;
use std::sync::{atomic::AtomicBool, Arc};
use tokio::sync::broadcast;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                EnvFilter::new("info,grammers_session=warn,grammers_mtproto=warn,grammers_mtsender=warn")
            }),
        )
        .init();

    let cfg = ServerConfig::from_env()?;

    if std::env::args().any(|a| a == "--login" || a == "login") {
        return tg_watcher::interactive_login(&cfg).await;
    }

    let db = SyncDb::connect(&cfg.database_url).await?;
    let tg_connected = Arc::new(AtomicBool::new(false));
    let tg_account = Arc::new(std::sync::Mutex::new(String::new()));
    let reload_notify = Arc::new(tokio::sync::Notify::new());
    let web_logins: tg_watcher::WebLoginMap = Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new()));
    let (tx, _) = broadcast::channel(256);
    let (status_tx, _) = broadcast::channel(256);

    let watcher_cfg = cfg.clone();
    let watcher_db = db.clone();
    let watcher_connected = tg_connected.clone();
    let watcher_account = tg_account.clone();
    let watcher_tx = tx.clone();
    let watcher_status_tx = status_tx.clone();
    let watcher_reload = reload_notify.clone();
    tokio::spawn(async move {
        if let Err(err) = tg_watcher::run_multi_watcher(
            watcher_cfg,
            watcher_db,
            watcher_connected,
            watcher_account,
            watcher_tx,
            watcher_status_tx,
            watcher_reload,
        )
        .await
        {
            tracing::error!(?err, "Telegram watcher exited with error");
        }
    });

    if let Some(base_url) = cfg.keep_alive_url.clone() {
        tokio::spawn(async move {
            let health_url = format!("{}/health", base_url.trim_end_matches('/'));
            let http = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .unwrap_or_default();
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(14 * 60));
            interval.tick().await; // skip immediate tick before server binds
            loop {
                interval.tick().await;
                match http.get(&health_url).send().await {
                    Ok(resp) => tracing::debug!(status = %resp.status(), "Keep-alive ping sent"),
                    Err(err) => tracing::warn!(?err, "Keep-alive ping failed"),
                }
            }
        });
    }

    let state = AppState::new(
        db.clone(),
        cfg.sync_auth_token.clone(),
        tg_connected,
        tx,
        status_tx,
    )
    .with_tg_account(tg_account)
    .with_multi_account(cfg.clone(), reload_notify, web_logins);
    if let Ok(revoked) = db.load_revoked_session_hashes(chrono::Utc::now().timestamp()).await {
        if let Ok(mut guard) = state.revoked_sessions.lock() {
            for h in revoked {
                guard.insert(h);
            }
        }
    }

    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr).await?;
    info!(bind_addr = %cfg.bind_addr, "gram-sync-server listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let ctrl_c = async {
                let _ = tokio::signal::ctrl_c().await;
            };
            #[cfg(unix)]
            let terminate = async {
                if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                    sig.recv().await;
                }
            };
            #[cfg(not(unix))]
            let terminate = std::future::pending::<()>();
            tokio::select! {
                _ = ctrl_c => {},
                _ = terminate => {},
            }
            info!("Shutdown signal received, stopping server gracefully");
        })
        .await?;

    Ok(())
}
