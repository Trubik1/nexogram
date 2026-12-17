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
    use chrono::TimeZone;
    use serde_json::json;

    fn fixed_time() -> DateTime<Utc> {
        Utc.timestamp_opt(1_700_000_000, 123_456_000).unwrap()
    }

    fn deleted_event() -> ArchivedMessageEvent {
        ArchivedMessageEvent {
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
            message_date: fixed_time(),
            observed_at: fixed_time(),
        }
    }

    #[test]
    fn roundtrip_archived_event_json() {
        let event = deleted_event();

        let json = serde_json::to_string(&event).expect("serialize");
        let decoded: ArchivedMessageEvent = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(event, decoded);
    }

    #[test]
    fn event_kind_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&MessageEventKind::Deleted).unwrap(),
            "\"deleted\""
        );
        assert_eq!(
            serde_json::to_string(&MessageEventKind::Edited).unwrap(),
            "\"edited\""
        );
        assert_eq!(
            serde_json::from_str::<MessageEventKind>("\"deleted\"").unwrap(),
            MessageEventKind::Deleted
        );
        assert_eq!(
            serde_json::from_str::<MessageEventKind>("\"edited\"").unwrap(),
            MessageEventKind::Edited
        );
    }

    #[test]
    fn event_kind_rejects_unknown_and_wrong_case() {
        assert!(serde_json::from_str::<MessageEventKind>("\"removed\"").is_err());
        // snake_case rename means the variant names themselves are not accepted.
        assert!(serde_json::from_str::<MessageEventKind>("\"Deleted\"").is_err());
        assert!(serde_json::from_str::<MessageEventKind>("null").is_err());
    }

    #[test]
    fn archived_event_uses_contract_field_names() {
        let value = serde_json::to_value(deleted_event()).unwrap();
        let obj = value.as_object().expect("object");
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "chat_id",
                "kind",
                "message_date",
                "message_id",
                "new_text",
                "observed_at",
                "sender_id",
                "seq",
                "text",
                "vault_media",
            ]
        );
        assert_eq!(obj["kind"], json!("deleted"));
        assert_eq!(obj["seq"], json!(42));
        assert_eq!(obj["chat_id"], json!(-1001234567890i64));
        assert_eq!(obj["message_id"], json!(99));
        assert_eq!(
            obj["vault_media"],
            json!({
                "vault_chat_id": -1009999999i64,
                "vault_message_id": 12,
                "media_kind": "voice",
                "file_name": "audio.ogg",
            })
        );
    }

    #[test]
    fn archived_event_none_options_serialize_as_null() {
        let mut event = deleted_event();
        event.vault_media = None;
        event.new_text = None;

        let value = serde_json::to_value(&event).unwrap();
        // No `skip_serializing_if`: absent data must appear explicitly as null.
        assert_eq!(value["vault_media"], serde_json::Value::Null);
        assert_eq!(value["new_text"], serde_json::Value::Null);

        let decoded: ArchivedMessageEvent = serde_json::from_value(value).unwrap();
        assert_eq!(event, decoded);
    }

    #[test]
    fn archived_event_deserializes_literal_rfc3339_payload() {
        let raw = r#"{
            "seq": 7,
            "chat_id": 100,
            "message_id": 5,
            "sender_id": 0,
            "kind": "edited",
            "text": "before",
            "new_text": "after",
            "vault_media": null,
            "message_date": "2023-11-14T22:13:20Z",
            "observed_at": "2023-11-15T00:00:00.500Z"
        }"#;

        let event: ArchivedMessageEvent = serde_json::from_str(raw).unwrap();
        assert_eq!(event.kind, MessageEventKind::Edited);
        assert_eq!(event.sender_id, 0, "channel posts use sender_id 0");
        assert_eq!(event.new_text.as_deref(), Some("after"));
        assert_eq!(event.vault_media, None);
        assert_eq!(event.message_date, Utc.timestamp_opt(1_700_000_000, 0).unwrap());
        assert_eq!(
            event.observed_at,
            Utc.timestamp_opt(1_700_006_400, 500_000_000).unwrap()
        );
    }

    #[test]
    fn archived_event_handles_extreme_ids_and_unicode_text() {
        let event = ArchivedMessageEvent {
            seq: i64::MAX,
            chat_id: i64::MIN,
            message_id: i32::MAX,
            sender_id: -1,
            kind: MessageEventKind::Deleted,
            text: "emoji 🧹 and кириллица \u{0} tail".to_string(),
            new_text: Some(String::new()),
            vault_media: Some(VaultMediaRef {
                vault_chat_id: i64::MIN,
                vault_message_id: i32::MIN,
                media_kind: String::new(),
                file_name: Some(String::new()),
            }),
            message_date: Utc.timestamp_opt(0, 0).unwrap(),
            observed_at: Utc.timestamp_opt(0, 0).unwrap(),
        };

        let json = serde_json::to_string(&event).unwrap();
        let decoded: ArchivedMessageEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(event, decoded);
        assert_eq!(decoded.seq, i64::MAX);
        assert_eq!(decoded.message_id, i32::MAX);
        assert_eq!(decoded.text, "emoji 🧹 and кириллица \u{0} tail");
    }

    #[test]
    fn archived_event_rejects_missing_required_fields() {
        let full = serde_json::to_value(deleted_event()).unwrap();
        for field in [
            "seq",
            "chat_id",
            "message_id",
            "sender_id",
            "kind",
            "text",
            "message_date",
            "observed_at",
        ] {
            let mut broken = full.clone();
            broken.as_object_mut().unwrap().remove(field);
            let err = serde_json::from_value::<ArchivedMessageEvent>(broken)
                .expect_err(&format!("missing `{field}` must fail"));
            assert!(
                err.to_string().contains(field),
                "error for missing `{field}` should name it, got: {err}"
            );
        }
    }

    #[test]
    fn archived_event_rejects_wrong_types_and_out_of_range_ids() {
        let full = serde_json::to_value(deleted_event()).unwrap();

        let mut wrong_kind = full.clone();
        wrong_kind["kind"] = json!("deleted ");
        assert!(serde_json::from_value::<ArchivedMessageEvent>(wrong_kind).is_err());

        // message_id is i32: i64 overflow must be rejected, not truncated.
        let mut too_big = full.clone();
        too_big["message_id"] = json!(i32::MAX as i64 + 1);
        assert!(serde_json::from_value::<ArchivedMessageEvent>(too_big).is_err());

        let mut text_not_string = full;
        text_not_string["text"] = json!(1234);
        assert!(serde_json::from_value::<ArchivedMessageEvent>(text_not_string).is_err());
    }

    #[test]
    fn archived_event_ignores_unknown_fields_and_is_order_independent() {
        let decoded: ArchivedMessageEvent = serde_json::from_str(
            r#"{"observed_at":"2023-11-14T22:13:20Z","message_date":"2023-11-14T22:13:20Z",
                "text":"t","kind":"deleted","sender_id":1,"message_id":2,"chat_id":3,"seq":4,
                "future_field":{"nested":[1,2,3]}}"#,
        )
        .expect("unknown fields must be tolerated for forward compatibility");

        assert_eq!(decoded.seq, 4);
        assert_eq!(decoded.chat_id, 3);
        assert_eq!(decoded.text, "t");
        assert_eq!(decoded.vault_media, None);
        assert_eq!(decoded.new_text, None);
    }

    #[test]
    fn vault_media_ref_roundtrip_is_stable() {
        let with_name = VaultMediaRef {
            vault_chat_id: -1_000_000_000_001,
            vault_message_id: 1,
            media_kind: "video_note".to_string(),
            file_name: Some("round.mp4".to_string()),
        };
        let without_name = VaultMediaRef {
            file_name: None,
            ..with_name.clone()
        };

        for media in [with_name, without_name] {
            let json = serde_json::to_string(&media).unwrap();
            let decoded: VaultMediaRef = serde_json::from_str(&json).unwrap();
            assert_eq!(media, decoded);
        }

        let value = serde_json::to_value(VaultMediaRef {
            file_name: None,
            ..VaultMediaRef {
                vault_chat_id: 1,
                vault_message_id: 2,
                media_kind: "photo".to_string(),
                file_name: Some("x.jpg".to_string()),
            }
        })
        .unwrap();
        assert_eq!(value["file_name"], serde_json::Value::Null);
        assert_eq!(
            value.as_object().unwrap().len(),
            4,
            "all four fields are always present"
        );

        // file_name is optional, the other three are required.
        let missing_name: VaultMediaRef =
            serde_json::from_str(r#"{"vault_chat_id":1,"vault_message_id":2,"media_kind":"photo"}"#)
                .expect("file_name is optional");
        assert_eq!(missing_name.file_name, None);
        assert!(
            serde_json::from_str::<VaultMediaRef>(r#"{"vault_chat_id":1,"vault_message_id":2}"#)
                .is_err()
        );
    }

    #[test]
    fn sync_response_empty_batch_and_contract_shape() {
        let empty = SyncResponse {
            events: Vec::new(),
            next_seq: 123,
            has_more: false,
        };
        let value = serde_json::to_value(&empty).unwrap();
        assert_eq!(value, json!({"events": [], "next_seq": 123, "has_more": false}));

        let decoded: SyncResponse = serde_json::from_value(value).unwrap();
        assert_eq!(empty, decoded);
    }

    #[test]
    fn sync_response_preserves_event_order_and_nesting() {
        let other = ArchivedMessageEvent {
            seq: 2,
            message_id: 100,
            ..deleted_event()
        };
        let first = ArchivedMessageEvent { seq: 1, ..deleted_event() };
        let response = SyncResponse {
            events: vec![first.clone(), other.clone()],
            next_seq: 2,
            has_more: true,
        };

        let json = serde_json::to_string(&response).unwrap();
        let decoded: SyncResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, response);
        assert_eq!(decoded.events[0], first);
        assert_eq!(decoded.events[1], other);
        assert_eq!(decoded.next_seq, 2);
        assert!(decoded.has_more);
    }

    #[test]
    fn sync_response_rejects_malformed_batches() {
        assert!(serde_json::from_str::<SyncResponse>(r#"{"events":[],"next_seq":0}"#).is_err());
        assert!(
            serde_json::from_str::<SyncResponse>(r#"{"events":[{"seq":1}],"next_seq":1,"has_more":false}"#)
                .is_err(),
            "incomplete event inside the batch must fail"
        );
        assert!(
            serde_json::from_str::<SyncResponse>(r#"{"events":{},"next_seq":1,"has_more":false}"#)
                .is_err()
        );
    }

    #[test]
    fn sync_response_roundtrips_oversized_seq_cursor() {
        let response = SyncResponse {
            events: Vec::new(),
            next_seq: i64::MAX,
            has_more: true,
        };
        let decoded: SyncResponse =
            serde_json::from_str(&serde_json::to_string(&response).unwrap()).unwrap();
        assert_eq!(response, decoded);
    }

    #[test]
    fn push_payloads_roundtrip() {
        let item = PushEventItem {
            chat_id: -100200300,
            message_id: 7,
            sender_id: 0,
            kind: MessageEventKind::Edited,
            text: "old".to_string(),
            new_text: Some("new".to_string()),
            message_date: fixed_time(),
        };
        let request = PushEventsRequest {
            events: vec![item.clone()],
        };
        let decoded: PushEventsRequest =
            serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
        assert_eq!(decoded.events, vec![item]);

        // message_date is the only timestamp a client sends; vault_media is server-side only.
        let value = serde_json::to_value(&decoded.events[0]).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 7);
        assert!(value.get("vault_media").is_none());

        let empty: PushEventsRequest =
            serde_json::from_str(r#"{"events":[]}"#).expect("empty batch is valid");
        assert!(empty.events.is_empty());

        let response = PushEventsResponse {
            inserted: 3,
            skipped_duplicates: 1,
        };
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({"inserted": 3, "skipped_duplicates": 1})
        );
    }

    #[test]
    fn health_response_defaults_auth_ok_when_absent() {
        let decoded: HealthResponse = serde_json::from_str(
            r#"{"status":"ok","version":"0.1.0","tg_connected":true,"archived_count":10}"#,
        )
        .unwrap();
        assert!(!decoded.auth_ok, "missing auth_ok defaults to false");

        let with_auth: HealthResponse = serde_json::from_str(
            r#"{"status":"degraded","version":"0.1.0","tg_connected":false,"archived_count":0,"auth_ok":true}"#,
        )
        .unwrap();
        assert!(with_auth.auth_ok);

        let roundtrip = HealthResponse {
            status: "ok".to_string(),
            version: "0.1.0".to_string(),
            tg_connected: true,
            archived_count: i64::MAX,
            auth_ok: true,
        };
        let decoded: HealthResponse =
            serde_json::from_str(&serde_json::to_string(&roundtrip).unwrap()).unwrap();
        assert_eq!(roundtrip, decoded);
    }
}
