#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;

use chrono::{DateTime, Utc};
use config::{session_path, ClientConfig};
use gram_core::GramSyncClient;
use gram_protocol::{ArchivedMessageEvent, MessageEventKind, PushEventItem, PushEventsRequest};
use grammers_client::{
    types::{Chat, LoginToken, PasswordToken},
    Client, Config, InitParams, SignInError, Update,
};
use grammers_session::Session;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use tauri::{Emitter, State};
use tokio::sync::Mutex;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Serialize)]
pub struct UiChat {
    pub id: i64,
    pub title: String,
    pub kind: String,
    pub last_message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UiMessage {
    pub id: i32,
    pub chat_id: i64,
    pub sender_name: String,
    pub outgoing: bool,
    pub text: String,
    pub new_text: Option<String>,
    pub date: String,
    pub status: String, // "normal" | "deleted" | "edited"
}

#[derive(Debug, Clone, Serialize)]
pub struct AppStatus {
    pub authorized: bool,
    pub ghost_mode: bool,
    pub sync_url: String,
    pub sync_token: String,
    pub last_sync_seq: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncOutcome {
    pub ok: bool,
    pub pulled: usize,
    pub events: Vec<ArchivedMessageEvent>,
    pub error: Option<String>,
}

struct InnerState {
    config: ClientConfig,
    client: Option<Client>,
    login_token: Option<LoginToken>,
    password_token: Option<PasswordToken>,
    chats: HashMap<i64, Chat>,
    /// Deleted & edited messages (local + cloud synced), keyed by chat_id.
    archived_by_chat: HashMap<i64, Vec<UiMessage>>,
    /// Recent live messages cached for local anti-delete detection.
    live_cache: HashMap<(i64, i32), (i64, String, DateTime<Utc>)>,
    watcher_started: bool,
}

type SharedState = Arc<Mutex<InnerState>>;

async fn ensure_client(state: &SharedState) -> Result<Client, String> {
    let mut guard = state.lock().await;
    if let Some(c) = &guard.client {
        return Ok(c.clone());
    }
    let session = Session::load_file_or_create(session_path()).map_err(|e| e.to_string())?;
    let client = Client::connect(Config {
        session,
        api_id: guard.config.api_id,
        api_hash: guard.config.api_hash.clone(),
        params: InitParams {
            catch_up: false,
            ..Default::default()
        },
    })
    .await
    .map_err(|e| e.to_string())?;
    guard.client = Some(client.clone());
    Ok(client)
}

fn spawn_watcher_if_needed(app: tauri::AppHandle, state: SharedState) {
    let state_clone = state.clone();
    tauri::async_runtime::spawn(async move {
        {
            let mut guard = state_clone.lock().await;
            if guard.watcher_started {
                return;
            }
            guard.watcher_started = true;
        }
        let Ok(client) = ensure_client(&state_clone).await else {
            return;
        };
        info!("Nexogram Desktop MTProto watcher started");
        loop {
            match client.next_update().await {
                Ok(Update::NewMessage(msg)) => {
                    let chat_id = msg.chat().id();
                    let msg_id = msg.id();
                    let sender_id = msg.sender().map(|s| s.id()).unwrap_or(0);
                    let text = msg.text().to_string();
                    let date = msg.date();
                    {
                        let mut guard = state_clone.lock().await;
                        guard.chats.insert(chat_id, msg.chat().clone());
                        guard.live_cache.insert((chat_id, msg_id), (sender_id, text, date));
                    }
                    let _ = app.emit("tg-update", chat_id);
                }
                Ok(Update::MessageEdited(msg)) => {
                    let chat_id = msg.chat().id();
                    let msg_id = msg.id();
                    let new_text = msg.text().to_string();
                    let mut guard = state_clone.lock().await;
                    if let Some((_sid, old_text, date)) =
                        guard.live_cache.get(&(chat_id, msg_id)).cloned()
                    {
                        if old_text != new_text {
                            guard.live_cache.insert((chat_id, msg_id), (_sid, new_text.clone(), date));
                            guard.archived_by_chat.entry(chat_id).or_default().push(UiMessage {
                                id: msg_id,
                                chat_id,
                                sender_name: "Редактировано".to_string(),
                                outgoing: false,
                                text: old_text,
                                new_text: Some(new_text),
                                date: date.format("%H:%M").to_string(),
                                status: "edited".to_string(),
                            });
                        }
                    }
                    drop(guard);
                    let _ = app.emit("tg-update", chat_id);
                }
                Ok(Update::MessageDeleted(del)) => {
                    let channel_id = del.channel_id();
                    let mut to_push = Vec::new();
                    let (sync_url, sync_token) = {
                        let mut guard = state_clone.lock().await;
                        for msg_id in del.messages() {
                            let found_key = if let Some(cid) = channel_id {
                                Some((cid, *msg_id))
                            } else {
                                guard
                                    .live_cache
                                    .keys()
                                    .find(|(_, mid)| mid == msg_id)
                                    .copied()
                            };
                            if let Some((cid, mid)) = found_key {
                                if let Some((sender_id, text, date)) = guard.live_cache.remove(&(cid, mid))
                                {
                                    guard.archived_by_chat.entry(cid).or_default().push(UiMessage {
                                        id: mid,
                                        chat_id: cid,
                                        sender_name: "Удалено".to_string(),
                                        outgoing: false,
                                        text: text.clone(),
                                        new_text: None,
                                        date: date.format("%H:%M").to_string(),
                                        status: "deleted".to_string(),
                                    });
                                    to_push.push(PushEventItem {
                                        chat_id: cid,
                                        message_id: mid,
                                        sender_id,
                                        kind: MessageEventKind::Deleted,
                                        text,
                                        new_text: None,
                                        message_date: date,
                                    });
                                    let _ = app.emit("tg-update", cid);
                                }
                            }
                        }
                        (guard.config.sync_url.clone(), guard.config.sync_token.clone())
                    };
                    if !to_push.is_empty() && !sync_url.is_empty() && !sync_token.is_empty() {
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Ok(sync) = GramSyncClient::new(sync_url, sync_token) {
                                let _ = sync.push_events(&PushEventsRequest { events: to_push });
                            }
                        })
                        .await;
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    warn!(?err, "Watcher error; sleeping 3s");
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
            }
            let _ = client.session().save_to_file(session_path());
        }
    });
}

fn merge_archived_event(guard: &mut InnerState, ev: ArchivedMessageEvent) {
    let list = guard.archived_by_chat.entry(ev.chat_id).or_default();
    let status = match ev.kind {
        MessageEventKind::Deleted => "deleted",
        MessageEventKind::Edited => "edited",
    };
    if list.iter().any(|m| m.id == ev.message_id && m.status == status && m.text == ev.text) {
        return;
    }
    list.push(UiMessage {
        id: ev.message_id,
        chat_id: ev.chat_id,
        sender_name: if status == "deleted" {
            "Удалено (облако)".to_string()
        } else {
            "Изменено (облако)".to_string()
        },
        outgoing: false,
        text: ev.text,
        new_text: ev.new_text,
        date: ev.message_date.format("%H:%M").to_string(),
        status: status.to_string(),
    });
}

#[tauri::command]
async fn get_status(app: tauri::AppHandle, state: State<'_, SharedState>) -> Result<AppStatus, String> {
    let client = ensure_client(&state).await?;
    let authorized = client.is_authorized().await.unwrap_or(false);
    if authorized {
        spawn_watcher_if_needed(app, state.inner().clone());
    }
    let guard = state.lock().await;
    Ok(AppStatus {
        authorized,
        ghost_mode: guard.config.ghost_mode,
        sync_url: guard.config.sync_url.clone(),
        sync_token: guard.config.sync_token.clone(),
        last_sync_seq: guard.config.last_sync_seq,
    })
}

#[tauri::command]
async fn request_login_code(state: State<'_, SharedState>, phone: String) -> Result<(), String> {
    let client = ensure_client(&state).await?;
    let token = client
        .request_login_code(phone.trim())
        .await
        .map_err(|e| e.to_string())?;
    let mut guard = state.lock().await;
    guard.login_token = Some(token);
    Ok(())
}

#[tauri::command]
async fn submit_login_code(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    code: String,
) -> Result<String, String> {
    let client = ensure_client(&state).await?;
    let token = {
        let mut guard = state.lock().await;
        guard.login_token.take().ok_or("No active login token")?
    };
    match client.sign_in(&token, code.trim()).await {
        Ok(_) => {
            client.session().save_to_file(session_path()).map_err(|e| e.to_string())?;
            spawn_watcher_if_needed(app, state.inner().clone());
            Ok("ok".to_string())
        }
        Err(SignInError::PasswordRequired(pw_token)) => {
            let mut guard = state.lock().await;
            guard.password_token = Some(pw_token);
            Ok("password_required".to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
async fn submit_2fa_password(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    password: String,
) -> Result<(), String> {
    let client = ensure_client(&state).await?;
    let pw_token = {
        let mut guard = state.lock().await;
        guard.password_token.take().ok_or("No 2FA token")?
    };
    client
        .check_password(pw_token, password)
        .await
        .map_err(|e| e.to_string())?;
    client.session().save_to_file(session_path()).map_err(|e| e.to_string())?;
    spawn_watcher_if_needed(app, state.inner().clone());
    Ok(())
}

#[tauri::command]
async fn list_chats(state: State<'_, SharedState>) -> Result<Vec<UiChat>, String> {
    let client = ensure_client(&state).await?;
    let mut dialogs = client.iter_dialogs();
    let mut out = Vec::new();
    let mut cache_map = HashMap::new();

    while let Some(d) = dialogs.next().await.map_err(|e| e.to_string())? {
        let chat = d.chat().clone();
        let id = chat.id();
        let title = chat.name().to_string();
        let kind = match &chat {
            Chat::User(_) => "dm",
            Chat::Group(_) => "group",
            Chat::Channel(_) => "channel",
        }
        .to_string();
        let last_message = d
            .last_message
            .as_ref()
            .map(|m| m.text().to_string())
            .unwrap_or_default();
        cache_map.insert(id, chat);
        out.push(UiChat {
            id,
            title,
            kind,
            last_message,
        });
        if out.len() >= 50 {
            break;
        }
    }

    let mut guard = state.lock().await;
    guard.chats.extend(cache_map);
    Ok(out)
}

#[tauri::command]
async fn get_messages(state: State<'_, SharedState>, chat_id: i64) -> Result<Vec<UiMessage>, String> {
    let client = ensure_client(&state).await?;
    let (chat, ghost_mode, archived) = {
        let guard = state.lock().await;
        let chat = guard.chats.get(&chat_id).cloned().ok_or("Chat not cached")?;
        let archived = guard.archived_by_chat.get(&chat_id).cloned().unwrap_or_default();
        (chat, guard.config.ghost_mode, archived)
    };

    let mut iter = client.iter_messages(&chat);
    let mut msgs = Vec::new();
    while let Some(m) = iter.next().await.map_err(|e| e.to_string())? {
        let sender_name = m
            .sender()
            .map(|s| s.name().to_string())
            .unwrap_or_else(|| chat.name().to_string());
        let text = if m.text().is_empty() && m.media().is_some() {
            "[Медиафайл]".to_string()
        } else {
            m.text().to_string()
        };
        msgs.push(UiMessage {
            id: m.id(),
            chat_id,
            sender_name,
            outgoing: m.outgoing(),
            text,
            new_text: None,
            date: m.date().format("%H:%M").to_string(),
            status: "normal".to_string(),
        });
        if msgs.len() >= 40 {
            break;
        }
    }
    msgs.reverse();

    if !ghost_mode {
        let _ = client.mark_as_read(&chat).await;
    }

    // Merge archived deleted/edited messages at the end if not already present
    for arch in archived {
        if !msgs.iter().any(|m| m.id == arch.id && m.status == "normal") {
            msgs.push(arch);
        } else if arch.status == "edited" {
            msgs.push(arch);
        }
    }

    Ok(msgs)
}

#[tauri::command]
async fn send_message(state: State<'_, SharedState>, chat_id: i64, text: String) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let client = ensure_client(&state).await?;
    let chat = {
        let guard = state.lock().await;
        guard.chats.get(&chat_id).cloned().ok_or("Chat not cached")?
    };
    client.send_message(&chat, text).await.map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn save_settings(
    state: State<'_, SharedState>,
    sync_url: String,
    sync_token: String,
    ghost_mode: bool,
) -> Result<(), String> {
    let mut guard = state.lock().await;
    guard.config.sync_url = sync_url.trim().to_string();
    guard.config.sync_token = sync_token.trim().to_string();
    guard.config.ghost_mode = ghost_mode;
    guard.config.save().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn sync_now(state: State<'_, SharedState>) -> Result<SyncOutcome, String> {
    let (url, token, since_seq) = {
        let guard = state.lock().await;
        (
            guard.config.sync_url.clone(),
            guard.config.sync_token.clone(),
            guard.config.last_sync_seq,
        )
    };
    if url.is_empty() || token.is_empty() {
        return Ok(SyncOutcome {
            ok: false,
            pulled: 0,
            events: Vec::new(),
            error: Some("Укажите Sync URL и Token".to_string()),
        });
    }

    let res = tokio::task::spawn_blocking(move || {
        let sync = GramSyncClient::new(url, token)?;
        sync.pull_sync(since_seq, 200)
    })
    .await
    .map_err(|e| e.to_string())?;

    match res {
        Ok(resp) => {
            let events = resp.events.clone();
            let count = events.len();
            let mut guard = state.lock().await;
            for ev in resp.events {
                merge_archived_event(&mut guard, ev);
            }
            if resp.next_seq > guard.config.last_sync_seq {
                guard.config.last_sync_seq = resp.next_seq;
                let _ = guard.config.save();
            }
            Ok(SyncOutcome {
                ok: true,
                pulled: count,
                events,
                error: None,
            })
        }
        Err(err) => Ok(SyncOutcome {
            ok: false,
            pulled: 0,
            events: Vec::new(),
            error: Some(err.to_string()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::{merge_archived_event, InnerState};
    use crate::config::ClientConfig;
    use chrono::TimeZone;
    use gram_protocol::{ArchivedMessageEvent, MessageEventKind};

    fn state() -> InnerState {
        InnerState {
            config: ClientConfig::default(),
            client: None,
            login_token: None,
            password_token: None,
            chats: Default::default(),
            archived_by_chat: Default::default(),
            live_cache: Default::default(),
            watcher_started: false,
        }
    }

    fn event(kind: MessageEventKind, chat_id: i64, message_id: i32, text: &str) -> ArchivedMessageEvent {
        let when = chrono::Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        ArchivedMessageEvent {
            seq: 1,
            chat_id,
            message_id,
            sender_id: 7,
            kind,
            text: text.to_string(),
            new_text: None,
            vault_media: None,
            message_date: when,
            observed_at: when,
        }
    }

    #[test]
    fn merge_deleted_event_pushes_ui_message() {
        let mut s = state();
        merge_archived_event(&mut s, event(MessageEventKind::Deleted, 100, 5, "hi"));
        assert_eq!(s.archived_by_chat[&100].len(), 1);
        let m = &s.archived_by_chat[&100][0];
        assert_eq!(m.id, 5);
        assert_eq!(m.text, "hi");
        assert_eq!(m.status, "deleted");
        assert!(m.new_text.is_none());
        assert_eq!(m.date, "12:00");
    }

    #[test]
    fn merge_edited_event_sets_new_text_field() {
        let mut e = event(MessageEventKind::Edited, 100, 6, "old");
        e.new_text = Some("new".into());
        let mut s = state();
        merge_archived_event(&mut s, e);
        let m = &s.archived_by_chat[&100][0];
        assert_eq!(m.status, "edited");
        assert_eq!(m.text, "old");
        assert_eq!(m.new_text.as_deref(), Some("new"));
    }

    #[test]
    fn merge_deduplicates_identical_events() {
        let mut s = state();
        merge_archived_event(&mut s, event(MessageEventKind::Deleted, 1, 2, "x"));
        merge_archived_event(&mut s, event(MessageEventKind::Deleted, 1, 2, "x"));
        assert_eq!(s.archived_by_chat[&1].len(), 1);
    }

    #[test]
    fn same_message_id_different_text_is_kept() {
        // Two different snapshots of one message are both worth keeping.
        let mut s = state();
        merge_archived_event(&mut s, event(MessageEventKind::Deleted, 1, 2, "first"));
        merge_archived_event(&mut s, event(MessageEventKind::Deleted, 1, 2, "second"));
        assert_eq!(s.archived_by_chat[&1].len(), 2);
    }

    #[test]
    fn events_for_unrelated_chats_do_not_interfere() {
        let mut s = state();
        merge_archived_event(&mut s, event(MessageEventKind::Deleted, 1, 2, "a"));
        merge_archived_event(&mut s, event(MessageEventKind::Deleted, 2, 2, "b"));
        assert_eq!(s.archived_by_chat[&1][0].text, "a");
        assert_eq!(s.archived_by_chat[&2][0].text, "b");
        assert_eq!(s.archived_by_chat.len(), 2);
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,grammers_session=warn,grammers_mtproto=warn,grammers_mtsender=warn")),
        )
        .init();

    let cfg = ClientConfig::load();
    let shared: SharedState = Arc::new(Mutex::new(InnerState {
        config: cfg,
        client: None,
        login_token: None,
        password_token: None,
        chats: HashMap::new(),
        archived_by_chat: HashMap::new(),
        live_cache: HashMap::new(),
        watcher_started: false,
    }));

    tauri::Builder::default()
        .manage(shared)
        .invoke_handler(tauri::generate_handler![
            get_status,
            request_login_code,
            submit_login_code,
            submit_2fa_password,
            list_chats,
            get_messages,
            send_message,
            save_settings,
            sync_now,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Nexogram Desktop");
}
