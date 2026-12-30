use crate::db::{ChatSummary, SyncDb};
use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{header, HeaderMap, HeaderValue, Request, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use gram_protocol::{
    ArchivedMessageEvent, PushEventsRequest, PushEventsResponse, SyncResponse,
};
use serde::Deserialize;
use std::{
    collections::{hash_map::RandomState, HashMap, HashSet},
    hash::{BuildHasher, Hasher},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tokio::sync::broadcast;

type HmacSha256 = Hmac<Sha256>;
const SESSION_TTL_SECS: i64 = 365 * 24 * 60 * 60;

fn hex_encode(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

fn session_hmac_hex(auth_token: &str, payload: &str) -> String {
    let mut key_mac = HmacSha256::new_from_slice(auth_token.as_bytes())
        .expect("HMAC accepts keys of any length");
    key_mac.update(b"nexogram-session-key-v1");
    let derived_key = key_mac.finalize().into_bytes();

    let mut mac = HmacSha256::new_from_slice(&derived_key)
        .expect("HMAC accepts keys of any length");
    mac.update(payload.as_bytes());
    hex_encode(&mac.finalize().into_bytes())
}

fn sign_session_cookie(auth_token: &str, expires_unix: i64, nonce: &str) -> String {
    let payload = format!("v1.{expires_unix}.{nonce}");
    let sig = session_hmac_hex(auth_token, &payload);
    format!("{payload}.{sig}")
}

fn verify_session_cookie(auth_token: &str, cookie: &str, now_unix: i64) -> bool {
    let mut parts = cookie.split('.');
    let (Some(ver), Some(exp_s), Some(nonce), Some(sig), None) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if ver != "v1" || nonce.is_empty() || nonce.len() > 32 {
        return false;
    }
    if !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Ok(exp) = exp_s.parse::<i64>() else {
        return false;
    };
    if exp <= now_unix {
        return false;
    }
    let payload = format!("v1.{exp}.{nonce}");
    let expected = session_hmac_hex(auth_token, &payload);
    bool::from(expected.as_bytes().ct_eq(sig.as_bytes()))
}

fn url_decode_form_value(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (
                    (bytes[i + 1] as char).to_digit(16),
                    (bytes[i + 2] as char).to_digit(16),
                ) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_login_token(headers: &HeaderMap, body: &[u8]) -> Option<String> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if ct.to_ascii_lowercase().starts_with("application/x-www-form-urlencoded") {
        let form = std::str::from_utf8(body).ok()?;
        for pair in form.split('&') {
            let mut kv = pair.splitn(2, '=');
            let k = kv.next()?;
            let v = kv.next().unwrap_or("");
            if k == "password" || k == "token" {
                return Some(url_decode_form_value(v));
            }
        }
        return None;
    }
    let req: LoginRequest = serde_json::from_slice(body).ok()?;
    Some(req.token)
}

#[derive(Clone)]
pub struct RateLimiter {
    entries: Arc<Mutex<HashMap<String, FailEntry>>>,
}

struct FailEntry {
    failures: u32,
    blocked_until: Option<Instant>,
}

impl RateLimiter {
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn is_blocked(&self, ip: &str) -> bool {
        let Ok(mut map) = self.entries.lock() else {
            return false;
        };
        if let Some(entry) = map.get_mut(ip) {
            if let Some(until) = entry.blocked_until {
                if Instant::now() < until {
                    return true;
                }
                entry.blocked_until = None;
                entry.failures = 0;
            }
        }
        false
    }

    pub fn record_failure(&self, ip: &str) -> bool {
        let Ok(mut map) = self.entries.lock() else {
            return false;
        };
        let now = Instant::now();
        if map.len() >= 4096 {
            map.retain(|_, v| v.blocked_until.is_some_and(|u| u > now));
            if map.len() >= 4096 {
                map.clear();
            }
        }
        let entry = map.entry(ip.to_string()).or_insert(FailEntry {
            failures: 0,
            blocked_until: None,
        });
        entry.failures += 1;
        if entry.failures >= 5 {
            entry.blocked_until = Some(now + Duration::from_secs(15 * 60));
            return true;
        }
        false
    }

    pub fn reset(&self, ip: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(ip);
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: SyncDb,
    pub auth_token: String,
    pub tg_connected: Arc<AtomicBool>,
    pub tg_account: Arc<Mutex<String>>,
    pub tx: broadcast::Sender<ArchivedMessageEvent>,
    pub status_tx: broadcast::Sender<crate::db::UserStatusEvent>,
    pub sessions: Arc<Mutex<HashSet<String>>>,
    pub revoked_sessions: Arc<Mutex<HashSet<String>>>,
    pub rate_limiter: RateLimiter,
    pub seq_counter: Arc<AtomicU64>,
    pub cfg: Option<crate::config::ServerConfig>,
    pub reload_notify: Arc<tokio::sync::Notify>,
    pub web_logins: crate::tg_watcher::WebLoginMap,
}

impl AppState {
    pub fn new(
        db: SyncDb,
        auth_token: String,
        tg_connected: Arc<AtomicBool>,
        tx: broadcast::Sender<ArchivedMessageEvent>,
        status_tx: broadcast::Sender<crate::db::UserStatusEvent>,
    ) -> Self {
        Self {
            db,
            auth_token,
            tg_connected,
            tg_account: Arc::new(Mutex::new(String::new())),
            tx,
            status_tx,
            sessions: Arc::new(Mutex::new(HashSet::new())),
            revoked_sessions: Arc::new(Mutex::new(HashSet::new())),
            rate_limiter: RateLimiter::new(),
            seq_counter: Arc::new(AtomicU64::new(1)),
            cfg: None,
            reload_notify: Arc::new(tokio::sync::Notify::new()),
            web_logins: Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new())),
        }
    }

    pub fn with_tg_account(mut self, tg_account: Arc<Mutex<String>>) -> Self {
        self.tg_account = tg_account;
        self
    }

    pub fn with_multi_account(
        mut self,
        cfg: crate::config::ServerConfig,
        reload_notify: Arc<tokio::sync::Notify>,
        web_logins: crate::tg_watcher::WebLoginMap,
    ) -> Self {
        self.cfg = Some(cfg);
        self.reload_notify = reload_notify;
        self.web_logins = web_logins;
        self
    }

    fn generate_session_nonce(&self) -> String {
        let seq = self.seq_counter.fetch_add(1, Ordering::Relaxed);
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(seq);
        let w1 = hasher.finish();
        hasher.write_u64(seq.wrapping_add(1));
        let w2 = hasher.finish();
        format!("{w1:016x}{w2:016x}")
    }

    fn create_session(&self) -> String {
        let expires = chrono::Utc::now().timestamp() + SESSION_TTL_SECS;
        let nonce = self.generate_session_nonce();
        let sid = sign_session_cookie(&self.auth_token, expires, &nonce);
        if let Ok(mut s) = self.sessions.lock() {
            s.insert(sid.clone());
        }
        sid
    }

    fn hash_session_id(sid: &str) -> String {
        use sha2::Digest;
        let mut hasher = Sha256::new();
        hasher.update(sid.as_bytes());
        hex_encode(&hasher.finalize())
    }

    fn has_session(&self, sid: &str) -> bool {
        let sid_hash = Self::hash_session_id(sid);
        if let Ok(revoked) = self.revoked_sessions.lock() {
            if revoked.contains(&sid_hash)
                || revoked
                    .iter()
                    .any(|r| bool::from(r.as_bytes().ct_eq(sid.as_bytes())))
            {
                return false;
            }
        }
        if let Ok(s) = self.sessions.lock() {
            if s.iter()
                .any(|existing| bool::from(existing.as_bytes().ct_eq(sid.as_bytes())))
            {
                return true;
            }
        }
        verify_session_cookie(&self.auth_token, sid, chrono::Utc::now().timestamp())
    }

    fn remove_session(&self, sid: &str) {
        if let Ok(mut s) = self.sessions.lock() {
            s.remove(sid);
        }
        let sid_hash = Self::hash_session_id(sid);
        if let Ok(mut revoked) = self.revoked_sessions.lock() {
            if revoked.len() < 8192 {
                revoked.insert(sid_hash);
            }
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SyncQuery {
    /// Omit for the original desktop feed. Zero selects unassigned records only.
    pub owner_user_id: Option<i64>,
    #[serde(default)]
    pub since: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
}

fn default_limit() -> i64 {
    100
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    #[serde(alias = "password")]
    pub token: String,
}

#[derive(Debug, Deserialize)]
pub struct ExcludedChatRequest {
    pub chat_id: i64,
    #[serde(default)]
    pub purge: bool,
}

#[derive(Debug, Deserialize)]
pub struct ExcludedChatQuery {
    pub chat_id: i64,
}

#[derive(Debug, Deserialize)]
pub struct BulkExcludeRequest {
    #[serde(default)]
    pub chat_ids: Vec<i64>,
    #[serde(default = "default_true")]
    pub exclude: bool,
    #[serde(default)]
    pub purge: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, serde::Serialize, Deserialize)]
pub struct BackupPayload {
    pub events: Vec<crate::db::BackupEvent>,
    #[serde(default)]
    pub excluded_chats: Vec<i64>,
    #[serde(default)]
    pub media: Vec<crate::db::BackupMediaItem>,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(dashboard_handler))
        .route("/app.js", get(app_js_handler))
        .route("/delete-demo", get(delete_demo_handler))
        .route("/delete-demo.js", get(delete_demo_js_handler))
        .route("/health", get(health_handler))
        .route("/api/v1/status", get(status_handler))
        .route("/api/v1/me", get(me_handler))
        .route("/api/v1/accounts", get(list_accounts_handler))
        .route("/api/v1/accounts/login/start", post(start_account_login_handler))
        .route("/api/v1/accounts/login/verify", post(verify_account_login_handler))
        .route("/api/v1/accounts/import", post(import_account_handler))
        .route("/api/v1/accounts/:id", axum::routing::delete(delete_account_handler))
        .route("/api/v1/auth/login", post(login_handler))
        .route("/api/v1/auth/logout", post(logout_handler))
        .route("/api/v1/sync", get(sync_handler))
        .route("/api/v1/push", post(push_handler))
        .route("/api/v1/chats", get(list_chats_handler))
        .route("/api/v1/chats/:id/avatar", get(chat_avatar_handler))
        .route("/api/v1/chats/:id/events", get(chat_events_handler))
        .route("/api/v1/media/:chat_id/:message_id", get(media_handler))
        .route(
            "/api/v1/excluded-chats",
            get(list_excluded_chats_handler)
                .post(add_excluded_chat_handler)
                .delete(remove_excluded_chat_handler),
        )
        .route("/api/v1/excluded-chats/bulk", post(bulk_excluded_chats_handler))
        .route("/api/v1/backup", get(backup_handler))
        .route("/api/v1/backup/restore", post(restore_backup_handler).layer(axum::extract::DefaultBodyLimit::max(32 * 1024 * 1024)))
        .route("/api/v1/ai/proxy", post(ai_proxy_handler))
        .route(
            "/api/v1/always-online",
            get(get_always_online_handler).post(set_always_online_handler),
        )
        .route(
            "/api/v1/fake-notifications",
            get(list_fake_notifications_handler).post(create_fake_notification_handler),
        )
        .route("/api/v1/fake-notifications/:id/ack", post(ack_fake_notification_handler))
        .route("/api/v1/fake-notifications/:id", axum::routing::delete(delete_fake_notification_handler))
        .route(
            "/api/v1/schedule-online",
            get(list_scheduled_online_handler)
                .post(create_scheduled_online_handler)
                .delete(delete_scheduled_online_handler),
        )
        .route(
            "/api/v1/scheduled-online",
            get(list_scheduled_online_handler)
                .post(create_scheduled_online_handler)
                .delete(delete_scheduled_online_handler),
        )
        .route(
            "/api/v1/online-tracker",
            get(list_online_tracker_handler)
                .post(track_user_handler)
                .delete(untrack_user_handler),
        )
        .route(
            "/api/v1/auto-replies",
            get(list_auto_replies_handler).post(create_auto_reply_handler),
        )
        .route("/api/v1/auto-replies/:id/toggle", post(toggle_auto_reply_handler))
        .route("/api/v1/auto-replies/:id", axum::routing::delete(delete_auto_reply_handler))
        .route("/ws/v1/stream", get(ws_handler))
        .route("/ws/v1/status-stream", get(ws_status_handler))
        .route("/api/v1/app/version", get(app_version_handler))
        .route("/api/v1/app/publish", post(app_publish_handler))
        .route(
            "/api/v1/app/upload",
            post(app_upload_handler).layer(axum::extract::DefaultBodyLimit::max(160 * 1024 * 1024)),
        )
        .route("/api/v1/app/download", get(app_download_handler))
        .layer(middleware::from_fn_with_state(state.clone(), security_middleware))
        .with_state(state)
}

fn extract_client_ip(headers: &HeaderMap) -> String {
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        // Behind reverse proxies that append the connecting client IP, take the rightmost non-empty entry
        // so clients cannot spoof the leftmost value to bypass rate limiting.
        if let Some(last) = xff.split(',').rev().map(str::trim).find(|s| !s.is_empty()) {
            return last.to_string();
        }
    }
    if let Some(real) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
        let trimmed = real.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "local".to_string()
}

async fn security_middleware(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let is_login = path == "/api/v1/auth/login";
    let ip = extract_client_ip(req.headers());
    if is_login && state.rate_limiter.is_blocked(&ip) {
        let mut resp = (StatusCode::TOO_MANY_REQUESTS, "Too many failed attempts").into_response();
        attach_security_headers(&mut resp);
        return resp;
    }

    let mut resp = next.run(req).await;
    if path.starts_with("/api/v1/")
        && !path.starts_with("/api/v1/app/")
    {
        resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    }
    if is_login
        && resp.status() == StatusCode::UNAUTHORIZED
        && state.rate_limiter.record_failure(&ip)
    {
        *resp.status_mut() = StatusCode::TOO_MANY_REQUESTS;
    }
    attach_security_headers(&mut resp);
    resp
}

fn attach_security_headers(resp: &mut Response) {
    let headers = resp.headers_mut();
    headers.insert(
        header::STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static("max-age=31536000; includeSubDomains; preload"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), microphone=(), geolocation=(), interest-cohort=()"),
    );
    headers.insert(
        header::HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' wss:; frame-ancestors 'none'; base-uri 'self'; form-action 'self'",
        ),
    );
}

async fn dashboard_handler() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

async fn app_js_handler() -> Response {
    (
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/javascript; charset=utf-8"),
        )],
        APP_JS,
    )
        .into_response()
}

async fn delete_demo_handler() -> Html<&'static str> {
    Html(include_str!("delete_demo.html"))
}

async fn delete_demo_js_handler() -> Response {
    (
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/javascript; charset=utf-8"),
        )],
        include_str!("delete_demo.js"),
    )
        .into_response()
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let trimmed = part.trim();
        if let Some(val) = trimmed.strip_prefix(name).and_then(|s| s.strip_prefix('=')) {
            return Some(val);
        }
    }
    None
}

fn is_authorized(headers: &HeaderMap, state: &AppState) -> bool {
    if let Some(raw) = headers.get(header::AUTHORIZATION) {
        if let Ok(val) = raw.to_str() {
            if let Some(token) = val.strip_prefix("Bearer ") {
                if bool::from(token.as_bytes().ct_eq(state.auth_token.as_bytes())) {
                    return true;
                }
            }
        }
    }
    if let Some(sid) = extract_cookie(headers, "nexogram_session") {
        if state.has_session(sid) {
            return true;
        }
    }
    false
}

async fn login_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_form = ct.starts_with("application/x-www-form-urlencoded");
    let Some(token) = parse_login_token(&headers, &body) else {
        return Err(StatusCode::BAD_REQUEST);
    };
    if !bool::from(token.trim().as_bytes().ct_eq(state.auth_token.as_bytes())) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let ip = extract_client_ip(&headers);
    state.rate_limiter.reset(&ip);
    let sid = state.create_session();
    let is_https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("https"))
        .unwrap_or(false);
    let secure_attr = if is_https { "; Secure" } else { "" };
    let cookie = format!(
        "nexogram_session={sid}; HttpOnly; SameSite=Lax; Path=/; Max-Age={SESSION_TTL_SECS}{secure_attr}"
    );
    let mut resp = if is_form {
        axum::response::Redirect::to("/").into_response()
    } else {
        Json(serde_json::json!({ "ok": true })).into_response()
    };
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    Ok(resp)
}

async fn logout_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    if let Some(sid) = extract_cookie(&headers, "nexogram_session") {
        let now = chrono::Utc::now().timestamp();
        let valid_signed = verify_session_cookie(&state.auth_token, sid, now);
        let in_mem = state.sessions.lock().is_ok_and(|s| s.contains(sid));
        if valid_signed || in_mem {
            state.remove_session(sid);
            if valid_signed {
                let exp = sid
                    .split('.')
                    .nth(1)
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(now + SESSION_TTL_SECS);
                let sid_hash = AppState::hash_session_id(sid);
                let _ = state.db.revoke_session_hash(&sid_hash, exp, now).await;
            }
        }
    }
    let is_https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("https"))
        .unwrap_or(false);
    let cookie = if is_https {
        "nexogram_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0; Secure"
    } else {
        "nexogram_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"
    };
    let mut resp = Json(serde_json::json!({ "ok": true })).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static(cookie),
    );
    resp
}

async fn me_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let account = state
        .tg_account
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let user_id = state
        .db
        .get_kv("owner_user_id")
        .await
        .ok()
        .flatten()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let accounts = state.db.list_accounts().await.unwrap_or_default();
    Ok(Json(serde_json::json!({
        "tg_connected": state.tg_connected.load(Ordering::Relaxed),
        "account": account,
        "user_id": user_id,
        "accounts": accounts,
    })))
}

#[derive(Debug, Deserialize)]
struct AccountLoginStartRequest {
    phone: String,
}

#[derive(Debug, Deserialize)]
struct AccountLoginVerifyRequest {
    login_id: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AccountImportRequest {
    session_b64: String,
}

async fn list_accounts_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let items = state.db.list_accounts().await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let active_label = state.tg_account.lock().map(|g| g.clone()).unwrap_or_default();
    Ok(Json(serde_json::json!({
        "items": items,
        "active_label": active_label,
        "tg_connected": state.tg_connected.load(Ordering::Relaxed),
    })))
}

async fn start_account_login_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AccountLoginStartRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    if !is_authorized(&headers, &state) {
        return Err((StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "unauthorized"}))));
    }
    let Some(cfg) = &state.cfg else {
        return Err((StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "TG_API_ID / TG_API_HASH not configured"}))));
    };
    match crate::tg_watcher::start_web_login(cfg, &state.web_logins, req.phone).await {
        Ok(login_id) => Ok(Json(serde_json::json!({ "ok": true, "login_id": login_id }))),
        Err(err) => Err((StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": err.to_string() })))),
    }
}

async fn verify_account_login_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AccountLoginVerifyRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    if !is_authorized(&headers, &state) {
        return Err((StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "unauthorized"}))));
    }
    match crate::tg_watcher::verify_web_login(
        &state.db,
        &state.web_logins,
        &state.reload_notify,
        &req.login_id,
        req.code,
        req.password,
    )
    .await
    {
        Ok(val) => Ok(Json(val)),
        Err(err) => Err((StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": err.to_string() })))),
    }
}

async fn import_account_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AccountImportRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    if !is_authorized(&headers, &state) {
        return Err((StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "unauthorized"}))));
    }
    let Some(cfg) = &state.cfg else {
        return Err((StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "TG_API_ID / TG_API_HASH not configured"}))));
    };
    match crate::tg_watcher::import_session_b64(cfg, &state.db, &state.reload_notify, req.session_b64).await {
        Ok(val) => Ok(Json(val)),
        Err(err) => Err((StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": err.to_string() })))),
    }
}

async fn delete_account_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    state
        .db
        .delete_account(id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    state.reload_notify.notify_one();
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn health_handler() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn status_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let archived_count = state.db.count_archived().await.unwrap_or(0);
    Ok(Json(serde_json::json!({
        "status": "ok",
        "tg_connected": state.tg_connected.load(Ordering::Relaxed),
        "archived_count": archived_count,
        "auth_ok": true,
    })))
}

async fn list_chats_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ChatSummary>>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let chats = state
        .db
        .list_chat_summaries()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(chats))
}

async fn chat_avatar_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(chat_id): Path<i64>,
) -> Result<Response, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let Some(bytes) = state
        .db
        .get_chat_avatar(chat_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    else {
        return Err(StatusCode::NOT_FOUND);
    };
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    Ok(resp)
}

#[derive(Deserialize)]
struct MediaScope {
    owner_user_id: Option<i64>,
}

async fn media_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(scope): Query<MediaScope>,
    Path((chat_id, message_id)): Path<(i64, i32)>,
) -> Result<Response, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let media = match scope.owner_user_id {
        Some(id) if id > 0 => state.db.archived_media(id, chat_id, message_id).await,
        Some(0) | None => state.db.get_message_media(chat_id, message_id).await,
        Some(_) => return Err(StatusCode::BAD_REQUEST),
    };
    let Some((mime, bytes)) = media.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)? else {
        return Err(StatusCode::NOT_FOUND);
    };
    let safe_mime = match mime.as_str() {
        "image/jpeg" | "image/png" | "image/webp" | "image/gif"
        | "audio/ogg" | "audio/opus" | "audio/mpeg" | "audio/mp4" | "audio/wav" | "audio/flac"
        | "video/mp4" | "video/webm" | "video/quicktime" => mime.as_str(),
        _ => "application/octet-stream",
    };
    let mut resp = Response::new(Body::from(bytes));
    let ct = HeaderValue::from_str(safe_mime).unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    if safe_mime == "application/octet-stream" {
        resp.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment"),
        );
    }
    if let Some(owner) = scope.owner_user_id {
        let header = HeaderValue::from_str(&owner.to_string()).map_err(|_| StatusCode::BAD_REQUEST)?;
        resp.headers_mut().insert("x-nexogram-owner", header);
    }
    Ok(resp)
}

async fn list_excluded_chats_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let chat_ids = state
        .db
        .list_excluded_chats()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "chat_ids": chat_ids })))
}

async fn add_excluded_chat_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ExcludedChatRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    state
        .db
        .set_chat_excluded(body.chat_id, true)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let purged = if body.purge {
        state
            .db
            .purge_chat_events(body.chat_id)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    } else {
        0
    };
    Ok(Json(serde_json::json!({ "ok": true, "purged": purged })))
}

async fn remove_excluded_chat_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ExcludedChatQuery>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    state
        .db
        .set_chat_excluded(q.chat_id, false)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn chat_events_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(chat_id): Path<i64>,
) -> Result<Json<Vec<ArchivedMessageEvent>>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let events = state
        .db
        .fetch_chat_events(chat_id, 300)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(events))
}

async fn bulk_excluded_chats_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<BulkExcludeRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let purged = state
        .db
        .bulk_set_excluded(&body.chat_ids, body.exclude, body.purge)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "count": body.chat_ids.len(),
        "purged": purged,
    })))
}

fn has_backup_confirmation(headers: &HeaderMap, state: &AppState) -> bool {
    if let Some(raw) = headers.get("x-nexogram-confirm").and_then(|v| v.to_str().ok()) {
        if bool::from(raw.trim().as_bytes().ct_eq(state.auth_token.as_bytes())) {
            return true;
        }
    }
    if let Some(raw) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(tok) = raw.strip_prefix("Bearer ") {
            if bool::from(tok.as_bytes().ct_eq(state.auth_token.as_bytes())) {
                return true;
            }
        }
    }
    false
}

async fn backup_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if !is_authorized(&headers, &state) || !has_backup_confirmation(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let events = state
        .db
        .fetch_all_events_for_backup()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let excluded_chats = state
        .db
        .list_excluded_chats()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let media = state
        .db
        .fetch_all_media_for_backup()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let payload = BackupPayload {
        events,
        excluded_chats,
        media,
    };
    let json = serde_json::to_vec(&payload).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut resp = Response::new(Body::from(json));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"nexogram_backup.json\""),
    );
    Ok(resp)
}

async fn restore_backup_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<BackupPayload>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) || !has_backup_confirmation(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    // Pre-validate every media item's base64 before committing events so malformed backups fail cleanly with 400.
    {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        for item in &payload.media {
            if STANDARD.decode(&item.data_base64).is_err() {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
    }
    let restored = state
        .db
        .restore_backup(&payload.events, &payload.excluded_chats)
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let restored_media = state
        .db
        .restore_backup_media(&payload.media)
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(serde_json::json!({ "ok": true, "restored": restored, "restored_media": restored_media })))
}

#[derive(Debug, Deserialize)]
struct AiProxyMessage {
    role: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct AiProxyRequest {
    provider: String,
    api_key: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    system_prompt: String,
    #[serde(default)]
    messages: Vec<AiProxyMessage>,
}

fn is_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let octets = v4.octets();
            let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || is_cgnat
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_ip(std::net::IpAddr::V4(v4));
            }
            let seg0 = v6.segments()[0];
            let is_ula = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_ula
                || is_link_local
        }
    }
}

fn validate_ai_base_url(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(trimmed).map_err(|_| "Некорректный Base URL")?;
    if url.scheme() != "https" {
        return Err("Base URL должен использовать HTTPS");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Base URL не должен содержать учётные данные");
    }
    let host = url.host_str().ok_or("Base URL должен содержать хост")?;
    let host_lower = host.to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        return Err("Внутренние хосты запрещены");
    }
    let ip_candidate = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = ip_candidate.parse::<std::net::IpAddr>() {
        if is_blocked_ip(ip) {
            return Err("Приватные и локальные IP-адреса запрещены");
        }
    }
    Ok(trimmed.to_string())
}

async fn ai_proxy_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AiProxyRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let key = req.api_key.trim();
    if key.is_empty() {
        return Ok(Json(serde_json::json!({ "ok": false, "error": "API-ключ не задан" })));
    }

    let prov = req.provider.trim().to_ascii_lowercase();
    let custom_model = req.model.trim();
    let custom_url = req.base_url.trim().trim_end_matches('/');
    let validated_custom_url = if custom_url.is_empty() {
        None
    } else {
        match validate_ai_base_url(custom_url) {
            Ok(u) => Some(u),
            Err(msg) => return Ok(Json(serde_json::json!({ "ok": false, "error": msg }))),
        }
    };

    let (url, model, is_gemini) = match prov.as_str() {
        "gemini" => {
            let m = if custom_model.is_empty() { "gemini-2.5-flash" } else { custom_model };
            if !m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.') {
                return Ok(Json(serde_json::json!({ "ok": false, "error": "Некорректное имя модели Gemini" })));
            }
            (
                format!("https://generativelanguage.googleapis.com/v1beta/models/{m}:generateContent"),
                m.to_string(),
                true,
            )
        }
        "openai" => {
            let m = if custom_model.is_empty() { "gpt-4o-mini" } else { custom_model };
            let b = validated_custom_url.as_deref().unwrap_or("https://api.openai.com/v1");
            (format!("{b}/chat/completions"), m.to_string(), false)
        }
        "openrouter" => {
            let m = if custom_model.is_empty() { "google/gemini-2.5-flash" } else { custom_model };
            let b = validated_custom_url.as_deref().unwrap_or("https://openrouter.ai/api/v1");
            (format!("{b}/chat/completions"), m.to_string(), false)
        }
        "groq" => {
            let m = if custom_model.is_empty() { "llama-3.3-70b-versatile" } else { custom_model };
            let b = validated_custom_url.as_deref().unwrap_or("https://api.groq.com/openai/v1");
            (format!("{b}/chat/completions"), m.to_string(), false)
        }
        "deepseek" => {
            let m = if custom_model.is_empty() { "deepseek-chat" } else { custom_model };
            let b = validated_custom_url.as_deref().unwrap_or("https://api.deepseek.com");
            (format!("{b}/chat/completions"), m.to_string(), false)
        }
        "custom" => {
            let Some(base) = validated_custom_url else {
                return Ok(Json(serde_json::json!({ "ok": false, "error": "Для Custom-провайдера нужно указать Base URL" })));
            };
            let m = if custom_model.is_empty() { "gpt-4o-mini" } else { custom_model };
            let u = if base.ends_with("/chat/completions") {
                base
            } else {
                format!("{base}/chat/completions")
            };
            (u, m.to_string(), false)
        }
        _ => {
            return Ok(Json(serde_json::json!({ "ok": false, "error": format!("Неизвестный провайдер: {}", req.provider) })));
        }
    };

    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(e) => return Ok(Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    };

    let mut builder = client.post(&url).header("Content-Type", "application/json");
    let body = if is_gemini {
        builder = builder.header("x-goog-api-key", key);
        let contents: Vec<serde_json::Value> = req
            .messages
            .iter()
            .map(|m| {
                let role = if m.role == "assistant" || m.role == "model" { "model" } else { "user" };
                serde_json::json!({ "role": role, "parts": [{ "text": m.content }] })
            })
            .collect();
        let mut b = serde_json::json!({
            "contents": contents,
            "generationConfig": { "temperature": 0.4 }
        });
        if !req.system_prompt.trim().is_empty() {
            b["systemInstruction"] = serde_json::json!({ "parts": [{ "text": req.system_prompt }] });
        }
        b
    } else {
        builder = builder.header("Authorization", format!("Bearer {key}"));
        let mut messages = Vec::new();
        if !req.system_prompt.trim().is_empty() {
            messages.push(serde_json::json!({ "role": "system", "content": req.system_prompt }));
        }
        for m in &req.messages {
            let role = if m.role == "assistant" { "assistant" } else { "user" };
            messages.push(serde_json::json!({ "role": role, "content": m.content }));
        }
        serde_json::json!({ "model": model, "messages": messages, "temperature": 0.4 })
    };

    let resp = match builder.json(&body).send().await {
        Ok(r) => r,
        Err(e) => {
            let msg = if e.is_timeout() {
                "Таймаут запроса к AI-провайдеру"
            } else {
                "Ошибка сети при обращении к AI-провайдеру"
            };
            return Ok(Json(serde_json::json!({ "ok": false, "error": msg })));
        }
    };
    let status = resp.status();
    let val: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => return Ok(Json(serde_json::json!({ "ok": false, "error": format!("HTTP {status}: {e}") }))),
    };

    if let Some(err_msg) = val.get("error").and_then(|e| e.get("message")).and_then(|m| m.as_str()) {
        return Ok(Json(serde_json::json!({ "ok": false, "error": err_msg })));
    }

    let reply = if is_gemini {
        val.get("candidates")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("content"))
            .and_then(|c| c.get("parts"))
            .and_then(|p| p.as_array())
            .map(|parts| {
                parts.iter().filter_map(|p| p.get("text").and_then(|t| t.as_str())).collect::<Vec<_>>().join("")
            })
            .unwrap_or_default()
    } else {
        val.get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .to_string()
    };

    if reply.trim().is_empty() {
        return Ok(Json(serde_json::json!({ "ok": false, "error": format!("Пустой ответ от ИИ (HTTP {status})") })));
    }

    Ok(Json(serde_json::json!({ "ok": true, "reply": reply })))
}

#[derive(Debug, Deserialize)]
struct AlwaysOnlineRequest {
    enabled: bool,
    #[serde(default)]
    until_ms: i64,
}

async fn get_always_online_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let mut enabled = state
        .db
        .get_kv("always_online")
        .await
        .ok()
        .flatten()
        .map(|v| v == "true")
        .unwrap_or(false);
    let mut until_ms = state
        .db
        .get_kv("always_online_until_ms")
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    if enabled && until_ms > 0 && chrono::Utc::now().timestamp_millis() >= until_ms {
        enabled = false;
        until_ms = 0;
        let _ = state.db.set_kv("always_online", "false").await;
        let _ = state.db.set_kv("always_online_until_ms", "0").await;
    }
    Ok(Json(serde_json::json!({ "enabled": enabled, "until_ms": until_ms })))
}

async fn set_always_online_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AlwaysOnlineRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let until_ms = if body.enabled { body.until_ms.max(0) } else { 0 };
    state
        .db
        .set_kv("always_online", if body.enabled { "true" } else { "false" })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    state
        .db
        .set_kv("always_online_until_ms", &until_ms.to_string())
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": true, "enabled": body.enabled, "until_ms": until_ms })))
}

#[derive(Debug, Deserialize)]
struct CreateFakeNotificationRequest {
    sender_name: String,
    text: String,
    #[serde(default)]
    avatar_base64: String,
    trigger_at_unix: i64,
}

#[derive(Debug, Deserialize)]
struct AckFakeNotificationRequest {
    #[serde(default)]
    target: String,
}

async fn list_fake_notifications_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let items = state
        .db
        .list_fake_notifications()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "items": items })))
}

async fn create_fake_notification_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CreateFakeNotificationRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.sender_name.trim().is_empty() || body.text.trim().is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let avatar = body.avatar_base64.trim();
    if !avatar.is_empty()
        && !(avatar.starts_with("data:image/png;base64,")
            || avatar.starts_with("data:image/jpeg;base64,")
            || avatar.starts_with("data:image/webp;base64,")
            || avatar.starts_with("data:image/gif;base64,"))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let id = state
        .db
        .add_fake_notification(
            body.sender_name.trim(),
            body.text.trim(),
            avatar,
            body.trigger_at_unix,
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": true, "id": id })))
}

async fn ack_fake_notification_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<AckFakeNotificationRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    state
        .db
        .ack_fake_notification(id, &body.target)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn delete_fake_notification_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    state
        .db
        .delete_fake_notification(id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(serde::Serialize)]
struct SyncPage {
    #[serde(flatten)]
    page: SyncResponse,
    // The client must see its scope echoed before merging messages into a chat.
    #[serde(skip_serializing_if = "Option::is_none")]
    owner_user_id: Option<i64>,
}

async fn sync_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SyncQuery>,
) -> Result<Json<SyncPage>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    if query.since < 0 || query.owner_user_id.is_some_and(|id| id < 0) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let limit = query.limit.clamp(1, 500);
    let (events, has_more) = state
        .db
        .sync_page(query.since, limit, query.owner_user_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let next_seq = events.last().map(|e| e.seq).unwrap_or(query.since);
    Ok(Json(SyncPage {
        page: SyncResponse { events, next_seq, has_more },
        owner_user_id: query.owner_user_id,
    }))
}

async fn push_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<PushEventsRequest>,
) -> Result<Json<PushEventsResponse>, StatusCode> {
    if !is_authorized(&headers, &state) {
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
    if !is_authorized(&headers, &state) {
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
    if !is_authorized(&headers, &state) {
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
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let deleted = state
        .db
        .delete_scheduled_online(q.id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": deleted })))
}

#[derive(Debug, Deserialize)]
struct TrackerQuery {
    user_id: Option<i64>,
    #[serde(default = "default_tracker_limit")]
    limit: i64,
}

fn default_tracker_limit() -> i64 {
    50
}

#[derive(Debug, Deserialize)]
struct TrackUserRequest {
    user_id: i64,
    #[serde(default)]
    label: String,
}

#[derive(Debug, Deserialize)]
struct UntrackQuery {
    user_id: i64,
}

async fn list_online_tracker_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<TrackerQuery>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let tracked = state
        .db
        .list_tracked_users()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let events = state
        .db
        .list_user_status_events(q.user_id, q.limit)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "tracked": tracked, "events": events })))
}

async fn track_user_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TrackUserRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    state
        .db
        .add_tracked_user(req.user_id, &req.label)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn untrack_user_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<UntrackQuery>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let ok = state
        .db
        .remove_tracked_user(q.user_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": ok })))
}

#[derive(Debug, Deserialize)]
struct CreateAutoReplyRequest {
    #[serde(default)]
    target_chat_id: i64,
    #[serde(default)]
    target_label: String,
    #[serde(default)]
    keywords: String,
    reply_text: String,
    #[serde(default = "default_true")]
    one_shot: bool,
    #[serde(default)]
    only_new_chats: bool,
    #[serde(default = "default_delay")]
    delay_sec: i64,
    #[serde(default = "default_true")]
    send_typing: bool,
    #[serde(default)]
    ttl_hours: i64,
}

fn default_delay() -> i64 { 4 }

#[derive(Debug, Deserialize)]
struct ToggleAutoReplyRequest {
    enabled: bool,
}

async fn list_auto_replies_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let rules = state
        .db
        .list_auto_reply_rules()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "rules": rules })))
}

async fn create_auto_reply_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateAutoReplyRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if req.reply_text.trim().is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let expires_at = if req.ttl_hours > 0 {
        chrono::Utc::now().timestamp() + req.ttl_hours * 3600
    } else {
        0
    };
    let id = state
        .db
        .create_auto_reply_rule(
            req.target_chat_id,
            req.target_label.trim(),
            req.keywords.trim(),
            req.reply_text.trim(),
            req.one_shot,
            req.only_new_chats,
            req.delay_sec,
            req.send_typing,
            expires_at,
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": true, "id": id })))
}

async fn toggle_auto_reply_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<ToggleAutoReplyRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let ok = state
        .db
        .toggle_auto_reply_rule(id, req.enabled)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": ok })))
}

async fn delete_auto_reply_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let ok = state
        .db
        .delete_auto_reply_rule(id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "ok": ok })))
}

fn check_ws_origin(headers: &HeaderMap) -> Result<(), StatusCode> {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        // Native clients do not normally send a browser origin.
        return Ok(());
    };
    if origins.next().is_some() {
        return Err(StatusCode::FORBIDDEN);
    }
    let origin = origin.to_str().map_err(|_| StatusCode::FORBIDDEN)?;
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .ok_or(StatusCode::FORBIDDEN)?;
    let authority = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .ok_or(StatusCode::FORBIDDEN)?;
    if host.is_empty() || !authority.eq_ignore_ascii_case(host) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

async fn ws_status_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    check_ws_origin(&headers)?;
    Ok(ws.on_upgrade(move |mut socket: WebSocket| async move {
        let mut rx = state.status_tx.subscribe();
        loop {
            match rx.recv().await {
                Ok(event) => {
                    if let Ok(json) = serde_json::to_string(&event) {
                        if socket.send(Message::Text(json)).await.is_err() {
                            break;
                        }
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }))
}

async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, StatusCode> {
    if !is_authorized(&headers, &state) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    check_ws_origin(&headers)?;
    Ok(ws.on_upgrade(move |socket| handle_ws_client(socket, state)))
}

async fn handle_ws_client(mut socket: WebSocket, state: AppState) {
    let mut rx = state.tx.subscribe();
    loop {
        match rx.recv().await {
            Ok(event) => {
                let Ok(payload) = serde_json::to_string(&event) else {
                    continue;
                };
                if socket.send(Message::Text(payload)).await.is_err() {
                    break;
                }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => break,
        }
    }
}

const DASHBOARD_HTML: &str = r##"<!DOCTYPE html>
<html lang="ru">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Nexogram 24/7 Cloud</title>
<style>
  :root {
    color-scheme: dark;
    --bg: #0B0E14;
    --glass: rgba(255, 255, 255, 0.05);
    --glass-strong: rgba(255, 255, 255, 0.08);
    --border: rgba(255, 255, 255, 0.10);
    --accent: #0088FF;
    --accent-soft: rgba(0, 136, 255, 0.18);
    --green: #30D158;
    --red: #FF453A;
    --amber: #FF9F0A;
    --text: #F1F5F9;
    --muted: #8E9BAE;
  }
  * { box-sizing: border-box; }
  html, body {
    margin: 0; height: 100%; background: var(--bg); color: var(--text);
    font-family: Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    overflow: hidden;
  }
  body::before {
    content: ""; position: fixed; inset: 0; pointer-events: none; z-index: 0;
    background:
      radial-gradient(600px circle at 15% 15%, rgba(0, 136, 255, 0.14), transparent 60%),
      radial-gradient(500px circle at 85% 85%, rgba(94, 92, 230, 0.12), transparent 60%);
  }
  .hidden { display: none !important; }
  .login-wrap {
    position: relative; z-index: 2; height: 100%; display: flex;
    align-items: center; justify-content: center; padding: 20px;
  }
  .login-card {
    width: 100%; max-width: 400px; padding: 32px; border-radius: 24px;
    background: rgba(20, 24, 34, 0.85); backdrop-filter: blur(24px);
    border: 1px solid var(--border); box-shadow: 0 24px 64px rgba(0,0,0,0.5);
    display: flex; flex-direction: column; gap: 16px; text-align: center;
  }
  .login-logo { width: 64px; height: 64px; margin: 0 auto; }
  .login-card h1 { margin: 0; font-size: 22px; font-weight: 700; }
  .login-card p { margin: 0; font-size: 13px; color: var(--muted); line-height: 1.5; }
  input, button { font-family: inherit; }
  .input {
    width: 100%; padding: 12px 14px; border-radius: 14px; border: 1px solid var(--border);
    background: rgba(255,255,255,0.06); color: #fff; font-size: 14px; outline: none;
  }
  .input:focus { border-color: var(--accent); }
  .btn {
    padding: 11px 16px; border-radius: 14px; border: 0; background: var(--accent);
    color: #fff; font-weight: 600; font-size: 14px; cursor: pointer; transition: opacity .15s;
  }
  .btn:hover { opacity: 0.9; }
  .btn-ghost {
    padding: 8px 14px; border-radius: 12px; border: 1px solid var(--border);
    background: var(--glass); color: var(--text); font-weight: 600; font-size: 13px; cursor: pointer;
  }
  .btn-ghost:hover { background: var(--glass-strong); }
  .btn-danger {
    padding: 8px 14px; border-radius: 12px; border: 1px solid rgba(255, 69, 58, 0.35);
    background: rgba(255, 69, 58, 0.14); color: #FF6961; font-weight: 600; font-size: 13px; cursor: pointer;
  }
  .btn-ok {
    padding: 8px 14px; border-radius: 12px; border: 1px solid rgba(48, 209, 88, 0.35);
    background: rgba(48, 209, 88, 0.14); color: #30D158; font-weight: 600; font-size: 13px; cursor: pointer;
  }
  .app {
    position: relative; z-index: 1; height: 100%; display: flex; flex-direction: column;
    padding: 14px; gap: 12px;
  }
  .topbar {
    display: flex; align-items: center; justify-content: space-between; gap: 12px;
    padding: 10px 16px; border-radius: 18px; background: var(--glass);
    backdrop-filter: blur(20px); border: 1px solid var(--border); flex-shrink: 0;
  }
  .brand { display: flex; align-items: center; gap: 10px; font-weight: 700; font-size: 16px; }
  .tabs { display: flex; gap: 6px; }
  .tab {
    padding: 7px 14px; border-radius: 12px; border: 0; background: transparent;
    color: var(--muted); font-weight: 600; font-size: 13px; cursor: pointer;
  }
  .tab.active { background: var(--accent-soft); color: #64B5FF; }
  .status-row { display: flex; align-items: center; gap: 8px; }
  .pill {
    display: inline-flex; align-items: center; gap: 6px; padding: 6px 11px;
    border-radius: 999px; font-size: 12px; font-weight: 600; background: var(--glass-strong);
    border: 1px solid var(--border);
  }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--muted); }
  .dot.on { background: var(--green); box-shadow: 0 0 8px var(--green); }
  .workspace {
    flex: 1; min-height: 0; display: flex; gap: 12px;
  }
  .sidebar {
    width: 340px; flex-shrink: 0; display: flex; flex-direction: column; gap: 10px;
    padding: 12px; border-radius: 20px; background: var(--glass);
    backdrop-filter: blur(20px); border: 1px solid var(--border); min-height: 0;
  }
  .filter-row { display: flex; gap: 6px; }
  .chip {
    flex: 1; padding: 6px 10px; border-radius: 10px; border: 1px solid var(--border);
    background: transparent; color: var(--muted); font-size: 12px; font-weight: 600; cursor: pointer;
  }
  .chip.active { background: var(--accent-soft); border-color: rgba(0,136,255,0.4); color: #64B5FF; }
  .chat-list { flex: 1; overflow-y: auto; display: flex; flex-direction: column; gap: 4px; }
  .chat-item {
    display: flex; align-items: center; gap: 11px; padding: 10px; border-radius: 14px;
    cursor: pointer; transition: background .12s; border: 1px solid transparent;
  }
  .chat-item:hover { background: rgba(255,255,255,0.05); }
  .chat-item.active { background: var(--accent-soft); border-color: rgba(0,136,255,0.35); }
  .avatar {
    position: relative;
    width: 44px; height: 44px; border-radius: 50%; flex-shrink: 0;
    display: flex; align-items: center; justify-content: center; font-weight: 700;
    font-size: 16px; color: #fff; background: linear-gradient(135deg, #0088FF, #5E5CE6);
    overflow: hidden;
  }
  .avatar img { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: cover; display: block; z-index: 2; }
  .toggle-wrap {
    display: inline-flex; align-items: center; gap: 10px; padding: 6px 12px;
    border-radius: 14px; background: var(--glass); border: 1px solid var(--border);
    cursor: pointer; user-select: none; font-size: 13px; font-weight: 600;
  }
  .switch {
    position: relative; width: 42px; height: 24px; border-radius: 999px;
    background: rgba(255,255,255,0.18); transition: background .2s;
  }
  .switch.on { background: var(--accent); }
  .switch::after {
    content: ""; position: absolute; top: 3px; left: 3px; width: 18px; height: 18px;
    border-radius: 50%; background: #fff; transition: transform .2s;
  }
  .switch.on::after { transform: translateX(18px); }
  .bulk-bar {
    display: flex; gap: 6px; flex-wrap: wrap; padding: 8px; border-radius: 12px;
    background: rgba(0, 136, 255, 0.10); border: 1px solid rgba(0, 136, 255, 0.25);
  }
  .chat-check { width: 16px; height: 16px; accent-color: var(--accent); flex-shrink: 0; }
  .chat-meta { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 3px; }
  .chat-top { display: flex; justify-content: space-between; align-items: center; gap: 6px; }
  .chat-name { font-size: 14px; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .chat-time { font-size: 11px; color: var(--muted); flex-shrink: 0; }
  .chat-sub { font-size: 12px; color: var(--muted); display: flex; justify-content: space-between; align-items: center; gap: 6px; }
  .badge-excl {
    padding: 2px 6px; border-radius: 6px; background: rgba(255,69,58,0.18);
    color: #FF6961; font-size: 10px; font-weight: 700;
  }
  .main-pane {
    flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column;
    border-radius: 20px; background: var(--glass); backdrop-filter: blur(20px);
    border: 1px solid var(--border); overflow: hidden;
  }
  .chat-header {
    display: flex; align-items: center; justify-content: space-between; gap: 12px;
    padding: 14px 18px; border-bottom: 1px solid var(--border); flex-shrink: 0;
  }
  .chat-header-left { display: flex; align-items: center; gap: 12px; min-width: 0; }
  .chat-header-actions { display: flex; align-items: center; gap: 8px; flex-shrink: 0; }
  .feed {
    flex: 1; overflow-y: auto; padding: 16px 18px; display: flex; flex-direction: column; gap: 10px;
  }
  .msg-card {
    padding: 12px 14px; border-radius: 16px; background: rgba(255,255,255,0.05);
    border: 1px solid rgba(255,255,255,0.08); display: flex; flex-direction: column; gap: 6px;
  }
  .msg-card.from-me {
    border-left: 3px solid var(--accent); background: rgba(10, 149, 255, 0.08);
  }
  .msg-head { display: flex; justify-content: space-between; align-items: center; gap: 10px; flex-wrap: wrap; font-size: 12px; color: var(--muted); }
  .msg-head-left { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .sender-pill {
    padding: 2px 8px; border-radius: 999px; font-size: 11px; font-weight: 700;
    background: rgba(255,255,255,0.09); color: #e2e8f0;
  }
  .sender-pill.me { background: rgba(10, 149, 255, 0.24); color: #60b8ff; }
  .msg-times { font-size: 11px; color: var(--muted); }
  .tag-del { color: var(--red); font-weight: 700; }
  .tag-edit { color: var(--amber); font-weight: 700; }
  .msg-body { font-size: 14px; line-height: 1.45; white-space: pre-wrap; word-break: break-word; }
  .msg-old { font-size: 13px; color: var(--muted); text-decoration: line-through; }
  .msg-media { margin-top: 4px; }
  .msg-media-img {
    max-width: 340px; max-height: 360px; border-radius: 12px; display: block;
    object-fit: cover; cursor: zoom-in; border: 1px solid rgba(255,255,255,0.10);
  }
  .msg-media-video {
    max-width: 340px; max-height: 360px; border-radius: 12px; display: block;
    background: #000; border: 1px solid rgba(255,255,255,0.10);
  }
  .msg-media-audio { width: 280px; max-width: 100%; display: block; margin-top: 2px; }
  .lightbox {
    position: fixed; inset: 0; z-index: 9999; background: rgba(5,7,11,0.92);
    backdrop-filter: blur(10px); display: flex; align-items: center; justify-content: center;
    padding: 16px; overflow: hidden; touch-action: none;
  }
  .lightbox img {
    max-width: 92vw; max-height: 86vh; border-radius: 12px;
    box-shadow: 0 24px 64px rgba(0,0,0,0.65);
    transform-origin: center center; transition: transform .08s ease-out;
    cursor: grab; user-select: none; -webkit-user-drag: none;
  }
  .lightbox img:active { cursor: grabbing; }
  .lb-controls {
    position: fixed; bottom: 22px; left: 50%; transform: translateX(-50%);
    display: flex; align-items: center; gap: 8px; z-index: 10000;
    background: rgba(20,24,33,0.88); border: 1px solid rgba(255,255,255,0.14);
    border-radius: 999px; padding: 6px 12px; backdrop-filter: blur(12px);
  }
  .lb-btn {
    border: none; background: rgba(255,255,255,0.08); color: #fff;
    width: 34px; height: 34px; border-radius: 50%; font-size: 16px; font-weight: 700;
    cursor: pointer; display: grid; place-items: center;
  }
  .lb-btn:hover { background: rgba(255,255,255,0.18); }
  .lb-pct { font-size: 12px; font-weight: 600; color: var(--muted); min-width: 44px; text-align: center; }
  .mobile-back {
    display: none; border: none; background: rgba(255,255,255,0.08); color: #fff;
    width: 36px; height: 36px; border-radius: 50%; font-size: 18px; cursor: pointer;
    flex-shrink: 0; align-items: center; justify-content: center;
  }
  .online-pill { cursor: pointer; transition: background .2s, border-color .2s; }
  .online-pill.on { background: rgba(48,209,88,0.16); border-color: rgba(48,209,88,0.45); color: #7ef29d; }
  .panel-full {
    flex: 1; overflow-y: auto; padding: 20px; border-radius: 20px;
    background: var(--glass); backdrop-filter: blur(20px); border: 1px solid var(--border);
  }
  .grid-cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(280px, 1fr)); gap: 12px; margin-top: 14px; }
  .mini-card { padding: 14px; border-radius: 16px; background: rgba(255,255,255,0.05); border: 1px solid var(--border); }
  .err { color: #FF6961; font-size: 13px; }
  @media (max-width: 820px) {
    .app { padding: 8px; gap: 8px; }
    .topbar { padding: 10px 12px; border-radius: 16px; gap: 8px; }
    .tabs { width: 100%; overflow-x: auto; scrollbar-width: none; padding-bottom: 2px; }
    .tabs::-webkit-scrollbar { display: none; }
    .tab { white-space: nowrap; flex-shrink: 0; padding: 7px 12px; font-size: 13px; }
    .status-row { width: 100%; overflow-x: auto; flex-wrap: nowrap; scrollbar-width: none; }
    .status-row::-webkit-scrollbar { display: none; }
    .pill, .btn-ghost { white-space: nowrap; flex-shrink: 0; }
    .workspace { position: relative; flex-direction: column; min-height: 0; }
    .sidebar { width: 100%; flex: 1; max-height: none; border-radius: 16px; }
    .main-pane { display: none; width: 100%; flex: 1; border-radius: 16px; }
    .workspace.mobile-chat-open .sidebar { display: none; }
    .workspace.mobile-chat-open .main-pane { display: flex; }
    .mobile-back { display: inline-flex; }
    .chat-header { padding: 10px 12px; flex-wrap: wrap; gap: 8px; }
    .msg-media-img, .msg-media-video { max-width: 100%; max-height: 280px; }
  }
</style>
</head>
<body>
<div id="loginView" class="login-wrap">
  <form id="loginForm" class="login-card" action="/api/v1/auth/login" method="post" autocomplete="on">
    <svg class="login-logo" viewBox="0 0 256 256" xmlns="http://www.w3.org/2000/svg">
      <rect width="256" height="256" rx="58" fill="#14171F"/>
      <path d="M82 178 L108 123 L130 153 L156 95" fill="none" stroke="#0A95FF" stroke-width="18" stroke-linecap="round" stroke-linejoin="round"/>
      <path d="M186 68 L54 126 L106 148 L128 202 L186 68 Z" fill="none" stroke="#FFFFFF" stroke-width="16" stroke-linecap="round" stroke-linejoin="round"/>
      <path d="M82 178 L108 123" fill="none" stroke="#0A95FF" stroke-width="18" stroke-linecap="round" stroke-linejoin="round"/>
    </svg>
    <h1>Nexogram 24/7 Cloud</h1>
    <p>Введите <code>SYNC_AUTH_TOKEN</code> один раз — сессия сохраняется на год (включая редеплои) и поддерживается Google Паролями.</p>
    <input id="userInput" class="input" name="username" type="text" value="nexogram" autocomplete="username" readonly aria-label="Логин для сохранения пароля" style="color:var(--muted)">
    <input id="tokInput" class="input" name="password" type="password" placeholder="SYNC_AUTH_TOKEN" autocomplete="current-password" required>
    <button class="btn" type="submit">Войти в панель</button>
    <div id="loginErr" class="err hidden"></div>
  </form>
</div>

<div id="appView" class="app hidden">
  <div class="topbar">
    <div class="brand">
      <svg width="28" height="28" viewBox="0 0 256 256" xmlns="http://www.w3.org/2000/svg">
        <rect width="256" height="256" rx="58" fill="#14171F"/>
        <path d="M82 178 L108 123 L130 153 L156 95" fill="none" stroke="#0A95FF" stroke-width="18" stroke-linecap="round" stroke-linejoin="round"/>
        <path d="M186 68 L54 126 L106 148 L128 202 L186 68 Z" fill="none" stroke="#FFFFFF" stroke-width="16" stroke-linecap="round" stroke-linejoin="round"/>
        <path d="M82 178 L108 123" fill="none" stroke="#0A95FF" stroke-width="18" stroke-linecap="round" stroke-linejoin="round"/>
      </svg>
      <span>Nexogram Cloud</span>
    </div>
    <div class="tabs">
      <button class="tab active" data-tab="deleted">Удалёнки</button>
      <button class="tab" data-tab="tracker">Трекер онлайна</button>
      <button class="tab" data-tab="schedule">Расписание</button>
      <button class="tab" data-tab="autoreply">Автоответы</button>
      <button class="tab" data-tab="notify">Уведомления</button>
      <button class="tab" data-tab="accounts">Аккаунты</button>
    </div>
    <div class="status-row">
      <span id="btnTopOnline" class="pill online-pill" title="Нажмите для переключения «В сети 24/7»"><span id="topOnlineDot" class="dot"></span><span id="topOnlineLabel">Онлайн: Выкл</span></span>
      <span id="tgAccountPill" class="pill" style="cursor:pointer" title="Нажмите, чтобы управлять аккаунтами"><span id="tgDot" class="dot"></span><span id="tgLabel">Аккаунт: ...</span></span>
      <span id="cntPill" class="pill">0 событий</span>
      <span id="wsPill" class="pill">WS: ...</span>
      <button id="btnBackup" class="btn-ghost">Бэкап БД</button>
      <button id="btnRestore" class="btn-ghost">Восстановить</button>
      <input id="restoreFile" type="file" accept=".json" class="hidden">
      <button id="btnLogout" class="btn-ghost">Выйти</button>
    </div>
  </div>

  <div id="tabDeleted" class="workspace">
    <div class="sidebar">
      <input id="searchBox" class="input" type="search" placeholder="Поиск по чатам и тексту...">
      <div class="filter-row">
        <button id="fAll" class="chip active">Все чаты</button>
        <button id="fExcl" class="chip">Исключённые</button>
        <button id="bulkToggleBtn" class="chip">Выбрать</button>
      </div>
      <div id="bulkBar" class="bulk-bar hidden">
        <button id="btnBulkAll" class="btn-ghost" style="flex:1;padding:6px 8px;font-size:12px">Все</button>
        <button id="btnBulkExcl" class="btn-danger" style="flex:1;padding:6px 8px;font-size:12px">Исключить</button>
        <button id="btnBulkPurge" class="btn-danger" style="flex:1;padding:6px 8px;font-size:12px">Очистить</button>
      </div>
      <div id="chatList" class="chat-list"></div>
    </div>
    <div class="main-pane">
      <div id="chatHeader" class="chat-header hidden">
        <div class="chat-header-left">
          <button id="btnMobileBack" class="mobile-back" type="button" aria-label="Назад">←</button>
          <div id="hdrAvatar" class="avatar"></div>
          <div style="min-width:0">
            <div id="hdrTitle" style="font-size:16px;font-weight:700"></div>
            <div id="hdrSub" style="font-size:12px;color:var(--muted)"></div>
          </div>
        </div>
        <div class="chat-header-actions">
          <div id="btnExclSelected" class="toggle-wrap">
            <span id="exclLabel">Сохранять удалёнки</span>
            <div id="exclSwitch" class="switch on"></div>
          </div>
          <button id="btnPurgeSelected" class="btn-ghost">Очистить</button>
        </div>
      </div>
      <div id="feed" class="feed">
        <div style="color:var(--muted);margin:auto;text-align:center">Выберите чат слева для просмотра удалённых и изменённых сообщений</div>
      </div>
    </div>
  </div>

  <div id="tabTracker" class="panel-full hidden">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
      <h2 style="margin:0;font-size:18px">Трекер онлайна (24/7 Cloud)</h2>
      <div style="display:flex;gap:8px">
        <input id="trackUid" class="input" style="width:160px" placeholder="User ID">
        <input id="trackLbl" class="input" style="width:160px" placeholder="Имя (опц.)">
        <button id="btnAddTracked" class="btn">Добавить</button>
      </div>
    </div>
    <div id="trackerBody" class="grid-cards"></div>
  </div>

  <div id="tabSchedule" class="panel-full hidden">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:14px">
      <h2 style="margin:0;font-size:18px">Онлайн 24/7 и расписание</h2>
      <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
        <button class="chip" data-online-min="20">20 мин</button>
        <button class="chip" data-online-min="60">1 час</button>
        <button class="chip" data-online-min="180">3 часа</button>
        <button class="chip" data-online-min="300">5 часов</button>
        <div id="btnAlwaysOnline" class="toggle-wrap">
          <div id="alwaysOnSwitch" class="switch"></div>
          <span id="alwaysOnLabel">Онлайн 24/7: Выкл</span>
        </div>
      </div>
    </div>
    <div id="scheduleBody" class="grid-cards"></div>
  </div>

  <div id="tabAutoReply" class="panel-full hidden">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:14px">
      <h2 style="margin:0;font-size:18px">Временные автоответы и триггеры (24/7 Cloud)</h2>
      <button id="btnRefreshAutoReply" class="btn-ghost">Обновить</button>
    </div>
    <div class="mini-card" style="display:flex;flex-direction:column;gap:10px;max-width:620px">
      <div style="display:flex;gap:8px;flex-wrap:wrap">
        <select id="arChatSelect" class="input" style="flex:1;min-width:200px"><option value="0">Любой / новый чат</option></select>
        <select id="arTtl" class="input" style="width:150px">
          <option value="12">На 12 часов</option>
          <option value="24" selected>На 24 часа</option>
          <option value="0">Без срока</option>
        </select>
      </div>
      <input id="arKeywords" class="input" placeholder="Ключевые слова через запятую (пусто = на любое сообщение)">
      <input id="arReplyText" class="input" placeholder="Текст ответа (напр. И тебе сладких снов ❤️)">
      <div style="display:flex;align-items:center;gap:14px;flex-wrap:wrap;font-size:13px">
        <label style="display:flex;align-items:center;gap:6px;cursor:pointer"><input id="arOneShot" type="checkbox" checked> Одноразовый (1 раз и выкл)</label>
        <label style="display:flex;align-items:center;gap:6px;cursor:pointer"><input id="arOnlyNew" type="checkbox"> Только новые чаты</label>
        <label style="display:flex;align-items:center;gap:6px;cursor:pointer"><input id="arTyping" type="checkbox" checked> Печатает... (4 сек)</label>
      </div>
      <button id="btnCreateAutoReply" class="btn" style="align-self:flex-start">Создать триггер</button>
    </div>
    <div id="autoReplyBody" class="grid-cards"></div>
  </div>

  <div id="tabNotify" class="panel-full hidden">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:14px">
      <h2 style="margin:0;font-size:18px">Искусственные уведомления (ПК + Телефон)</h2>
      <button id="btnReqNotify" class="btn-ghost">🔔 Разрешить уведомления в браузере</button>
    </div>
    <div class="mini-card" style="display:flex;flex-direction:column;gap:10px;max-width:560px">
      <div style="display:flex;gap:8px;flex-wrap:wrap">
        <input id="fnName" class="input" style="flex:1;min-width:180px" placeholder="Имя отправителя (например, Мама)">
        <input id="fnTime" class="input" type="datetime-local" style="width:210px">
      </div>
      <input id="fnText" class="input" placeholder="Текст сообщения...">
      <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap">
        <input id="fnAvatarFile" type="file" accept="image/*" style="font-size:12px;color:var(--muted)">
        <button id="btnCreateNotify" class="btn">Запланировать уведомление</button>
      </div>
    </div>
    <div id="notifyBody" class="grid-cards"></div>
  </div>

  <div id="tabAccounts" class="panel-full hidden">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:14px">
      <h2 style="margin:0;font-size:18px">Подключённые аккаунты Telegram (24/7 Cloud)</h2>
      <button id="btnRefreshAccounts" class="btn-ghost">Обновить</button>
    </div>
    <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:14px;margin-bottom:18px">
      <div class="mini-card" style="display:flex;flex-direction:column;gap:10px">
        <div style="font-weight:700">Добавить аккаунт по номеру телефона</div>
        <div id="accStepPhone" style="display:flex;gap:8px">
          <input id="accPhone" class="input" placeholder="+79991234567">
          <button id="btnAccStart" class="btn">Получить код</button>
        </div>
        <div id="accStepCode" class="hidden" style="display:flex;gap:8px">
          <input id="accCode" class="input" placeholder="Код из Telegram">
          <button id="btnAccCode" class="btn">Войти</button>
        </div>
        <div id="accStepPass" class="hidden" style="display:flex;gap:8px">
          <input id="accPass" class="input" type="password" placeholder="Облачный пароль (2FA)">
          <button id="btnAccPass" class="btn">Подтвердить 2FA</button>
        </div>
        <div id="accLoginStatus" style="font-size:12px;color:var(--muted)"></div>
      </div>
      <div class="mini-card" style="display:flex;flex-direction:column;gap:10px">
        <div style="font-weight:700">Быстрый импорт сессии (TG_SESSION_B64)</div>
        <input id="accSessB64" class="input" placeholder="Вставьте base64-строку сессии...">
        <button id="btnAccImport" class="btn-ghost">Импортировать сессию</button>
      </div>
    </div>
    <div id="accountsBody" class="grid-cards"></div>
  </div>
</div>

<div id="lightbox" class="lightbox hidden">
  <img id="lightboxImg" src="" alt="">
  <div class="lb-controls" id="lbControls">
    <button type="button" class="lb-btn" id="lbZoomOut" aria-label="Уменьшить">−</button>
    <span class="lb-pct" id="lbPct">100%</span>
    <button type="button" class="lb-btn" id="lbZoomIn" aria-label="Увеличить">+</button>
    <button type="button" class="lb-btn" id="lbZoomReset" aria-label="Сброс">1:1</button>
    <button type="button" class="lb-btn" id="lbClose" aria-label="Закрыть">✕</button>
  </div>
</div>
<script src="/app.js"></script>
</body>
</html>"##;

const APP_JS: &str = r##"let chats = [];
let events = [];
let selectedChatId = null;
let filterMode = 'all';
let ws = null;

function esc(s) {
  return String(s ?? '').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
}

function fmtTime(iso) {
  if (!iso) return '';
  const d = new Date(iso);
  if (isNaN(d.getTime())) return '';
  return d.toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit' });
}

function fmtDateTime(iso) {
  if (!iso) return '';
  const d = new Date(iso);
  if (isNaN(d.getTime())) return esc(iso);
  return d.toLocaleString('ru-RU', { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

function initials(title, chatId) {
  const t = (title || '').trim();
  if (!t) return String(chatId).slice(-2);
  return t.slice(0, 2).toUpperCase();
}

function gradFor(id) {
  const grads = [
    'linear-gradient(135deg,#0088FF,#5E5CE6)',
    'linear-gradient(135deg,#30D158,#00A6FF)',
    'linear-gradient(135deg,#FF375F,#FF9F0A)',
    'linear-gradient(135deg,#AF52DE,#5E5CE6)'
  ];
  return grads[Math.abs(Number(id) || 0) % grads.length];
}

function avatarHtml(chat) {
  const init = esc(initials(chat.title, chat.chat_id));
  const bg = gradFor(chat.chat_id);
  if (chat.has_avatar) {
    return `<div class="avatar" style="background:${bg}"><img class="avatar-img" src="/api/v1/chats/${chat.chat_id}/avatar"><span>${init}</span></div>`;
  }
  return `<div class="avatar" style="background:${bg}">${init}</div>`;
}

async function checkAuthAndBoot() {
  try {
    const r = await fetch('/api/v1/status', { credentials: 'same-origin' });
    const h = await r.json();
    if (h.auth_ok) {
      showApp(h);
      return;
    }
  } catch {}
  document.getElementById('loginView').classList.remove('hidden');
  document.getElementById('appView').classList.add('hidden');
}

async function doLogin(e) {
  e.preventDefault();
  const errEl = document.getElementById('loginErr');
  errEl.classList.add('hidden');
  const token = document.getElementById('tokInput').value.trim();
  const r = await fetch('/api/v1/auth/login', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ token })
  });
  if (!r.ok) {
    errEl.textContent = r.status === 429 ? 'Слишком много попыток. Подождите 15 минут.' : 'Неверный токен';
    errEl.classList.remove('hidden');
    return;
  }
  if (window.PasswordCredential && navigator.credentials && navigator.credentials.store) {
    try {
      await navigator.credentials.store(new PasswordCredential({
        id: (document.getElementById('userInput')?.value || 'nexogram'),
        password: token,
        name: 'Nexogram Cloud'
      }));
    } catch {}
  }
  document.getElementById('tokInput').value = '';
  const hr = await fetch('/api/v1/status', { credentials: 'same-origin' });
  showApp(await hr.json());
}

async function doLogout() {
  await fetch('/api/v1/auth/logout', { method: 'POST', credentials: 'same-origin' });
  if (ws) ws.close();
  location.reload();
}

function showApp(health) {
  document.getElementById('loginView').classList.add('hidden');
  document.getElementById('appView').classList.remove('hidden');
  applyHealth(health);
  refreshAlwaysOnline();
  loadAllData();
  connectWs();
}

let tgAccountName = '';
let myUserId = 0;

function applyHealth(h) {
  document.getElementById('tgDot').className = 'dot ' + (h.tg_connected ? 'on' : '');
  const base = h.tg_connected ? ('Аккаунт: ' + (tgAccountName || 'Online')) : 'Аккаунт: Offline';
  document.getElementById('tgLabel').textContent = base;
  document.getElementById('cntPill').textContent = `${h.archived_count} событий`;
}

async function refreshHealth() {
  try {
    const r = await fetch('/api/v1/status', { credentials: 'same-origin' });
    const h = await r.json();
    if (!h.auth_ok) { location.reload(); return; }
    applyHealth(h);
  } catch {}
}

let bulkMode = false;
let bulkSelected = new Set();

async function loadAllData() {
  const [cr, mr] = await Promise.all([
    fetch('/api/v1/chats', { credentials: 'same-origin' }),
    fetch('/api/v1/me', { credentials: 'same-origin' })
  ]);
  if (mr.ok) {
    const md = await mr.json();
    if (md.user_id) myUserId = md.user_id;
    if (md.account) {
      tgAccountName = md.account;
      document.getElementById('tgLabel').textContent = md.tg_connected ? ('Аккаунт: ' + md.account) : 'Аккаунт: Offline';
    }
  }
  if (cr.ok) chats = await cr.json();
  const visible = chats.filter(c => filterMode === 'excluded' ? c.is_excluded : !c.is_excluded);
  if ((selectedChatId === null || !chats.some(c => c.chat_id === selectedChatId)) && visible.length > 0) {
    selectedChatId = visible[0].chat_id;
  }
  renderChats();
  if (selectedChatId !== null) {
    await loadChatEvents(selectedChatId);
  } else {
    events = [];
    renderFeed();
  }
}

async function loadChatEvents(chatId) {
  const r = await fetch(`/api/v1/chats/${chatId}/events`, { credentials: 'same-origin' });
  if (r.ok) {
    events = await r.json();
  }
  renderFeed();
}

function setFilter(mode) {
  filterMode = mode;
  document.getElementById('fAll').classList.toggle('active', mode === 'all');
  document.getElementById('fExcl').classList.toggle('active', mode === 'excluded');
  renderChats();
}

function toggleBulkMode() {
  bulkMode = !bulkMode;
  if (!bulkMode) bulkSelected.clear();
  document.getElementById('bulkToggleBtn').classList.toggle('active', bulkMode);
  document.getElementById('bulkBar').classList.toggle('hidden', !bulkMode);
  renderChats();
}

function getFilteredChats() {
  const q = (document.getElementById('searchBox').value || '').toLowerCase();
  return chats.filter(c => {
    if (filterMode === 'all' && c.is_excluded) return false;
    if (filterMode === 'excluded' && !c.is_excluded) return false;
    if (!q) return true;
    return (c.title || '').toLowerCase().includes(q)
      || (c.username || '').toLowerCase().includes(q)
      || String(c.chat_id).includes(q);
  });
}

function selectAllFiltered() {
  getFilteredChats().forEach(c => bulkSelected.add(c.chat_id));
  renderChats();
}

function toggleBulkItem(id, ev) {
  ev.stopPropagation();
  if (bulkSelected.has(id)) bulkSelected.delete(id);
  else bulkSelected.add(id);
}

async function bulkExclude(purge) {
  const ids = Array.from(bulkSelected);
  if (!ids.length) return;
  if (purge && !confirm(`Очистить все удалёнки в ${ids.length} чатах?`)) return;
  await fetch('/api/v1/excluded-chats/bulk', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ chat_ids: ids, exclude: true, purge })
  });
  bulkSelected.clear();
  toggleBulkMode();
  await loadAllData();
}

function renderChats() {
  const listEl = document.getElementById('chatList');
  const filtered = getFilteredChats();
  if (!filtered.length) {
    listEl.innerHTML = '<div style="padding:16px;color:var(--muted);font-size:13px;text-align:center">Чаты не найдены</div>';
    return;
  }
  listEl.innerHTML = filtered.map(c => {
    const name = c.title || `Chat ${c.chat_id}`;
    const time = fmtTime(c.last_event_at);
    const excl = c.is_excluded ? '<span class="badge-excl">ИСКЛ.</span>' : '';
    const chk = bulkMode ? `<input class="chat-check" type="checkbox" ${bulkSelected.has(c.chat_id) ? 'checked' : ''} data-bulk-check="${c.chat_id}">` : '';
    return `<div class="chat-item ${c.chat_id === selectedChatId ? 'active' : ''}" data-select-chat="${c.chat_id}">
      ${chk}
      ${avatarHtml(c)}
      <div class="chat-meta">
        <div class="chat-top"><span class="chat-name">${esc(name)}</span><span class="chat-time">${esc(time)}</span></div>
        <div class="chat-sub"><span>${c.event_count} событий</span>${excl}</div>
      </div>
    </div>`;
  }).join('');
}

async function selectChat(id) {
  selectedChatId = id;
  const wsEl = document.getElementById('tabDeleted');
  if (wsEl) wsEl.classList.add('mobile-chat-open');
  renderChats();
  await loadChatEvents(id);
}

function mobileBackToList() {
  const wsEl = document.getElementById('tabDeleted');
  if (wsEl) wsEl.classList.remove('mobile-chat-open');
}

function renderFeed() {
  const hdr = document.getElementById('chatHeader');
  const feed = document.getElementById('feed');
  const chat = chats.find(c => c.chat_id === selectedChatId);
  if (!chat) {
    hdr.classList.add('hidden');
    feed.innerHTML = '<div style="color:var(--muted);margin:auto;text-align:center">Выберите чат слева</div>';
    return;
  }
  hdr.classList.remove('hidden');
  document.getElementById('hdrAvatar').outerHTML = avatarHtml(chat).replace('class="avatar"', 'id="hdrAvatar" class="avatar"');
  document.getElementById('hdrTitle').textContent = chat.title || `Chat ${chat.chat_id}`;
  document.getElementById('hdrSub').textContent = (chat.username ? `@${chat.username} · ` : '') + `ID: ${chat.chat_id}`;

  const sw = document.getElementById('exclSwitch');
  const lbl = document.getElementById('exclLabel');
  if (chat.is_excluded) {
    sw.classList.remove('on');
    lbl.textContent = 'Не сохранять';
  } else {
    sw.classList.add('on');
    lbl.textContent = 'Сохранять удалёнки';
  }

  const q = (document.getElementById('searchBox').value || '').toLowerCase();
  const chatEvents = events.filter(e => e.chat_id === selectedChatId && (!q || (e.text || '').toLowerCase().includes(q) || (e.new_text || '').toLowerCase().includes(q)));
  if (!chatEvents.length) {
    feed.innerHTML = '<div style="color:var(--muted);margin:auto">Нет сохранённых событий для этого чата</div>';
    return;
  }
  feed.innerHTML = chatEvents.slice().reverse().map(e => {
    const isDel = e.kind === 'deleted';
    const isMe = Boolean(myUserId && e.sender_id && e.sender_id === myUserId);
    let senderName = '';
    if (isMe) {
      senderName = 'Вы';
    } else if (e.sender_id && e.sender_id === chat.chat_id) {
      senderName = chat.title || `ID ${e.sender_id}`;
    } else if (e.sender_id) {
      const found = chats.find(c => c.chat_id === e.sender_id);
      senderName = found && found.title ? found.title : `Собеседник (${e.sender_id})`;
    } else {
      senderName = chat.title || 'Собеседник';
    }
    const senderBadge = `<span class="sender-pill ${isMe ? 'me' : ''}">${esc(senderName)}</span>`;
    const tag = isDel ? '<span class="tag-del">УДАЛЕНО</span>' : '<span class="tag-edit">ИЗМЕНЕНО</span>';
    const mediaKind = e.vault_media ? e.vault_media.media_kind : '';
    const mediaName = e.vault_media && e.vault_media.file_name ? e.vault_media.file_name : '';
    const mediaLabelMap = {
      photo: 'Фото', sticker: 'Стикер', image: 'Изображение',
      video: 'Видео', video_note: 'Видеокружок', gif: 'GIF',
      voice: 'Голосовое сообщение', audio: 'Аудио', document: 'Файл'
    };
    const mediaKindLabel = mediaLabelMap[mediaKind] || (mediaKind || 'Медиафайл');
    const media = e.vault_media ? ` · 📎 ${esc(mediaKindLabel)}` : '';
    const hasText = Boolean((e.text && e.text.length) || (e.new_text && e.new_text.length));
    const mediaUrl = `/api/v1/media/${e.chat_id}/${e.message_id}`;
    const isPhoto = mediaKind === 'photo' || mediaKind === 'sticker' || mediaKind === 'image';
    const isVideo = mediaKind === 'video' || mediaKind === 'video_note' || mediaKind === 'gif';
    const isAudio = mediaKind === 'voice' || mediaKind === 'audio';
    let mediaHtml = '';
    if (e.vault_media && isVideo) {
      mediaHtml = `<div class="msg-media"><video class="msg-media-video" controls preload="metadata" src="${mediaUrl}"></video></div>`;
    } else if (e.vault_media && isAudio) {
      mediaHtml = `<div class="msg-media"><audio class="msg-media-audio" controls preload="metadata" src="${mediaUrl}"></audio></div>`;
    } else if (isPhoto || !hasText) {
      mediaHtml = `<div class="msg-media"><img class="msg-media-img" src="${mediaUrl}" loading="lazy" alt="" data-lightbox="1" /></div>`;
    }
    const fallbackLabel = mediaName ? `${mediaKindLabel}: ${mediaName}` : `${mediaKindLabel} (не сохранено в кэше)`;
    const fallbackHtml = !hasText
      ? `<div class="msg-body msg-fallback ${(isPhoto || isVideo || isAudio || !hasText) ? 'hidden' : ''}" style="color:var(--muted)">📎 ${esc(fallbackLabel)}</div>`
      : '';
    const body = e.new_text
      ? `<div class="msg-old">${esc(e.text)}</div><div class="msg-body">${esc(e.new_text)}</div>`
      : (hasText ? `<div class="msg-body">${esc(e.text)}</div>` : fallbackHtml);
    const sentStr = fmtDateTime(e.message_date);
    const obsStr = fmtDateTime(e.observed_at);
    const timeStr = `Отправлено: ${sentStr} · ${isDel ? 'Удалено' : 'Изменено'}: ${obsStr}`;
    return `<div class="msg-card ${isMe ? 'from-me' : ''}"><div class="msg-head"><span class="msg-head-left">${senderBadge}${tag}${media}</span><span class="msg-times">${esc(timeStr)}</span></div>${mediaHtml}${body}</div>`;
  }).join('');
}

let lbScale = 1, lbX = 0, lbY = 0, lbDrag = false, lbStartX = 0, lbStartY = 0, lbPinchDist = 0;
function applyLbTransform() {
  const img = document.getElementById('lightboxImg');
  const pct = document.getElementById('lbPct');
  if (img) img.style.transform = `translate(${lbX}px, ${lbY}px) scale(${lbScale})`;
  if (pct) pct.textContent = Math.round(lbScale * 100) + '%';
}
function setLbScale(next) {
  lbScale = Math.max(0.5, Math.min(6, next));
  if (lbScale <= 1) { lbX = 0; lbY = 0; }
  applyLbTransform();
}
function openLightbox(src) {
  const lb = document.getElementById('lightbox');
  const img = document.getElementById('lightboxImg');
  if (!lb || !img) return;
  lbScale = 1; lbX = 0; lbY = 0;
  img.src = src;
  applyLbTransform();
  lb.classList.remove('hidden');
}

function closeLightbox() {
  const lb = document.getElementById('lightbox');
  if (lb) lb.classList.add('hidden');
}

async function toggleExcludeSelected() {
  const chat = chats.find(c => c.chat_id === selectedChatId);
  if (!chat) return;
  if (chat.is_excluded) {
    await fetch(`/api/v1/excluded-chats?chat_id=${chat.chat_id}`, { method: 'DELETE', credentials: 'same-origin' });
  } else {
    await fetch('/api/v1/excluded-chats', {
      method: 'POST', credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ chat_id: chat.chat_id, purge: false })
    });
  }
  await loadAllData();
}

async function purgeSelected() {
  if (!selectedChatId) return;
  if (!confirm('Удалить все сохранённые удалёнки этого чата и отключить сохранение?')) return;
  await fetch('/api/v1/excluded-chats', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ chat_id: selectedChatId, purge: true })
  });
  await loadAllData();
}

async function downloadBackup() {
  const tok = prompt('Подтвердите SYNC_AUTH_TOKEN для скачивания бэкапа:');
  if (!tok) return;
  const r = await fetch('/api/v1/backup', {
    credentials: 'same-origin',
    headers: { 'X-Nexogram-Confirm': tok.trim() }
  });
  if (!r.ok) { alert('Ошибка подтверждения токена или скачивания'); return; }
  const blob = await r.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = 'nexogram_backup.json';
  a.click();
  URL.revokeObjectURL(url);
}

async function restoreBackup(ev) {
  const file = ev.target.files[0];
  if (!file) return;
  const tok = prompt('Подтвердите SYNC_AUTH_TOKEN для восстановления БД:');
  if (!tok) return;
  const text = await file.text();
  const r = await fetch('/api/v1/backup/restore', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json', 'X-Nexogram-Confirm': tok.trim() },
    body: text
  });
  if (r.ok) {
    const d = await r.json();
    alert(`Восстановлено событий: ${d.restored}`);
    await loadAllData();
  } else {
    alert('Ошибка восстановления бэкапа');
  }
}

let wsReconnectDelay = 1000;
function connectWs() {
  if (ws) { ws.onclose = null; ws.close(); }
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  ws = new WebSocket(`${proto}//${location.host}/ws/v1/stream`);
  ws.onopen = () => {
    wsReconnectDelay = 1000;
    document.getElementById('wsPill').textContent = 'WS: Live';
  };
  ws.onclose = () => {
    document.getElementById('wsPill').textContent = 'WS: Reconnecting…';
    if (!document.getElementById('appView').classList.contains('hidden')) {
      setTimeout(connectWs, wsReconnectDelay);
      wsReconnectDelay = Math.min(wsReconnectDelay * 2, 30000);
    }
  };
  ws.onmessage = (m) => {
    try {
      const ev = JSON.parse(m.data);
      events.push(ev);
      loadAllData();
      refreshHealth();
    } catch {}
  };
}

function switchTab(name, btn) {
  document.querySelectorAll('.tab').forEach(b => b.classList.remove('active'));
  btn.classList.add('active');
  document.getElementById('tabDeleted').classList.toggle('hidden', name !== 'deleted');
  document.getElementById('tabTracker').classList.toggle('hidden', name !== 'tracker');
  document.getElementById('tabSchedule').classList.toggle('hidden', name !== 'schedule');
  document.getElementById('tabAutoReply').classList.toggle('hidden', name !== 'autoreply');
  document.getElementById('tabNotify').classList.toggle('hidden', name !== 'notify');
  document.getElementById('tabAccounts').classList.toggle('hidden', name !== 'accounts');
  if (name === 'tracker') loadTracker();
  if (name === 'schedule') loadSchedule();
  if (name === 'autoreply') loadAutoReplies();
  if (name === 'notify') loadFakeNotifications();
  if (name === 'accounts') loadAccounts();
}

async function loadAutoReplies() {
  const sel = document.getElementById('arChatSelect');
  if (sel && chats && chats.length) {
    const prev = sel.value;
    sel.innerHTML = '<option value="0">Любой / новый чат</option>' +
      chats.filter(c => c.chat_id > 0).map(c => `<option value="${c.chat_id}">${esc(c.title || ('ID ' + c.chat_id))}</option>`).join('');
    if (prev) sel.value = prev;
  }
  const r = await fetch('/api/v1/auto-replies', { credentials: 'same-origin' });
  if (!r.ok) return;
  const d = await r.json();
  const body = document.getElementById('autoReplyBody');
  const rules = d.rules || [];
  body.innerHTML = rules.map(rule => {
    const target = rule.only_new_chats ? 'Только новые чаты' : (rule.target_label || (rule.target_chat_id ? ('ID ' + rule.target_chat_id) : 'Любой чат'));
    const kw = rule.keywords ? `Ключи: ${esc(rule.keywords)}` : 'Любое сообщение';
    const exp = rule.expires_at_unix > 0 ? `до ${new Date(rule.expires_at_unix * 1000).toLocaleString('ru-RU')}` : 'без срока';
    const statusBadge = rule.enabled ? '<span style="color:#7ef29d;font-weight:700">Активно</span>' : '<span style="color:var(--muted)">Выкл</span>';
    return `<div class="mini-card" style="display:flex;flex-direction:column;gap:6px">
      <div style="display:flex;justify-content:space-between;align-items:center;gap:8px">
        <b>${esc(target)}</b>${statusBadge}
      </div>
      <div style="font-size:12px;color:var(--muted)">${kw} · ${rule.one_shot ? 'Одноразовый' : 'Повтор'} · ${exp}</div>
      <div style="font-size:14px">${esc(rule.reply_text)}</div>
      <div style="display:flex;gap:8px;margin-top:4px">
        <button class="btn-ghost" data-toggle-ar="${rule.id}" data-next="${!rule.enabled}">${rule.enabled ? 'Выключить' : 'Включить'}</button>
        <button class="btn-danger" data-del-ar="${rule.id}">Удалить</button>
      </div>
    </div>`;
  }).join('') || '<div style="color:var(--muted)">Нет правил автоответа</div>';
}

async function createAutoReply() {
  const sel = document.getElementById('arChatSelect');
  const target_chat_id = Number(sel.value || 0);
  const target_label = sel.options[sel.selectedIndex] ? sel.options[sel.selectedIndex].text : '';
  const keywords = document.getElementById('arKeywords').value.trim();
  const reply_text = document.getElementById('arReplyText').value.trim();
  const one_shot = document.getElementById('arOneShot').checked;
  const only_new_chats = document.getElementById('arOnlyNew').checked;
  const send_typing = document.getElementById('arTyping').checked;
  const ttl_hours = Number(document.getElementById('arTtl').value || 0);
  if (!reply_text) { alert('Введите текст ответа'); return; }
  const r = await fetch('/api/v1/auto-replies', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ target_chat_id, target_label, keywords, reply_text, one_shot, only_new_chats, delay_sec: 4, send_typing, ttl_hours })
  });
  if (r.ok) {
    document.getElementById('arKeywords').value = '';
    document.getElementById('arReplyText').value = '';
    loadAutoReplies();
  }
}

async function loadTracker() {
  const r = await fetch('/api/v1/online-tracker', { credentials: 'same-origin' });
  if (!r.ok) return;
  const d = await r.json();
  const body = document.getElementById('trackerBody');
  const users = (d.tracked || []).map(u => `<div class="mini-card"><b>${esc(u.label || 'User')}</b> · ID ${u.user_id}</div>`).join('');
  const evs = (d.events || []).slice(0, 20).map(e => `<div class="mini-card">ID ${e.user_id} → <b>${esc(e.status)}</b><div style="font-size:12px;color:var(--muted)">${new Date(e.observed_at_unix * 1000).toLocaleString()}</div></div>`).join('');
  body.innerHTML = users + evs || '<div style="color:var(--muted)">Нет отслеживаемых пользователей</div>';
}

async function addTracked() {
  const uid = Number(document.getElementById('trackUid').value);
  const label = document.getElementById('trackLbl').value.trim();
  if (!uid) return;
  await fetch('/api/v1/online-tracker', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ user_id: uid, label })
  });
  loadTracker();
}

let alwaysOnlineState = false;
let alwaysOnlineUntilMs = 0;
function updateAlwaysOnlineUi() {
  const sw = document.getElementById('alwaysOnSwitch');
  const lbl = document.getElementById('alwaysOnLabel');
  const topPill = document.getElementById('btnTopOnline');
  const topDot = document.getElementById('topOnlineDot');
  const topLbl = document.getElementById('topOnlineLabel');
  let suffix = alwaysOnlineState ? 'Вкл' : 'Выкл';
  if (alwaysOnlineState && alwaysOnlineUntilMs > Date.now()) {
    const mins = Math.max(1, Math.ceil((alwaysOnlineUntilMs - Date.now()) / 60000));
    const h = Math.floor(mins / 60), m = mins % 60;
    suffix = h > 0 ? `ещё ${h}ч ${m}м` : `ещё ${m}м`;
  }
  if (sw) sw.classList.toggle('on', alwaysOnlineState);
  if (lbl) lbl.textContent = `Онлайн 24/7: ${suffix}`;
  if (topPill) topPill.classList.toggle('on', alwaysOnlineState);
  if (topDot) topDot.classList.toggle('on', alwaysOnlineState);
  if (topLbl) topLbl.textContent = `Онлайн: ${suffix}`;
}
async function refreshAlwaysOnline() {
  try {
    const ar = await fetch('/api/v1/always-online', { credentials: 'same-origin' });
    if (ar.ok) {
      const ad = await ar.json();
      alwaysOnlineState = Boolean(ad.enabled);
      alwaysOnlineUntilMs = Number(ad.until_ms || 0);
      updateAlwaysOnlineUi();
    }
  } catch {}
}
async function loadSchedule() {
  const [sr] = await Promise.all([
    fetch('/api/v1/schedule-online', { credentials: 'same-origin' }),
    refreshAlwaysOnline()
  ]);
  if (!sr.ok) return;
  const sd = await sr.json();
  const tasks = Array.isArray(sd) ? sd : (sd.tasks || []);
  const body = document.getElementById('scheduleBody');
  body.innerHTML = tasks.map(t => `<div class="mini-card"><b>${esc(t.label || 'Онлайн')}</b> · ${t.duration_sec} сек<div style="font-size:12px;color:var(--muted)">${new Date(t.execute_at_unix * 1000).toLocaleString()} · ${esc(t.status)}</div></div>`).join('') || '<div style="color:var(--muted)">Нет запланированных задач</div>';
}

async function setAlwaysOnline(enabled, minutes = 0) {
  const until_ms = enabled && minutes > 0 ? Date.now() + minutes * 60000 : 0;
  const r = await fetch('/api/v1/always-online', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ enabled, until_ms })
  });
  if (r.ok) refreshAlwaysOnline();
}

async function toggleAlwaysOnline() {
  await setAlwaysOnline(!alwaysOnlineState, 0);
}

let fakeAvatarDataUrl = '';
function readFakeAvatar(ev) {
  const f = ev.target.files && ev.target.files[0];
  if (!f) { fakeAvatarDataUrl = ''; return; }
  const img = new Image();
  const url = URL.createObjectURL(f);
  img.onload = () => {
    const c = document.createElement('canvas');
    c.width = 128; c.height = 128;
    const ctx = c.getContext('2d');
    ctx.drawImage(img, 0, 0, 128, 128);
    fakeAvatarDataUrl = c.toDataURL('image/jpeg', 0.82);
    URL.revokeObjectURL(url);
  };
  img.src = url;
}

async function requestWebNotifyPerm() {
  if (!('Notification' in window)) { alert('Браузер не поддерживает уведомления'); return; }
  const res = await Notification.requestPermission();
  alert('Статус уведомлений: ' + res);
}

async function createFakeNotification() {
  const sender_name = document.getElementById('fnName').value.trim();
  const text = document.getElementById('fnText').value.trim();
  const dtVal = document.getElementById('fnTime').value;
  if (!sender_name || !text || !dtVal) { alert('Заполните имя, текст и время'); return; }
  const trigger_at_unix = Math.floor(new Date(dtVal).getTime() / 1000);
  await fetch('/api/v1/fake-notifications', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ sender_name, text, avatar_base64: fakeAvatarDataUrl, trigger_at_unix })
  });
  document.getElementById('fnText').value = '';
  loadFakeNotifications();
}

async function deleteFakeNotification(id) {
  await fetch(`/api/v1/fake-notifications/${id}`, { method: 'DELETE', credentials: 'same-origin' });
  loadFakeNotifications();
}

async function loadFakeNotifications() {
  const r = await fetch('/api/v1/fake-notifications', { credentials: 'same-origin' });
  if (!r.ok) return;
  const d = await r.json();
  const body = document.getElementById('notifyBody');
  const safeAvatar = (v) => typeof v === 'string' && /^data:image\/(png|jpeg|webp|gif);base64,[A-Za-z0-9+/=]+$/.test(v) ? esc(v) : '';
  body.innerHTML = (d.items || []).map(n => `
    <div class="mini-card" style="display:flex;gap:12px;align-items:center">
      ${safeAvatar(n.avatar_base64) ? `<img src="${safeAvatar(n.avatar_base64)}" style="width:44px;height:44px;border-radius:50%;object-fit:cover">` : `<div class="avatar">${esc((n.sender_name || '?')[0])}</div>`}
      <div style="flex:1;min-width:0">
        <b>${esc(n.sender_name)}</b>
        <div style="font-size:13px;margin:2px 0">${esc(n.text)}</div>
        <div style="font-size:11px;color:var(--muted)">${new Date(n.trigger_at_unix * 1000).toLocaleString()} · ПК: ${n.fired_desktop ? '✅' : '⏳'} · Web: ${n.fired_web ? '✅' : '⏳'}</div>
      </div>
      <button class="btn-ghost" data-del-notify="${n.id}">✕</button>
    </div>
  `).join('') || '<div style="color:var(--muted)">Нет запланированных уведомлений</div>';
}

async function pollFakeNotifications() {
  try {
    const r = await fetch('/api/v1/fake-notifications', { credentials: 'same-origin' });
    if (!r.ok) return;
    const d = await r.json();
    const now = Math.floor(Date.now() / 1000);
    for (const n of (d.items || [])) {
      if (!n.fired_web && n.trigger_at_unix <= now) {
        if ('Notification' in window && Notification.permission === 'granted') {
          new Notification(n.sender_name, { body: n.text, icon: n.avatar_base64 || undefined });
        }
        await fetch(`/api/v1/fake-notifications/${n.id}/ack`, {
          method: 'POST', credentials: 'same-origin',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ target: 'web' })
        });
      }
    }
  } catch {}
}

let pendingLoginId = '';

async function loadAccounts() {
  const r = await fetch('/api/v1/accounts', { credentials: 'same-origin' });
  if (!r.ok) return;
  const d = await r.json();
  if (d.active_label) {
    tgAccountName = d.active_label;
    document.getElementById('tgLabel').textContent = d.tg_connected ? ('Аккаунт: ' + d.active_label) : 'Аккаунт: Offline';
  }
  const body = document.getElementById('accountsBody');
  body.innerHTML = (d.items || []).map(a => {
    const uname = a.username ? '@' + esc(a.username) : 'без username';
    const fname = a.full_name && a.full_name.trim() && a.full_name.trim() !== '-' ? esc(a.full_name) : 'Telegram User';
    return `
      <div class="mini-card" style="display:flex;justify-content:space-between;align-items:center;gap:10px">
        <div style="min-width:0">
          <div style="font-weight:700">${fname} <span style="color:var(--accent)">${uname}</span></div>
          <div style="font-size:12px;color:var(--muted)">ID: ${a.user_id || '—'} ${a.phone ? '· ' + esc(a.phone) : ''}</div>
        </div>
        <button class="btn-danger" data-del-account="${a.id}">Удалить</button>
      </div>
    `;
  }).join('') || '<div style="color:var(--muted)">Нет подключённых аккаунтов. Добавьте первый выше.</div>';
}

async function startAccountLogin() {
  const phone = document.getElementById('accPhone').value.trim();
  const st = document.getElementById('accLoginStatus');
  if (!phone) { st.textContent = 'Введите номер телефона'; return; }
  st.textContent = 'Отправка кода...';
  const r = await fetch('/api/v1/accounts/login/start', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ phone })
  });
  const d = await r.json();
  if (!r.ok) { st.textContent = 'Ошибка: ' + (d.error || r.status); return; }
  pendingLoginId = d.login_id;
  document.getElementById('accStepCode').classList.remove('hidden');
  st.textContent = 'Код отправлен в Telegram! Введите его ниже.';
}

async function verifyAccountCode() {
  const code = document.getElementById('accCode').value.trim();
  const st = document.getElementById('accLoginStatus');
  st.textContent = 'Проверка кода...';
  const r = await fetch('/api/v1/accounts/login/verify', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ login_id: pendingLoginId, code })
  });
  const d = await r.json();
  if (!r.ok) { st.textContent = 'Ошибка: ' + (d.error || r.status); return; }
  if (d.status === 'password_required') {
    document.getElementById('accStepPass').classList.remove('hidden');
    st.textContent = 'Требуется облачный пароль (2FA)' + (d.hint ? ` (подсказка: ${d.hint})` : '');
    return;
  }
  resetAccLoginForm();
  st.textContent = 'Аккаунт подключён!';
  loadAccounts();
}

async function verifyAccountPass() {
  const password = document.getElementById('accPass').value;
  const st = document.getElementById('accLoginStatus');
  st.textContent = 'Проверка 2FA...';
  const r = await fetch('/api/v1/accounts/login/verify', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ login_id: pendingLoginId, password })
  });
  const d = await r.json();
  if (!r.ok) { st.textContent = 'Ошибка: ' + (d.error || r.status); return; }
  resetAccLoginForm();
  st.textContent = 'Аккаунт подключён!';
  loadAccounts();
}

function resetAccLoginForm() {
  pendingLoginId = '';
  document.getElementById('accPhone').value = '';
  document.getElementById('accCode').value = '';
  document.getElementById('accPass').value = '';
  document.getElementById('accStepCode').classList.add('hidden');
  document.getElementById('accStepPass').classList.add('hidden');
}

async function importAccountSession() {
  const session_b64 = document.getElementById('accSessB64').value.trim();
  const st = document.getElementById('accLoginStatus');
  if (!session_b64) return;
  st.textContent = 'Импорт сессии...';
  const r = await fetch('/api/v1/accounts/import', {
    method: 'POST', credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ session_b64 })
  });
  const d = await r.json();
  if (!r.ok) { st.textContent = 'Ошибка: ' + (d.error || r.status); return; }
  document.getElementById('accSessB64').value = '';
  st.textContent = 'Сессия импортирована и запущена!';
  loadAccounts();
}

async function deleteAccount(id) {
  await fetch(`/api/v1/accounts/${id}`, { method: 'DELETE', credentials: 'same-origin' });
  loadAccounts();
}

checkAuthAndBoot();
const isAppVisible = () => !document.getElementById('appView').classList.contains('hidden');
setInterval(() => { if (isAppVisible()) refreshHealth(); }, 15000);
setInterval(() => { if (isAppVisible()) pollFakeNotifications(); }, 5000);

document.addEventListener('DOMContentLoaded', () => {
  document.getElementById('loginForm').addEventListener('submit', doLogin);
  document.querySelectorAll('.tab[data-tab]').forEach(btn => {
    btn.addEventListener('click', () => switchTab(btn.dataset.tab, btn));
  });
  document.getElementById('tgAccountPill').addEventListener('click', () => {
    const accTab = document.querySelector('.tab[data-tab="accounts"]');
    if (accTab) switchTab('accounts', accTab);
  });
  document.getElementById('btnBackup').addEventListener('click', downloadBackup);
  document.getElementById('btnRestore').addEventListener('click', () => document.getElementById('restoreFile').click());
  document.getElementById('restoreFile').addEventListener('change', restoreBackup);
  document.getElementById('btnLogout').addEventListener('click', doLogout);
  document.getElementById('searchBox').addEventListener('input', () => { renderChats(); renderFeed(); });
  document.getElementById('fAll').addEventListener('click', () => setFilter('all'));
  document.getElementById('fExcl').addEventListener('click', () => setFilter('excluded'));
  document.getElementById('bulkToggleBtn').addEventListener('click', toggleBulkMode);
  document.getElementById('btnBulkAll').addEventListener('click', selectAllFiltered);
  document.getElementById('btnBulkExcl').addEventListener('click', () => bulkExclude(false));
  document.getElementById('btnBulkPurge').addEventListener('click', () => bulkExclude(true));
  document.getElementById('btnExclSelected').addEventListener('click', toggleExcludeSelected);
  document.getElementById('btnPurgeSelected').addEventListener('click', purgeSelected);
  document.getElementById('btnAddTracked').addEventListener('click', addTracked);
  document.getElementById('btnAlwaysOnline').addEventListener('click', toggleAlwaysOnline);
  document.getElementById('btnReqNotify').addEventListener('click', requestWebNotifyPerm);
  document.getElementById('fnAvatarFile').addEventListener('change', readFakeAvatar);
  document.getElementById('btnCreateNotify').addEventListener('click', createFakeNotification);
  document.getElementById('btnRefreshAccounts').addEventListener('click', loadAccounts);
  document.getElementById('btnAccStart').addEventListener('click', startAccountLogin);
  document.getElementById('btnAccCode').addEventListener('click', verifyAccountCode);
  document.getElementById('btnAccPass').addEventListener('click', verifyAccountPass);
  document.getElementById('btnAccImport').addEventListener('click', importAccountSession);
  document.getElementById('btnMobileBack').addEventListener('click', mobileBackToList);
  document.getElementById('btnTopOnline').addEventListener('click', toggleAlwaysOnline);
  document.getElementById('btnCreateAutoReply').addEventListener('click', createAutoReply);
  document.getElementById('btnRefreshAutoReply').addEventListener('click', loadAutoReplies);
  setInterval(() => { if (isAppVisible()) refreshAlwaysOnline(); }, 15000);

  const lbEl = document.getElementById('lightbox');
  const lbImg = document.getElementById('lightboxImg');
  lbEl.addEventListener('click', (e) => {
    if (e.target === lbEl) closeLightbox();
  });
  document.getElementById('lbClose').addEventListener('click', closeLightbox);
  document.getElementById('lbZoomIn').addEventListener('click', () => setLbScale(lbScale * 1.35));
  document.getElementById('lbZoomOut').addEventListener('click', () => setLbScale(lbScale / 1.35));
  document.getElementById('lbZoomReset').addEventListener('click', () => { lbScale = 1; lbX = 0; lbY = 0; applyLbTransform(); });
  lbEl.addEventListener('wheel', (e) => {
    e.preventDefault();
    setLbScale(lbScale * (e.deltaY < 0 ? 1.18 : 0.85));
  }, { passive: false });
  lbImg.addEventListener('pointerdown', (e) => {
    if (lbScale <= 1) return;
    lbDrag = true; lbStartX = e.clientX - lbX; lbStartY = e.clientY - lbY;
    lbImg.setPointerCapture(e.pointerId);
  });
  lbImg.addEventListener('pointermove', (e) => {
    if (!lbDrag) return;
    lbX = e.clientX - lbStartX; lbY = e.clientY - lbStartY;
    applyLbTransform();
  });
  lbImg.addEventListener('pointerup', () => { lbDrag = false; });
  lbImg.addEventListener('pointercancel', () => { lbDrag = false; });
  lbEl.addEventListener('touchstart', (e) => {
    if (e.touches.length === 2) {
      lbPinchDist = Math.hypot(e.touches[0].clientX - e.touches[1].clientX, e.touches[0].clientY - e.touches[1].clientY);
    }
  }, { passive: true });
  lbEl.addEventListener('touchmove', (e) => {
    if (e.touches.length === 2 && lbPinchDist > 0) {
      e.preventDefault();
      const d = Math.hypot(e.touches[0].clientX - e.touches[1].clientX, e.touches[0].clientY - e.touches[1].clientY);
      setLbScale(lbScale * (d / lbPinchDist));
      lbPinchDist = d;
    }
  }, { passive: false });

  document.addEventListener('click', (e) => {
    const om = e.target.closest('[data-online-min]');
    if (om) { setAlwaysOnline(true, Number(om.dataset.onlineMin)); return; }
    const chk = e.target.closest('[data-bulk-check]');
    if (chk) { toggleBulkItem(Number(chk.dataset.bulkCheck), e); return; }
    const chatEl = e.target.closest('[data-select-chat]');
    if (chatEl) { selectChat(Number(chatEl.dataset.selectChat)); return; }
    const lb = e.target.closest('img[data-lightbox]');
    if (lb) { openLightbox(lb.src); return; }
    const dn = e.target.closest('[data-del-notify]');
    if (dn) { deleteFakeNotification(Number(dn.dataset.delNotify)); return; }
    const da = e.target.closest('[data-del-account]');
    if (da) { deleteAccount(Number(da.dataset.delAccount)); return; }
    const tar = e.target.closest('[data-toggle-ar]');
    if (tar) {
      fetch(`/api/v1/auto-replies/${Number(tar.dataset.toggleAr)}/toggle`, {
        method: 'POST', credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ enabled: tar.dataset.next === 'true' })
      }).then(loadAutoReplies);
      return;
    }
    const dar = e.target.closest('[data-del-ar]');
    if (dar) {
      fetch(`/api/v1/auto-replies/${Number(dar.dataset.delAr)}`, { method: 'DELETE', credentials: 'same-origin' }).then(loadAutoReplies);
      return;
    }
  });

  document.addEventListener('error', (e) => {
    const el = e.target;
    if (el instanceof HTMLImageElement) {
      if (el.classList.contains('avatar-img')) {
        el.remove();
      } else if (el.classList.contains('msg-media-img')) {
        if (el.parentElement) el.parentElement.style.display = 'none';
        const fb = el.parentElement ? el.parentElement.nextElementSibling : null;
        if (fb && fb.classList.contains('msg-fallback')) fb.classList.remove('hidden');
      }
    } else if (el instanceof HTMLMediaElement && (el.classList.contains('msg-media-video') || el.classList.contains('msg-media-audio'))) {
      if (el.parentElement) el.parentElement.style.display = 'none';
      const fb = el.parentElement ? el.parentElement.nextElementSibling : null;
      if (fb && fb.classList.contains('msg-fallback')) fb.classList.remove('hidden');
    }
  }, true);
});
"##;

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
struct AppReleaseInfo {
    #[serde(rename = "versionCode")]
    version_code: i64,
    #[serde(rename = "versionName")]
    version_name: String,
    #[serde(rename = "downloadUrl")]
    download_url: String,
    changelog: String,
}

async fn app_version_handler(State(state): State<AppState>) -> impl IntoResponse {
    if let Ok(Some(raw)) = state.db.get_kv("app_latest_release").await {
        if let Ok(info) = serde_json::from_str::<AppReleaseInfo>(&raw) {
            if info.version_code > 0 {
                return (StatusCode::OK, Json(info)).into_response();
            }
        }
    }
    if let Some(fallback) = resolve_fallback_app_release().await {
        return (StatusCode::OK, Json(fallback)).into_response();
    }
    (
        StatusCode::OK,
        Json(AppReleaseInfo {
            version_code: 0,
            version_name: "13.4.6".to_string(),
            download_url: String::new(),
            changelog: String::new(),
        }),
    )
        .into_response()
}

fn parse_github_release_to_app_info(json: &serde_json::Value) -> Option<AppReleaseInfo> {
    let tag = json.get("tag_name").and_then(|v| v.as_str()).unwrap_or("").trim();
    let mut version_code: i64 = 0;
    for part in tag.split(|c: char| !c.is_ascii_digit()) {
        if let Ok(n) = part.parse::<i64>() {
            if n >= 1000 {
                version_code = n;
            }
        }
    }
    if version_code <= 0 {
        return None;
    }
    let assets = json.get("assets").and_then(|v| v.as_array())?;
    let mut download_url = String::new();
    for asset in assets {
        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let url = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if name.ends_with(".apk") && !url.is_empty() {
            download_url = url.to_string();
            break;
        }
    }
    if download_url.is_empty() {
        return None;
    }
    let clean_tag = tag.trim_start_matches('v');
    let version_name = clean_tag
        .split('-')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("13.4.6")
        .to_string();
    let changelog = json
        .get("body")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Доступна новая сборка Nexogram.")
        .to_string();
    Some(AppReleaseInfo {
        version_code,
        version_name,
        download_url,
        changelog,
    })
}

async fn resolve_fallback_app_release() -> Option<AppReleaseInfo> {
    if let Ok(raw) = std::env::var("APP_FALLBACK_RELEASE_JSON") {
        if let Ok(info) = serde_json::from_str::<AppReleaseInfo>(raw.trim()) {
            if info.version_code > 0 {
                return Some(info);
            }
        }
    }
    static GH_CACHE: tokio::sync::OnceCell<tokio::sync::Mutex<(i64, Option<AppReleaseInfo>)>> =
        tokio::sync::OnceCell::const_new();
    let cache = GH_CACHE
        .get_or_init(|| async { tokio::sync::Mutex::new((0, None)) })
        .await;
    let now = chrono::Utc::now().timestamp();
    {
        let guard = cache.lock().await;
        let ttl = if guard.1.is_some() { 300 } else { 60 };
        if guard.0 > 0 && (now - guard.0) < ttl {
            return guard.1.clone();
        }
    }
    let repo = std::env::var("APP_GITHUB_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Trubik1/NexoGram_android".to_string());
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        .user_agent("gram-sync-server/1.0")
        .build()
        .ok()?;
    let fetched = match client.get(&api_url).send().await {
        Ok(resp) if resp.status().is_success() => resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|j| parse_github_release_to_app_info(&j)),
        _ => None,
    };
    let mut guard = cache.lock().await;
    *guard = (now, fetched.clone());
    fetched
}

async fn app_publish_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<AppReleaseInfo>,
) -> impl IntoResponse {
    if !is_authorized(&headers, &state) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match serde_json::to_string(&payload) {
        Ok(raw) => match state.db.set_kv("app_latest_release", &raw).await {
            Ok(_) => (StatusCode::OK, Json(payload)).into_response(),
            Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
        },
        Err(err) => (StatusCode::BAD_REQUEST, err.to_string()).into_response(),
    }
}

#[derive(Debug, Default, Deserialize)]
struct AppUploadQuery {
    offset: Option<u64>,
    #[serde(default)]
    finish: bool,
}

/// Only the first chunk may start a new file. A lost temporary file must never
/// result in publishing a sparse update with a zero-filled prefix.
async fn write_app_chunk(path: &std::path::Path, offset: u64, body: &[u8]) -> std::io::Result<u64> {
    use tokio::io::{AsyncSeekExt, AsyncWriteExt};
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create(offset == 0)
        .truncate(offset == 0)
        .open(path)
        .await?;
    if offset > file.metadata().await?.len() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    file.write_all(body).await?;
    file.flush().await?;
    Ok(file.metadata().await?.len())
}

async fn app_upload_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AppUploadQuery>,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    if !is_authorized(&headers, &state) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if body.is_empty() && !query.finish {
        return (StatusCode::BAD_REQUEST, "empty apk").into_response();
    }
    let path = std::env::temp_dir().join("nexogram-latest.apk");
    if let Some(offset) = query.offset {
        let part_path = std::env::temp_dir().join("nexogram-latest.apk.part");
        let size = match write_app_chunk(&part_path, offset, &body).await {
            Ok(size) => size,
            Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput) => {
                return (StatusCode::CONFLICT, "missing prefix, resume from an existing offset").into_response();
            }
            Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
        };
        if query.finish {
            if size == 0 {
                return (StatusCode::BAD_REQUEST, "empty apk").into_response();
            }
            if let Err(err) = tokio::fs::rename(&part_path, &path).await {
                return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
            }
        }
        return (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "size": size,
                "finished": query.finish,
                "downloadUrl": "/api/v1/app/download"
            })),
        )
            .into_response();
    }
    let tmp_path = std::env::temp_dir().join("nexogram-latest.apk.tmp");
    if let Err(err) = tokio::fs::write(&tmp_path, &body).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
    }
    if let Err(err) = tokio::fs::rename(&tmp_path, &path).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "size": body.len(),
            "downloadUrl": "/api/v1/app/download"
        })),
    )
        .into_response()
}

/// Parses an HTTP byte range header (RFC 7233 single range, e.g. `bytes=100-`, `bytes=100-199`, `bytes=-500`).
/// Returns `None` if absent/unsupported (caller serves full 200 OK),
/// `Some(Ok((start, end)))` for inclusive bounds, or `Some(Err(()))` for 416 Range Not Satisfiable.
fn parse_byte_range(header_value: &str, total_len: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = header_value.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if total_len == 0 {
        return Some(Err(()));
    }
    if start_s.is_empty() {
        let suffix = end_s.parse::<u64>().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        let start = total_len.saturating_sub(suffix);
        return Some(Ok((start, total_len - 1)));
    }
    let start = start_s.parse::<u64>().ok()?;
    if start >= total_len {
        return Some(Err(()));
    }
    let end = if end_s.is_empty() {
        total_len - 1
    } else {
        let parsed = end_s.parse::<u64>().ok()?;
        if parsed < start {
            return Some(Err(()));
        }
        parsed.min(total_len - 1)
    };
    Some(Ok((start, end)))
}

async fn app_download_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let path = std::env::temp_dir().join("nexogram-latest.apk");
    if let Ok(meta) = tokio::fs::metadata(&path).await {
        let total_len = meta.len();
        let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.android.package-archive"),
        );
        resp_headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=\"Nexogram-latest.apk\""),
        );
        resp_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));

        let (start, mut remaining, status) = if let Some(raw_range) = range_hdr {
            if let Some(range_res) = parse_byte_range(raw_range, total_len) {
                match range_res {
                    Ok((start, end)) => {
                        let slice_len = end - start + 1;
                        if let Ok(cr) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total_len}")) {
                            resp_headers.insert(header::CONTENT_RANGE, cr);
                        }
                        if let Ok(cl) = HeaderValue::from_str(&slice_len.to_string()) {
                            resp_headers.insert(header::CONTENT_LENGTH, cl);
                        }
                        (start, slice_len, StatusCode::PARTIAL_CONTENT)
                    }
                    Err(()) => {
                        if let Ok(cr) = HeaderValue::from_str(&format!("bytes */{total_len}")) {
                            resp_headers.insert(header::CONTENT_RANGE, cr);
                        }
                        return (StatusCode::RANGE_NOT_SATISFIABLE, resp_headers).into_response();
                    }
                }
            } else {
                if let Ok(cl) = HeaderValue::from_str(&total_len.to_string()) {
                    resp_headers.insert(header::CONTENT_LENGTH, cl);
                }
                (0, total_len, StatusCode::OK)
            }
        } else {
            if let Ok(cl) = HeaderValue::from_str(&total_len.to_string()) {
                resp_headers.insert(header::CONTENT_LENGTH, cl);
            }
            (0, total_len, StatusCode::OK)
        };

        if let Ok(mut file) = tokio::fs::File::open(&path).await {
            use tokio::io::{AsyncReadExt, AsyncSeekExt};
            if file.seek(std::io::SeekFrom::Start(start)).await.is_ok() {
                let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(4);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    while remaining > 0 {
                        let to_read = (remaining as usize).min(buf.len());
                        match file.read(&mut buf[..to_read]).await {
                            Ok(0) => break,
                            Ok(n) => {
                                remaining -= n as u64;
                                if tx.send(Ok(buf[..n].to_vec())).await.is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Err(e)).await;
                                break;
                            }
                        }
                    }
                });
                let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
                return (status, resp_headers, Body::from_stream(stream)).into_response();
            }
        }
        return (StatusCode::INTERNAL_SERVER_ERROR, "Failed to read APK").into_response();
    }
    if let Ok(Some(raw)) = state.db.get_kv("app_latest_release").await {
        if let Ok(info) = serde_json::from_str::<AppReleaseInfo>(&raw) {
            if !info.download_url.is_empty() && !info.download_url.ends_with("/api/v1/app/download") {
                if let Ok(val) = HeaderValue::from_str(&info.download_url) {
                    let mut resp_headers = HeaderMap::new();
                    resp_headers.insert(header::LOCATION, val);
                    return (StatusCode::FOUND, resp_headers).into_response();
                }
            }
        }
    }
    if let Some(fallback) = resolve_fallback_app_release().await {
        if !fallback.download_url.is_empty() && !fallback.download_url.ends_with("/api/v1/app/download") {
            if let Ok(val) = HeaderValue::from_str(&fallback.download_url) {
                let mut resp_headers = HeaderMap::new();
                resp_headers.insert(header::LOCATION, val);
                return (StatusCode::FOUND, resp_headers).into_response();
            }
        }
    }
    (StatusCode::NOT_FOUND, "No APK uploaded yet").into_response()
}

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
        db.cache_message(crate::db::ArchivePeer::user(10, 100), 1, 200, "hello world", None, Utc::now())
            .await
            .unwrap();
        db.record_delete(10, None, 1).await.unwrap();

        let (tx, _) = broadcast::channel(16);
        let (status_tx, _) = broadcast::channel(16);
        let state = AppState::new(
            db,
            "super-secret".to_string(),
            Arc::new(AtomicBool::new(false)),
            tx,
            status_tx,
        );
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

    #[tokio::test]
    async fn mobile_sync_wire_contract_includes_edits_deletes_media_and_empty_pages() {
        // The Android SQLite tests consume this exact fixture, including the last empty page.
        let expected: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/mobile-sync.json"
        )).unwrap();
        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        let peer = crate::db::ArchivePeer::channel(7_000_000_007, 4_200_000_001);
        let media = gram_protocol::VaultMediaRef {
            vault_chat_id: -1009, vault_message_id: 8,
            media_kind: "voice".into(), file_name: Some("audio.ogg".into()),
        };
        let sent = chrono::DateTime::from_timestamp(1_767_225_600, 0).unwrap();
        db.cache_message(peer, 41, 9_007_199_254_740_993, "До правки", Some(&media), sent).await.unwrap();
        db.record_edit(peer, 41, "После правки").await.unwrap().unwrap();
        db.record_delete(peer.owner, Some(peer.chat), 41).await.unwrap().unwrap();
        let app = build_router(AppState::new(
            db, "mobile-fixture".into(), Arc::new(AtomicBool::new(false)),
            broadcast::channel(16).0, broadcast::channel(16).0,
        ));
        let endpoints = [(peer.owner, 0), (peer.owner, 1), (peer.owner, 2), (0, 0)];
        assert_eq!(expected.len(), endpoints.len());
        for ((owner, since), fixture) in endpoints.into_iter().zip(expected) {
            let uri = format!("/api/v1/sync?owner_user_id={owner}&since={since}&limit=1");
            let request = Request::builder().uri(uri)
                .header("Authorization", "Bearer mobile-fixture").body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "private, no-store");
            let body = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
            let mut actual: serde_json::Value = serde_json::from_slice(&body).unwrap();
            if !actual["events"].as_array().unwrap().is_empty() {
                // Only observation time depends on the wall clock.
                let observed = &mut actual["events"][0]["observed_at"];
                chrono::DateTime::parse_from_rfc3339(observed.as_str().unwrap()).unwrap();
                *observed = fixture["events"][0]["observed_at"].clone();
            }
            assert_eq!(actual, fixture);
        }
    }

    #[tokio::test]
    async fn mobile_sync_filters_before_pagination_and_echoes_the_scope() {
        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        for (owner, id) in [(12, 1), (23, 1), (12, 3)] {
            let peer = crate::db::ArchivePeer::channel(owner, 100);
            db.cache_message(peer, id, 42, "hello", None, Utc::now()).await.unwrap();
            db.save_watched_media(peer, id, "image/jpeg", &[owner as u8]).await.unwrap();
            db.record_delete(owner, Some(100), id).await.unwrap().unwrap();
        }
        let app = build_router(AppState::new(
            db, "test-archive".into(), Arc::new(AtomicBool::new(false)),
            broadcast::channel(16).0, broadcast::channel(16).0,
        ));
        let request = |path: &str| Request::builder().uri(path)
            .header("Authorization", "Bearer test-archive").body(Body::empty()).unwrap();
        for (cursor, next, more, size) in [(0, 1, true, 1), (1, 3, false, 1), (3, 3, false, 0)] {
            let path = format!("/api/v1/sync?owner_user_id=12&since={cursor}&limit=1");
            let response = app.clone().oneshot(request(&path)).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["owner_user_id"], 12);
            assert_eq!(json["next_seq"], next);
            assert_eq!(json["has_more"], more);
            assert_eq!(json["events"].as_array().unwrap().len(), size);
            if size > 0 { assert_eq!(json["events"][0]["chat_id"], -100); }
        }
        let r = app.clone().oneshot(request("/api/v1/sync?owner_user_id=-1")).await.unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let r = app.clone().oneshot(request("/api/v1/media/-100/3?owner_user_id=23")).await.unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let r = app.clone().oneshot(request("/api/v1/media/-100/1?owner_user_id=23")).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()["x-nexogram-owner"], "23");
        assert_eq!(r.headers()[header::CACHE_CONTROL], "private, no-store");
        assert_eq!(axum::body::to_bytes(r.into_body(), 10).await.unwrap().as_ref(), &[23]);
        let r = app.oneshot(request("/api/v1/sync?since=0")).await.unwrap();
        let body = axum::body::to_bytes(r.into_body(), 8192).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(json.get("owner_user_id").is_none());
        assert_eq!(json["events"][0]["chat_id"], 100);
        assert_eq!(json["events"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn health_validates_auth_token_correctly() {
        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        let (tx, _) = broadcast::channel(16);
        let (status_tx, _) = broadcast::channel(16);
        let state = AppState::new(
            db,
            "super-secret".to_string(),
            Arc::new(AtomicBool::new(true)),
            tx,
            status_tx,
        );
        let app = build_router(state);

        // 1. Public /health only exposes status=ok
        let pub_h = app
            .clone()
            .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(pub_h.status(), StatusCode::OK);
        let pub_json: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(pub_h.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(pub_json["status"], "ok");
        assert!(pub_json.get("version").is_none());
        assert!(pub_json.get("tg_connected").is_none());

        // 2. Wrong token on /api/v1/status -> 401
        let bad_tok = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/status")
                    .header("Authorization", "Bearer wrong")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_tok.status(), StatusCode::UNAUTHORIZED);

        // 3. Valid token on /api/v1/status -> auth_ok: true
        let ok_tok = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/status")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_tok.status(), StatusCode::OK);
        let h: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(ok_tok.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(h["auth_ok"], true);
        assert_eq!(h["tg_connected"], true);
    }

    #[tokio::test]
    async fn scheduled_online_lifecycle_create_claim_history_delete() {
        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        let (tx, _) = broadcast::channel(16);
        let (status_tx, _) = broadcast::channel(16);
        let state = AppState::new(
            db.clone(),
            "super-secret".to_string(),
            Arc::new(AtomicBool::new(true)),
            tx,
            status_tx,
        );
        let app = build_router(state);

        // 1. Unauthorized POST -> 401
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/schedule-online")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"execute_at_unix":2000000000,"duration_sec":20,"label":"test"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // 2. Authorized POST -> creates pending task
        let create = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/schedule-online")
                    .header("Authorization", "Bearer super-secret")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"execute_at_unix":1700000100,"duration_sec":25,"label":"Morning"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create.status(), StatusCode::OK);
        let create_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(create.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        let task_id = create_body["task"]["id"].as_i64().unwrap();
        assert_eq!(create_body["task"]["status"], "pending");
        assert_eq!(create_body["task"]["duration_sec"], 25);

        // 3. Not due yet -> claim returns empty
        assert!(db.claim_due_online_tasks(1700000099).await.unwrap().is_empty());

        // 4. Due at execute_at_unix -> claim returns 1 task & marks it done
        let claimed = db.claim_due_online_tasks(1700000100).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, task_id);
        assert_eq!(claimed[0].status, "done");

        // 5. Second claim does not re-execute the same task
        assert!(db.claim_due_online_tasks(1700000200).await.unwrap().is_empty());

        // 6. GET /api/v1/schedule-online still returns it in history with status=done
        let list = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/schedule-online")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list.status(), StatusCode::OK);
        let list_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(list.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(list_body["tasks"][0]["id"], task_id);
        assert_eq!(list_body["tasks"][0]["status"], "done");

        // 7. DELETE removes the task
        let del = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/schedule-online?id={task_id}"))
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::OK);
        let del_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(del.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(del_body["ok"], true);

        // 8. Android client alias /api/v1/scheduled-online supports POST / GET / DELETE
        let alias_create = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/scheduled-online")
                    .header("Authorization", "Bearer super-secret")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"execute_at_unix":1700000300,"duration_sec":15,"label":"Alias"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(alias_create.status(), StatusCode::OK);
        let alias_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(alias_create.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        let alias_id = alias_body["task"]["id"].as_i64().unwrap();

        let alias_list = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/scheduled-online")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(alias_list.status(), StatusCode::OK);
        let alias_list_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(alias_list.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(alias_list_body["tasks"][0]["id"], alias_id);

        let alias_del = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/scheduled-online?id={alias_id}"))
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(alias_del.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn online_tracker_records_and_lists_user_status_events() {
        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        let (tx, _) = broadcast::channel(16);
        let (status_tx, _) = broadcast::channel(16);
        let state = AppState::new(
            db.clone(),
            "super-secret".to_string(),
            Arc::new(AtomicBool::new(true)),
            tx,
            status_tx,
        );
        let app = build_router(state);

        // 1. Unauthorized GET -> 401
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/online-tracker")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // 2. Track user 555
        let add = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/online-tracker")
                    .header("Authorization", "Bearer super-secret")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"user_id":555,"label":"Alice"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(add.status(), StatusCode::OK);
        assert!(db.is_user_tracked(555).await.unwrap());
        assert!(!db.is_user_tracked(777).await.unwrap());

        // 3. Record online & offline events
        db.record_user_status(555, "online", 1700001000).await.unwrap();
        db.record_user_status(555, "offline", 1700001120).await.unwrap();

        // 4. GET /api/v1/online-tracker?user_id=555 returns tracked + 2 events (newest first)
        let list = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/online-tracker?user_id=555")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list.status(), StatusCode::OK);
        let list_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(list.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(list_body["tracked"][0]["user_id"], 555);
        assert_eq!(list_body["events"].as_array().unwrap().len(), 2);
        assert_eq!(list_body["events"][0]["status"], "offline");
        assert_eq!(list_body["events"][1]["status"], "online");

        // 5. Untrack user 555
        let del = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/online-tracker?user_id=555")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::OK);
        assert!(!db.is_user_tracked(555).await.unwrap());
    }

    #[tokio::test]
    async fn security_cookie_login_health_redaction_and_rate_limit() {
        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        db.cache_message(crate::db::ArchivePeer::user(10, 100), 1, 200, "secret msg", None, Utc::now())
            .await
            .unwrap();
        db.record_delete(10, None, 1).await.unwrap();

        let (tx, _) = broadcast::channel(16);
        let (status_tx, _) = broadcast::channel(16);
        let state = AppState::new(
            db,
            "super-secret".to_string(),
            Arc::new(AtomicBool::new(true)),
            tx,
            status_tx,
        );
        let app = build_router(state);

        // Unauthenticated /health hides version, archived_count, and tg_connected
        let h_unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(h_unauth.status(), StatusCode::OK);
        assert_eq!(
            h_unauth.headers().get(header::X_FRAME_OPTIONS).unwrap(),
            "DENY"
        );
        assert!(h_unauth.headers().contains_key(header::STRICT_TRANSPORT_SECURITY));
        let hb: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(h_unauth.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(hb["status"], "ok");
        assert!(hb.get("version").is_none());
        assert!(hb.get("tg_connected").is_none());

        // Login sets HttpOnly cookie
        let login = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/auth/login")
                    .header("Content-Type", "application/json")
                    .header("X-Forwarded-For", "1.2.3.4")
                    .body(Body::from(r#"{"token":"super-secret"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::OK);
        let set_cookie = login
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(set_cookie.contains("HttpOnly"));
        let cookie_kv = set_cookie.split(';').next().unwrap().to_string();

        // Cookie authorizes /api/v1/chats
        let chats_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/chats")
                    .header(header::COOKIE, cookie_kv)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(chats_resp.status(), StatusCode::OK);

        // Background 401s on /api/v1/sync do not lock out login; 5 bad /api/v1/auth/login attempts -> 429
        for _ in 0..6 {
            let sync_unauth = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/sync")
                        .header("X-Forwarded-For", "9.9.9.9")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(sync_unauth.status(), StatusCode::UNAUTHORIZED);
        }
        for i in 0..5 {
            let bad = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/auth/login")
                        .header("X-Forwarded-For", "9.9.9.9")
                        .header("Content-Type", "application/json")
                        .body(Body::from(r#"{"token":"wrong"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            if i < 4 {
                assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
            } else {
                assert_eq!(bad.status(), StatusCode::TOO_MANY_REQUESTS);
            }
        }
    }

    #[tokio::test]
    async fn excluded_chats_and_summaries_work() {
        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        db.upsert_chat_metadata(42, "Test Chat", "test_chat", None)
            .await
            .unwrap();
        db.cache_message(crate::db::ArchivePeer::user(10, 42), 1, 7, "bye", None, Utc::now())
            .await
            .unwrap();
        db.record_delete(10, None, 1).await.unwrap();

        let (tx, _) = broadcast::channel(16);
        let (status_tx, _) = broadcast::channel(16);
        let state = AppState::new(
            db.clone(),
            "super-secret".to_string(),
            Arc::new(AtomicBool::new(false)),
            tx,
            status_tx,
        );
        let app = build_router(state);

        // Exclude chat 42
        let excl = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/excluded-chats")
                    .header("Authorization", "Bearer super-secret")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"chat_id":42,"purge":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(excl.status(), StatusCode::OK);
        assert!(db.is_chat_excluded(42).await.unwrap());

        let summaries = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/chats")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(summaries.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(summaries.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body[0]["title"], "Test Chat");
        assert_eq!(body[0]["is_excluded"], true);
    }

    #[tokio::test]
    async fn always_online_roundtrip_and_expiry_reset() {
        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        let (tx, _) = broadcast::channel(4);
        let (status_tx, _) = broadcast::channel(4);
        let state = AppState::new(
            db,
            "super-secret".to_string(),
            Arc::new(AtomicBool::new(false)),
            tx,
            status_tx,
        );
        let app = build_router(state);

        // 1. Default state is disabled
        let r0 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/always-online")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r0.status(), StatusCode::OK);
        let j0: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(r0.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(j0["enabled"], false);
        assert_eq!(j0["until_ms"], 0);

        // 2. Enable with future deadline
        let future_ms = chrono::Utc::now().timestamp_millis() + 60_000;
        let r1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/always-online")
                    .header("Authorization", "Bearer super-secret")
                    .header("Content-Type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"enabled":true,"until_ms":{future_ms}}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);

        let r2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/always-online")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        let j2: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(r2.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(j2["enabled"], true);
        assert_eq!(j2["until_ms"], future_ms);

        // 3. Past deadline auto-resets on GET
        let past_ms = chrono::Utc::now().timestamp_millis() - 5_000;
        let r3 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/always-online")
                    .header("Authorization", "Bearer super-secret")
                    .header("Content-Type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"enabled":true,"until_ms":{past_ms}}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r3.status(), StatusCode::OK);

        let r4 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/always-online")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let j4: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(r4.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(j4["enabled"], false);
        assert_eq!(j4["until_ms"], 0);

        // 4. Indefinite mode (until_ms == 0) stays active until explicitly disabled
        let r5 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/always-online")
                    .header("Authorization", "Bearer super-secret")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"enabled":true,"until_ms":0}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r5.status(), StatusCode::OK);

        let r6 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/always-online")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let j6: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(r6.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(j6["enabled"], true);
        assert_eq!(j6["until_ms"], 0);

        let r7 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/always-online")
                    .header("Authorization", "Bearer super-secret")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"enabled":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r7.status(), StatusCode::OK);

        let r8 = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/always-online")
                    .header("Authorization", "Bearer super-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let j8: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(r8.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(j8["enabled"], false);
        assert_eq!(j8["until_ms"], 0);
    }
}

#[cfg(test)]
mod api_helper_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn restore_accepts_legacy_backup_at_32_mib_and_rejects_one_byte_more() {
        let app = build_router(auth_state("restore-test").await);
        const LIMIT: usize = 32 * 1024 * 1024;
        for (size, expected) in [
            (LIMIT, StatusCode::OK),
            (LIMIT + 1, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            // Whitespace keeps both bodies valid JSON and the same logical backup.
            let mut payload = br#"{"events":[]}"#.to_vec();
            payload.resize(size, b' ');
            let request = Request::post("/api/v1/backup/restore")
                .header(header::AUTHORIZATION, "Bearer restore-test")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected, "body size {size}");
        }
    }

    async fn auth_state(token: &str) -> AppState {
        let db = SyncDb::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite should connect");
        let (tx, _) = broadcast::channel(4);
        let (status_tx, _) = broadcast::channel(4);
        AppState::new(
            db,
            token.to_string(),
            Arc::new(AtomicBool::new(false)),
            tx,
            status_tx,
        )
    }

    fn header_map(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, HeaderValue::from_str(value).expect("valid header value"));
        }
        map
    }

    #[test]
    fn websocket_allows_native_clients_and_matching_browser_hosts() {
        assert_eq!(check_ws_origin(&HeaderMap::new()), Ok(()));
        for (host, origin) in [
            ("localhost:8080", "http://localhost:8080"),
            ("Sync.Example", "https://sync.example"),
            ("[::1]:8000", "http://[::1]:8000"),
        ] {
            let headers = header_map(&[("host", host), ("origin", origin)]);
            assert_eq!(check_ws_origin(&headers), Ok(()));
        }
    }

    #[test]
    fn websocket_rejects_mismatched_or_ambiguous_origins() {
        let host = ("host", "sync.example");
        let origin = ("origin", "https://sync.example");
        for headers in [
            header_map(&[origin]),
            header_map(&[host, origin, origin]),
            header_map(&[host, ("origin", "null")]),
            header_map(&[host, ("origin", "https://other.example")]),
            header_map(&[host, ("origin", "https://sync.example:8080")]),
            header_map(&[host, ("origin", "https://sync.example/path")]),
        ] {
            assert_eq!(check_ws_origin(&headers), Err(StatusCode::FORBIDDEN));
        }
    }

    #[tokio::test]
    async fn bearer_auth_requires_exact_scheme_and_token() {
        let state = auth_state("s3cret-token").await;

        assert!(is_authorized(
            &header_map(&[("authorization", "Bearer s3cret-token")]),
            &state
        ));
        assert!(!is_authorized(&HeaderMap::new(), &state));
        assert!(!is_authorized(
            &header_map(&[("authorization", "s3cret-token")]),
            &state
        ));
        assert!(!is_authorized(
            &header_map(&[("authorization", "bearer s3cret-token")]),
            &state
        ));
        assert!(!is_authorized(
            &header_map(&[("authorization", "Basic s3cret-token")]),
            &state
        ));
        assert!(!is_authorized(
            &header_map(&[("authorization", "Bearer s3cret-tokenx")]),
            &state
        ));
        assert!(!is_authorized(
            &header_map(&[("authorization", "Bearer  s3cret-token")]),
            &state
        ));
        assert!(!is_authorized(
            &header_map(&[("authorization", "Bearer ")]),
            &state
        ));
        assert!(!is_authorized(&header_map(&[("authorization", "")]), &state));
    }

    #[tokio::test]
    async fn bearer_auth_rejects_non_utf8_header() {
        let state = auth_state("tok").await;
        let mut map = HeaderMap::new();
        map.insert(
            header::AUTHORIZATION,
            HeaderValue::from_bytes(b"Bearer \xFF").expect("opaque header bytes"),
        );

        assert!(!is_authorized(&map, &state));
    }

    #[tokio::test]
    async fn session_cookie_grants_and_revoke_removes_access() {
        let state = auth_state("tok").await;
        let sid = "registered-session-id".to_string();
        state
            .sessions
            .lock()
            .expect("session set lock")
            .insert(sid.clone());

        let mut authorized = HeaderMap::new();
        authorized.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("theme=dark; nexogram_session={sid}; x=1")).unwrap(),
        );
        assert!(is_authorized(&authorized, &state));

        let wrong = header_map(&[("cookie", "nexogram_session=not-a-session")]);
        assert!(!is_authorized(&wrong, &state));

        let empty = header_map(&[("cookie", "nexogram_session=")]);
        assert!(!is_authorized(&empty, &state));

        state.remove_session(&sid);
        assert!(!is_authorized(&authorized, &state));
    }

    #[test]
    fn validate_ai_base_url_blocks_ssrf_targets() {
        assert_eq!(
            validate_ai_base_url("https://api.openai.com/v1/"),
            Ok("https://api.openai.com/v1".to_string())
        );
        for bad in [
            "http://api.openai.com/v1",
            "https://localhost:8080/v1",
            "https://127.0.0.1/v1",
            "https://169.254.169.254/latest/meta-data",
            "https://10.0.0.1/v1",
            "https://192.168.1.10/v1",
            "https://[::1]/v1",
            "https://user:pass@api.openai.com/v1",
            "file:///etc/passwd",
        ] {
            assert!(validate_ai_base_url(bad).is_err(), "expected {bad:?} to be rejected");
        }
    }

    #[tokio::test]
    async fn removed_session_token_is_rejected() {
        let state = auth_state("tok").await;
        let sid = state.create_session();
        let cookie = header_map(&[("cookie", &format!("nexogram_session={sid}"))]);
        assert!(is_authorized(&cookie, &state));

        state.remove_session(&sid);
        assert!(
            !is_authorized(&cookie, &state),
            "removed session id must no longer be accepted"
        );
    }

    #[test]
    fn extract_cookie_parses_only_the_named_value() {
        let mut map = HeaderMap::new();
        map.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; nexogram_session=abc123; z=9"),
        );
        assert_eq!(extract_cookie(&map, "nexogram_session"), Some("abc123"));

        map.insert(
            header::COOKIE,
            HeaderValue::from_static("nexogram_session= padded "),
        );
        assert_eq!(
            extract_cookie(&map, "nexogram_session"),
            Some(" padded"),
            "the pair is trimmed, but whitespace inside the value is preserved"
        );

        map.insert(header::COOKIE, HeaderValue::from_static("xnexogram_session=1"));
        assert_eq!(extract_cookie(&map, "nexogram_session"), None);

        map.insert(header::COOKIE, HeaderValue::from_static("nexogram_session_x=1"));
        assert_eq!(extract_cookie(&map, "nexogram_session"), None);

        let mut empty = HeaderMap::new();
        empty.insert(header::COOKIE, HeaderValue::from_static("nexogram_session="));
        assert_eq!(extract_cookie(&empty, "nexogram_session"), Some(""));

        assert_eq!(extract_cookie(&HeaderMap::new(), "nexogram_session"), None);

        let mut invalid = HeaderMap::new();
        invalid.insert(
            header::COOKIE,
            HeaderValue::from_bytes(b"nexogram_session=\xFF").expect("opaque header bytes"),
        );
        assert_eq!(extract_cookie(&invalid, "nexogram_session"), None);
    }

    #[test]
    fn extract_client_ip_prefers_forwarded_header() {
        let mut map = HeaderMap::new();
        assert_eq!(extract_client_ip(&map), "local");

        map.insert("x-real-ip", HeaderValue::from_static(" 10.0.0.9 "));
        assert_eq!(extract_client_ip(&map), "10.0.0.9");

        map.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.7, 10.0.0.9"),
        );
        assert_eq!(extract_client_ip(&map), "10.0.0.9");

        map.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7, "));
        assert_eq!(extract_client_ip(&map), "203.0.113.7");

        map.remove("x-real-ip");
        map.insert("x-forwarded-for", HeaderValue::from_static(", ,"));
        assert_eq!(extract_client_ip(&map), "local");
    }

    #[test]
    fn rate_limiter_blocks_after_five_failures_and_resets() {
        let limiter = RateLimiter::new();

        assert!(!limiter.is_blocked("198.51.100.4"));
        for attempt in 1..5 {
            assert!(
                !limiter.record_failure("198.51.100.4"),
                "failure {attempt} should be below the threshold"
            );
        }
        assert!(!limiter.is_blocked("198.51.100.4"));

        assert!(limiter.record_failure("198.51.100.4"));
        assert!(limiter.is_blocked("198.51.100.4"));
        assert!(!limiter.is_blocked("198.51.100.5"));

        limiter.reset("198.51.100.4");
        assert!(!limiter.is_blocked("198.51.100.4"));
        assert!(!limiter.record_failure("198.51.100.4"));
    }

    #[test]
    fn sync_query_defaults_and_type_errors() {
        let query: SyncQuery = serde_json::from_str("{}").expect("empty query uses defaults");
        assert_eq!(query.since, 0);
        assert_eq!(query.limit, 100);

        let query: SyncQuery = serde_json::from_str(r#"{"since":7}"#).expect("since only");
        assert_eq!(query.since, 7);
        assert_eq!(query.limit, 100);

        let query: SyncQuery =
            serde_json::from_str(r#"{"since":7,"limit":5}"#).expect("explicit values");
        assert_eq!((query.since, query.limit), (7, 5));

        assert!(serde_json::from_str::<SyncQuery>(r#"{"since":"7"}"#).is_err());
        assert!(serde_json::from_str::<SyncQuery>(r#"{"limit":1.5}"#).is_err());
    }

    #[test]
    fn login_payloads_require_token_and_allow_code_or_password() {
        assert!(serde_json::from_str::<LoginRequest>("{}").is_err());
        assert!(serde_json::from_str::<LoginRequest>(r#"{"token":null}"#).is_err());
        let req: LoginRequest =
            serde_json::from_str(r#"{"token":""}"#).expect("empty string is a string");
        assert_eq!(req.token, "");

        let verify: AccountLoginVerifyRequest =
            serde_json::from_str(r#"{"login_id":"abc"}"#).expect("code/password optional");
        assert_eq!(verify.login_id, "abc");
        assert!(verify.code.is_none());
        assert!(verify.password.is_none());

        let verify: AccountLoginVerifyRequest =
            serde_json::from_str(r#"{"login_id":"abc","code":null,"password":"hunter2"}"#)
                .expect("null code is allowed");
        assert!(verify.code.is_none());
        assert_eq!(verify.password.as_deref(), Some("hunter2"));

        assert!(serde_json::from_str::<AccountLoginVerifyRequest>(r#"{"code":"123"}"#).is_err());

        assert!(serde_json::from_str::<AccountLoginStartRequest>("{}").is_err());
        let start: AccountLoginStartRequest =
            serde_json::from_str(r#"{"phone":"+10000000000"}"#).expect("phone required");
        assert_eq!(start.phone, "+10000000000");
    }

    #[test]
    fn account_import_requires_session_blob() {
        let req: AccountImportRequest =
            serde_json::from_str(r#"{"session_b64":"YWJj"}"#).expect("blob parsed");
        assert_eq!(req.session_b64, "YWJj");

        assert!(serde_json::from_str::<AccountImportRequest>("{}").is_err());
        assert!(serde_json::from_str::<AccountImportRequest>(r#"{"session_b64":1}"#).is_err());
    }

    #[test]
    fn schedule_request_defaults_duration_and_label() {
        let req: CreateScheduleOnlineRequest =
            serde_json::from_str(r#"{"execute_at_unix":1700000000}"#).expect("defaults applied");
        assert_eq!(req.execute_at_unix, 1_700_000_000);
        assert_eq!(req.duration_sec, default_duration_sec());
        assert_eq!(req.duration_sec, 15);
        assert_eq!(req.label, "");

        let req: CreateScheduleOnlineRequest =
            serde_json::from_str(r#"{"execute_at_unix":1,"duration_sec":90,"label":"later"}"#)
                .expect("explicit values");
        assert_eq!(req.execute_at_unix, 1);
        assert_eq!(req.duration_sec, 90);
        assert_eq!(req.label, "later");

        assert!(serde_json::from_str::<CreateScheduleOnlineRequest>(r#"{"duration_sec":10}"#).is_err());
        assert!(serde_json::from_str::<DeleteScheduleQuery>("{}").is_err());
        let delete: DeleteScheduleQuery =
            serde_json::from_str(r#"{"id":4}"#).expect("id required");
        assert_eq!(delete.id, 4);
    }

    #[test]
    fn tracker_and_always_online_payloads() {
        let query: TrackerQuery = serde_json::from_str("{}").expect("defaults applied");
        assert_eq!(query.user_id, None);
        assert_eq!(query.limit, default_tracker_limit());
        assert_eq!(query.limit, 50);

        let query: TrackerQuery =
            serde_json::from_str(r#"{"user_id":42,"limit":5}"#).expect("explicit values");
        assert_eq!(query.user_id, Some(42));
        assert_eq!(query.limit, 5);
        assert!(serde_json::from_str::<TrackerQuery>(r#"{"user_id":"42"}"#).is_err());

        let track: TrackUserRequest =
            serde_json::from_str(r#"{"user_id":7}"#).expect("label defaults");
        assert_eq!(track.user_id, 7);
        assert_eq!(track.label, "");
        assert!(serde_json::from_str::<TrackUserRequest>("{}").is_err());

        assert!(serde_json::from_str::<UntrackQuery>("{}").is_err());

        let always: AlwaysOnlineRequest =
            serde_json::from_str(r#"{"enabled":true}"#).expect("bool required");
        assert!(always.enabled);
        assert!(serde_json::from_str::<AlwaysOnlineRequest>("{}").is_err());
        assert!(serde_json::from_str::<AlwaysOnlineRequest>(r#"{"enabled":"true"}"#).is_err());
    }

    #[test]
    fn fake_notification_payloads() {
        let req: CreateFakeNotificationRequest = serde_json::from_str(
            r#"{"sender_name":"Sam","text":"hi","trigger_at_unix":1700000000}"#,
        )
        .expect("defaults applied");
        assert_eq!(req.sender_name, "Sam");
        assert_eq!(req.text, "hi");
        assert_eq!(req.avatar_base64, "");
        assert_eq!(req.trigger_at_unix, 1_700_000_000);

        assert!(serde_json::from_str::<CreateFakeNotificationRequest>(
            r#"{"sender_name":"Sam","trigger_at_unix":1}"#
        )
        .is_err());
        assert!(serde_json::from_str::<CreateFakeNotificationRequest>(
            r#"{"sender_name":"Sam","text":"hi","trigger_at_unix":"soon"}"#
        )
        .is_err());

        let ack: AckFakeNotificationRequest = serde_json::from_str("{}").expect("target defaults");
        assert_eq!(ack.target, "");
        let ack: AckFakeNotificationRequest =
            serde_json::from_str(r#"{"target":"web"}"#).expect("explicit target");
        assert_eq!(ack.target, "web");
    }

    #[test]
    fn ai_proxy_payload_defaults_and_messages() {
        let req: AiProxyRequest =
            serde_json::from_str(r#"{"provider":"openai","api_key":"k"}"#).expect("defaults");
        assert_eq!(req.provider, "openai");
        assert_eq!(req.api_key, "k");
        assert_eq!(req.base_url, "");
        assert_eq!(req.model, "");
        assert_eq!(req.system_prompt, "");
        assert!(req.messages.is_empty());

        let req: AiProxyRequest = serde_json::from_str(
            r#"{"provider":"openai","api_key":"k","messages":[{"role":"user","content":"hi"}]}"#,
        )
        .expect("messages parsed");
        assert_eq!(req.messages.len(), 1);
        assert_eq!(req.messages[0].role, "user");
        assert_eq!(req.messages[0].content, "hi");

        assert!(serde_json::from_str::<AiProxyRequest>(r#"{"api_key":"k"}"#).is_err());
        assert!(serde_json::from_str::<AiProxyRequest>(
            r#"{"provider":"openai","api_key":"k","messages":[{"role":"user"}]}"#
        )
        .is_err());
    }

    #[test]
    fn push_payload_rejects_malformed_events() {
        let ok: PushEventsRequest = serde_json::from_str(
            r#"{"events":[{"chat_id":-100,"message_id":5,"sender_id":7,"kind":"deleted","text":"x","new_text":null,"message_date":"2023-11-14T22:13:20Z"}]}"#,
        )
        .expect("well-formed event");
        assert_eq!(ok.events.len(), 1);
        assert_eq!(ok.events[0].kind, gram_protocol::MessageEventKind::Deleted);
        assert_eq!(ok.events[0].new_text, None);

        let empty: PushEventsRequest =
            serde_json::from_str(r#"{"events":[]}"#).expect("empty batch is valid");
        assert!(empty.events.is_empty());

        assert!(serde_json::from_str::<PushEventsRequest>("{}").is_err());
        assert!(serde_json::from_str::<PushEventsRequest>(
            r#"{"events":[{"chat_id":-100,"message_id":5,"sender_id":7,"kind":"Deleted","text":"x","new_text":null,"message_date":"2023-11-14T22:13:20Z"}]}"#
        )
        .is_err());
        assert!(serde_json::from_str::<PushEventsRequest>(
            r#"{"events":[{"chat_id":-100,"message_id":5,"sender_id":7,"kind":"deleted","text":"x","new_text":null,"message_date":"not-a-date"}]}"#
        )
        .is_err());
    }

    #[test]
    fn parse_github_release_extracts_version_and_apk_asset() {
        let json = serde_json::json!({
            "tag_name": "v13.4.6-73445",
            "body": "Per-chat Ghost Mode",
            "assets": [
                { "name": "checksums.txt", "browser_download_url": "https://example.com/sums.txt" },
                { "name": "Nexogram.apk", "browser_download_url": "https://github.com/Trubik1/NexoGram_android/releases/download/v13.4.6-73445/Nexogram.apk" }
            ]
        });
        let info = parse_github_release_to_app_info(&json).expect("valid release");
        assert_eq!(info.version_code, 73445);
        assert_eq!(info.version_name, "13.4.6");
        assert_eq!(info.changelog, "Per-chat Ghost Mode");
        assert!(info.download_url.ends_with("/Nexogram.apk"));

        let missing_apk = serde_json::json!({ "tag_name": "v13.4.6-73445", "assets": [] });
        assert!(parse_github_release_to_app_info(&missing_apk).is_none());
    }

    #[test]
    fn parse_byte_range_handles_valid_open_suffix_and_invalid_ranges() {
        assert_eq!(parse_byte_range("bytes=0-9", 100), Some(Ok((0, 9))));
        assert_eq!(parse_byte_range("bytes=10-", 100), Some(Ok((10, 99))));
        assert_eq!(parse_byte_range("bytes=50-500", 100), Some(Ok((50, 99))));
        assert_eq!(parse_byte_range("bytes=-25", 100), Some(Ok((75, 99))));
        assert_eq!(parse_byte_range("bytes=100-", 100), Some(Err(())));
        assert_eq!(parse_byte_range("bytes=20-10", 100), Some(Err(())));
        assert_eq!(parse_byte_range("bytes=0-0", 0), Some(Err(())));
        assert_eq!(parse_byte_range("items=0-5", 100), None);
        assert_eq!(parse_byte_range("bytes=0-1, 5-6", 100), None);
    }

    #[tokio::test]
    async fn resumed_update_preserves_prefix_and_rejects_missing_chunks() {
        let path = std::env::temp_dir().join(format!(
            "nexo-upload-test-{}-{}.part", std::process::id(), chrono::Utc::now().timestamp_micros()
        ));
        assert_eq!(write_app_chunk(&path, 4, b"tail").await.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert!(!path.exists());
        assert_eq!(write_app_chunk(&path, 0, b"part").await.unwrap(), 4);
        assert_eq!(write_app_chunk(&path, 8, b"gap").await.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(write_app_chunk(&path, 4, b"two").await.unwrap(), 7);
        assert_eq!(write_app_chunk(&path, 4, b"two").await.unwrap(), 7);
        assert_eq!(write_app_chunk(&path, 7, b"").await.unwrap(), 7);
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"parttwo");
        assert_eq!(write_app_chunk(&path, 0, b"new").await.unwrap(), 3);
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"new");
        tokio::fs::remove_file(path).await.unwrap();
    }

    #[tokio::test]
    async fn app_download_supports_range_resume_and_rejects_unsatisfiable() {
        let path = std::env::temp_dir().join("nexogram-latest.apk");
        let backup = tokio::fs::read(&path).await.ok();
        let payload = b"0123456789abcdefghijklmnopqrstuvwxyz";
        tokio::fs::write(&path, payload).await.unwrap();

        let db = SyncDb::connect("sqlite::memory:").await.unwrap();
        let (tx, _) = broadcast::channel(4);
        let (status_tx, _) = broadcast::channel(4);
        let state = AppState::new(
            db,
            "tok".to_string(),
            Arc::new(AtomicBool::new(false)),
            tx,
            status_tx,
        );
        let app = build_router(state);

        // Full 200 response includes Accept-Ranges: bytes
        let full = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/app/download")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(full.status(), StatusCode::OK);
        assert_eq!(full.headers().get(header::ACCEPT_RANGES).unwrap(), "bytes");
        let full_bytes = axum::body::to_bytes(full.into_body(), 1024).await.unwrap();
        assert_eq!(&full_bytes[..], payload);

        // Partial 206 resume from byte 10
        let part = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/app/download")
                    .header(header::RANGE, "bytes=10-19")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            part.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 10-19/36"
        );
        let part_bytes = axum::body::to_bytes(part.into_body(), 1024).await.unwrap();
        assert_eq!(&part_bytes[..], b"abcdefghij");

        // Unsatisfiable 416 range
        let bad = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/app/download")
                    .header(header::RANGE, "bytes=100-")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::RANGE_NOT_SATISFIABLE);

        match backup {
            Some(old) => {
                let _ = tokio::fs::write(&path, old).await;
            }
            None => {
                let _ = tokio::fs::remove_file(&path).await;
            }
        }
    }

    #[tokio::test]
    async fn persistent_signed_session_survives_server_restart_and_supports_password_manager() {
        let state1 = auth_state("super-secret-token").await;
        let app1 = build_router(state1.clone());

        // Login via JSON (returns persistent HttpOnly SameSite=Lax Secure cookie)
        let login_resp = app1
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-forwarded-proto", "https")
                    .body(Body::from(r#"{"token":"super-secret-token"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login_resp.status(), StatusCode::OK);
        let set_cookie = login_resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(set_cookie.contains("HttpOnly"), "cookie: {set_cookie}");
        assert!(set_cookie.contains("SameSite=Lax"), "cookie: {set_cookie}");
        assert!(set_cookie.contains("Max-Age=31536000"), "cookie: {set_cookie}");
        assert!(set_cookie.contains("Secure"), "cookie: {set_cookie}");
        let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

        // Simulate a fresh Render redeploy (new AppState with empty in-memory session set)
        let state2 = auth_state("super-secret-token").await;
        assert!(state2.sessions.lock().unwrap().is_empty());
        let authorized_headers = header_map(&[("cookie", &cookie_pair)]);
        assert!(
            is_authorized(&authorized_headers, &state2),
            "signed session cookie must remain valid after server restart"
        );

        // Tampered signature, expired timestamp, or rotated auth token must be rejected
        let tampered = format!("{cookie_pair}0");
        assert!(!is_authorized(&header_map(&[("cookie", &tampered)]), &state2));

        let expired = sign_session_cookie("super-secret-token", chrono::Utc::now().timestamp() - 10, "abcdef12");
        assert!(!is_authorized(
            &header_map(&[("cookie", &format!("nexogram_session={expired}"))]),
            &state2
        ));

        let rotated = auth_state("different-token").await;
        assert!(!is_authorized(&authorized_headers, &rotated));

        // Explicit logout revokes only that specific cookie
        let other_cookie = state2.create_session();
        state2.remove_session(cookie_pair.strip_prefix("nexogram_session=").unwrap());
        assert!(!is_authorized(&authorized_headers, &state2));
        assert!(is_authorized(
            &header_map(&[("cookie", &format!("nexogram_session={other_cookie}"))]),
            &state2
        ));

        // Form-urlencoded login (password field) works natively and redirects to /
        let form_resp = app1
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/auth/login")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from("username=nexogram&password=super-secret-token"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(form_resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(form_resp.headers().get(header::LOCATION).unwrap(), "/");

        // Dashboard HTML exposes standard Google Password Manager attributes
        assert!(DASHBOARD_HTML.contains(r#"action="/api/v1/auth/login" method="post" autocomplete="on""#));
        assert!(DASHBOARD_HTML.contains(r#"autocomplete="username""#));
        assert!(DASHBOARD_HTML.contains(r#"autocomplete="current-password""#));
    }
}
