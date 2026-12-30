use crate::{config::ServerConfig, db::{ArchivePeer, SyncDb}};
use anyhow::{Context, Result};
use gram_protocol::{ArchivedMessageEvent, VaultMediaRef};
use grammers_client::{
    types::{Chat, Media, Message},
    Client, Config, InitParams, SignInError, Update,
};
use grammers_session::Session;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tokio::sync::{broadcast, Notify};
use tokio::task::JoinHandle;
use tracing::{info, warn};

#[allow(clippy::large_enum_variant)]
pub enum PendingWebAuthStep {
    Code(grammers_client::types::LoginToken),
    Password(grammers_client::types::PasswordToken),
}

pub struct PendingWebLogin {
    pub client: Client,
    pub phone: String,
    pub session_path: String,
    pub step: PendingWebAuthStep,
}

pub type WebLoginMap = Arc<tokio::sync::Mutex<HashMap<String, PendingWebLogin>>>;

fn format_account_label(me: &grammers_client::types::User) -> String {
    let name = me.full_name();
    let clean_name = if name.trim().is_empty() || name.trim() == "-" {
        String::new()
    } else {
        name.trim().to_string()
    };
    match me.username() {
        Some(u) if !u.is_empty() => {
            if clean_name.is_empty() {
                format!("@{} (ID {})", u, me.id())
            } else {
                format!("@{} · {}", u, clean_name)
            }
        }
        _ => {
            if clean_name.is_empty() {
                format!("ID {}", me.id())
            } else {
                format!("{} (ID {})", clean_name, me.id())
            }
        }
    }
}

pub async fn start_web_login(
    cfg: &ServerConfig,
    logins: &WebLoginMap,
    phone: String,
) -> Result<String> {
    let api_id = cfg.tg_api_id.context("TG_API_ID is not configured on server")?;
    let api_hash = cfg.tg_api_hash.clone().context("TG_API_HASH is not configured on server")?;
    let login_id = format!("wl_{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0));
    let session_path = format!("{}.{}.tmp.session", cfg.tg_session_path, login_id);
    let session = Session::load_file_or_create(&session_path)?;
    let client = match Client::connect(Config {
        session,
        api_id,
        api_hash,
        params: InitParams::default(),
    })
    .await
    {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&session_path);
            return Err(e.into());
        }
    };
    let token = match client.request_login_code(&phone).await {
        Ok(t) => t,
        Err(e) => {
            let _ = std::fs::remove_file(&session_path);
            return Err(e.into());
        }
    };
    logins.lock().await.insert(
        login_id.clone(),
        PendingWebLogin {
            client,
            phone,
            session_path,
            step: PendingWebAuthStep::Code(token),
        },
    );
    Ok(login_id)
}

pub async fn verify_web_login(
    db: &SyncDb,
    logins: &WebLoginMap,
    reload_notify: &Arc<Notify>,
    login_id: &str,
    code: Option<String>,
    password: Option<String>,
) -> Result<serde_json::Value> {
    let mut entry = logins
        .lock()
        .await
        .remove(login_id)
        .context("Сессия входа истекла или не найдена. Начните заново.")?;

    let signed_in = match entry.step {
        PendingWebAuthStep::Code(token) => {
            let code_str = code.unwrap_or_default();
            match entry.client.sign_in(&token, code_str.trim()).await {
                Ok(_) => true,
                Err(SignInError::PasswordRequired(pw_token)) => {
                    let hint = pw_token.hint().unwrap_or("").to_string();
                    entry.step = PendingWebAuthStep::Password(pw_token);
                    logins.lock().await.insert(login_id.to_string(), entry);
                    return Ok(serde_json::json!({
                        "status": "password_required",
                        "hint": hint,
                    }));
                }
                Err(e) => {
                    entry.step = PendingWebAuthStep::Code(token);
                    logins.lock().await.insert(login_id.to_string(), entry);
                    return Err(e.into());
                }
            }
        }
        PendingWebAuthStep::Password(pw_token) => {
            let pw = password.unwrap_or_default();
            if let Err(e) = entry.client.check_password(pw_token.clone(), pw).await {
                entry.step = PendingWebAuthStep::Password(pw_token);
                logins.lock().await.insert(login_id.to_string(), entry);
                return Err(e.into());
            }
            true
        }
    };

    if !signed_in {
        let _ = std::fs::remove_file(&entry.session_path);
        anyhow::bail!("Sign in incomplete");
    }

    entry.client.session().save_to_file(&entry.session_path)?;
    let bytes = std::fs::read(&entry.session_path)?;
    let _ = std::fs::remove_file(&entry.session_path);
    let session_b64 = B64.encode(&bytes);
    let me = entry.client.get_me().await?;
    let username = me.username().unwrap_or("").to_string();
    let full_name = me.full_name();
    let id = db
        .upsert_account(me.id(), &entry.phone, &username, &full_name, &session_b64)
        .await?;
    reload_notify.notify_one();

    Ok(serde_json::json!({
        "status": "ok",
        "account_id": id,
        "user_id": me.id(),
        "username": username,
        "full_name": full_name,
    }))
}

pub async fn import_session_b64(
    cfg: &ServerConfig,
    db: &SyncDb,
    reload_notify: &Arc<Notify>,
    session_b64: String,
) -> Result<serde_json::Value> {
    let api_id = cfg.tg_api_id.context("TG_API_ID is not configured on server")?;
    let api_hash = cfg.tg_api_hash.clone().context("TG_API_HASH is not configured on server")?;
    let bytes = B64.decode(session_b64.trim()).context("Invalid base64 session")?;
    let tmp_path = format!("{}.imp_{}.session", cfg.tg_session_path, chrono::Utc::now().timestamp_millis());
    std::fs::write(&tmp_path, &bytes)?;
    let session = match Session::load_file_or_create(&tmp_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e.into());
        }
    };
    let client = match Client::connect(Config {
        session,
        api_id,
        api_hash,
        params: InitParams::default(),
    })
    .await
    {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e.into());
        }
    };
    if !client.is_authorized().await.unwrap_or(false) {
        let _ = std::fs::remove_file(&tmp_path);
        anyhow::bail!("Session is not authorized");
    }
    let me = match client.get_me().await {
        Ok(m) => m,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e.into());
        }
    };
    let _ = std::fs::remove_file(&tmp_path);
    let username = me.username().unwrap_or("").to_string();
    let full_name = me.full_name();
    let id = db
        .upsert_account(me.id(), "", &username, &full_name, session_b64.trim())
        .await?;
    reload_notify.notify_one();
    Ok(serde_json::json!({
        "status": "ok",
        "account_id": id,
        "user_id": me.id(),
        "username": username,
        "full_name": full_name,
    }))
}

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

/// Classifies a message's media for vault archival / media caching.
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

fn persistent_message(ttl: Option<i32>, media: Option<&grammers_tl_types::enums::MessageMedia>) -> bool {
    use grammers_tl_types::enums::MessageMedia;
    let media_ttl = match media {
        Some(MessageMedia::Photo(photo)) => photo.ttl_seconds,
        Some(MessageMedia::Document(doc)) => doc.ttl_seconds,
        _ => None,
    };
    ttl.unwrap_or(0) == 0 && media_ttl.unwrap_or(0) == 0
}

fn archive_eligible(message: &Message) -> bool {
    message.raw_action.is_none() && message.id() > 0 &&
        persistent_message(message.raw.ttl_period, message.raw.media.as_ref())
}

fn archive_peer(owner: i64, chat: &Chat) -> ArchivePeer {
    match chat {
        Chat::User(_) => ArchivePeer::user(owner, chat.id()),
        Chat::Group(group) if !group.is_megagroup() => ArchivePeer::group(owner, chat.id()),
        Chat::Group(_) | Chat::Channel(_) => ArchivePeer::channel(owner, chat.id()),
    }
}

async fn maybe_cache_media_bytes(
    client: &Client,
    db: &SyncDb,
    peer: ArchivePeer,
    msg: &Message,
) -> Option<(&'static str, Option<String>)> {
    let media = msg.media()?;
    let (media_kind, file_name, mime_type): (&'static str, Option<String>, &str) = match &media {
        Media::Photo(_) => ("photo", None, "image/jpeg"),
        Media::Document(doc) => {
            let mime = doc.mime_type().unwrap_or("");
            let max_bytes = 4 * 1024 * 1024;
            if doc.size() > max_bytes {
                return None;
            }
            let name = doc.name();
            let fnm = if name.is_empty() { None } else { Some(name.to_string()) };
            if mime.starts_with("image/") {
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
            } else if mime == "audio/ogg" || mime == "audio/opus" || mime.starts_with("audio/") {
                let kind = if mime == "audio/ogg" || mime == "audio/opus" { "voice" } else { "audio" };
                let owned_mime = match mime {
                    "audio/ogg" => "audio/ogg",
                    "audio/opus" => "audio/opus",
                    "audio/wav" | "audio/x-wav" => "audio/wav",
                    "audio/flac" => "audio/flac",
                    "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "audio/mp4",
                    _ => "audio/mpeg",
                };
                (kind, fnm, owned_mime)
            } else if mime == "video/mp4" || mime.starts_with("video/") {
                let owned_mime = match mime {
                    "video/webm" => "video/webm",
                    "video/quicktime" => "video/quicktime",
                    _ => "video/mp4",
                };
                ("video", fnm, owned_mime)
            } else {
                return None;
            }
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
    while let Some(chunk) = iter.next().await.ok()? {
        if buf.len() + chunk.len() > 4 * 1024 * 1024 {
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    if buf.is_empty() {
        return None;
    }

    if let Err(err) = db
        .save_watched_media(peer, msg.id(), mime_type, &buf)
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

/// Runs 24/7 Telegram MTProto watchers for all configured accounts.
pub async fn run_multi_watcher(
    cfg: ServerConfig,
    db: SyncDb,
    tg_connected: Arc<AtomicBool>,
    tg_account: Arc<Mutex<String>>,
    tx: broadcast::Sender<ArchivedMessageEvent>,
    status_tx: broadcast::Sender<crate::db::UserStatusEvent>,
    reload_notify: Arc<Notify>,
) -> Result<()> {
    let (Some(_), Some(_)) = (cfg.tg_api_id, cfg.tg_api_hash.clone()) else {
        warn!("TG_API_ID / TG_API_HASH not set — running in API-only mode without live MTProto watcher");
        return Ok(());
    };

    // Seed initial account from TG_SESSION_B64 or TG_SESSION_PATH if tg_accounts is empty.
    if db.list_accounts().await.unwrap_or_default().is_empty() {
        if let Some(b64) = &cfg.tg_session_b64 {
            let _ = db.upsert_account(0, "", "", "Primary", b64.trim()).await;
        } else if Path::new(&cfg.tg_session_path).exists() {
            if let Ok(bytes) = std::fs::read(&cfg.tg_session_path) {
                let _ = db.upsert_account(0, "", "", "Primary", &B64.encode(bytes)).await;
            }
        }
    }

    let connected_map: Arc<Mutex<HashMap<i64, String>>> = Arc::new(Mutex::new(HashMap::new()));

    loop {
        let accounts = db.list_accounts().await.unwrap_or_default();
        if let Ok(mut m) = connected_map.lock() {
            m.clear();
        }
        tg_connected.store(false, Ordering::Relaxed);
        if let Ok(mut g) = tg_account.lock() {
            *g = String::new();
        }

        let mut handles: Vec<JoinHandle<()>> = Vec::new();
        for acc in accounts.into_iter().filter(|a| a.is_active) {
            let cfg_c = cfg.clone();
            let db_c = db.clone();
            let conn_c = tg_connected.clone();
            let acc_c = tg_account.clone();
            let tx_c = tx.clone();
            let stx_c = status_tx.clone();
            let cmap_c = connected_map.clone();
            let session_path = format!("{}.acc_{}.session", cfg.tg_session_path, acc.id);
            if let Ok(bytes) = B64.decode(acc.session_b64.trim()) {
                let _ = std::fs::write(&session_path, bytes);
            }
            handles.push(tokio::spawn(async move {
                let _ = run_watcher_for_account(
                    cfg_c,
                    db_c,
                    acc.id,
                    session_path,
                    conn_c,
                    acc_c,
                    cmap_c,
                    tx_c,
                    stx_c,
                )
                .await;
            }));
        }

        reload_notify.notified().await;
        for h in handles {
            h.abort();
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_watcher_for_account(
    cfg: ServerConfig,
    db: SyncDb,
    account_id: i64,
    session_path: String,
    tg_connected: Arc<AtomicBool>,
    tg_account: Arc<Mutex<String>>,
    connected_map: Arc<Mutex<HashMap<i64, String>>>,
    tx: broadcast::Sender<ArchivedMessageEvent>,
    status_tx: broadcast::Sender<crate::db::UserStatusEvent>,
) -> Result<()> {
    let (Some(api_id), Some(api_hash)) = (cfg.tg_api_id, cfg.tg_api_hash.clone()) else {
        return Ok(());
    };

    loop {
        let session = Session::load_file_or_create(&session_path)?;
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
                if let Ok(mut m) = connected_map.lock() {
                    m.remove(&account_id);
                    tg_connected.store(!m.is_empty(), Ordering::Relaxed);
                }
                warn!(?err, account_id, "Failed to connect to Telegram MTProto; retrying in 3s");
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                continue;
            }
        };

        if !client.is_authorized().await.unwrap_or(false) {
            if let Ok(mut m) = connected_map.lock() {
                m.remove(&account_id);
                tg_connected.store(!m.is_empty(), Ordering::Relaxed);
                let combined = m.values().cloned().collect::<Vec<_>>().join(" | ");
                if let Ok(mut guard) = tg_account.lock() {
                    *guard = combined;
                }
            }
            warn!(account_id, "Telegram account session is not authorized");
            return Ok(());
        }

        let me = match client.get_me().await {
            Ok(me) => me,
            Err(err) => {
                warn!(?err, account_id, "Cannot identify archive owner; reconnecting");
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                continue;
            }
        };
        let self_user_id = me.id();
        {
            let acc_label = format_account_label(&me);
            let username = me.username().unwrap_or("");
            let full_name = me.full_name();
            let _ = db.update_account_meta(account_id, me.id(), username, &full_name).await;
            if let Ok(mut m) = connected_map.lock() {
                m.insert(account_id, acc_label.clone());
                let combined = m.values().cloned().collect::<Vec<_>>().join(" | ");
                if let Ok(mut guard) = tg_account.lock() {
                    *guard = combined;
                }
            }
            let _ = db.set_kv("owner_user_id", &me.id().to_string()).await;
            info!(account = %acc_label, account_id, "Authenticated Telegram account");
        }

        let vault_chat = resolve_vault_chat(&client, cfg.vault_channel_id).await;
        tg_connected.store(true, Ordering::Relaxed);
        info!(
            vault_enabled = vault_chat.is_some(),
            "Connected to Telegram MTProto; watching for edits and deletions 24/7"
        );

        struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);
        impl Drop for AbortOnDrop {
            fn drop(&mut self) {
                if let Some(h) = self.0.take() {
                    h.abort();
                }
            }
        }

        let meta_client = client.clone();
        let meta_db = db.clone();
        let _meta_guard = AbortOnDrop(Some(tokio::spawn(async move {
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
                        if !archive_eligible(&m) {
                            continue;
                        }
                        let sender_id = m.sender().map(|s| archive_peer(self_user_id, &s).dialog).unwrap_or(0);
                        let _ = meta_db
                            .cache_message(archive_peer(self_user_id, chat), m.id(), sender_id, m.text(), None, m.date())
                            .await;
                    }
                }
                count += 1;
                if count >= 200 {
                    break;
                }
            }
        })));

        let sched_client = client.clone();
        let sched_db = db.clone();
        let _sched_guard = AbortOnDrop(Some(tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            let mut always_tick = 0u64;
            loop {
                tick.tick().await;
                always_tick += 1;
                if always_tick % 10 == 1 {
                    if let Ok(Some(val)) = sched_db.get_kv("always_online").await {
                        if val == "true" {
                            let until_ms = sched_db
                                .get_kv("always_online_until_ms")
                                .await
                                .ok()
                                .flatten()
                                .and_then(|v| v.parse::<i64>().ok())
                                .unwrap_or(0);
                            if until_ms > 0 && chrono::Utc::now().timestamp_millis() >= until_ms {
                                let _ = sched_db.set_kv("always_online", "false").await;
                                let _ = sched_db.set_kv("always_online_until_ms", "0").await;
                                let _ = sched_client.invoke(&grammers_tl_types::functions::account::UpdateStatus { offline: true }).await;
                            } else if let Err(err) = sched_client.invoke(&grammers_tl_types::functions::account::UpdateStatus { offline: false }).await {
                                warn!(?err, "always_online UpdateStatus(offline=false) failed");
                            }
                        }
                    }
                }
                let now_unix = chrono::Utc::now().timestamp();
                if let Ok(due) = sched_db.claim_due_online_tasks(now_unix).await {
                    for task in due {
                        let c = sched_client.clone();
                        let task_db = sched_db.clone();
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
                            let stay_online = task_db
                                .get_kv("always_online")
                                .await
                                .ok()
                                .flatten()
                                .is_some_and(|v| v == "true");
                            if !stay_online {
                                if let Err(err) = c.invoke(&grammers_tl_types::functions::account::UpdateStatus { offline: true }).await {
                                    warn!(?err, task_id = task.id, "UpdateStatus(offline=true) failed");
                                }
                            }
                        });
                    }
                }
            }
        })));

        let mut last_session_save = std::time::Instant::now();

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
                    if archive_eligible(&msg) {
                        let sender_id = msg.sender().map(|s| archive_peer(self_user_id, &s).dialog).unwrap_or(0);
                        let peer = archive_peer(self_user_id, &msg.chat());
                        let mut vault_ref = maybe_archive_media(
                            &client,
                            vault_chat.as_ref(),
                            &msg,
                            cfg.vault_archive_all,
                        )
                        .await;

                        let is_vault_msg = vault_chat.as_ref().is_some_and(|v| v.id() == chat_id);
                        if !is_vault_msg {
                            if let Some((media_kind, file_name)) =
                                maybe_cache_media_bytes(&client, &db, peer, &msg).await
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
                        }

                        if let Err(err) = db
                            .cache_message(
                                peer,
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

                    // 24/7 Smart Auto-Reply & Trigger Engine (only non-outgoing DMs from real users)
                    if !msg.outgoing() {
                        if let Chat::User(u) = msg.chat() {
                            if !u.is_bot() {
                                let ar_client = client.clone();
                                let ar_db = db.clone();
                                let ar_chat = msg.chat().clone();
                                let ar_text = msg.text().to_string();
                                let ar_owner_id = self_user_id;
                                tokio::spawn(async move {
                                    handle_auto_reply_rules(ar_client, ar_db, ar_chat, chat_id, &ar_text, ar_owner_id).await;
                                });
                            }
                        }
                    }
                }
                Ok(Update::MessageEdited(msg)) => {
                    if !archive_eligible(&msg) {
                        continue;
                    }
                    let chat_id = msg.chat().id();
                    if db.is_chat_excluded(chat_id).await.unwrap_or(false) {
                        continue;
                    }
                    match db.record_edit(archive_peer(self_user_id, &msg.chat()), msg.id(), msg.text()).await {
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
                        match db.record_delete(self_user_id, chat_id, *msg_id).await {
                            Ok(Some(event)) => {
                                let _ = tx.send(event);
                            }
                            Ok(None) => {}
                            Err(err) => warn!(?err, msg_id, "Failed to record deleted message"),
                        }
                    }
                }
                Ok(Update::Raw(grammers_tl_types::enums::Update::UserStatus(u))) => {
                    if self_user_id != 0
                        && u.user_id == self_user_id
                        && matches!(u.status, grammers_tl_types::enums::UserStatus::Offline(_))
                    {
                        if let Ok(Some(val)) = db.get_kv("always_online").await {
                            if val == "true" {
                                let until_ms = db
                                    .get_kv("always_online_until_ms")
                                    .await
                                    .ok()
                                    .flatten()
                                    .and_then(|v| v.parse::<i64>().ok())
                                    .unwrap_or(0);
                                if until_ms == 0 || chrono::Utc::now().timestamp_millis() < until_ms {
                                    let _ = client.invoke(&grammers_tl_types::functions::account::UpdateStatus { offline: false }).await;
                                }
                            }
                        }
                    }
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
                    if let Ok(mut m) = connected_map.lock() {
                        m.remove(&account_id);
                        tg_connected.store(!m.is_empty(), Ordering::Relaxed);
                        let combined = m.values().cloned().collect::<Vec<_>>().join(" | ");
                        if let Ok(mut guard) = tg_account.lock() {
                            *guard = combined;
                        }
                    }
                    warn!(?err, account_id, "MTProto update loop error; reconnecting in 3s");
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    break;
                }
            }
            if last_session_save.elapsed() >= std::time::Duration::from_secs(60) {
                last_session_save = std::time::Instant::now();
                let c_clone = client.clone();
                let sp = session_path.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = c_clone.session().save_to_file(&sp);
                }).await;
            }
        }
    }
}

async fn handle_auto_reply_rules(
    client: Client,
    db: SyncDb,
    chat: Chat,
    chat_id: i64,
    incoming_text: &str,
    owner_id: i64,
) {
    let now = chrono::Utc::now().timestamp();
    let Ok(rules) = db.get_active_auto_reply_rules(now).await else {
        return;
    };
    if rules.is_empty() {
        return;
    }
    let text_lower = incoming_text.trim().to_lowercase();
    for rule in rules {
        if rule.only_new_chats {
            if db.has_outgoing_message_in_chat(chat_id, owner_id).await.unwrap_or(true) {
                continue;
            }
        } else if rule.target_chat_id != 0 && rule.target_chat_id.abs() != chat_id.abs() {
            continue;
        }

        let kw_raw = rule.keywords.trim();
        if !kw_raw.is_empty() {
            let matched = kw_raw
                .split(',')
                .map(|k| k.trim().to_lowercase())
                .filter(|k| !k.is_empty())
                .any(|k| text_lower.contains(&k));
            if !matched {
                continue;
            }
        }

        if !rule.one_shot && now - rule.last_triggered_at < 60 {
            continue;
        }

        let claimed = match db.try_claim_auto_reply(rule.id, rule.one_shot, now).await {
            Ok(ok) => ok,
            Err(err) => {
                warn!(?err, rule_id = rule.id, chat_id, "Auto-reply claim failed");
                continue;
            }
        };
        if !claimed {
            continue;
        }

        let delay = rule.delay_sec.clamp(0, 60) as u64;
        if rule.send_typing && delay > 0 {
            let peer = chat.pack().to_input_peer();
            let _ = client
                .invoke(&grammers_tl_types::functions::messages::SetTyping {
                    peer,
                    top_msg_id: None,
                    action: grammers_tl_types::enums::SendMessageAction::SendMessageTypingAction,
                })
                .await;
        }
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
        }
        if let Err(err) = client.send_message(&chat, rule.reply_text.clone()).await {
            warn!(?err, rule_id = rule.id, chat_id, "Auto-reply send_message failed");
            let _ = db
                .release_auto_reply_claim(rule.id, rule.one_shot, rule.last_triggered_at, now)
                .await;
            continue;
        }
        info!(rule_id = rule.id, chat_id, one_shot = rule.one_shot, "Sent 24/7 auto-reply");
        break;
    }
}

#[cfg(test)]
mod tests {
    use super::classify_media;
    use grammers_client::types::{media, Media};
    use grammers_tl_types as tl;

    #[test]
    fn archive_excludes_ttl_and_view_once_media() {
        assert!(super::persistent_message(None, None));
        assert!(!super::persistent_message(Some(20), None));
        let pic = tl::enums::MessageMedia::Photo(tl::types::MessageMediaPhoto {
            spoiler: false, photo: None, ttl_seconds: Some(i32::MAX),
        });
        assert!(!super::persistent_message(None, Some(&pic)));
        let voice = tl::enums::MessageMedia::Document(tl::types::MessageMediaDocument {
            nopremium: false, spoiler: false, video: false, round: false, voice: true,
            document: None, alt_document: None, ttl_seconds: Some(5),
        });
        assert!(!super::persistent_message(None, Some(&voice)));
    }

    fn doc_media(
        mime_type: &str,
        size: i64,
        attributes: Vec<tl::enums::DocumentAttribute>,
    ) -> Media {
        let raw = tl::types::MessageMediaDocument {
            nopremium: false,
            spoiler: false,
            video: false,
            round: false,
            voice: false,
            document: Some(tl::enums::Document::Document(tl::types::Document {
                id: 1,
                access_hash: 2,
                file_reference: Vec::new(),
                date: 0,
                mime_type: mime_type.to_string(),
                size,
                thumbs: None,
                video_thumbs: None,
                dc_id: 1,
                attributes,
            })),
            alt_document: None,
            ttl_seconds: None,
        };
        Media::Document(media::Document::from_raw_media(raw))
    }

    fn filename_attr(name: &str) -> tl::enums::DocumentAttribute {
        tl::enums::DocumentAttribute::Filename(tl::types::DocumentAttributeFilename {
            file_name: name.to_string(),
        })
    }

    #[test]
    fn classify_media_photo() {
        let raw = tl::types::MessageMediaPhoto {
            spoiler: false,
            photo: None,
            ttl_seconds: None,
        };
        let m = Media::Photo(media::Photo::from_raw_media(raw));
        assert_eq!(classify_media(&m), ("photo", None));
    }

    #[test]
    fn classify_media_document_with_name() {
        let m = doc_media(
            "application/pdf",
            1024,
            vec![filename_attr("report.pdf")],
        );
        assert_eq!(
            classify_media(&m),
            ("document", Some("report.pdf".to_string()))
        );
    }

    #[test]
    fn classify_media_document_without_name() {
        // A document with no filename attribute must not yield an empty string name.
        let m = doc_media("application/octet-stream", 10, vec![]);
        assert_eq!(classify_media(&m), ("document", None));
    }

    #[test]
    fn classify_media_document_empty_filename_is_none() {
        // Telegram sometimes sends an empty file_name; it must map to None, not Some("").
        let m = doc_media("image/png", 10, vec![filename_attr("")]);
        assert_eq!(classify_media(&m), ("document", None));
    }

    #[test]
    fn classify_media_unsupported_falls_back_to_media() {
        let raw = tl::types::MessageMediaContact {
            user_id: 1,
            first_name: "A".into(),
            last_name: "B".into(),
            vcard: String::new(),
            phone_number: "+100".into(),
        };
        let m = Media::Contact(media::Contact::from_raw_media(raw));
        assert_eq!(classify_media(&m), ("media", None));
    }
}
