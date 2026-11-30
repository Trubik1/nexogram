use gram_protocol::{HealthResponse, PushEventsRequest, PushEventsResponse, SyncResponse};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;
use tokio::runtime::Runtime;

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
            let resp = self.http.get(&url).send().await?.error_for_status()?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
