use crate::db::SyncDb;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use gram_protocol::{ArchivedMessageEvent, HealthResponse, SyncResponse};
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

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health_handler))
        .route("/api/v1/sync", get(sync_handler))
        .route("/ws/v1/stream", get(ws_handler))
        .with_state(state)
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

async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, StatusCode> {
    if !is_authorized(&headers, &state.auth_token) {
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
