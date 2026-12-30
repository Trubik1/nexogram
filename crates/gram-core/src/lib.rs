use gram_protocol::{HealthResponse, PushEventsRequest, PushEventsResponse, SyncResponse};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::Path;
use std::ptr;
use tokio::runtime::Runtime;

mod ai;
mod db_merge;

/// Thread-safe Rust sync client used by both Desktop (C++ FFI) and Android (JNI).
pub struct GramSyncClient {
    base_url: String,
    auth_token: String,
    http: reqwest::Client,
    rt: Runtime,
}

impl GramSyncClient {
    pub fn new(base_url: impl Into<String>, auth_token: impl Into<String>) -> anyhow::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;

        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()?;

        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            auth_token: auth_token.into(),
            http,
            rt,
        })
    }

    pub fn health(&self) -> anyhow::Result<HealthResponse> {
        let url = format!("{}/health", self.base_url);
        self.rt.block_on(async {
            let mut req = self.http.get(&url);
            if !self.auth_token.is_empty() {
                req = req.bearer_auth(&self.auth_token);
            }
            let resp = req.send().await?.error_for_status()?;
            Ok(resp.json::<HealthResponse>().await?)
        })
    }

    pub fn pull_sync(&self, since_seq: i64, limit: i64) -> anyhow::Result<SyncResponse> {
        let url = format!(
            "{}/api/v1/sync?since={}&limit={}",
            self.base_url, since_seq, limit
        );
        self.rt.block_on(async {
            let resp = self
                .http
                .get(&url)
                .bearer_auth(&self.auth_token)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<SyncResponse>().await?)
        })
    }

    pub fn push_events(&self, req: &PushEventsRequest) -> anyhow::Result<PushEventsResponse> {
        let url = format!("{}/api/v1/push", self.base_url);
        self.rt.block_on(async {
            let resp = self
                .http
                .post(&url)
                .bearer_auth(&self.auth_token)
                .json(req)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<PushEventsResponse>().await?)
        })
    }

    pub fn schedule_online(
        &self,
        execute_at_unix: i64,
        duration_sec: i64,
        label: &str,
    ) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/api/v1/schedule-online", self.base_url);
        let body = serde_json::json!({
            "execute_at_unix": execute_at_unix,
            "duration_sec": duration_sec,
            "label": label,
        });
        self.rt.block_on(async {
            let resp = self
                .http
                .post(&url)
                .bearer_auth(&self.auth_token)
                .json(&body)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<serde_json::Value>().await?)
        })
    }

    pub fn list_scheduled_online(&self) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/api/v1/schedule-online", self.base_url);
        self.rt.block_on(async {
            let resp = self
                .http
                .get(&url)
                .bearer_auth(&self.auth_token)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<serde_json::Value>().await?)
        })
    }

    pub fn delete_scheduled_online(&self, id: i64) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/api/v1/schedule-online?id={}", self.base_url, id);
        self.rt.block_on(async {
            let resp = self
                .http
                .delete(&url)
                .bearer_auth(&self.auth_token)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<serde_json::Value>().await?)
        })
    }

    pub fn track_user(&self, user_id: i64, label: &str) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/api/v1/online-tracker", self.base_url);
        let body = serde_json::json!({
            "user_id": user_id,
            "label": label,
        });
        self.rt.block_on(async {
            let resp = self
                .http
                .post(&url)
                .bearer_auth(&self.auth_token)
                .json(&body)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<serde_json::Value>().await?)
        })
    }

    pub fn untrack_user(&self, user_id: i64) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/api/v1/online-tracker?user_id={}", self.base_url, user_id);
        self.rt.block_on(async {
            let resp = self
                .http
                .delete(&url)
                .bearer_auth(&self.auth_token)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<serde_json::Value>().await?)
        })
    }

    pub fn list_excluded_chats(&self) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/api/v1/excluded-chats", self.base_url);
        self.rt.block_on(async {
            let resp = self
                .http
                .get(&url)
                .bearer_auth(&self.auth_token)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<serde_json::Value>().await?)
        })
    }

    pub fn exclude_chat(&self, chat_id: i64, purge: bool) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/api/v1/excluded-chats", self.base_url);
        let body = serde_json::json!({ "chat_id": chat_id, "purge": purge });
        self.rt.block_on(async {
            let resp = self
                .http
                .post(&url)
                .bearer_auth(&self.auth_token)
                .json(&body)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<serde_json::Value>().await?)
        })
    }

    pub fn unexclude_chat(&self, chat_id: i64) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/api/v1/excluded-chats?chat_id={}", self.base_url, chat_id);
        self.rt.block_on(async {
            let resp = self
                .http
                .delete(&url)
                .bearer_auth(&self.auth_token)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<serde_json::Value>().await?)
        })
    }

    pub fn list_online_tracker(&self, user_id: Option<i64>) -> anyhow::Result<serde_json::Value> {
        let url = match user_id {
            Some(uid) => format!("{}/api/v1/online-tracker?user_id={}", self.base_url, uid),
            None => format!("{}/api/v1/online-tracker", self.base_url),
        };
        self.rt.block_on(async {
            let resp = self
                .http
                .get(&url)
                .bearer_auth(&self.auth_token)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.json::<serde_json::Value>().await?)
        })
    }
}

fn to_c_string(s: String) -> *mut c_char {
    CString::new(s)
        .map(CString::into_raw)
        .unwrap_or(ptr::null_mut())
}

/// Creates a new `GramSyncClient` handle. Caller must free with `gram_core_client_free`.
///
/// # Safety
/// `base_url` and `auth_token` must be valid null-terminated UTF-8 strings.
#[no_mangle]
pub unsafe extern "C" fn gram_core_client_new(
    base_url: *const c_char,
    auth_token: *const c_char,
) -> *mut GramSyncClient {
    if base_url.is_null() || auth_token.is_null() {
        return ptr::null_mut();
    }
    let Ok(url) = CStr::from_ptr(base_url).to_str() else {
        return ptr::null_mut();
    };
    let Ok(token) = CStr::from_ptr(auth_token).to_str() else {
        return ptr::null_mut();
    };
    match GramSyncClient::new(url, token) {
        Ok(client) => Box::into_raw(Box::new(client)),
        Err(_) => ptr::null_mut(),
    }
}

/// Frees a `GramSyncClient` handle.
///
/// # Safety
/// `client` must be a pointer returned by `gram_core_client_new` or null.
#[no_mangle]
pub unsafe extern "C" fn gram_core_client_free(client: *mut GramSyncClient) {
    if !client.is_null() {
        drop(Box::from_raw(client));
    }
}

/// Fetches `/health` and returns a JSON C-string (caller must free with `gram_core_free_string`).
///
/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new`.
#[no_mangle]
pub unsafe extern "C" fn gram_core_health_json(client: *const GramSyncClient) -> *mut c_char {
    if client.is_null() {
        return ptr::null_mut();
    }
    let client = &*client;
    match client.health().and_then(|h| Ok(serde_json::to_string(&h)?)) {
        Ok(json) => to_c_string(json),
        Err(err) => to_c_string(serde_json::json!({ "error": err.to_string() }).to_string()),
    }
}

/// Pulls deleted/edited events since `since_seq` and returns a JSON C-string
/// (caller must free with `gram_core_free_string`).
///
/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new`.
#[no_mangle]
pub unsafe extern "C" fn gram_core_pull_sync_json(
    client: *const GramSyncClient,
    since_seq: i64,
    limit: i64,
) -> *mut c_char {
    if client.is_null() {
        return ptr::null_mut();
    }
    let client = &*client;
    match client
        .pull_sync(since_seq, limit)
        .and_then(|r| Ok(serde_json::to_string(&r)?))
    {
        Ok(json) => to_c_string(json),
        Err(err) => to_c_string(serde_json::json!({ "error": err.to_string() }).to_string()),
    }
}

/// Pushes locally-captured deleted/edited events (`PushEventsRequest` JSON) to the server.
/// Caller must free the returned string with `gram_core_free_string`.
///
/// # Safety
/// `client` must be a valid pointer and `payload_json` a valid null-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn gram_core_push_events_json(
    client: *const GramSyncClient,
    payload_json: *const c_char,
) -> *mut c_char {
    if client.is_null() || payload_json.is_null() {
        return ptr::null_mut();
    }
    let client = &*client;
    let Ok(raw_json) = CStr::from_ptr(payload_json).to_str() else {
        return to_c_string(r#"{"error":"invalid utf-8"}"#.to_string());
    };
    let req: PushEventsRequest = match serde_json::from_str(raw_json) {
        Ok(r) => r,
        Err(err) => {
            return to_c_string(serde_json::json!({ "error": err.to_string() }).to_string())
        }
    };
    match client
        .push_events(&req)
        .and_then(|r| Ok(serde_json::to_string(&r)?))
    {
        Ok(json) => to_c_string(json),
        Err(err) => to_c_string(serde_json::json!({ "error": err.to_string() }).to_string()),
    }
}

/// Frees a string returned by `gram_core_*` functions.
///
/// # Safety
/// `s` must be a pointer returned by `gram_core_*` or null.
#[no_mangle]
pub unsafe extern "C" fn gram_core_free_string(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}

/// Inspects an external AyuGram `.db` or Nexogram `.json` backup and returns summary JSON.
///
/// # Safety
/// `file_path` must be a valid null-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn gram_core_inspect_external_db(file_path: *const c_char) -> *mut c_char {
    if file_path.is_null() {
        return to_c_string(r#"{"ok":false,"error":"null path"}"#.to_string());
    }
    let Ok(raw_path) = CStr::from_ptr(file_path).to_str() else {
        return to_c_string(r#"{"ok":false,"error":"invalid utf-8 path"}"#.to_string());
    };
    let info = db_merge::inspect_external_db(Path::new(raw_path));
    match serde_json::to_string(&info) {
        Ok(json) => to_c_string(json),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// Extracts normalized deleted/edited records from an external `.db` or `.json` file as JSON.
///
/// # Safety
/// `file_path` must be a valid null-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn gram_core_extract_external_events(file_path: *const c_char) -> *mut c_char {
    if file_path.is_null() {
        return to_c_string(r#"{"ok":false,"error":"null path"}"#.to_string());
    }
    let Ok(raw_path) = CStr::from_ptr(file_path).to_str() else {
        return to_c_string(r#"{"ok":false,"error":"invalid utf-8 path"}"#.to_string());
    };
    let extracted = db_merge::extract_external_db(Path::new(raw_path));
    match serde_json::to_string(&extracted) {
        Ok(json) => to_c_string(json),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// Schedules an online pulse on the 24/7 server at `execute_at_unix`.
///
/// # Safety
/// `client` and `label` must be valid pointers.
#[no_mangle]
pub unsafe extern "C" fn gram_core_schedule_online_json(
    client: *const GramSyncClient,
    execute_at_unix: i64,
    duration_sec: i64,
    label: *const c_char,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"ok":false,"error":"client not initialized"}"#.to_string());
    }
    let client = &*client;
    let label_str = if label.is_null() {
        ""
    } else {
        CStr::from_ptr(label).to_str().unwrap_or("")
    };
    match client.schedule_online(execute_at_unix, duration_sec, label_str) {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// Lists pending scheduled online tasks from the 24/7 server.
///
/// # Safety
/// `client` must be a valid pointer.
#[no_mangle]
pub unsafe extern "C" fn gram_core_list_scheduled_online_json(
    client: *const GramSyncClient,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"error":"client not initialized"}"#.to_string());
    }
    let client = &*client;
    match client.list_scheduled_online() {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "error": err.to_string() }).to_string()),
    }
}

/// Deletes/cancels a pending scheduled online task on the 24/7 server.
///
/// # Safety
/// `client` must be a valid pointer.
#[no_mangle]
pub unsafe extern "C" fn gram_core_delete_scheduled_online_json(
    client: *const GramSyncClient,
    id: i64,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"ok":false,"error":"client not initialized"}"#.to_string());
    }
    let client = &*client;
    match client.delete_scheduled_online(id) {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null), and `label` must be a valid null-terminated UTF-8 string (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_track_user_json(
    client: *const GramSyncClient,
    user_id: i64,
    label: *const c_char,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"ok":false,"error":"client not initialized"}"#.to_string());
    }
    let client = &*client;
    let label_str = if label.is_null() {
        ""
    } else {
        CStr::from_ptr(label).to_str().unwrap_or("")
    };
    match client.track_user(user_id, label_str) {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_untrack_user_json(
    client: *const GramSyncClient,
    user_id: i64,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"ok":false,"error":"client not initialized"}"#.to_string());
    }
    let client = &*client;
    match client.untrack_user(user_id) {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_list_online_tracker_json(
    client: *const GramSyncClient,
    user_id: i64,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"error":"client not initialized"}"#.to_string());
    }
    let client = &*client;
    let uid = if user_id > 0 { Some(user_id) } else { None };
    match client.list_online_tracker(uid) {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_list_excluded_chats_json(
    client: *const GramSyncClient,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"error":"client not initialized"}"#.to_string());
    }
    let client = &*client;
    match client.list_excluded_chats() {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_exclude_chat_json(
    client: *const GramSyncClient,
    chat_id: i64,
    purge: bool,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"ok":false,"error":"client not initialized"}"#.to_string());
    }
    let client = &*client;
    match client.exclude_chat(chat_id, purge) {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_unexclude_chat_json(
    client: *const GramSyncClient,
    chat_id: i64,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"ok":false,"error":"client not initialized"}"#.to_string());
    }
    let client = &*client;
    match client.unexclude_chat(chat_id) {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// Executes an AI chat completion request (`AiChatRequest` JSON) and returns
/// `{ "ok": true, "reply": "..." }` or `{ "ok": false, "error": "..." }`.
///
/// # Safety
/// `request_json` must be a valid null-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn gram_core_ai_chat_json(request_json: *const c_char) -> *mut c_char {
    if request_json.is_null() {
        return to_c_string(r#"{"ok":false,"error":"request_json is null"}"#.to_string());
    }
    let Ok(raw) = CStr::from_ptr(request_json).to_str() else {
        return to_c_string(r#"{"ok":false,"error":"invalid utf-8"}"#.to_string());
    };
    let req: ai::AiChatRequest = match serde_json::from_str(raw) {
        Ok(r) => r,
        Err(err) => {
            return to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string())
        }
    };
    match ai::execute_ai_chat(&req) {
        Ok(reply) => to_c_string(serde_json::json!({ "ok": true, "reply": reply }).to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_get_always_online_json(
    client: *const GramSyncClient,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"enabled":false}"#.to_string());
    }
    let client = &*client;
    let url = format!("{}/api/v1/always-online", client.base_url);
    let res = client.rt.block_on(async {
        let resp = client.http.get(&url).bearer_auth(&client.auth_token).send().await?.error_for_status()?;
        resp.json::<serde_json::Value>().await.map_err(anyhow::Error::from)
    });
    match res {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "enabled": false, "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_set_always_online_json(
    client: *const GramSyncClient,
    enabled: bool,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"ok":false}"#.to_string());
    }
    let client = &*client;
    let url = format!("{}/api/v1/always-online", client.base_url);
    let res = client.rt.block_on(async {
        let resp = client.http.post(&url).bearer_auth(&client.auth_token).json(&serde_json::json!({ "enabled": enabled })).send().await?.error_for_status()?;
        resp.json::<serde_json::Value>().await.map_err(anyhow::Error::from)
    });
    match res {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_list_fake_notifications_json(
    client: *const GramSyncClient,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"items":[]}"#.to_string());
    }
    let client = &*client;
    let url = format!("{}/api/v1/fake-notifications", client.base_url);
    let res = client.rt.block_on(async {
        let resp = client.http.get(&url).bearer_auth(&client.auth_token).send().await?.error_for_status()?;
        resp.json::<serde_json::Value>().await.map_err(anyhow::Error::from)
    });
    match res {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "items": [], "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null), and `payload_json` must be a valid null-terminated UTF-8 string (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_create_fake_notification_json(
    client: *const GramSyncClient,
    payload_json: *const c_char,
) -> *mut c_char {
    if client.is_null() || payload_json.is_null() {
        return to_c_string(r#"{"ok":false}"#.to_string());
    }
    let client = &*client;
    let Ok(raw) = CStr::from_ptr(payload_json).to_str() else {
        return to_c_string(r#"{"ok":false}"#.to_string());
    };
    let Ok(body) = serde_json::from_str::<serde_json::Value>(raw) else {
        return to_c_string(r#"{"ok":false}"#.to_string());
    };
    let url = format!("{}/api/v1/fake-notifications", client.base_url);
    let res = client.rt.block_on(async {
        let resp = client.http.post(&url).bearer_auth(&client.auth_token).json(&body).send().await?.error_for_status()?;
        resp.json::<serde_json::Value>().await.map_err(anyhow::Error::from)
    });
    match res {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

/// # Safety
/// `client` must be a valid pointer returned by `gram_core_client_new` (or null), and `target` must be a valid null-terminated UTF-8 string (or null).
#[no_mangle]
pub unsafe extern "C" fn gram_core_ack_fake_notification_json(
    client: *const GramSyncClient,
    id: i64,
    target: *const c_char,
) -> *mut c_char {
    if client.is_null() {
        return to_c_string(r#"{"ok":false}"#.to_string());
    }
    let client = &*client;
    let tgt = if target.is_null() {
        "desktop"
    } else {
        CStr::from_ptr(target).to_str().unwrap_or("desktop")
    };
    let url = format!("{}/api/v1/fake-notifications/{}/ack", client.base_url, id);
    let res = client.rt.block_on(async {
        let resp = client.http.post(&url).bearer_auth(&client.auth_token).json(&serde_json::json!({ "target": tgt })).send().await?.error_for_status()?;
        resp.json::<serde_json::Value>().await.map_err(anyhow::Error::from)
    });
    match res {
        Ok(v) => to_c_string(v.to_string()),
        Err(err) => to_c_string(serde_json::json!({ "ok": false, "error": err.to_string() }).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn ffi_client_lifecycle_and_null_safety() {
        unsafe {
            assert!(gram_core_client_new(ptr::null(), ptr::null()).is_null());
            let url = CString::new("https://example.invalid").unwrap();
            let token = CString::new("tok").unwrap();
            let client = gram_core_client_new(url.as_ptr(), token.as_ptr());
            assert!(!client.is_null());
            gram_core_client_free(client);
            gram_core_free_string(ptr::null_mut());
        }
    }

    #[test]
    fn inspect_and_extract_sqlite_and_json() {
        let dir = std::env::temp_dir().join("nexogram_db_merge_test");
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("phone1.db");
        let _ = std::fs::remove_file(&db_path);

        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE DeletedMessage (dialogId INTEGER, peerId INTEGER, fromId INTEGER, topicId INTEGER, messageId INTEGER, date INTEGER, editDate INTEGER, entityCreateDate INTEGER, text TEXT)",
            [],
        ).unwrap();
        conn.execute(
            "CREATE TABLE EditedMessage (dialogId INTEGER, peerId INTEGER, fromId INTEGER, topicId INTEGER, messageId INTEGER, date INTEGER, editDate INTEGER, entityCreateDate INTEGER, text TEXT)",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO DeletedMessage VALUES (1001, 1001, 42, 0, 55, 1700000000, 0, 1700000010, 'deleted from phone 1')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO EditedMessage VALUES (1001, 1001, 42, 0, 56, 1700000100, 1700000200, 1700000205, 'edited original')",
            [],
        ).unwrap();
        drop(conn);

        let insp = db_merge::inspect_external_db(&db_path);
        assert!(insp.ok);
        assert_eq!(insp.deleted_count, 1);
        assert_eq!(insp.edited_count, 1);
        assert_eq!(insp.unique_dialogs, 1);

        let ext = db_merge::extract_external_db(&db_path);
        assert!(ext.ok);
        assert_eq!(ext.records.len(), 2);

        let json_path = dir.join("phone2.json");
        std::fs::write(
            &json_path,
            r#"{"deleted":[{"dialogId":2002,"messageId":77,"date":1700000300,"text":"from json"}],"edited":[]}"#,
        ).unwrap();
        let insp_json = db_merge::inspect_external_db(&json_path);
        assert!(insp_json.ok);
        assert_eq!(insp_json.deleted_count, 1);
        assert_eq!(insp_json.edited_count, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn to_c_string_roundtrip_and_interior_nul() {
        let p = to_c_string("hello".to_string());
        assert!(!p.is_null());
        let s = unsafe { CString::from_raw(p) };
        assert_eq!(s.to_str().unwrap(), "hello");

        // Interior NUL cannot become a C string: must yield null, not abort/leak.
        assert!(to_c_string("bad\0string".to_string()).is_null());
        // Empty string is a valid C string.
        let empty = to_c_string(String::new());
        let e = unsafe { CString::from_raw(empty) };
        assert_eq!(e.to_bytes(), b"");
    }

    #[test]
    fn client_new_trims_trailing_slash_from_base_url() {
        let c = GramSyncClient::new("https://api.example.com///", "tok").unwrap();
        assert_eq!(c.base_url, "https://api.example.com");
        let c2 = GramSyncClient::new("https://h", "").unwrap();
        assert_eq!(c2.base_url, "https://h");
        assert_eq!(c2.auth_token, "");
    }

    #[test]
    fn ffi_json_endpoints_handle_null_and_bad_utf8() {
        unsafe {
            // Null client: health/pull return a null pointer by contract.
            let health = gram_core_health_json(ptr::null());
            assert!(health.is_null());

            let pull = gram_core_pull_sync_json(ptr::null(), 0, 1);
            assert!(pull.is_null());

            // Null client + null payload for push.
            let push = gram_core_push_events_json(ptr::null(), ptr::null());
            assert!(push.is_null());

            // Inspect with null path returns structured error JSON.
            let insp = gram_core_inspect_external_db(ptr::null());
            let s = CString::from_raw(insp).to_string_lossy().to_string();
            assert!(s.contains("null path"));

            // Inspect a nonexistent path must not panic and must report ok=false.
            let bogus = CString::new("Z:/no/such/dir/file.db").unwrap();
            let insp2 = gram_core_inspect_external_db(bogus.as_ptr());
            let s2 = CString::from_raw(insp2).to_string_lossy().to_string();
            assert!(s2.contains("\"ok\":false"), "got: {s2}");
        }
    }

    #[test]
    fn ffi_push_events_rejects_invalid_payload_json() {
        unsafe {
            let client = gram_core_client_new(
                CString::new("https://example.invalid").unwrap().as_ptr(),
                CString::new("t").unwrap().as_ptr(),
            );
            assert!(!client.is_null());
            let bad = CString::new("{not json").unwrap();
            let res = gram_core_push_events_json(client, bad.as_ptr());
            let s = CString::from_raw(res).to_string_lossy().to_string();
            assert!(s.contains("error"), "got: {s}");
            gram_core_client_free(client);
        }
    }
}
