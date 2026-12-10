use crate::{config::ServerConfig, db::SyncDb};
use anyhow::{Context, Result};
use gram_protocol::{ArchivedMessageEvent, VaultMediaRef};
use grammers_client::{
    types::{Chat, Media, Message},
    Client, Config, InitParams, SignInError, Update,
};
use grammers_session::Session;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::broadcast;
use tracing::{info, warn};

fn prompt(label: &str) -> Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

/// Interactive CLI login to generate `TG_SESSION_PATH` locally before deploying to free hosting.
pub async fn interactive_login(cfg: &ServerConfig) -> Result<()> {
    let api_id = cfg
        .tg_api_id
        .context("TG_API_ID must be set in environment or .env for --login")?;
    let api_hash = cfg
        .tg_api_hash
        .clone()
        .context("TG_API_HASH must be set in environment or .env for --login")?;

    if !Path::new(&cfg.tg_session_path).exists() {
        if let Some(b64) = &cfg.tg_session_b64 {
            let bytes = B64
                .decode(b64.trim())
                .context("Failed to decode TG_SESSION_B64")?;
            std::fs::write(&cfg.tg_session_path, bytes)?;
            info!(path = %cfg.tg_session_path, "Restored Telegram session from TG_SESSION_B64");
        }
    }

    let session = Session::load_file_or_create(&cfg.tg_session_path)?;
    let client = Client::connect(Config {
        session,
        api_id,
        api_hash: api_hash.clone(),
        params: InitParams::default(),
    })
    .await?;

    if client.is_authorized().await? {
        println!("Session at '{}' is already authorized!", cfg.tg_session_path);
        return Ok(());
    }

    let phone = prompt("Enter phone number (e.g. +1234567890): ")?;
    let token = client.request_login_code(&phone).await?;
    let code = prompt("Enter Telegram login code: ")?;

    match client.sign_in(&token, &code).await {
        Ok(_) => {}
        Err(SignInError::PasswordRequired(pw_token)) => {
            let hint = pw_token.hint().unwrap_or("none");
            let password = prompt(&format!("Enter 2FA password (hint: {hint}): "))?;
            client.check_password(pw_token, password).await?;
        }
        Err(err) => return Err(err.into()),
    }

    client.session().save_to_file(&cfg.tg_session_path)?;
    println!("Successfully authorized! Session saved to '{}'.", cfg.tg_session_path);
    if let Ok(bytes) = std::fs::read(&cfg.tg_session_path) {
        let encoded = B64.encode(bytes);
        println!("\n--- Render / Cloud Env Var (TG_SESSION_B64) ---");
        println!("{encoded}");
        println!("-----------------------------------------------\n");
    }
    Ok(())
}

fn classify_media(media: &Media) -> (&'static str, Option<String>) {
    match media {
        Media::Photo(_) => ("photo", None),
        Media::Document(doc) => {
            let name = doc.name();
            let file_name = if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            };
            ("document", file_name)
        }
        Media::Sticker(_) => ("sticker", None),
        _ => ("media", None),
    }
}

async fn sync_chat_metadata(client: &Client, db: &SyncDb, chat: &Chat) {
    let title = chat.name();
    let username = chat.username().unwrap_or("");
    let mut avatar_bytes: Option<Vec<u8>> = None;
    if let Some(dl) = chat.photo_downloadable(false) {
        let mut iter = client.iter_download(&dl);
        let mut buf = Vec::new();
        while let Ok(Some(chunk)) = iter.next().await {
            if buf.len() + chunk.len() > 512 * 1024 {
                break;
            }
            buf.extend_from_slice(&chunk);
        }
        if !buf.is_empty() {
            avatar_bytes = Some(buf);
        }
    }
    if let Err(err) = db
        .upsert_chat_metadata(chat.id(), title, username, avatar_bytes.as_deref())
        .await
    {
        warn!(?err, chat_id = chat.id(), "Failed to upsert chat metadata");
    }
}

async fn resolve_vault_chat(client: &Client, vault_channel_id: Option<i64>) -> Option<Chat> {
    let target_id = vault_channel_id?;
    let mut dialogs = client.iter_dialogs();
    while let Ok(Some(dialog)) = dialogs.next().await {
        if dialog.chat().id() == target_id {
            return Some(dialog.chat().clone());
        }
    }
    warn!(
        target_id,
        "VAULT_CHANNEL_ID not found in dialogs; media archival disabled until channel is accessible"
    );
    None
}

async fn maybe_cache_media_bytes(
    client: &Client,
    db: &SyncDb,
    msg: &Message,
) -> Option<(&'static str, Option<String>)> {
    let media = msg.media()?;
    let (media_kind, file_name, mime_type): (&'static str, Option<String>, &str) = match &media {
        Media::Photo(_) => ("photo", None, "image/jpeg"),
        Media::Document(doc) => {
            let mime = doc.mime_type().unwrap_or("");
            if !mime.starts_with("image/") || doc.size() > 2 * 1024 * 1024 {
                return None;
            }
            let name = doc.name();
            let fnm = if name.is_empty() { None } else { Some(name.to_string()) };
            let owned_mime = if mime == "image/png" {
                "image/png"
            } else if mime == "image/webp" {
                "image/webp"
            } else if mime == "image/gif" {
                "image/gif"
            } else {
                "image/jpeg"
            };
            ("photo", fnm, owned_mime)
        }
        Media::Sticker(st) => {
            let mime = st.document.mime_type().unwrap_or("");
            if mime != "image/webp" || st.document.size() > 1024 * 1024 {
                return None;
            }
            ("sticker", None, "image/webp")
        }
        _ => return None,
    };

    let downloadable = grammers_client::types::Downloadable::Media(media);
    let mut iter = client.iter_download(&downloadable);
    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = iter.next().await {
        if buf.len() + chunk.len() > 2 * 1024 * 1024 {
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    if buf.is_empty() {
        return None;
    }

    if let Err(err) = db
        .save_message_media(msg.chat().id(), msg.id(), mime_type, &buf)
        .await
    {
        warn!(?err, msg_id = msg.id(), "Failed to save cached message media");
        return None;
    }
    Some((media_kind, file_name))
}

async fn maybe_archive_media(
    client: &Client,
    vault_chat: Option<&Chat>,
    msg: &Message,
    archive_all: bool,
) -> Option<VaultMediaRef> {
    let vault = vault_chat?;
    let media = msg.media()?;
    let (media_kind, file_name) = classify_media(&media);
    if media_kind == "sticker" {
        return None;
    }

    let is_dm = matches!(msg.chat(), Chat::User(_));
    if !archive_all && !is_dm {
        return None;
    }

    // Avoid re-archiving messages from the vault channel itself
    if msg.chat().id() == vault.id() {
        return None;
    }

    match client
        .forward_messages(vault, &[msg.id()], msg.chat())
        .await
    {
        Ok(forwarded) => {
            let vault_msg_id = forwarded.into_iter().flatten().next()?.id();
            Some(VaultMediaRef {
                vault_chat_id: vault.id(),
                vault_message_id: vault_msg_id,
                media_kind: media_kind.to_string(),
                file_name,
            })
        }
        Err(err) => {
            warn!(?err, msg_id = msg.id(), "Failed to forward media to Vault channel");
            None
        }
    }
}

/// Runs the 24/7 Telegram MTProto watcher if `TG_API_ID` and `TG_API_HASH` are configured.
pub async fn run_watcher(
    cfg: ServerConfig,
    db: SyncDb,
    tg_connected: Arc<AtomicBool>,
    tg_account: Arc<std::sync::Mutex<String>>,
    tx: broadcast::Sender<ArchivedMessageEvent>,
    status_tx: broadcast::Sender<crate::db::UserStatusEvent>,
) -> Result<()> {
    let (Some(api_id), Some(api_hash)) = (cfg.tg_api_id, cfg.tg_api_hash.clone()) else {
        warn!("TG_API_ID / TG_API_HASH not set — running in API-only mode without live MTProto watcher");
        return Ok(());
    };

    if !Path::new(&cfg.tg_session_path).exists() {
        if let Some(b64) = &cfg.tg_session_b64 {
            let bytes = B64
                .decode(b64.trim())
                .context("Failed to decode TG_SESSION_B64")?;
            std::fs::write(&cfg.tg_session_path, bytes)?;
            info!(path = %cfg.tg_session_path, "Restored Telegram session from TG_SESSION_B64");
        }
    }

    loop {
        let session = Session::load_file_or_create(&cfg.tg_session_path)?;
        let client = match Client::connect(Config {
            session,
            api_id,
            api_hash: api_hash.clone(),
            params: InitParams {
                catch_up: false,
                ..Default::default()
            },
        })
        .await
        {
            Ok(c) => c,
            Err(err) => {
                tg_connected.store(false, Ordering::Relaxed);
                warn!(?err, "Failed to connect to Telegram MTProto; retrying in 3s");
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                continue;
            }
        };

        if !client.is_authorized().await.unwrap_or(false) {
            warn!(
                session_path = %cfg.tg_session_path,
                "Telegram session is not authorized yet. Run `gram-sync-server --login` locally first."
            );
            return Ok(());
        }

        if let Ok(me) = client.get_me().await {
            let acc = match me.username() {
                Some(u) if !u.is_empty() => format!("@{} ({})", u, me.full_name()),
                _ => format!("{} (ID {})", me.full_name(), me.id()),
            };
            if let Ok(mut guard) = tg_account.lock() {
                *guard = acc.clone();
            }
            let _ = db.set_kv("owner_user_id", &me.id().to_string()).await;
            info!(account = %acc, "Authenticated Telegram account");
        }

        let vault_chat = resolve_vault_chat(&client, cfg.vault_channel_id).await;
        tg_connected.store(true, Ordering::Relaxed);
        info!(
            vault_enabled = vault_chat.is_some(),
            "Connected to Telegram MTProto; watching for edits and deletions 24/7"
        );

        let meta_client = client.clone();
        let meta_db = db.clone();
        tokio::spawn(async move {
            let mut dialogs = meta_client.iter_dialogs();
            let mut count = 0usize;
            while let Ok(Some(dialog)) = dialogs.next().await {
                let chat = dialog.chat();
                if !meta_db.has_chat_metadata(chat.id()).await.unwrap_or(false) {
                    sync_chat_metadata(&meta_client, &meta_db, chat).await;
                }
                if count < 30 && !meta_db.is_chat_excluded(chat.id()).await.unwrap_or(false) {
                    let mut msgs = meta_client.iter_messages(chat).limit(30);
                    while let Ok(Some(m)) = msgs.next().await {
                        let sender_id = m.sender().map(|s| s.id()).unwrap_or(0);
                        let _ = meta_db
                            .cache_message(chat.id(), m.id(), sender_id, m.text(), None, m.date())
                            .await;
                    }
                }
                count += 1;
                if count >= 200 {
                    break;
                }
            }
        });

        let sched_client = client.clone();
        let sched_db = db.clone();
        let sched_handle = tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            let mut always_tick = 0u64;
            loop {
                tick.tick().await;
                always_tick += 1;
                if always_tick % 35 == 1 {
                    if let Ok(Some(val)) = sched_db.get_kv("always_online").await {
                        if val == "true" {
                            if let Err(err) = sched_client.invoke(&grammers_tl_types::functions::account::UpdateStatus { offline: false }).await {
                                warn!(?err, "always_online UpdateStatus(offline=false) failed");
                            }
                        }
                    }
                }
                let now_unix = chrono::Utc::now().timestamp();
                if let Ok(due) = sched_db.claim_due_online_tasks(now_unix).await {
                    for task in due {
                        let c = sched_client.clone();
                        tokio::spawn(async move {
                            let total_sec = task.duration_sec.max(3) as u64;
                            info!(task_id = task.id, duration_sec = total_sec, label = %task.label, "Executing scheduled online pulse");
                            let mut elapsed = 0u64;
                            while elapsed < total_sec {
                                if let Err(err) = c.invoke(&grammers_tl_types::functions::account::UpdateStatus { offline: false }).await {
                                    warn!(?err, task_id = task.id, "UpdateStatus(offline=false) failed");
                                }
                                let step = (total_sec - elapsed).min(4);
                                tokio::time::sleep(std::time::Duration::from_secs(step)).await;
                                elapsed += step;
                            }
                            if let Err(err) = c.invoke(&grammers_tl_types::functions::account::UpdateStatus { offline: true }).await {
                                warn!(?err, task_id = task.id, "UpdateStatus(offline=true) failed");
                            }
                        });
                    }
                }
            }
        });

        loop {
            let next_upd = client.next_update().await;
            match next_upd {
                Ok(Update::NewMessage(msg)) => {
                    let chat_id = msg.chat().id();
                    if !db.has_chat_metadata(chat_id).await.unwrap_or(false) {
                        sync_chat_metadata(&client, &db, &msg.chat()).await;
                    }
                    if db.is_chat_excluded(chat_id).await.unwrap_or(false) {
                        continue;
                    }
                    let sender_id = msg.sender().map(|s| s.id()).unwrap_or(0);
                    let mut vault_ref = maybe_archive_media(
                        &client,
                        vault_chat.as_ref(),
                        &msg,
                        cfg.vault_archive_all,
                    )
                    .await;

                    if let Some((media_kind, file_name)) =
                        maybe_cache_media_bytes(&client, &db, &msg).await
                    {
                        if vault_ref.is_none() {
                            vault_ref = Some(VaultMediaRef {
                                vault_chat_id: chat_id,
                                vault_message_id: msg.id(),
                                media_kind: media_kind.to_string(),
                                file_name,
                            });
                        }
                    }

                    if let Err(err) = db
                        .cache_message(
                            chat_id,
                            msg.id(),
                            sender_id,
                            msg.text(),
                            vault_ref.as_ref(),
                            msg.date(),
                        )
                        .await
                    {
                        warn!(?err, "Failed to cache incoming message");
                    }
                }
                Ok(Update::MessageEdited(msg)) => {
                    let chat_id = msg.chat().id();
                    if db.is_chat_excluded(chat_id).await.unwrap_or(false) {
                        continue;
                    }
                    match db.record_edit(chat_id, msg.id(), msg.text()).await {
                        Ok(Some(event)) => {
                            let _ = tx.send(event);
                        }
                        Ok(None) => {}
                        Err(err) => warn!(?err, "Failed to record edited message"),
                    }
                }
                Ok(Update::MessageDeleted(deletion)) => {
                    let chat_id = deletion.channel_id();
                    if let Some(cid) = chat_id {
                        if db.is_chat_excluded(cid).await.unwrap_or(false) {
                            continue;
                        }
                    }
                    for msg_id in deletion.messages() {
                        match db.record_delete(chat_id, *msg_id, None).await {
                            Ok(Some(event)) => {
                                let _ = tx.send(event);
                            }
                            Ok(None) => {}
                            Err(err) => warn!(?err, msg_id, "Failed to record deleted message"),
                        }
                    }
                }
                Ok(Update::Raw(grammers_tl_types::enums::Update::UserStatus(u))) => {
                    if db.is_user_tracked(u.user_id).await.unwrap_or(false) {
                        let status_str = match u.status {
                            grammers_tl_types::enums::UserStatus::Online(_) => "online",
                            grammers_tl_types::enums::UserStatus::Offline(_) => "offline",
                            grammers_tl_types::enums::UserStatus::Recently(_) => "recently",
                            grammers_tl_types::enums::UserStatus::LastWeek(_) => "last_week",
                            grammers_tl_types::enums::UserStatus::LastMonth(_) => "last_month",
                            grammers_tl_types::enums::UserStatus::Empty => "empty",
                        };
                        if let Ok(ev) = db
                            .record_user_status(u.user_id, status_str, chrono::Utc::now().timestamp())
                            .await
                        {
                            let _ = status_tx.send(ev);
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    sched_handle.abort();
                    tg_connected.store(false, Ordering::Relaxed);
                    warn!(?err, "MTProto update loop error; reconnecting in 3s");
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    break;
                }
            }
            let _ = client.session().save_to_file(&cfg.tg_session_path);
        }
    }
}
