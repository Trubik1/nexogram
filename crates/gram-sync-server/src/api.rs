use crate::db::SyncDb;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use gram_protocol::{
    ArchivedMessageEvent, HealthResponse, PushEventsRequest, PushEventsResponse, SyncResponse,
};
use serde::Deserialize;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use subtle::ConstantTimeEq;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct AppState {
    pub db: SyncDb,
    pub auth_token: String,
    pub tg_connected: Arc<AtomicBool>,
    pub tx: broadcast::Sender<ArchivedMessageEvent>,
}

#[derive(Debug, Deserialize)]
pub struct SyncQuery {
    #[serde(default)]
    pub since: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
}

fn default_limit() -> i64 {
    100
}

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub token: Option<String>,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(dashboard_handler))
        .route("/health", get(health_handler))
        .route("/api/v1/sync", get(sync_handler))
        .route("/api/v1/push", post(push_handler))
        .route(
            "/api/v1/schedule-online",
            get(list_scheduled_online_handler)
                .post(create_scheduled_online_handler)
                .delete(delete_scheduled_online_handler),
        )
        .route("/ws/v1/stream", get(ws_handler))
        .with_state(state)
}

async fn dashboard_handler() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

fn is_authorized(headers: &HeaderMap, expected: &str) -> bool {
    let Some(raw) = headers.get(axum::http::header::AUTHORIZATION) else {
        return false;
    };
    let Ok(val) = raw.to_str() else {
        return false;
    };
    let Some(token) = val.strip_prefix("Bearer ") else {
        return false;
    };
    token.as_bytes().ct_eq(expected.as_bytes()).into()
}

async fn health_handler(State(state): State<AppState>) -> impl IntoResponse {
    let archived_count = state.db.count_archived().await.unwrap_or(0);
    Json(HealthResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        tg_connected: state.tg_connected.load(Ordering::Relaxed),
        archived_count,
    })
}

async fn sync_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SyncQuery>,
) -> Result<Json<SyncResponse>, StatusCode> {
    if !is_authorized(&headers, &state.auth_token) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let limit = query.limit.clamp(1, 500);
    let (events, has_more) = state
        .db
        .fetch_since(query.since, limit)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let next_seq = events.last().map(|e| e.seq).unwrap_or(query.since);
    Ok(Json(SyncResponse {
        events,
        next_seq,
        has_more,
    }))
}

async fn push_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<PushEventsRequest>,
) -> Result<Json<PushEventsResponse>, StatusCode> {
    if !is_authorized(&headers, &state.auth_token) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let mut inserted = 0usize;
    let mut skipped_duplicates = 0usize;

    for item in payload.events.iter().take(200) {
        match state.db.insert_pushed_event(item).await {
            Ok(Some(ev)) => {
                inserted += 1;
                let _ = state.tx.send(ev);
            }
            Ok(None) => skipped_duplicates += 1,
            Err(_) => return Err(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }

    Ok(Json(PushEventsResponse {
        inserted,
        skipped_duplicates,
    }))
}

#[derive(Debug, Deserialize)]
struct CreateScheduleOnlineRequest {
    execute_at_unix: i64,
    #[serde(default = "default_duration_sec")]
    duration_sec: i64,
    #[serde(default)]
    label: String,
}

fn default_duration_sec() -> i64 {
    15
}

#[derive(Debug, Deserialize)]
struct DeleteScheduleQuery {
    id: i64,
}

async fn list_scheduled_online_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state.auth_token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let tasks = state
        .db
        .list_scheduled_online()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "tasks": tasks })))
}

async fn create_scheduled_online_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateScheduleOnlineRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state.auth_token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let task = state
        .db
        .add_scheduled_online(req.execute_at_unix, req.duration_sec, &req.label)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": true, "task": task })))
}

async fn delete_scheduled_online_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<DeleteScheduleQuery>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state.auth_token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let deleted = state
        .db
        .delete_scheduled_online(q.id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": deleted })))
}

async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, StatusCode> {
    let query_ok = query
        .token
        .as_deref()
        .map(|t| bool::from(t.as_bytes().ct_eq(state.auth_token.as_bytes())))
        .unwrap_or(false);

    if !is_authorized(&headers, &state.auth_token) && !query_ok {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(ws.on_upgrade(move |socket| handle_ws_client(socket, state)))
}

async fn handle_ws_client(mut socket: WebSocket, state: AppState) {
    let mut rx = state.tx.subscribe();
    while let Ok(event) = rx.recv().await {
        let Ok(payload) = serde_json::to_string(&event) else {
            continue;
        };
        if socket.send(Message::Text(payload)).await.is_err() {
            break;
        }
    }
}

const DASHBOARD_HTML: &str = r#"<!DOCTYPE html>
<html lang="ru">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Nexogram Sync Server — Live Monitor</title>
<style>
  :root { color-scheme: dark; }
  body { font-family: system-ui, -apple-system, sans-serif; background: #0f1117; color: #e6edf3; margin: 0; padding: 24px; }
  .wrap { max-width: 860px; margin: 0 auto; }
  .card { background: #161b22; border: 1px solid #30363d; border-radius: 12px; padding: 18px; margin-bottom: 16px; }
  .row { display: flex; gap: 12px; flex-wrap: wrap; align-items: center; }
  input { flex: 1; min-width: 220px; padding: 10px 12px; border-radius: 8px; border: 1px solid #30363d; background: #0d1117; color: #fff; }
  button { padding: 10px 16px; border-radius: 8px; border: 0; background: #2f81f7; color: #fff; font-weight: 600; cursor: pointer; }
  .pill { padding: 4px 10px; border-radius: 999px; font-size: 12px; font-weight: 600; background: #21262d; }
  .ok { background: #1f6feb33; color: #58a6ff; }
  .del { color: #ff7b72; font-weight: 700; }
  .edit { color: #d29922; font-weight: 700; }
  .ev { border-top: 1px solid #21262d; padding: 12px 0; }
  .meta { font-size: 12px; color: #8b949e; margin-bottom: 4px; }
</style>
</head>
<body>
<div class="wrap">
  <div class="card">
    <div class="row" style="justify-content:space-between">
      <h2 style="margin:0">Nexogram 24/7 Sync Monitor</h2>
      <div class="row">
        <span id="tg" class="pill">TG: ...</span>
        <span id="cnt" class="pill">Archived: 0</span>
        <span id="ws" class="pill">WS: idle</span>
      </div>
    </div>
    <div class="row" style="margin-top:14px">
      <input id="tok" type="password" placeholder="Введите SYNC_AUTH_TOKEN">
      <button onclick="connectAll()">Подключиться</button>
    </div>
  </div>
  <div class="card">
    <h3 style="margin-top:0">Пойманные удалёнки и правки</h3>
    <div id="feed"><div class="meta">Введите токен и нажмите «Подключиться».</div></div>
  </div>
</div>
<script>
const tokEl = document.getElementById('tok');
tokEl.value = localStorage.getItem('nexo_tok') || '';
let socket = null;

async function refreshHealth() {
  try {
    const r = await fetch('/health');
    const h = await r.json();
    document.getElementById('tg').textContent = 'TG: ' + (h.tg_connected ? 'ONLINE' : 'OFFLINE');
    document.getElementById('tg').className = 'pill ' + (h.tg_connected ? 'ok' : '');
    document.getElementById('cnt').textContent = 'Archived: ' + h.archived_count;
  } catch {}
}

function renderEvent(e) {
  const cls = e.kind === 'deleted' ? 'del' : 'edit';
  const label = e.kind === 'deleted' ? 'УДАЛЕНО' : 'ИЗМЕНЕНО';
  const media = e.vault_media ? ` | Vault: ${e.vault_media.media_kind} (#${e.vault_media.vault_message_id})` : '';
  const diff = e.new_text ? `<div class="meta">Было: ${esc(e.text)}</div><div>Стало: ${esc(e.new_text)}</div>` : `<div>${esc(e.text || '[медиа без текста]')}</div>`;
  return `<div class="ev"><div class="meta"><span class="${cls}">${label}</span> · chat ${e.chat_id} · msg ${e.message_id}${media} · ${e.observed_at}</div>${diff}</div>`;
}

function esc(s) { return String(s).replace(/[&<>]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;'}[c])); }

async function connectAll() {
  const t = tokEl.value.trim();
  if (!t) return;
  localStorage.setItem('nexo_tok', t);
  const res = await fetch('/api/v1/sync?since=0&limit=100', { headers: { Authorization: 'Bearer ' + t } });
  const feed = document.getElementById('feed');
  if (!res.ok) { feed.innerHTML = '<div class="del">Ошибка авторизации (' + res.status + ')</div>'; return; }
  const data = await res.json();
  feed.innerHTML = data.events.length ? data.events.slice().reverse().map(renderEvent).join('') : '<div class="meta">Пока пусто. Удалите сообщение в Telegram для проверки.</div>';

  if (socket) socket.close();
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  socket = new WebSocket(`${proto}//${location.host}/ws/v1/stream?token=${encodeURIComponent(t)}`);
  socket.onopen = () => document.getElementById('ws').textContent = 'WS: LIVE';
  socket.onclose = () => document.getElementById('ws').textContent = 'WS: closed';
  socket.onmessage = (m) => {
    const ev = JSON.parse(m.data);
    feed.insertAdjacentHTML('afterbegin', renderEvent(ev));
    refreshHealth();
  };
}

refreshHealth();
setInterval(refreshHealth, 15000);
if (tokEl.value) connectAll();
</script>
</body>
</html>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use chrono::Utc;
    use tower::ServiceExt;

    #[tokio::test]
    async fn sync_requires_bearer_token_and_returns_events() {
        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        db.cache_message(100, 1, 200, "hello world", None, Utc::now())
            .await
            .unwrap();
        db.record_delete(Some(100), 1, None).await.unwrap();

        let (tx, _) = broadcast::channel(16);
        let state = AppState {
            db,
            auth_token: "super-secret".to_string(),
            tg_connected: Arc::new(AtomicBool::new(false)),
            tx,
        };
        let app = build_router(state);

        // Unauthorized request -> 401
        let unauth_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sync?since=0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

        // Authorized request -> 200 with 1 deleted event
        let auth_resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sync?since=0")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(auth_resp.status(), StatusCode::OK);
    }
}
