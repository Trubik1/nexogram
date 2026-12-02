use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Kind of archived event captured by `gram-sync-server`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageEventKind {
    Deleted,
    Edited,
}

/// Reference to a deleted media item archived in the user's private Telegram Vault channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultMediaRef {
    /// Private vault channel ID.
    pub vault_chat_id: i64,
    /// Message ID inside the private vault channel containing the preserved media.
    pub vault_message_id: i32,
    /// MIME type or coarse media category (e.g. "photo", "voice", "video_note", "document").
    pub media_kind: String,
    /// Original file name if available.
    pub file_name: Option<String>,
}

/// A single deleted or edited message record synced between `gram-sync-server` and clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedMessageEvent {
    /// Monotonic server sequence ID used for incremental sync cursors.
    pub seq: i64,
    /// Telegram dialog/chat peer ID.
    pub chat_id: i64,
    /// Original Telegram message ID.
    pub message_id: i32,
    /// Sender peer ID (0 if channel post / unknown).
    pub sender_id: i64,
    /// Event kind (deleted or edited).
    pub kind: MessageEventKind,
    /// Message text (original text for deleted, previous text for edited).
    pub text: String,
    /// Optional new text if `kind == MessageEventKind::Edited`.
    pub new_text: Option<String>,
    /// Optional reference to media archived in the user's private Vault channel.
    pub vault_media: Option<VaultMediaRef>,
    /// Original message timestamp (UTC).
    pub message_date: DateTime<Utc>,
    /// Timestamp when the server observed the deletion/edit (UTC).
    pub observed_at: DateTime<Utc>,
}

/// Response returned by `GET /api/v1/sync`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncResponse {
    pub events: Vec<ArchivedMessageEvent>,
    /// Highest `seq` included in this batch (or the requested cursor if empty).
    pub next_seq: i64,
    /// True if more events exist beyond `next_seq`.
    pub has_more: bool,
}

/// Event uploaded from a client (PC/Android) to `POST /api/v1/push` for two-way sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushEventItem {
    pub chat_id: i64,
    pub message_id: i32,
    pub sender_id: i64,
    pub kind: MessageEventKind,
    pub text: String,
    pub new_text: Option<String>,
    pub message_date: DateTime<Utc>,
}

/// Request body for `POST /api/v1/push`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushEventsRequest {
    pub events: Vec<PushEventItem>,
}

/// Response returned by `POST /api/v1/push`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushEventsResponse {
    pub inserted: usize,
    pub skipped_duplicates: usize,
}

/// Health check payload returned by `GET /health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub tg_connected: bool,
    pub archived_count: i64,
    #[serde(default)]
    pub auth_ok: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_archived_event_json() {
        let now = Utc::now();
        let event = ArchivedMessageEvent {
            seq: 42,
            chat_id: -1001234567890,
            message_id: 99,
            sender_id: 777,
            kind: MessageEventKind::Deleted,
            text: "secret message".to_string(),
            new_text: None,
            vault_media: Some(VaultMediaRef {
                vault_chat_id: -1009999999,
                vault_message_id: 12,
                media_kind: "voice".to_string(),
                file_name: Some("audio.ogg".to_string()),
            }),
            message_date: now,
            observed_at: now,
        };

        let json = serde_json::to_string(&event).expect("serialize");
        let decoded: ArchivedMessageEvent = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(event, decoded);
    }
}
