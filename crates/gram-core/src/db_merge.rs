use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExternalMessageRecord {
    pub kind: String, // "deleted" | "edited"
    pub dialog_id: i64,
    pub peer_id: i64,
    pub from_id: i64,
    pub topic_id: i64,
    pub message_id: i64,
    pub date: i64,
    pub edit_date: i64,
    pub entity_create_date: i64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalDbInspection {
    pub ok: bool,
    pub format: String,
    pub deleted_count: usize,
    pub edited_count: usize,
    pub unique_dialogs: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalDbExtraction {
    pub ok: bool,
    pub format: String,
    pub records: Vec<ExternalMessageRecord>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum JsonBackupShape {
    Object {
        #[serde(default)]
        deleted: Vec<JsonMessageItem>,
        #[serde(default)]
        edited: Vec<JsonMessageItem>,
        #[serde(default)]
        events: Vec<JsonMessageItem>,
    },
    Array(Vec<JsonMessageItem>),
}

#[derive(Debug, Deserialize)]
struct JsonMessageItem {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default, alias = "dialogId", alias = "chat_id", alias = "chatId")]
    dialog_id: Option<i64>,
    #[serde(default, alias = "peerId")]
    peer_id: Option<i64>,
    #[serde(default, alias = "fromId", alias = "sender_id", alias = "senderId")]
    from_id: Option<i64>,
    #[serde(default, alias = "topicId")]
    topic_id: Option<i64>,
    #[serde(default, alias = "messageId", alias = "msg_id")]
    message_id: Option<i64>,
    #[serde(default, alias = "date_unix")]
    date: Option<i64>,
    #[serde(default, alias = "editDate")]
    edit_date: Option<i64>,
    #[serde(default, alias = "entityCreateDate")]
    entity_create_date: Option<i64>,
    #[serde(default)]
    text: Option<String>,
}

fn find_table_name(conn: &Connection, candidates: &[&str]) -> Result<Option<String>> {
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type='table' AND LOWER(name) = LOWER(?1) LIMIT 1",
    )?;
    for &cand in candidates {
        let mut rows = stmt.query([cand])?;
        if let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            return Ok(Some(name));
        }
    }
    Ok(None)
}

fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let sql = format!("PRAGMA table_info(\"{}\")", table.replace('"', "\"\""));
    let mut stmt = conn.prepare(&sql)?;
    let mut cols = HashSet::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        cols.insert(name.to_lowercase());
    }
    Ok(cols)
}

fn pick_col(cols: &HashSet<String>, names: &[&str], fallback_sql: &str) -> String {
    for &n in names {
        if cols.contains(&n.to_lowercase()) {
            return format!("\"{}\"", n);
        }
    }
    fallback_sql.to_string()
}

fn read_sqlite_table(
    conn: &Connection,
    table: &str,
    kind: &str,
) -> Result<Vec<ExternalMessageRecord>> {
    let cols = table_columns(conn, table)?;
    let dialog_col = pick_col(&cols, &["dialogId", "dialog_id", "chatId", "chat_id"], "0");
    let peer_col = pick_col(&cols, &["peerId", "peer_id", "dialogId", "dialog_id"], "0");
    let from_col = pick_col(&cols, &["fromId", "from_id", "senderId", "sender_id"], "0");
    let topic_col = pick_col(&cols, &["topicId", "topic_id"], "0");
    let msg_col = pick_col(&cols, &["messageId", "message_id", "msgId", "msg_id"], "0");
    let date_col = pick_col(&cols, &["date", "dateUnix", "date_unix"], "0");
    let edit_col = pick_col(&cols, &["editDate", "edit_date"], "0");
    let create_col = pick_col(&cols, &["entityCreateDate", "entity_create_date"], "0");
    let text_col = pick_col(&cols, &["text", "message", "body"], "''");

    let sql = format!(
        "SELECT CAST(COALESCE({dialog_col}, 0) AS INTEGER),
                CAST(COALESCE({peer_col}, 0) AS INTEGER),
                CAST(COALESCE({from_col}, 0) AS INTEGER),
                CAST(COALESCE({topic_col}, 0) AS INTEGER),
                CAST(COALESCE({msg_col}, 0) AS INTEGER),
                CAST(COALESCE({date_col}, 0) AS INTEGER),
                CAST(COALESCE({edit_col}, 0) AS INTEGER),
                CAST(COALESCE({create_col}, 0) AS INTEGER),
                CAST(COALESCE({text_col}, '') AS TEXT)
         FROM \"{}\"",
        table.replace('"', "\"\"")
    );

    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let dialog_id: i64 = row.get(0)?;
        let peer_id: i64 = row.get(1)?;
        let message_id: i64 = row.get(4)?;
        if message_id == 0 && dialog_id == 0 && peer_id == 0 {
            continue;
        }
        out.push(ExternalMessageRecord {
            kind: kind.to_string(),
            dialog_id: if dialog_id != 0 { dialog_id } else { peer_id },
            peer_id: if peer_id != 0 { peer_id } else { dialog_id },
            from_id: row.get(2)?,
            topic_id: row.get(3)?,
            message_id,
            date: row.get(5)?,
            edit_date: row.get(6)?,
            entity_create_date: row.get(7)?,
            text: row.get(8)?,
        });
    }
    Ok(out)
}

fn load_sqlite(path: &Path) -> Result<(String, Vec<ExternalMessageRecord>)> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("failed to open sqlite db: {}", path.display()))?;

    let mut records = Vec::new();
    if let Some(tbl) = find_table_name(&conn, &["DeletedMessage", "deleted_message", "deleted_messages"])? {
        records.extend(read_sqlite_table(&conn, &tbl, "deleted")?);
    }
    if let Some(tbl) = find_table_name(&conn, &["EditedMessage", "edited_message", "edited_messages"])? {
        records.extend(read_sqlite_table(&conn, &tbl, "edited")?);
    }
    Ok(("ayu_sqlite".to_string(), records))
}

fn map_json_item(item: JsonMessageItem, default_kind: &str) -> Option<ExternalMessageRecord> {
    let message_id = item.message_id.unwrap_or(0);
    let dialog_id = item.dialog_id.or(item.peer_id).unwrap_or(0);
    if message_id == 0 && dialog_id == 0 {
        return None;
    }
    let kind = item
        .kind
        .as_deref()
        .map(|k| if k.to_lowercase().contains("edit") { "edited" } else { "deleted" })
        .unwrap_or(default_kind)
        .to_string();

    Some(ExternalMessageRecord {
        kind,
        dialog_id,
        peer_id: item.peer_id.unwrap_or(dialog_id),
        from_id: item.from_id.unwrap_or(0),
        topic_id: item.topic_id.unwrap_or(0),
        message_id,
        date: item.date.unwrap_or(0),
        edit_date: item.edit_date.unwrap_or(0),
        entity_create_date: item.entity_create_date.unwrap_or(0),
        text: item.text.unwrap_or_default(),
    })
}

fn load_json(path: &Path) -> Result<(String, Vec<ExternalMessageRecord>)> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read json file: {}", path.display()))?;
    let parsed: JsonBackupShape = serde_json::from_str(&raw)?;
    let mut records = Vec::new();
    match parsed {
        JsonBackupShape::Object { deleted, edited, events } => {
            for item in deleted {
                if let Some(r) = map_json_item(item, "deleted") {
                    records.push(r);
                }
            }
            for item in edited {
                if let Some(r) = map_json_item(item, "edited") {
                    records.push(r);
                }
            }
            for item in events {
                if let Some(r) = map_json_item(item, "deleted") {
                    records.push(r);
                }
            }
        }
        JsonBackupShape::Array(items) => {
            for item in items {
                if let Some(r) = map_json_item(item, "deleted") {
                    records.push(r);
                }
            }
        }
    }
    Ok(("nexogram_json".to_string(), records))
}

pub fn extract_external_db(path: &Path) -> ExternalDbExtraction {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    let res = if ext == "json" {
        load_json(path)
    } else {
        load_sqlite(path)
    };

    match res {
        Ok((format, records)) => ExternalDbExtraction {
            ok: true,
            format,
            records,
            error: None,
        },
        Err(err) => ExternalDbExtraction {
            ok: false,
            format: "unknown".to_string(),
            records: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

pub fn inspect_external_db(path: &Path) -> ExternalDbInspection {
    let ext = extract_external_db(path);
    if !ext.ok {
        return ExternalDbInspection {
            ok: false,
            format: ext.format,
            deleted_count: 0,
            edited_count: 0,
            unique_dialogs: 0,
            error: ext.error,
        };
    }

    let mut deleted_count = 0usize;
    let mut edited_count = 0usize;
    let mut dialogs = HashSet::new();
    for r in &ext.records {
        if r.kind == "edited" {
            edited_count += 1;
        } else {
            deleted_count += 1;
        }
        if r.dialog_id != 0 {
            dialogs.insert(r.dialog_id);
        }
    }

    ExternalDbInspection {
        ok: true,
        format: ext.format,
        deleted_count,
        edited_count,
        unique_dialogs: dialogs.len(),
        error: None,
    }
}
