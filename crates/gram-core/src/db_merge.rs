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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Isolated scratch directory, removed on drop so parallel tests never share rows.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "nexogram_db_merge_{}_{}_{}",
                tag,
                std::process::id(),
                id
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const FULL_COLUMNS: &str = "dialogId INTEGER, peerId INTEGER, fromId INTEGER, topicId INTEGER, \
                                messageId INTEGER, date INTEGER, editDate INTEGER, \
                                entityCreateDate INTEGER, text TEXT";

    fn create_db(path: &Path, statements: &[String]) -> Connection {
        let conn = Connection::open(path).expect("open sqlite");
        for sql in statements {
            conn.execute(sql, []).expect(sql);
        }
        conn
    }

    fn msg(kind: &str, dialog: i64, message: i64, text: &str) -> ExternalMessageRecord {
        ExternalMessageRecord {
            kind: kind.to_string(),
            dialog_id: dialog,
            peer_id: dialog,
            from_id: 0,
            topic_id: 0,
            message_id: message,
            date: 0,
            edit_date: 0,
            entity_create_date: 0,
            text: text.to_string(),
        }
    }

    #[test]
    fn empty_sqlite_db_yields_no_records() {
        let dir = TempDir::new("empty");
        let path = dir.file("empty.db");
        drop(Connection::open(&path).expect("create empty db"));

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(ext.format, "ayu_sqlite");
        assert!(ext.records.is_empty());
        assert_eq!(ext.error, None);

        let insp = inspect_external_db(&path);
        assert!(insp.ok);
        assert_eq!(insp.format, "ayu_sqlite");
        assert_eq!((insp.deleted_count, insp.edited_count, insp.unique_dialogs), (0, 0, 0));
        assert!(insp.error.is_none());
    }

    #[test]
    fn empty_tables_yield_no_records() {
        let dir = TempDir::new("emptytables");
        let path = dir.file("empty_tables.db");
        drop(create_db(
            &path,
            &[
                format!("CREATE TABLE DeletedMessage ({FULL_COLUMNS})"),
                format!("CREATE TABLE EditedMessage ({FULL_COLUMNS})"),
            ],
        ));

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert!(ext.records.is_empty());
    }

    #[test]
    fn reads_deleted_and_edited_rows_with_kind_tags() {
        let dir = TempDir::new("kinds");
        let path = dir.file("kinds.db");
        drop(create_db(
            &path,
            &[
                format!("CREATE TABLE DeletedMessage ({FULL_COLUMNS})"),
                format!("CREATE TABLE EditedMessage ({FULL_COLUMNS})"),
                "INSERT INTO DeletedMessage VALUES (1001, 1001, 42, 0, 55, 1700000000, 0, 1700000010, 'gone')".into(),
                "INSERT INTO EditedMessage VALUES (1001, 1001, 42, 0, 56, 1700000100, 1700000200, 1700000205, 'before')".into(),
                "INSERT INTO EditedMessage VALUES (2002, 2002, 0, 7, 57, 1700000300, 1700000400, 1700000405, 'thread reply')".into(),
            ],
        ));

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(ext.records.len(), 3);
        assert_eq!(
            ext.records[0],
            ExternalMessageRecord {
                kind: "deleted".into(),
                dialog_id: 1001,
                peer_id: 1001,
                from_id: 42,
                topic_id: 0,
                message_id: 55,
                date: 1_700_000_000,
                edit_date: 0,
                entity_create_date: 1_700_000_010,
                text: "gone".into(),
            },
            "deleted rows keep every column verbatim"
        );
        assert_eq!(ext.records[1].kind, "edited");
        assert_eq!(ext.records[1].edit_date, 1_700_000_200);
        assert_eq!(ext.records[2].topic_id, 7);
        assert_eq!(ext.records[2].from_id, 0);

        let insp = inspect_external_db(&path);
        assert_eq!((insp.deleted_count, insp.edited_count, insp.unique_dialogs), (1, 2, 2));
    }

    #[test]
    fn duplicate_and_conflicting_rows_are_all_extracted_in_table_order() {
        let dir = TempDir::new("dupes");
        let path = dir.file("dupes.db");
        drop(create_db(
            &path,
            &[
                format!("CREATE TABLE DeletedMessage ({FULL_COLUMNS})"),
                // exact duplicate rows (same message seen twice on the same device)
                "INSERT INTO DeletedMessage VALUES (1, 1, 9, 0, 5, 100, 0, 0, 'same')".into(),
                "INSERT INTO DeletedMessage VALUES (1, 1, 9, 0, 5, 100, 0, 0, 'same')".into(),
                // conflicting rows: same message id, different text/date
                "INSERT INTO DeletedMessage VALUES (2, 2, 9, 0, 6, 200, 0, 0, 'first copy')".into(),
                "INSERT INTO DeletedMessage VALUES (2, 2, 9, 0, 6, 300, 0, 0, 'second copy')".into(),
            ],
        ));

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(
            ext.records.len(),
            4,
            "extraction does not deduplicate; reconciliation happens downstream"
        );
        assert_eq!(ext.records[0], ext.records[1]);

        let conflicting: Vec<&ExternalMessageRecord> =
            ext.records.iter().filter(|r| r.message_id == 6).collect();
        assert_eq!(conflicting.len(), 2);
        assert_eq!(conflicting[0].text, "first copy");
        assert_eq!(conflicting[1].text, "second copy");
        assert_eq!(conflicting[0].date, 200);
        assert_eq!(conflicting[1].date, 300);

        let insp = inspect_external_db(&path);
        assert_eq!(insp.deleted_count, 4);
        assert_eq!(insp.unique_dialogs, 2, "dialogs are counted once each");
    }

    #[test]
    fn column_name_variants_and_fallbacks_are_honoured() {
        let dir = TempDir::new("columns");
        let path = dir.file("columns.db");
        drop(create_db(
            &path,
            &[
                // snake_case AyuGram variant, no edit/create dates, body instead of text
                "CREATE TABLE deleted_messages (dialog_id INTEGER, peer_id INTEGER, \
                  from_id INTEGER, topic_id INTEGER, message_id INTEGER, date INTEGER, body TEXT)"
                    .into(),
                "INSERT INTO deleted_messages VALUES (77, 77, 5, 3, 11, 1700000000, 'snake')".into(),
                // minimal legacy variant: messageId only, everything else missing
                "CREATE TABLE EditedMessage (messageId INTEGER, text TEXT)".into(),
                "INSERT INTO EditedMessage VALUES (12, 'minimal')".into(),
            ],
        ));

        let ext = extract_external_db(&path);
        assert!(ext.ok);

        let snake = ext
            .records
            .iter()
            .find(|r| r.message_id == 11)
            .expect("snake_case row");
        assert_eq!(snake.text, "snake");
        assert_eq!(snake.kind, "deleted");
        assert_eq!((snake.dialog_id, snake.peer_id, snake.from_id, snake.topic_id), (77, 77, 5, 3));
        assert_eq!(snake.date, 1_700_000_000);
        assert_eq!((snake.edit_date, snake.entity_create_date), (0, 0), "missing columns fall back to 0");

        let minimal = ext
            .records
            .iter()
            .find(|r| r.message_id == 12)
            .expect("minimal row");
        assert_eq!(minimal.kind, "edited");
        assert_eq!(minimal.text, "minimal");
        assert_eq!((minimal.dialog_id, minimal.peer_id), (0, 0));
        assert_eq!(minimal.date, 0);
    }

    #[test]
    fn dialog_and_peer_fall_back_to_each_other() {
        let dir = TempDir::new("fallback");
        let path = dir.file("fallback.db");
        drop(create_db(
            &path,
            &[
                format!("CREATE TABLE DeletedMessage ({FULL_COLUMNS})"),
                // only peerId set
                "INSERT INTO DeletedMessage VALUES (NULL, 555, 0, 0, 1, 0, 0, 0, 'peer only')".into(),
                // only dialogId set
                "INSERT INTO DeletedMessage VALUES (666, NULL, 0, 0, 2, 0, 0, 0, 'dialog only')".into(),
            ],
        ));

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(ext.records.len(), 2);
        assert_eq!((ext.records[0].dialog_id, ext.records[0].peer_id), (555, 555));
        assert_eq!((ext.records[1].dialog_id, ext.records[1].peer_id), (666, 666));
    }

    #[test]
    fn rows_without_any_identifier_are_skipped() {
        let dir = TempDir::new("skip");
        let path = dir.file("skip.db");
        drop(create_db(
            &path,
            &[
                format!("CREATE TABLE DeletedMessage ({FULL_COLUMNS})"),
                "INSERT INTO DeletedMessage VALUES (0, 0, 5, 0, 0, 100, 0, 0, 'no ids')".into(),
                "INSERT INTO DeletedMessage VALUES (NULL, NULL, 5, 0, NULL, 100, 0, 0, 'null ids')".into(),
                // only the message id is known: kept
                "INSERT INTO DeletedMessage VALUES (0, 0, 5, 0, 9, 100, 0, 0, 'message only')".into(),
                // only the dialog id is known: kept
                "INSERT INTO DeletedMessage VALUES (42, 0, 5, 0, 0, 100, 0, 0, 'dialog only')".into(),
                // empty text column becomes an empty string, not an error
                "INSERT INTO DeletedMessage VALUES (43, 43, NULL, NULL, 10, NULL, NULL, NULL, NULL)".into(),
            ],
        ));

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        let kept: Vec<i64> = ext.records.iter().map(|r| r.message_id).collect();
        assert_eq!(kept, vec![9, 0, 10]);
        assert_eq!(ext.records[1].dialog_id, 42);
        assert_eq!(ext.records[2].text, "");
        assert_eq!(ext.records[2].from_id, 0);
        assert_eq!(ext.records[2].date, 0);
    }

    #[test]
    fn table_names_are_matched_case_insensitively_across_variants() {
        let lower = TempDir::new("lowercase");
        let lower_path = lower.file("lower.db");
        drop(create_db(
            &lower_path,
            &[
                "CREATE TABLE DELETEDMESSAGE (dialogId INTEGER, messageId INTEGER, text TEXT)".into(),
                "INSERT INTO DELETEDMESSAGE VALUES (1, 2, 'upper table')".into(),
            ],
        ));
        let ext = extract_external_db(&lower_path);
        assert!(ext.ok);
        assert_eq!(ext.records.len(), 1);
        assert_eq!(ext.records[0].text, "upper table");

        let plural = TempDir::new("plural");
        let plural_path = plural.file("plural.db");
        drop(create_db(
            &plural_path,
            &[
                "CREATE TABLE edited_messages (dialogId INTEGER, messageId INTEGER, text TEXT)".into(),
                "INSERT INTO edited_messages VALUES (3, 4, 'plural table')".into(),
            ],
        ));
        let ext = extract_external_db(&plural_path);
        assert!(ext.ok);
        assert_eq!(ext.records.len(), 1);
        assert_eq!(ext.records[0].kind, "edited");
    }

    #[test]
    fn unrelated_tables_are_ignored() {
        let dir = TempDir::new("unrelated");
        let path = dir.file("unrelated.db");
        drop(create_db(
            &path,
            &[
                "CREATE TABLE messages (id INTEGER, text TEXT)".into(),
                "CREATE TABLE DeletedMessage (dialogId INTEGER, messageId INTEGER, text TEXT)".into(),
                "INSERT INTO messages VALUES (1, 'not an archive')".into(),
                "INSERT INTO DeletedMessage VALUES (8, 9, 'archived')".into(),
            ],
        ));

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(ext.records.len(), 1);
        assert_eq!(ext.records[0].text, "archived");
    }

    #[test]
    fn non_sqlite_file_reports_error_not_panic() {
        let dir = TempDir::new("bad");
        let path = dir.file("corrupt.db");
        fs::write(&path, b"this is definitely not a sqlite database").unwrap();

        let ext = extract_external_db(&path);
        assert!(!ext.ok);
        assert_eq!(ext.format, "unknown");
        assert!(ext.records.is_empty());
        assert!(ext.error.is_some());

        let insp = inspect_external_db(&path);
        assert!(!insp.ok);
        assert_eq!(
            (insp.deleted_count, insp.edited_count, insp.unique_dialogs),
            (0, 0, 0)
        );
        assert!(insp.error.is_some());
    }

    #[test]
    fn missing_file_reports_error_with_path_context() {
        let dir = TempDir::new("missing");
        let path = dir.file("does_not_exist.db");

        let ext = extract_external_db(&path);
        assert!(!ext.ok);
        assert_eq!(ext.format, "unknown");
        assert!(ext.records.is_empty());
        let err = ext.error.expect("error message");
        assert!(
            err.contains("failed to open sqlite db"),
            "unexpected error text: {err}"
        );

        let json_path = dir.file("does_not_exist.json");
        let json_ext = extract_external_db(&json_path);
        assert!(!json_ext.ok);
        assert!(json_ext
            .error
            .expect("error message")
            .contains("failed to read json file"));
    }

    #[test]
    fn json_object_backup_maps_sections_and_aliases() {
        let dir = TempDir::new("jsonobject");
        let path = dir.file("backup.json");
        fs::write(
            &path,
            r#"{
                "deleted": [
                    {"dialogId": 100, "peerId": 101, "fromId": 7, "topicId": 3,
                     "messageId": 1, "date": 1700000000, "editDate": 0,
                     "entityCreateDate": 1700000001, "text": "gone"}
                ],
                "edited": [
                    {"chatId": 200, "sender_id": 8, "msg_id": 2, "date_unix": 1700000100,
                     "editDate": 1700000200, "entityCreateDate": 1700000205, "text": "before"}
                ],
                "events": [
                    {"message_id": 3, "chatId": 300, "text": "from events"}
                ]
            }"#,
        )
        .unwrap();

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(ext.format, "nexogram_json");
        assert_eq!(ext.records.len(), 3);

        assert_eq!(
            ext.records[0],
            ExternalMessageRecord {
                kind: "deleted".into(),
                dialog_id: 100,
                peer_id: 101,
                from_id: 7,
                topic_id: 3,
                message_id: 1,
                date: 1_700_000_000,
                edit_date: 0,
                entity_create_date: 1_700_000_001,
                text: "gone".into(),
            }
        );
        assert_eq!(ext.records[1].kind, "edited");
        assert_eq!(ext.records[1].dialog_id, 200, "chatId alias");
        assert_eq!(ext.records[1].peer_id, 200, "peer_id defaults to dialog_id");
        assert_eq!(ext.records[1].from_id, 8, "sender_id alias");
        assert_eq!(ext.records[1].message_id, 2, "msg_id alias");
        assert_eq!(ext.records[1].date, 1_700_000_100, "date_unix alias");
        assert_eq!(ext.records[1].edit_date, 1_700_000_200);
        assert_eq!(ext.records[2].kind, "deleted", "events default to deleted");
        assert_eq!(ext.records[2].dialog_id, 300);

        let insp = inspect_external_db(&path);
        assert_eq!(insp.format, "nexogram_json");
        assert_eq!((insp.deleted_count, insp.edited_count, insp.unique_dialogs), (2, 1, 3));
    }

    #[test]
    fn json_array_backup_is_accepted() {
        let dir = TempDir::new("jsonarray");
        let path = dir.file("array.json");
        fs::write(
            &path,
            r#"[
                {"dialogId": 10, "messageId": 1, "text": "a"},
                {"dialogId": 10, "messageId": 2, "kind": "Edited", "text": "b"},
                {"dialogId": 10, "messageId": 3, "kind": "removed", "text": "c"}
            ]"#,
        )
        .unwrap();

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(ext.records.len(), 3);
        assert_eq!(ext.records[0].kind, "deleted", "default kind");
        assert_eq!(ext.records[1].kind, "edited", "kind containing 'edit' is edited");
        assert_eq!(ext.records[2].kind, "deleted", "unknown kinds fall back to deleted");
        assert!(ext.records.iter().all(|r| r.dialog_id == 10));
    }

    #[test]
    fn json_entries_without_identifiers_are_dropped() {
        let dir = TempDir::new("jsondrop");
        let path = dir.file("drop.json");
        fs::write(
            &path,
            r#"{
                "deleted": [
                    {"text": "no identifiers at all"},
                    {"messageId": 0, "dialogId": 0, "text": "zero ids"},
                    {"messageId": 4, "text": "message only"}
                ],
                "edited": [],
                "events": []
            }"#,
        )
        .unwrap();

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(ext.records.len(), 1);
        assert_eq!(ext.records[0].message_id, 4);
        assert_eq!((ext.records[0].dialog_id, ext.records[0].peer_id), (0, 0));
    }

    #[test]
    fn json_backup_with_missing_sections_and_defaults() {
        let dir = TempDir::new("jsonsections");
        let path = dir.file("sections.json");
        fs::write(
            &path,
            r#"{"deleted": [{"dialogId": 5, "messageId": 6}]}"#,
        )
        .unwrap();

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(ext.records.len(), 1);
        let record = &ext.records[0];
        assert_eq!(record.text, "", "missing text defaults to empty");
        assert_eq!(record.date, 0);
        assert_eq!(record.peer_id, 5);
        assert_eq!(record.from_id, 0);
    }

    #[test]
    fn invalid_json_and_empty_json_report_errors() {
        let dir = TempDir::new("jsonbad");

        let invalid = dir.file("invalid.json");
        fs::write(&invalid, b"{ not json").unwrap();
        let ext = extract_external_db(&invalid);
        assert!(!ext.ok);
        assert_eq!(ext.format, "unknown");
        assert!(ext.error.is_some());

        let empty = dir.file("empty.json");
        fs::write(&empty, b"").unwrap();
        let ext = extract_external_db(&empty);
        assert!(!ext.ok);
        assert!(ext.error.is_some());

        let wrong_shape = dir.file("number.json");
        fs::write(&wrong_shape, b"42").unwrap();
        let ext = extract_external_db(&wrong_shape);
        assert!(!ext.ok, "a bare number is neither an object nor an array");
    }

    #[test]
    fn empty_json_object_is_a_valid_empty_backup() {
        let dir = TempDir::new("jsonempty");
        let path = dir.file("empty_sections.json");
        fs::write(&path, b"{}").unwrap();

        let ext = extract_external_db(&path);
        assert!(ext.ok);
        assert_eq!(ext.format, "nexogram_json");
        assert!(ext.records.is_empty());

        let insp = inspect_external_db(&path);
        assert!(insp.ok);
        assert_eq!((insp.deleted_count, insp.edited_count, insp.unique_dialogs), (0, 0, 0));
    }

    #[test]
    fn extension_detection_is_case_insensitive_and_sqlite_is_the_default() {
        let dir = TempDir::new("extension");

        let upper = dir.file("BACKUP.JSON");
        fs::write(&upper, r#"[{"dialogId": 1, "messageId": 2, "text": "upper ext"}]"#).unwrap();
        let ext = extract_external_db(&upper);
        assert!(ext.ok);
        assert_eq!(ext.format, "nexogram_json");
        assert_eq!(ext.records.len(), 1);

        let no_ext = dir.file("gram_sync.db.backup_noext");
        drop(create_db(
            &no_ext,
            &[
                "CREATE TABLE DeletedMessage (dialogId INTEGER, messageId INTEGER, text TEXT)".into(),
                "INSERT INTO DeletedMessage VALUES (1, 3, 'default sqlite')".into(),
            ],
        ));
        let ext = extract_external_db(&no_ext);
        assert!(ext.ok);
        assert_eq!(ext.format, "ayu_sqlite");
        assert_eq!(ext.records.len(), 1);
        assert_eq!(ext.records[0].text, "default sqlite");
    }

    #[test]
    fn inspection_counts_kinds_and_dialogs_without_loading_records() {
        let dir = TempDir::new("inspect");
        let path = dir.file("inspect.json");
        fs::write(
            &path,
            r#"[
                {"dialogId": 1, "messageId": 1, "kind": "deleted"},
                {"dialogId": 1, "messageId": 2, "kind": "deleted"},
                {"dialogId": 2, "messageId": 3, "kind": "edited"},
                {"dialogId": 0, "messageId": 4, "kind": "unknown-kind"}
            ]"#,
        )
        .unwrap();

        let insp = inspect_external_db(&path);
        assert!(insp.ok);
        // `inspect` reports two buckets only: anything not "edited" counts as deleted.
        assert_eq!(insp.deleted_count, 3);
        assert_eq!(insp.edited_count, 1);
        assert_eq!(insp.deleted_count + insp.edited_count, 4, "all kept rows are counted");
        assert_eq!(insp.unique_dialogs, 2, "dialog_id 0 is not counted");
        assert_eq!(insp.error, None);
    }

    #[test]
    fn record_serde_roundtrip_is_stable() {
        let record = msg("deleted", -100, 5, "text with \"quotes\" and 🧹");
        let json = serde_json::to_string(&record).unwrap();
        let decoded: ExternalMessageRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(record, decoded);
        assert_eq!(json.matches("\"kind\"").count(), 1);
    }

    #[test]
    fn repeated_inspection_is_deterministic() {
        let dir = TempDir::new("repeat");
        let path = dir.file("repeat.db");
        drop(create_db(
            &path,
            &[
                format!("CREATE TABLE DeletedMessage ({FULL_COLUMNS})"),
                format!("CREATE TABLE EditedMessage ({FULL_COLUMNS})"),
                "INSERT INTO DeletedMessage VALUES (1, 1, 1, 0, 1, 1, 0, 0, 'a')".into(),
                "INSERT INTO EditedMessage VALUES (1, 1, 1, 0, 2, 2, 3, 0, 'b')".into(),
            ],
        ));

        let first = extract_external_db(&path);
        let second = extract_external_db(&path);
        assert_eq!(first.records, second.records);
        assert_eq!(first.format, second.format);
    }
}
