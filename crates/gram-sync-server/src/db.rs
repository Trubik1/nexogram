mod archive;
pub(crate) use archive::ArchivePeer;

use anyhow::Result;
use chrono::{DateTime, Utc};
use gram_protocol::{ArchivedMessageEvent, MessageEventKind, PushEventItem, VaultMediaRef};
use sqlx::{any::AnyPoolOptions, AnyPool, Row};

#[derive(Clone)]
pub struct SyncDb {
    pool: AnyPool,
    is_postgres: bool,
}

fn validate_backup_scope(owner: i64, dialog: i64, chat: i64) -> Result<()> {
    anyhow::ensure!(
        (owner == 0 && dialog == 0) || (owner > 0 && chat > 0 && dialog.checked_abs() == Some(chat)),
        "inconsistent backup account or dialog"
    );
    Ok(())
}

fn rewrite_placeholders(is_pg: bool, sql: &str) -> String {
    if !is_pg {
        return sql.to_string();
    }
    let mut out = String::with_capacity(sql.len() + 16);
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut auto_idx = 1usize;
    let mut in_single_quote = false;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch == '\'' {
            in_single_quote = !in_single_quote;
            out.push(ch);
            i += 1;
            continue;
        }
        if !in_single_quote && ch == '?' {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j] as char).is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 {
                out.push('$');
                out.push_str(&sql[i + 1..j]);
                i = j;
            } else {
                out.push('$');
                out.push_str(&auto_idx.to_string());
                auto_idx += 1;
                i += 1;
            }
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

impl SyncDb {
    pub fn sql(&self, query: &str) -> String {
        rewrite_placeholders(self.is_postgres, query)
    }

    pub async fn connect(database_url: &str) -> Result<Self> {
        sqlx::any::install_default_drivers();
        let trimmed = database_url.trim();
        let is_postgres =
            trimmed.starts_with("postgres://") || trimmed.starts_with("postgresql://");
        let is_memory_sqlite = !is_postgres && trimmed.contains(":memory:");

        let pool = AnyPoolOptions::new()
            .max_connections(if is_postgres {
                8
            } else if is_memory_sqlite {
                1
            } else {
                5
            })
            .connect(trimmed)
            .await?;

        if !is_postgres {
            sqlx::query("PRAGMA journal_mode = WAL;")
                .execute(&pool)
                .await?;
            sqlx::query("PRAGMA busy_timeout = 5000;")
                .execute(&pool)
                .await?;
        }

        let db = Self { pool, is_postgres };
        db.migrate().await?;
        db.migrate_archive_scope().await?;
        db.migrate_fake_notify_android().await?;
        Ok(db)
    }

    async fn migrate_fake_notify_android(&self) -> Result<()> {
        if self.is_postgres {
            sqlx::query("ALTER TABLE fake_notifications ADD COLUMN IF NOT EXISTS fired_android BIGINT NOT NULL DEFAULT 0")
                .execute(&self.pool)
                .await?;
            sqlx::query("CREATE TABLE IF NOT EXISTS revoked_sessions (sid_hash TEXT PRIMARY KEY, expires_at BIGINT NOT NULL)")
                .execute(&self.pool)
                .await?;
        } else {
            let info = sqlx::query("PRAGMA table_info(fake_notifications)")
                .fetch_all(&self.pool)
                .await?;
            if !info.iter().any(|r| r.get::<String, _>("name") == "fired_android") {
                sqlx::query("ALTER TABLE fake_notifications ADD COLUMN fired_android INTEGER NOT NULL DEFAULT 0")
                    .execute(&self.pool)
                    .await?;
            }
            sqlx::query("CREATE TABLE IF NOT EXISTS revoked_sessions (sid_hash TEXT PRIMARY KEY, expires_at INTEGER NOT NULL)")
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    async fn migrate(&self) -> Result<()> {
        if self.is_postgres {
            let stmts = [
                r#"
                CREATE TABLE IF NOT EXISTS scheduled_online_tasks (
                    id BIGSERIAL PRIMARY KEY,
                    execute_at_unix BIGINT NOT NULL,
                    duration_sec BIGINT NOT NULL DEFAULT 15,
                    label TEXT NOT NULL DEFAULT '',
                    status TEXT NOT NULL DEFAULT 'pending'
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS cached_messages (
                    chat_id BIGINT NOT NULL,
                    message_id INTEGER NOT NULL,
                    sender_id BIGINT NOT NULL,
                    text TEXT NOT NULL,
                    vault_chat_id BIGINT,
                    vault_message_id INTEGER,
                    media_kind TEXT,
                    file_name TEXT,
                    message_date TEXT NOT NULL,
                    PRIMARY KEY (chat_id, message_id)
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS fake_notifications (
                    id BIGSERIAL PRIMARY KEY,
                    sender_name TEXT NOT NULL,
                    text TEXT NOT NULL,
                    avatar_base64 TEXT NOT NULL DEFAULT '',
                    trigger_at_unix BIGINT NOT NULL,
                    fired_desktop BIGINT NOT NULL DEFAULT 0,
                    fired_web BIGINT NOT NULL DEFAULT 0,
                    fired_android BIGINT NOT NULL DEFAULT 0,
                    created_at BIGINT NOT NULL
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS revoked_sessions (
                    sid_hash TEXT PRIMARY KEY,
                    expires_at BIGINT NOT NULL
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS kv_store (
                    k TEXT PRIMARY KEY,
                    v TEXT NOT NULL
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS message_media (
                    chat_id BIGINT NOT NULL,
                    message_id INTEGER NOT NULL,
                    mime_type TEXT NOT NULL,
                    media_blob BYTEA NOT NULL,
                    created_at BIGINT NOT NULL,
                    PRIMARY KEY (chat_id, message_id)
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS archived_events (
                    seq BIGSERIAL PRIMARY KEY,
                    chat_id BIGINT NOT NULL,
                    message_id INTEGER NOT NULL,
                    sender_id BIGINT NOT NULL,
                    kind TEXT NOT NULL,
                    text TEXT NOT NULL,
                    new_text TEXT,
                    vault_chat_id BIGINT,
                    vault_message_id INTEGER,
                    media_kind TEXT,
                    file_name TEXT,
                    message_date TEXT NOT NULL,
                    observed_at TEXT NOT NULL
                );
                "#,
                r#"
                CREATE INDEX IF NOT EXISTS idx_archived_events_seq
                ON archived_events (seq);
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS tg_accounts (
                    id BIGSERIAL PRIMARY KEY,
                    user_id BIGINT NOT NULL DEFAULT 0,
                    phone TEXT NOT NULL DEFAULT '',
                    username TEXT NOT NULL DEFAULT '',
                    full_name TEXT NOT NULL DEFAULT '',
                    session_b64 TEXT NOT NULL,
                    is_active BIGINT NOT NULL DEFAULT 1,
                    created_at BIGINT NOT NULL
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS tracked_users (
                    user_id BIGINT PRIMARY KEY,
                    label TEXT NOT NULL DEFAULT ''
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS user_status_events (
                    id BIGSERIAL PRIMARY KEY,
                    user_id BIGINT NOT NULL,
                    status TEXT NOT NULL,
                    observed_at_unix BIGINT NOT NULL
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS chat_metadata (
                    chat_id BIGINT PRIMARY KEY,
                    title TEXT NOT NULL DEFAULT '',
                    username TEXT NOT NULL DEFAULT '',
                    avatar_blob BYTEA,
                    updated_at BIGINT NOT NULL DEFAULT 0
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS excluded_chats (
                    chat_id BIGINT PRIMARY KEY,
                    excluded_at BIGINT NOT NULL DEFAULT 0
                );
                "#,
                r#"
                CREATE TABLE IF NOT EXISTS auto_reply_rules (
                    id BIGSERIAL PRIMARY KEY,
                    target_chat_id BIGINT NOT NULL DEFAULT 0,
                    target_label TEXT NOT NULL DEFAULT '',
                    keywords TEXT NOT NULL DEFAULT '',
                    reply_text TEXT NOT NULL,
                    one_shot BIGINT NOT NULL DEFAULT 1,
                    only_new_chats BIGINT NOT NULL DEFAULT 0,
                    delay_sec BIGINT NOT NULL DEFAULT 4,
                    send_typing BIGINT NOT NULL DEFAULT 1,
                    expires_at_unix BIGINT NOT NULL DEFAULT 0,
                    enabled BIGINT NOT NULL DEFAULT 1,
                    triggered_count BIGINT NOT NULL DEFAULT 0,
                    last_triggered_at BIGINT NOT NULL DEFAULT 0,
                    created_at BIGINT NOT NULL DEFAULT 0
                );
                "#,
            ];
            for stmt in stmts {
                sqlx::query(stmt).execute(&self.pool).await?;
            }
            return Ok(());
        }

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS scheduled_online_tasks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                execute_at_unix INTEGER NOT NULL,
                duration_sec INTEGER NOT NULL DEFAULT 15,
                label TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'pending'
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS cached_messages (
                chat_id INTEGER NOT NULL,
                message_id INTEGER NOT NULL,
                sender_id INTEGER NOT NULL,
                text TEXT NOT NULL,
                vault_chat_id INTEGER,
                vault_message_id INTEGER,
                media_kind TEXT,
                file_name TEXT,
                message_date TEXT NOT NULL,
                PRIMARY KEY (chat_id, message_id)
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS fake_notifications (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                sender_name TEXT NOT NULL,
                text TEXT NOT NULL,
                avatar_base64 TEXT NOT NULL DEFAULT '',
                trigger_at_unix INTEGER NOT NULL,
                fired_desktop INTEGER NOT NULL DEFAULT 0,
                fired_web INTEGER NOT NULL DEFAULT 0,
                fired_android INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS revoked_sessions (
                sid_hash TEXT PRIMARY KEY,
                expires_at INTEGER NOT NULL
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS kv_store (
                k TEXT PRIMARY KEY,
                v TEXT NOT NULL
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS message_media (
                chat_id INTEGER NOT NULL,
                message_id INTEGER NOT NULL,
                mime_type TEXT NOT NULL,
                media_blob BLOB NOT NULL,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (chat_id, message_id)
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS archived_events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                chat_id INTEGER NOT NULL,
                message_id INTEGER NOT NULL,
                sender_id INTEGER NOT NULL,
                kind TEXT NOT NULL,
                text TEXT NOT NULL,
                new_text TEXT,
                vault_chat_id INTEGER,
                vault_message_id INTEGER,
                media_kind TEXT,
                file_name TEXT,
                message_date TEXT NOT NULL,
                observed_at TEXT NOT NULL
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE INDEX IF NOT EXISTS idx_archived_events_seq
            ON archived_events (seq);
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS tg_accounts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id INTEGER NOT NULL DEFAULT 0,
                phone TEXT NOT NULL DEFAULT '',
                username TEXT NOT NULL DEFAULT '',
                full_name TEXT NOT NULL DEFAULT '',
                session_b64 TEXT NOT NULL,
                is_active INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS tracked_users (
                user_id INTEGER PRIMARY KEY,
                label TEXT NOT NULL DEFAULT ''
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS user_status_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id INTEGER NOT NULL,
                status TEXT NOT NULL,
                observed_at_unix INTEGER NOT NULL
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS chat_metadata (
                chat_id INTEGER PRIMARY KEY,
                title TEXT NOT NULL DEFAULT '',
                username TEXT NOT NULL DEFAULT '',
                avatar_blob BLOB,
                updated_at INTEGER NOT NULL DEFAULT 0
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS excluded_chats (
                chat_id INTEGER PRIMARY KEY,
                excluded_at INTEGER NOT NULL DEFAULT 0
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS auto_reply_rules (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                target_chat_id INTEGER NOT NULL DEFAULT 0,
                target_label TEXT NOT NULL DEFAULT '',
                keywords TEXT NOT NULL DEFAULT '',
                reply_text TEXT NOT NULL,
                one_shot INTEGER NOT NULL DEFAULT 1,
                only_new_chats INTEGER NOT NULL DEFAULT 0,
                delay_sec INTEGER NOT NULL DEFAULT 4,
                send_typing INTEGER NOT NULL DEFAULT 1,
                expires_at_unix INTEGER NOT NULL DEFAULT 0,
                enabled INTEGER NOT NULL DEFAULT 1,
                triggered_count INTEGER NOT NULL DEFAULT 0,
                last_triggered_at INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL DEFAULT 0
            );
            "#,
        )
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn cache_message(
        &self,
        peer: ArchivePeer,
        message_id: i32,
        sender_id: i64,
        text: &str,
        vault_media: Option<&VaultMediaRef>,
        message_date: DateTime<Utc>,
    ) -> Result<()> {
        let (v_chat, v_msg, v_kind, v_name) = match vault_media {
            Some(v) => (
                Some(v.vault_chat_id),
                Some(v.vault_message_id),
                Some(v.media_kind.as_str()),
                v.file_name.as_deref(),
            ),
            None => (None, None, None, None),
        };

        let _q = self.sql(
            r#"
            INSERT INTO watched_messages (
                chat_id, message_id, sender_id, text,
                vault_chat_id, vault_message_id, media_kind, file_name, message_date,
                owner_user_id, dialog_id, is_channel
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT(owner_user_id, dialog_id, message_id) DO UPDATE SET
                text = excluded.text,
                vault_chat_id = COALESCE(excluded.vault_chat_id, watched_messages.vault_chat_id),
                vault_message_id = COALESCE(excluded.vault_message_id, watched_messages.vault_message_id),
                media_kind = COALESCE(excluded.media_kind, watched_messages.media_kind),
                file_name = COALESCE(excluded.file_name, watched_messages.file_name);
            "#,
        );
        sqlx::query(&_q)
        .bind(peer.chat)
        .bind(message_id)
        .bind(sender_id)
        .bind(text)
        .bind(v_chat)
        .bind(v_msg)
        .bind(v_kind)
        .bind(v_name)
        .bind(message_date.to_rfc3339())
        .bind(peer.owner)
        .bind(peer.dialog)
        .bind(i32::from(peer.channel))
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn record_edit(
        &self,
        peer: ArchivePeer,
        message_id: i32,
        new_text: &str,
    ) -> Result<Option<ArchivedMessageEvent>> {
        let mut tx = self.pool.begin().await?;
        let _q = self.sql(
            "SELECT sender_id, text, message_date FROM watched_messages WHERE owner_user_id = ?1 AND dialog_id = ?2 AND message_id = ?3",
        );
        let existing = sqlx::query(&_q)
        .bind(peer.owner)
        .bind(peer.dialog)
        .bind(message_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(row) = existing else {
            return Ok(None);
        };

        let sender_id: i64 = row.get("sender_id");
        let old_text: String = row.get("text");
        let message_date_str: String = row.get("message_date");
        let message_date = DateTime::parse_from_rfc3339(&message_date_str)?.with_timezone(&Utc);

        if old_text == new_text {
            return Ok(None);
        }

        let _q = self.sql("UPDATE watched_messages SET text = ?1 WHERE owner_user_id = ?2 AND dialog_id = ?3 AND message_id = ?4 AND text = ?5");
        let updated = sqlx::query(&_q)
            .bind(new_text)
            .bind(peer.owner)
            .bind(peer.dialog)
            .bind(message_id)
            .bind(&old_text)
            .execute(&mut *tx)
            .await?;
        if updated.rows_affected() != 1 {
            return Ok(None);
        }

        let observed_at = Utc::now();
        let _q = self.sql(
            r#"
            INSERT INTO archived_events (
                chat_id, message_id, sender_id, kind, text, new_text, message_date, observed_at, owner_user_id, dialog_id
            ) VALUES (?1, ?2, ?3, 'edited', ?4, ?5, ?6, ?7, ?8, ?9)
            RETURNING seq
            "#,
        );
        let row = sqlx::query(&_q)
        .bind(peer.chat)
        .bind(message_id)
        .bind(sender_id)
        .bind(&old_text)
        .bind(new_text)
        .bind(message_date.to_rfc3339())
        .bind(observed_at.to_rfc3339())
        .bind(peer.owner)
        .bind(peer.dialog)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(Some(ArchivedMessageEvent {
            seq: row.get::<i64, _>(0),
            chat_id: peer.chat,
            message_id,
            sender_id,
            kind: MessageEventKind::Edited,
            text: old_text,
            new_text: Some(new_text.to_string()),
            vault_media: None,
            message_date,
            observed_at,
        }))
    }

    pub async fn record_delete(
        &self,
        owner: i64,
        channel_id: Option<i64>,
        message_id: i32,
    ) -> Result<Option<ArchivedMessageEvent>> {
        // A non-channel update carries no dialog id. Do not select an arbitrary channel
        // or another owner's row with the same Telegram message number.
        let mut tx = self.pool.begin().await?;
        let sql = self.sql(
            "SELECT chat_id, dialog_id, sender_id, text, vault_chat_id, vault_message_id,
                    media_kind, file_name, message_date FROM watched_messages
             WHERE owner_user_id = ?1 AND message_id = ?2 AND is_channel = ?3
               AND (?4 = 0 OR chat_id = ?4) LIMIT 2",
        );
        let rows = sqlx::query(&sql)
            .bind(owner)
            .bind(message_id)
            .bind(i32::from(channel_id.is_some()))
            .bind(channel_id.unwrap_or_default())
            .fetch_all(&mut *tx)
            .await?;
        let [row] = rows.as_slice() else {
            return Ok(None);
        };
        let dialog: i64 = row.try_get("dialog_id")?;
        let take = self.sql("DELETE FROM watched_messages
            WHERE owner_user_id = ?1 AND dialog_id = ?2 AND message_id = ?3");
        let taken = sqlx::query(&take)
            .bind(owner)
            .bind(dialog)
            .bind(message_id)
            .execute(&mut *tx)
            .await?;
        if taken.rows_affected() != 1 {
            return Ok(None);
        }

        let resolved_chat_id: i64 = row.get("chat_id");
        let sender_id: i64 = row.get("sender_id");
        let text: String = row.get("text");
        let message_date_str: String = row.get("message_date");
        let message_date = DateTime::parse_from_rfc3339(&message_date_str)?.with_timezone(&Utc);
        let observed_at = Utc::now();

        let vault_media = match (
            row.get::<Option<i64>, _>("vault_chat_id"),
            row.get::<Option<i32>, _>("vault_message_id"),
            row.get::<Option<String>, _>("media_kind"),
        ) {
            (Some(vc), Some(vm), Some(mk)) => Some(VaultMediaRef {
                vault_chat_id: vc,
                vault_message_id: vm,
                media_kind: mk,
                file_name: row.get("file_name"),
            }),
            _ => None,
        };
        let (v_chat, v_msg, v_kind, v_name) = match &vault_media {
            Some(v) => (
                Some(v.vault_chat_id),
                Some(v.vault_message_id),
                Some(v.media_kind.clone()),
                v.file_name.clone(),
            ),
            None => (None, None, None, None),
        };

        let _q = self.sql(
            r#"
            INSERT INTO archived_events (
                chat_id, message_id, sender_id, kind, text,
                vault_chat_id, vault_message_id, media_kind, file_name,
                message_date, observed_at, owner_user_id, dialog_id
            ) VALUES (?1, ?2, ?3, 'deleted', ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            RETURNING seq
            "#,
        );
        let row = sqlx::query(&_q)
        .bind(resolved_chat_id)
        .bind(message_id)
        .bind(sender_id)
        .bind(&text)
        .bind(v_chat)
        .bind(v_msg)
        .bind(v_kind)
        .bind(v_name)
        .bind(message_date.to_rfc3339())
        .bind(observed_at.to_rfc3339())
        .bind(owner)
        .bind(dialog)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(Some(ArchivedMessageEvent {
            seq: row.get::<i64, _>(0),
            chat_id: resolved_chat_id,
            message_id,
            sender_id,
            kind: MessageEventKind::Deleted,
            text,
            new_text: None,
            vault_media,
            message_date,
            observed_at,
        }))
    }

    pub async fn fetch_since(&self, since_seq: i64, limit: i64) -> Result<(Vec<ArchivedMessageEvent>, bool)> {
        self.sync_page(since_seq, limit, None).await
    }

    /// The unfiltered feed is the original desktop protocol. Scoped pages use signed
    /// Telegram dialog ids. Owner zero selects old rows without a verified owner.
    pub async fn sync_page(
        &self, since_seq: i64, limit: i64, owner: Option<i64>,
    ) -> Result<(Vec<ArchivedMessageEvent>, bool)> {
        let id = if owner.is_some_and(|id| id > 0) { "dialog_id" } else { "chat_id" };
        let filter = if owner.is_some() { " AND owner_user_id = ?3" } else { "" };
        let sql = self.sql(&format!(
            "SELECT seq, {id} AS chat_id, message_id, sender_id, kind, text, new_text,
                    vault_chat_id, vault_message_id, media_kind, file_name, message_date, observed_at
             FROM archived_events WHERE seq > ?1{filter} ORDER BY seq ASC LIMIT ?2",
        ));
        let mut query = sqlx::query(&sql).bind(since_seq).bind(limit + 1);
        if let Some(owner) = owner {
            query = query.bind(owner);
        }
        let rows = query.fetch_all(&self.pool).await?;

        let has_more = rows.len() as i64 > limit;
        let events = rows.iter().take(limit as usize).map(Self::decode_event).collect::<Result<_>>()?;
        Ok((events, has_more))
    }

    fn decode_event(row: &sqlx::any::AnyRow) -> Result<ArchivedMessageEvent> {
        let kind_str: String = row.get("kind");
        let kind = match kind_str.as_str() {
            "edited" => MessageEventKind::Edited,
            _ => MessageEventKind::Deleted,
        };

        let vault_chat_id: Option<i64> = row.get("vault_chat_id");
        let vault_message_id: Option<i32> = row.get("vault_message_id");
        let media_kind: Option<String> = row.get("media_kind");
        let file_name: Option<String> = row.get("file_name");

        let vault_media = match (vault_chat_id, vault_message_id, media_kind) {
            (Some(vc), Some(vm), Some(mk)) => Some(VaultMediaRef {
                vault_chat_id: vc,
                vault_message_id: vm,
                media_kind: mk,
                file_name,
            }),
            _ => None,
        };

        let msg_date_str: String = row.get("message_date");
        let obs_str: String = row.get("observed_at");

        Ok(ArchivedMessageEvent {
            seq: row.get("seq"),
            chat_id: row.get("chat_id"),
            message_id: row.get("message_id"),
            sender_id: row.get("sender_id"),
            kind,
            text: row.get("text"),
            new_text: row.get("new_text"),
            vault_media,
            message_date: DateTime::parse_from_rfc3339(&msg_date_str)?.with_timezone(&Utc),
            observed_at: DateTime::parse_from_rfc3339(&obs_str)?.with_timezone(&Utc),
        })
    }

    pub async fn count_archived(&self) -> Result<i64> {
        let row = sqlx::query("SELECT COUNT(*) as cnt FROM archived_events")
            .fetch_one(&self.pool)
            .await?;
        Ok(row.get("cnt"))
    }

    /// Inserts a client-pushed deleted/edited event if not already recorded.
    pub async fn insert_pushed_event(
        &self,
        item: &PushEventItem,
    ) -> Result<Option<ArchivedMessageEvent>> {
        let kind_str = match item.kind {
            MessageEventKind::Deleted => "deleted",
            MessageEventKind::Edited => "edited",
        };

        let _q = self.sql(
            r#"
            SELECT seq FROM archived_events
            WHERE owner_user_id = 0 AND chat_id = ?1 AND message_id = ?2 AND kind = ?3 AND text = ?4
            LIMIT 1
            "#,
        );
        let existing = sqlx::query(&_q)
        .bind(item.chat_id)
        .bind(item.message_id)
        .bind(kind_str)
        .bind(&item.text)
        .fetch_optional(&self.pool)
        .await?;

        if existing.is_some() {
            return Ok(None);
        }

        let mut vault_media: Option<VaultMediaRef> = None;
        let _q = self.sql(
            "SELECT vault_chat_id, vault_message_id, media_kind, file_name FROM cached_messages WHERE chat_id = ?1 AND message_id = ?2",
        );
        if let Ok(Some(row)) = sqlx::query(&_q)
        .bind(item.chat_id)
        .bind(item.message_id)
        .fetch_optional(&self.pool)
        .await
        {
            if let (Some(vc), Some(vm), Some(mk)) = (
                row.get::<Option<i64>, _>("vault_chat_id"),
                row.get::<Option<i32>, _>("vault_message_id"),
                row.get::<Option<String>, _>("media_kind"),
            ) {
                vault_media = Some(VaultMediaRef {
                    vault_chat_id: vc,
                    vault_message_id: vm,
                    media_kind: mk,
                    file_name: row.get("file_name"),
                });
            }
        }
        if vault_media.is_none() {
            let lookup = self.sql("SELECT mime_type FROM message_media WHERE chat_id = ?1 AND message_id = ?2");
            if let Some(row) = sqlx::query(&lookup).bind(item.chat_id).bind(item.message_id).fetch_optional(&self.pool).await? {
                let mime: String = row.try_get("mime_type")?;
                let kind = if mime == "image/webp" { "sticker" } else { "photo" };
                vault_media = Some(VaultMediaRef {
                    vault_chat_id: item.chat_id,
                    vault_message_id: item.message_id,
                    media_kind: kind.to_string(),
                    file_name: None,
                });
            }
        }

        let (v_chat, v_msg, v_kind, v_name) = match &vault_media {
            Some(v) => (
                Some(v.vault_chat_id),
                Some(v.vault_message_id),
                Some(v.media_kind.clone()),
                v.file_name.clone(),
            ),
            None => (None, None, None, None),
        };

        let observed_at = Utc::now();
        let _q = self.sql(
            r#"
            INSERT INTO archived_events (
                chat_id, message_id, sender_id, kind, text, new_text,
                vault_chat_id, vault_message_id, media_kind, file_name,
                message_date, observed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            RETURNING seq
            "#,
        );
        let row = sqlx::query(&_q)
        .bind(item.chat_id)
        .bind(item.message_id)
        .bind(item.sender_id)
        .bind(kind_str)
        .bind(&item.text)
        .bind(&item.new_text)
        .bind(v_chat)
        .bind(v_msg)
        .bind(v_kind)
        .bind(v_name)
        .bind(item.message_date.to_rfc3339())
        .bind(observed_at.to_rfc3339())
        .fetch_one(&self.pool)
        .await?;

        Ok(Some(ArchivedMessageEvent {
            seq: row.get::<i64, _>(0),
            chat_id: item.chat_id,
            message_id: item.message_id,
            sender_id: item.sender_id,
            kind: item.kind,
            text: item.text.clone(),
            new_text: item.new_text.clone(),
            vault_media,
            message_date: item.message_date,
            observed_at,
        }))
    }

    pub async fn add_scheduled_online(
        &self,
        execute_at_unix: i64,
        duration_sec: i64,
        label: &str,
    ) -> Result<ScheduledOnlineTask> {
        let dur = duration_sec.clamp(3, 600);
        let _q = self.sql(
            "INSERT INTO scheduled_online_tasks (execute_at_unix, duration_sec, label, status) VALUES (?1, ?2, ?3, 'pending') RETURNING id",
        );
        let row = sqlx::query(&_q)
        .bind(execute_at_unix)
        .bind(dur)
        .bind(label)
        .fetch_one(&self.pool)
        .await?;

        Ok(ScheduledOnlineTask {
            id: row.get::<i64, _>(0),
            execute_at_unix,
            duration_sec: dur,
            label: label.to_string(),
            status: "pending".to_string(),
        })
    }

    pub async fn list_scheduled_online(&self) -> Result<Vec<ScheduledOnlineTask>> {
        let rows = sqlx::query(
            "SELECT id, execute_at_unix, duration_sec, label, status FROM scheduled_online_tasks ORDER BY CASE WHEN status = 'pending' THEN 0 ELSE 1 END ASC, execute_at_unix DESC LIMIT 50",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| ScheduledOnlineTask {
                id: r.get("id"),
                execute_at_unix: r.get("execute_at_unix"),
                duration_sec: r.get("duration_sec"),
                label: r.get("label"),
                status: r.get("status"),
            })
            .collect())
    }

    pub async fn delete_scheduled_online(&self, id: i64) -> Result<bool> {
        let _q = self.sql("DELETE FROM scheduled_online_tasks WHERE id = ?1");
        let res = sqlx::query(&_q)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn claim_due_online_tasks(&self, now_unix: i64) -> Result<Vec<ScheduledOnlineTask>> {
        let _q = self.sql(
            "SELECT id, execute_at_unix, duration_sec, label, status FROM scheduled_online_tasks WHERE status = 'pending' AND execute_at_unix <= ?1 ORDER BY execute_at_unix ASC",
        );
        let rows = sqlx::query(&_q)
        .bind(now_unix)
        .fetch_all(&self.pool)
        .await?;

        let mut tasks = Vec::with_capacity(rows.len());
        for r in rows {
            let id: i64 = r.get("id");
            let _q = self.sql("UPDATE scheduled_online_tasks SET status = 'done' WHERE id = ?1 AND status = 'pending'");
            let res = sqlx::query(&_q)
                .bind(id)
                .execute(&self.pool)
                .await?;
            if res.rows_affected() == 1 {
                tasks.push(ScheduledOnlineTask {
                    id,
                    execute_at_unix: r.get("execute_at_unix"),
                    duration_sec: r.get("duration_sec"),
                    label: r.get("label"),
                    status: "done".to_string(),
                });
            }
        }
        Ok(tasks)
    }

    pub async fn add_tracked_user(&self, user_id: i64, label: &str) -> Result<()> {
        let _q = self.sql(
            "INSERT INTO tracked_users (user_id, label) VALUES (?1, ?2) ON CONFLICT(user_id) DO UPDATE SET label = excluded.label",
        );
        sqlx::query(&_q)
        .bind(user_id)
        .bind(label)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn remove_tracked_user(&self, user_id: i64) -> Result<bool> {
        let _q = self.sql("DELETE FROM tracked_users WHERE user_id = ?1");
        let res = sqlx::query(&_q)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn is_user_tracked(&self, user_id: i64) -> Result<bool> {
        let _q = self.sql("SELECT 1 FROM tracked_users WHERE user_id = ?1 LIMIT 1");
        let row = sqlx::query(&_q)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }

    pub async fn list_tracked_users(&self) -> Result<Vec<TrackedUser>> {
        let rows = sqlx::query("SELECT user_id, label FROM tracked_users ORDER BY user_id ASC")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| TrackedUser {
                user_id: r.get("user_id"),
                label: r.get("label"),
            })
            .collect())
    }

    pub async fn record_user_status(
        &self,
        user_id: i64,
        status: &str,
        observed_at_unix: i64,
    ) -> Result<UserStatusEvent> {
        let _q = self.sql(
            "INSERT INTO user_status_events (user_id, status, observed_at_unix) VALUES (?1, ?2, ?3) RETURNING id",
        );
        let row = sqlx::query(&_q)
        .bind(user_id)
        .bind(status)
        .bind(observed_at_unix)
        .fetch_one(&self.pool)
        .await?;
        Ok(UserStatusEvent {
            id: row.get::<i64, _>(0),
            user_id,
            status: status.to_string(),
            observed_at_unix,
        })
    }

    pub async fn list_auto_reply_rules(&self) -> Result<Vec<AutoReplyRule>> {
        let rows = sqlx::query(
            "SELECT id, target_chat_id, target_label, keywords, reply_text, one_shot, only_new_chats, delay_sec, send_typing, expires_at_unix, enabled, triggered_count, last_triggered_at, created_at FROM auto_reply_rules ORDER BY id DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| AutoReplyRule {
                id: r.get("id"),
                target_chat_id: r.get("target_chat_id"),
                target_label: r.get("target_label"),
                keywords: r.get("keywords"),
                reply_text: r.get("reply_text"),
                one_shot: r.get::<i64, _>("one_shot") != 0,
                only_new_chats: r.get::<i64, _>("only_new_chats") != 0,
                delay_sec: r.get("delay_sec"),
                send_typing: r.get::<i64, _>("send_typing") != 0,
                expires_at_unix: r.get("expires_at_unix"),
                enabled: r.get::<i64, _>("enabled") != 0,
                triggered_count: r.get("triggered_count"),
                last_triggered_at: r.get("last_triggered_at"),
                created_at: r.get("created_at"),
            })
            .collect())
    }

    pub async fn get_active_auto_reply_rules(&self, now_unix: i64) -> Result<Vec<AutoReplyRule>> {
        let _q = self.sql(
            "UPDATE auto_reply_rules SET enabled = 0 WHERE enabled = 1 AND expires_at_unix > 0 AND expires_at_unix <= ?1",
        );
        let _ = sqlx::query(&_q)
        .bind(now_unix)
        .execute(&self.pool)
        .await;

        let _q = self.sql(
            "SELECT id, target_chat_id, target_label, keywords, reply_text, one_shot, only_new_chats, delay_sec, send_typing, expires_at_unix, enabled, triggered_count, last_triggered_at, created_at FROM auto_reply_rules WHERE enabled = 1 AND (expires_at_unix = 0 OR expires_at_unix > ?1) ORDER BY id DESC",
        );
        let rows = sqlx::query(&_q)
        .bind(now_unix)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| AutoReplyRule {
                id: r.get("id"),
                target_chat_id: r.get("target_chat_id"),
                target_label: r.get("target_label"),
                keywords: r.get("keywords"),
                reply_text: r.get("reply_text"),
                one_shot: r.get::<i64, _>("one_shot") != 0,
                only_new_chats: r.get::<i64, _>("only_new_chats") != 0,
                delay_sec: r.get("delay_sec"),
                send_typing: r.get::<i64, _>("send_typing") != 0,
                expires_at_unix: r.get("expires_at_unix"),
                enabled: r.get::<i64, _>("enabled") != 0,
                triggered_count: r.get("triggered_count"),
                last_triggered_at: r.get("last_triggered_at"),
                created_at: r.get("created_at"),
            })
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_auto_reply_rule(
        &self,
        target_chat_id: i64,
        target_label: &str,
        keywords: &str,
        reply_text: &str,
        one_shot: bool,
        only_new_chats: bool,
        delay_sec: i64,
        send_typing: bool,
        expires_at_unix: i64,
    ) -> Result<i64> {
        let now = Utc::now().timestamp();
        let _q = self.sql(
            "INSERT INTO auto_reply_rules (target_chat_id, target_label, keywords, reply_text, one_shot, only_new_chats, delay_sec, send_typing, expires_at_unix, enabled, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10) RETURNING id",
        );
        let row = sqlx::query(&_q)
        .bind(target_chat_id)
        .bind(target_label)
        .bind(keywords)
        .bind(reply_text)
        .bind(if one_shot { 1 } else { 0 })
        .bind(if only_new_chats { 1 } else { 0 })
        .bind(delay_sec.clamp(0, 60))
        .bind(if send_typing { 1 } else { 0 })
        .bind(expires_at_unix.max(0))
        .bind(now)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.get::<i64, _>(0))
    }

    pub async fn toggle_auto_reply_rule(&self, id: i64, enabled: bool) -> Result<bool> {
        let _q = self.sql("UPDATE auto_reply_rules SET enabled = ?2 WHERE id = ?1");
        let res = sqlx::query(&_q)
            .bind(id)
            .bind(if enabled { 1 } else { 0 })
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_auto_reply_rule(&self, id: i64) -> Result<bool> {
        let _q = self.sql("DELETE FROM auto_reply_rules WHERE id = ?1");
        let res = sqlx::query(&_q)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn try_claim_auto_reply(&self, id: i64, one_shot: bool, now_unix: i64) -> Result<bool> {
        let res = if one_shot {
            let _q = self.sql(
                "UPDATE auto_reply_rules SET enabled = 0, triggered_count = triggered_count + 1, last_triggered_at = ?2 WHERE id = ?1 AND enabled = 1",
            );
            sqlx::query(&_q)
            .bind(id)
            .bind(now_unix)
            .execute(&self.pool)
            .await?
        } else {
            let _q = self.sql(
                "UPDATE auto_reply_rules SET triggered_count = triggered_count + 1, last_triggered_at = ?2 WHERE id = ?1 AND enabled = 1 AND (?2 - last_triggered_at) >= 60",
            );
            sqlx::query(&_q)
            .bind(id)
            .bind(now_unix)
            .execute(&self.pool)
            .await?
        };
        Ok(res.rows_affected() == 1)
    }

    pub async fn release_auto_reply_claim(&self, id: i64, one_shot: bool, prev_last_triggered_at: i64, claimed_at: i64) -> Result<()> {
        if one_shot {
            let _q = self.sql(
                "UPDATE auto_reply_rules SET enabled = 1, triggered_count = CASE WHEN triggered_count > 0 THEN triggered_count - 1 ELSE 0 END, last_triggered_at = ?2 WHERE id = ?1 AND last_triggered_at = ?3",
            );
            sqlx::query(&_q)
            .bind(id)
            .bind(prev_last_triggered_at)
            .bind(claimed_at)
            .execute(&self.pool)
            .await?;
        } else {
            let _q = self.sql(
                "UPDATE auto_reply_rules SET triggered_count = CASE WHEN triggered_count > 0 THEN triggered_count - 1 ELSE 0 END, last_triggered_at = ?2 WHERE id = ?1 AND last_triggered_at = ?3",
            );
            sqlx::query(&_q)
            .bind(id)
            .bind(prev_last_triggered_at)
            .bind(claimed_at)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    pub async fn has_outgoing_message_in_chat(&self, chat_id: i64, owner_id: i64) -> Result<bool> {
        if owner_id == 0 {
            return Ok(false);
        }
        let _q = self.sql(
            "SELECT 1 FROM watched_messages WHERE dialog_id = ?1 AND sender_id = ?2 AND owner_user_id = ?2
             UNION ALL SELECT 1 FROM cached_messages WHERE chat_id = ?1 AND sender_id = ?2 LIMIT 1",
        );
        let row = sqlx::query(&_q)
        .bind(chat_id)
        .bind(owner_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.is_some())
    }

    pub async fn list_user_status_events(
        &self,
        user_id: Option<i64>,
        limit: i64,
    ) -> Result<Vec<UserStatusEvent>> {
        let lim = limit.clamp(1, 200);
        let rows = if let Some(uid) = user_id {
            let _q = self.sql(
                "SELECT id, user_id, status, observed_at_unix FROM user_status_events WHERE user_id = ?1 ORDER BY id DESC LIMIT ?2",
            );
            sqlx::query(&_q)
            .bind(uid)
            .bind(lim)
            .fetch_all(&self.pool)
            .await?
        } else {
            let _q = self.sql(
                "SELECT id, user_id, status, observed_at_unix FROM user_status_events ORDER BY id DESC LIMIT ?1",
            );
            sqlx::query(&_q)
            .bind(lim)
            .fetch_all(&self.pool)
            .await?
        };
        Ok(rows
            .into_iter()
            .map(|r| UserStatusEvent {
                id: r.get("id"),
                user_id: r.get("user_id"),
                status: r.get("status"),
                observed_at_unix: r.get("observed_at_unix"),
            })
            .collect())
    }

    pub async fn upsert_chat_metadata(
        &self,
        chat_id: i64,
        title: &str,
        username: &str,
        avatar_blob: Option<&[u8]>,
    ) -> Result<()> {
        let now = Utc::now().timestamp();
        let _q = self.sql(
            r#"
            INSERT INTO chat_metadata (chat_id, title, username, avatar_blob, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(chat_id) DO UPDATE SET
                title = CASE WHEN length(?2) > 0 THEN ?2 ELSE chat_metadata.title END,
                username = CASE WHEN length(?3) > 0 THEN ?3 ELSE chat_metadata.username END,
                avatar_blob = COALESCE(?4, chat_metadata.avatar_blob),
                updated_at = ?5
            "#,
        );
        sqlx::query(&_q)
        .bind(chat_id)
        .bind(title)
        .bind(username)
        .bind(avatar_blob)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn has_chat_metadata(&self, chat_id: i64) -> Result<bool> {
        let _q = self.sql("SELECT 1 FROM chat_metadata WHERE chat_id = ?1");
        let row = sqlx::query(&_q)
            .bind(chat_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }

    pub async fn get_chat_avatar(&self, chat_id: i64) -> Result<Option<Vec<u8>>> {
        let _q = self.sql("SELECT avatar_blob FROM chat_metadata WHERE chat_id = ?1");
        let row = sqlx::query(&_q)
            .bind(chat_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.and_then(|r| r.get::<Option<Vec<u8>>, _>("avatar_blob")))
    }

    pub async fn is_chat_excluded(&self, chat_id: i64) -> Result<bool> {
        let _q = self.sql("SELECT 1 FROM excluded_chats WHERE chat_id = ?1");
        let row = sqlx::query(&_q)
            .bind(chat_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }

    pub async fn set_chat_excluded(&self, chat_id: i64, excluded: bool) -> Result<()> {
        if excluded {
            let now = Utc::now().timestamp();
            let _q = self.sql(
                "INSERT INTO excluded_chats (chat_id, excluded_at) VALUES (?1, ?2) ON CONFLICT(chat_id) DO NOTHING",
            );
            sqlx::query(&_q)
            .bind(chat_id)
            .bind(now)
            .execute(&self.pool)
            .await?;
        } else {
            let _q = self.sql("DELETE FROM excluded_chats WHERE chat_id = ?1");
            sqlx::query(&_q)
                .bind(chat_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    pub async fn list_excluded_chats(&self) -> Result<Vec<i64>> {
        let rows = sqlx::query("SELECT chat_id FROM excluded_chats ORDER BY excluded_at DESC")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(|r| r.get("chat_id")).collect())
    }

    pub async fn purge_chat_events(&self, chat_id: i64) -> Result<u64> {
        let _q = self.sql("DELETE FROM archived_events WHERE chat_id = ?1");
        let res = sqlx::query(&_q)
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        let _q = self.sql("DELETE FROM cached_messages WHERE chat_id = ?1");
        sqlx::query(&_q)
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        let _q = self.sql("DELETE FROM message_media WHERE chat_id = ?1");
        sqlx::query(&_q)
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        for table in ["watched_messages", "watched_media"] {
            let sql = self.sql(&format!("DELETE FROM {table} WHERE chat_id = ?1"));
            sqlx::query(&sql).bind(chat_id).execute(&self.pool).await?;
        }
        Ok(res.rows_affected())
    }

    pub async fn save_message_media(
        &self,
        chat_id: i64,
        message_id: i32,
        mime_type: &str,
        data: &[u8],
    ) -> Result<()> {
        let now = Utc::now().timestamp();
        let _q = self.sql(
            r#"
            INSERT INTO message_media (chat_id, message_id, mime_type, media_blob, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(chat_id, message_id) DO UPDATE SET
                mime_type = excluded.mime_type,
                media_blob = excluded.media_blob,
                created_at = excluded.created_at
            "#,
        );
        sqlx::query(&_q)
        .bind(chat_id)
        .bind(message_id)
        .bind(mime_type)
        .bind(data)
        .bind(now)
        .execute(&self.pool)
        .await?;

        // Keep at most 150 non-archived cached media blobs so RAM/disk stays bounded.
        let prune_sql = if self.is_postgres {
            r#"
            DELETE FROM message_media
            WHERE (chat_id, message_id) IN (
                SELECT m.chat_id, m.message_id
                FROM message_media m
                LEFT JOIN archived_events a
                    ON a.chat_id = m.chat_id AND a.message_id = m.message_id
                WHERE a.seq IS NULL
                ORDER BY m.created_at DESC
                OFFSET 150
            )
            "#
        } else {
            r#"
            DELETE FROM message_media
            WHERE rowid IN (
                SELECT m.rowid
                FROM message_media m
                LEFT JOIN archived_events a
                    ON a.chat_id = m.chat_id AND a.message_id = m.message_id
                WHERE a.seq IS NULL
                ORDER BY m.created_at DESC
                LIMIT -1 OFFSET 150
            )
            "#
        };
        let _ = sqlx::query(prune_sql).execute(&self.pool).await;

        Ok(())
    }

    pub async fn get_message_media(
        &self,
        chat_id: i64,
        message_id: i32,
    ) -> Result<Option<(String, Vec<u8>)>> {
        let _q = self.sql(
            "SELECT mime_type, media_blob FROM message_media WHERE chat_id = ?1 AND message_id = ?2
             UNION ALL SELECT m.mime_type, m.media_blob FROM watched_media m
             WHERE m.chat_id = ?1 AND m.message_id = ?2 AND EXISTS (
                 SELECT 1 FROM archived_events a WHERE a.owner_user_id = m.owner_user_id
                 AND a.dialog_id = m.dialog_id AND a.message_id = m.message_id AND a.kind = 'deleted'
             ) LIMIT 2",
        );
        let rows = sqlx::query(&_q)
        .bind(chat_id)
        .bind(message_id)
        .fetch_all(&self.pool)
        .await?;

        // Old dashboard URLs have no account. Never pick an arbitrary colliding attachment.
        if rows.len() != 1 { return Ok(None); }
        Ok(rows.first().map(|r| {
            let mime: String = r.get("mime_type");
            let blob: Vec<u8> = r.get("media_blob");
            (mime, blob)
        }))
    }

    pub async fn list_chat_summaries(&self) -> Result<Vec<ChatSummary>> {
        let rows = sqlx::query(
            r#"
            WITH all_chats AS (
                SELECT chat_id FROM archived_events
                UNION
                SELECT chat_id FROM excluded_chats
            ),
            agg AS (
                SELECT
                    chat_id,
                    COUNT(*) AS event_count,
                    MAX(observed_at) AS last_event_at
                FROM archived_events
                GROUP BY chat_id
            )
            SELECT
                c.chat_id AS chat_id,
                COALESCE(m.title, '') AS title,
                COALESCE(m.username, '') AS username,
                CASE WHEN m.avatar_blob IS NOT NULL AND length(m.avatar_blob) > 0 THEN 1 ELSE 0 END AS has_avatar,
                CASE WHEN e.chat_id IS NOT NULL THEN 1 ELSE 0 END AS is_excluded,
                COALESCE(a.event_count, 0) AS event_count,
                COALESCE(a.last_event_at, '') AS last_event_at
            FROM all_chats c
            LEFT JOIN agg a ON a.chat_id = c.chat_id
            LEFT JOIN chat_metadata m ON m.chat_id = c.chat_id
            LEFT JOIN excluded_chats e ON e.chat_id = c.chat_id
            ORDER BY COALESCE(a.last_event_at, '') DESC, c.chat_id ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| ChatSummary {
                chat_id: r.get("chat_id"),
                title: r.get("title"),
                username: r.get("username"),
                has_avatar: r.get::<i64, _>("has_avatar") != 0,
                is_excluded: r.get::<i64, _>("is_excluded") != 0,
                event_count: r.get("event_count"),
                last_event_at: r.get("last_event_at"),
            })
            .collect())
    }

    pub async fn fetch_chat_events(
        &self,
        chat_id: i64,
        limit: i64,
    ) -> Result<Vec<ArchivedMessageEvent>> {
        let lim = limit.clamp(1, 500);
        let _q = self.sql(
            r#"
            SELECT seq, chat_id, message_id, sender_id, kind, text, new_text,
                   vault_chat_id, vault_message_id, media_kind, file_name,
                   message_date, observed_at
            FROM archived_events
            WHERE chat_id = ?1
            ORDER BY seq DESC
            LIMIT ?2
            "#,
        );
        let rows = sqlx::query(&_q)
        .bind(chat_id)
        .bind(lim)
        .fetch_all(&self.pool)
        .await?;

        let mut events = Vec::with_capacity(rows.len());
        for row in rows {
            let kind_str: String = row.get("kind");
            let kind = match kind_str.as_str() {
                "edited" => MessageEventKind::Edited,
                _ => MessageEventKind::Deleted,
            };
            let vault_chat_id: Option<i64> = row.get("vault_chat_id");
            let vault_message_id: Option<i32> = row.get("vault_message_id");
            let media_kind: Option<String> = row.get("media_kind");
            let file_name: Option<String> = row.get("file_name");
            let vault_media = match (vault_chat_id, vault_message_id, media_kind) {
                (Some(vc), Some(vm), Some(mk)) => Some(VaultMediaRef {
                    vault_chat_id: vc,
                    vault_message_id: vm,
                    media_kind: mk,
                    file_name,
                }),
                _ => None,
            };
            let msg_date_str: String = row.get("message_date");
            let obs_str: String = row.get("observed_at");
            events.push(ArchivedMessageEvent {
                seq: row.get("seq"),
                chat_id: row.get("chat_id"),
                message_id: row.get("message_id"),
                sender_id: row.get("sender_id"),
                kind,
                text: row.get("text"),
                new_text: row.get("new_text"),
                vault_media,
                message_date: DateTime::parse_from_rfc3339(&msg_date_str)?.with_timezone(&Utc),
                observed_at: DateTime::parse_from_rfc3339(&obs_str)?.with_timezone(&Utc),
            });
        }
        events.reverse();
        Ok(events)
    }

    pub async fn bulk_set_excluded(
        &self,
        chat_ids: &[i64],
        exclude: bool,
        purge: bool,
    ) -> Result<u64> {
        let mut purged_total = 0u64;
        for &cid in chat_ids {
            if exclude {
                self.set_chat_excluded(cid, true).await?;
            }
            if purge {
                purged_total += self.purge_chat_events(cid).await?;
            }
        }
        Ok(purged_total)
    }

    pub async fn fetch_all_events_for_backup(&self) -> Result<Vec<BackupEvent>> {
        let rows = sqlx::query("SELECT * FROM archived_events ORDER BY seq")
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(|row| Ok(BackupEvent {
            event: Self::decode_event(row)?,
            owner_user_id: row.try_get("owner_user_id")?,
            dialog_id: row.try_get("dialog_id")?,
        })).collect()
    }

    pub async fn restore_backup(
        &self,
        events: &[BackupEvent],
        excluded_chats: &[i64],
    ) -> Result<usize> {
        let mut inserted = 0usize;
        let mut tx = self.pool.begin().await?;
        for entry in events {
            let ev = &entry.event;
            validate_backup_scope(entry.owner_user_id, entry.dialog_id, ev.chat_id)?;
            let _q = self.sql(
                "SELECT 1 FROM archived_events WHERE chat_id = ?1 AND message_id = ?2 AND observed_at = ?3
                 AND owner_user_id = ?4 AND dialog_id = ?5 LIMIT 1",
            );
            let exists = sqlx::query(&_q)
            .bind(ev.chat_id)
            .bind(ev.message_id)
            .bind(ev.observed_at.to_rfc3339())
        .bind(entry.owner_user_id)
        .bind(entry.dialog_id)
            .fetch_optional(&mut *tx)
            .await?;
            if exists.is_some() {
                continue;
            }
            let kind_str = match ev.kind {
                MessageEventKind::Edited => "edited",
                MessageEventKind::Deleted => "deleted",
            };
            let (vc, vm, mk, fnm) = match &ev.vault_media {
                Some(v) => (
                    Some(v.vault_chat_id),
                    Some(v.vault_message_id),
                    Some(v.media_kind.clone()),
                    v.file_name.clone(),
                ),
                None => (None, None, None, None),
            };
            let _q = self.sql(
                r#"
                INSERT INTO archived_events (
                    chat_id, message_id, sender_id, kind, text, new_text,
                    vault_chat_id, vault_message_id, media_kind, file_name,
                    message_date, observed_at, owner_user_id, dialog_id
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                "#,
            );
            sqlx::query(&_q)
            .bind(ev.chat_id)
            .bind(ev.message_id)
            .bind(ev.sender_id)
            .bind(kind_str)
            .bind(&ev.text)
            .bind(&ev.new_text)
            .bind(vc)
            .bind(vm)
            .bind(mk)
            .bind(fnm)
            .bind(ev.message_date.to_rfc3339())
            .bind(ev.observed_at.to_rfc3339())
        .bind(entry.owner_user_id)
        .bind(entry.dialog_id)
            .execute(&mut *tx)
            .await?;
            inserted += 1;
        }
        for &cid in excluded_chats {
            let _q = self.sql(
                "INSERT INTO excluded_chats (chat_id) VALUES (?1) ON CONFLICT(chat_id) DO NOTHING",
            );
            sqlx::query(&_q).bind(cid).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(inserted)
    }

    pub async fn set_kv(&self, key: &str, val: &str) -> Result<()> {
        let _q = self.sql(
            "INSERT INTO kv_store (k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
        );
        sqlx::query(&_q)
        .bind(key)
        .bind(val)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_kv(&self, key: &str) -> Result<Option<String>> {
        let _q = self.sql("SELECT v FROM kv_store WHERE k = ?1");
        let row = sqlx::query(&_q)
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get::<String, _>("v")))
    }

    pub async fn fetch_all_media_for_backup(&self) -> Result<Vec<BackupMediaItem>> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let rows = sqlx::query(
            r#"
            SELECT DISTINCT m.chat_id, m.message_id, m.mime_type, m.media_blob,
                CAST(0 AS BIGINT) AS owner_user_id, CAST(0 AS BIGINT) AS dialog_id
            FROM message_media m
            INNER JOIN archived_events a
                ON a.chat_id = m.chat_id AND a.message_id = m.message_id AND a.owner_user_id = 0
            UNION
            SELECT m.chat_id, m.message_id, m.mime_type, m.media_blob, m.owner_user_id, m.dialog_id
            FROM watched_media m
            INNER JOIN archived_events a
                ON a.owner_user_id = m.owner_user_id AND a.dialog_id = m.dialog_id AND a.message_id = m.message_id AND a.kind = 'deleted'
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let blob: Vec<u8> = r.get("media_blob");
                BackupMediaItem {
                    owner_user_id: r.get("owner_user_id"),
                    dialog_id: r.get("dialog_id"),
                    chat_id: r.get("chat_id"),
                    message_id: r.get("message_id"),
                    mime_type: r.get("mime_type"),
                    data_base64: STANDARD.encode(&blob),
                }
            })
            .collect())
    }

    pub async fn restore_backup_media(&self, media: &[BackupMediaItem]) -> Result<usize> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let mut count = 0usize;
        for item in media {
            validate_backup_scope(item.owner_user_id, item.dialog_id, item.chat_id)?;
            if self.is_chat_excluded(item.chat_id).await? {
                continue;
            }
            let bytes = STANDARD.decode(&item.data_base64)?;
            if item.owner_user_id > 0 {
                let exists = self.sql("SELECT 1 FROM archived_events WHERE owner_user_id = ?1
                    AND dialog_id = ?2 AND message_id = ?3 AND kind = 'deleted' LIMIT 1");
                if sqlx::query(&exists).bind(item.owner_user_id).bind(item.dialog_id)
                    .bind(item.message_id).fetch_optional(&self.pool).await?.is_none() {
                    continue;
                }
                let peer = if item.dialog_id < 0 {
                    ArchivePeer::group(item.owner_user_id, item.chat_id)
                } else {
                    ArchivePeer::user(item.owner_user_id, item.chat_id)
                };
                self.save_watched_media(peer, item.message_id, &item.mime_type, &bytes).await?;
            } else {
                self.save_message_media(item.chat_id, item.message_id, &item.mime_type, &bytes).await?;
            }
            count += 1;
        }
        Ok(count)
    }

    pub async fn add_fake_notification(
        &self,
        sender_name: &str,
        text: &str,
        avatar_base64: &str,
        trigger_at_unix: i64,
    ) -> Result<i64> {
        let now = Utc::now().timestamp();
        let _q = self.sql(
            r#"
            INSERT INTO fake_notifications (sender_name, text, avatar_base64, trigger_at_unix, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            RETURNING id
            "#,
        );
        let row = sqlx::query(&_q)
        .bind(sender_name)
        .bind(text)
        .bind(avatar_base64)
        .bind(trigger_at_unix)
        .bind(now)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.get::<i64, _>(0))
    }

    pub async fn list_fake_notifications(&self) -> Result<Vec<FakeNotification>> {
        let rows = sqlx::query(
            r#"
            SELECT id, sender_name, text, avatar_base64, trigger_at_unix, fired_desktop, fired_web, fired_android, created_at
            FROM fake_notifications
            ORDER BY trigger_at_unix DESC, id DESC
            LIMIT 100
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| FakeNotification {
                id: r.get("id"),
                sender_name: r.get("sender_name"),
                text: r.get("text"),
                avatar_base64: r.get("avatar_base64"),
                trigger_at_unix: r.get("trigger_at_unix"),
                fired_desktop: r.get::<i64, _>("fired_desktop") != 0,
                fired_web: r.get::<i64, _>("fired_web") != 0,
                fired_android: r.get::<i64, _>("fired_android") != 0,
                created_at: r.get("created_at"),
            })
            .collect())
    }

    pub async fn ack_fake_notification(&self, id: i64, target: &str) -> Result<()> {
        let sql = match target {
            "desktop" => "UPDATE fake_notifications SET fired_desktop = 1 WHERE id = ?1",
            "web" => "UPDATE fake_notifications SET fired_web = 1 WHERE id = ?1",
            "android" => "UPDATE fake_notifications SET fired_android = 1 WHERE id = ?1",
            _ => "UPDATE fake_notifications SET fired_desktop = 1, fired_web = 1, fired_android = 1 WHERE id = ?1",
        };
        let q = self.sql(sql);
        sqlx::query(&q).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn revoke_session_hash(&self, sid_hash: &str, expires_at: i64, now_unix: i64) -> Result<()> {
        let prune = self.sql("DELETE FROM revoked_sessions WHERE expires_at <= ?1");
        let _ = sqlx::query(&prune).bind(now_unix).execute(&self.pool).await;
        let q = self.sql(
            "INSERT INTO revoked_sessions (sid_hash, expires_at) VALUES (?1, ?2) ON CONFLICT(sid_hash) DO UPDATE SET expires_at = excluded.expires_at",
        );
        sqlx::query(&q)
            .bind(sid_hash)
            .bind(expires_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn load_revoked_session_hashes(&self, now_unix: i64) -> Result<Vec<String>> {
        let prune = self.sql("DELETE FROM revoked_sessions WHERE expires_at <= ?1");
        let _ = sqlx::query(&prune).bind(now_unix).execute(&self.pool).await;
        let q = self.sql("SELECT sid_hash FROM revoked_sessions WHERE expires_at > ?1 LIMIT 4096");
        let rows = sqlx::query(&q).bind(now_unix).fetch_all(&self.pool).await?;
        Ok(rows.into_iter().map(|r| r.get::<String, _>("sid_hash")).collect())
    }

    pub async fn delete_fake_notification(&self, id: i64) -> Result<()> {
        let _q = self.sql("DELETE FROM fake_notifications WHERE id = ?1");
        sqlx::query(&_q)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn list_accounts(&self) -> Result<Vec<CloudAccount>> {
        let rows = sqlx::query(
            "SELECT id, user_id, phone, username, full_name, session_b64, is_active, created_at FROM tg_accounts ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| CloudAccount {
                id: r.get("id"),
                user_id: r.get("user_id"),
                phone: r.get("phone"),
                username: r.get("username"),
                full_name: r.get("full_name"),
                session_b64: r.get("session_b64"),
                is_active: r.get::<i64, _>("is_active") != 0,
                created_at: r.get("created_at"),
            })
            .collect())
    }

    pub async fn upsert_account(
        &self,
        user_id: i64,
        phone: &str,
        username: &str,
        full_name: &str,
        session_b64: &str,
    ) -> Result<i64> {
        let now = Utc::now().timestamp();
        if user_id != 0 {
            let _q = self.sql("SELECT id FROM tg_accounts WHERE user_id = ?1 LIMIT 1");
            let existing: Option<i64> = sqlx::query_scalar(&_q)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?;
            if let Some(id) = existing {
                let _q = self.sql(
                    "UPDATE tg_accounts SET phone = ?1, username = ?2, full_name = ?3, session_b64 = ?4, is_active = 1 WHERE id = ?5",
                );
                sqlx::query(&_q)
                .bind(phone)
                .bind(username)
                .bind(full_name)
                .bind(session_b64)
                .bind(id)
                .execute(&self.pool)
                .await?;
                return Ok(id);
            }
        }
        let _q = self.sql(
            "INSERT INTO tg_accounts (user_id, phone, username, full_name, session_b64, is_active, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6) RETURNING id",
        );
        let row = sqlx::query(&_q)
        .bind(user_id)
        .bind(phone)
        .bind(username)
        .bind(full_name)
        .bind(session_b64)
        .bind(now)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.get::<i64, _>(0))
    }

    pub async fn update_account_meta(&self, id: i64, user_id: i64, username: &str, full_name: &str) -> Result<()> {
        let _q = self.sql("UPDATE tg_accounts SET user_id = ?1, username = ?2, full_name = ?3 WHERE id = ?4");
        sqlx::query(&_q)
            .bind(user_id)
            .bind(username)
            .bind(full_name)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_account(&self, id: i64) -> Result<()> {
        let _q = self.sql("DELETE FROM tg_accounts WHERE id = ?1");
        sqlx::query(&_q)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CloudAccount {
    pub id: i64,
    pub user_id: i64,
    pub phone: String,
    pub username: String,
    pub full_name: String,
    #[serde(skip_serializing)]
    pub session_b64: String,
    pub is_active: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FakeNotification {
    pub id: i64,
    pub sender_name: String,
    pub text: String,
    pub avatar_base64: String,
    pub trigger_at_unix: i64,
    pub fired_desktop: bool,
    pub fired_web: bool,
    pub fired_android: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackupEvent {
    #[serde(flatten)]
    pub event: ArchivedMessageEvent,
    #[serde(default)]
    pub owner_user_id: i64,
    #[serde(default)]
    pub dialog_id: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackupMediaItem {
    #[serde(default)]
    pub owner_user_id: i64,
    #[serde(default)]
    pub dialog_id: i64,
    pub chat_id: i64,
    pub message_id: i32,
    pub mime_type: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChatSummary {
    pub chat_id: i64,
    pub title: String,
    pub username: String,
    pub has_avatar: bool,
    pub is_excluded: bool,
    pub event_count: i64,
    pub last_event_at: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TrackedUser {
    pub user_id: i64,
    pub label: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AutoReplyRule {
    pub id: i64,
    pub target_chat_id: i64,
    pub target_label: String,
    pub keywords: String,
    pub reply_text: String,
    pub one_shot: bool,
    pub only_new_chats: bool,
    pub delay_sec: i64,
    pub send_typing: bool,
    pub expires_at_unix: i64,
    pub enabled: bool,
    pub triggered_count: i64,
    pub last_triggered_at: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UserStatusEvent {
    pub id: i64,
    pub user_id: i64,
    pub status: String,
    pub observed_at_unix: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ScheduledOnlineTask {
    pub id: i64,
    pub execute_at_unix: i64,
    pub duration_sec: i64,
    pub label: String,
    pub status: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    async fn memory_db() -> SyncDb {
        SyncDb::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite should connect")
    }

    fn at(offset_secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_700_000_000 + offset_secs, 0)
            .single()
            .expect("valid timestamp")
    }

    fn pushed(chat_id: i64, message_id: i32, kind: MessageEventKind, text: &str) -> PushEventItem {
        PushEventItem {
            chat_id,
            message_id,
            sender_id: 777,
            kind,
            text: text.to_string(),
            new_text: None,
            message_date: at(0),
        }
    }

    async fn table_names(db: &SyncDb) -> Vec<String> {
        let rows = sqlx::query(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .fetch_all(&db.pool)
        .await
        .expect("read sqlite_master");
        rows.iter().map(|r| r.get::<String, _>("name")).collect()
    }

    fn expected_tables() -> Vec<String> {
        [
            "archived_events",
            "auto_reply_rules",
            "cached_messages",
            "chat_metadata",
            "excluded_chats",
            "fake_notifications",
            "kv_store",
            "message_media",
            "revoked_sessions",
            "scheduled_online_tasks",
            "tg_accounts",
            "tracked_users",
            "user_status_events",
            "watched_media",
            "watched_messages",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    #[tokio::test]
    async fn migrate_creates_expected_schema() {
        let db = memory_db().await;

        assert_eq!(table_names(&db).await, expected_tables());
        assert_eq!(db.count_archived().await.unwrap(), 0);

        let index_exists: i64 = sqlx::query(
            "SELECT COUNT(*) AS cnt FROM sqlite_master WHERE type = 'index' AND name = 'idx_archived_events_seq'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap()
        .get("cnt");
        assert_eq!(index_exists, 1);
    }

    #[tokio::test]
    async fn migrate_is_idempotent() {
        let db = memory_db().await;
        db.migrate().await.expect("second migrate");
        db.migrate().await.expect("third migrate");

        assert_eq!(table_names(&db).await, expected_tables());
        assert_eq!(db.count_archived().await.unwrap(), 0);
    }
    #[tokio::test]
    async fn upgrade_does_not_claim_rows_written_by_legacy_server() {
        sqlx::any::install_default_drivers();
        let db = SyncDb {
            pool: AnyPoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap(),
            is_postgres: false,
        };
        db.migrate().await.unwrap();
        // Use the pre-upgrade INSERT itself, before the new client can use the owner column.
        sqlx::query("INSERT INTO archived_events
            (chat_id, message_id, sender_id, kind, text, message_date, observed_at)
            VALUES (42, 17, 7, 'deleted', 'before upgrade', ?1, ?2)")
            .bind(at(0).to_rfc3339()).bind(at(1).to_rfc3339())
            .execute(&db.pool).await.unwrap();
        db.migrate_archive_scope().await.unwrap();
        let legacy = db.sync_page(0, 10, Some(0)).await.unwrap().0;
        assert_eq!(legacy.len(), 1);
        assert_eq!(legacy[0].text, "before upgrade");
        assert!(db.sync_page(0, 10, Some(5)).await.unwrap().0.is_empty());
    }

    #[tokio::test]
    async fn archive_backup_roundtrip_preserves_owner_dialog_and_attachment() {
        let source = memory_db().await;
        for (peer, text) in [
            (ArchivePeer::user(7, 42), "one"),
            (ArchivePeer::channel(7, 42), "two"),
            (ArchivePeer::channel(8, 42), "three"),
        ] {
            source.cache_message(peer, 9, 5, text, None, at(1)).await.unwrap();
            source.save_watched_media(peer, 9, "image/png", text.as_bytes()).await.unwrap();
            source.record_delete(peer.owner, peer.channel.then_some(peer.chat), 9).await.unwrap().unwrap();
        }
        let backup = crate::api::BackupPayload {
            events: source.fetch_all_events_for_backup().await.unwrap(),
            excluded_chats: vec![],
            media: source.fetch_all_media_for_backup().await.unwrap(),
        };
        let json = serde_json::to_value(&backup).unwrap();
        assert_eq!(json["events"][0]["owner_user_id"], 7);
        assert_eq!(json["events"][1]["dialog_id"], -42);
        let payload: crate::api::BackupPayload = serde_json::from_value(json).unwrap();
        let db = memory_db().await;
        assert_eq!(db.restore_backup(&payload.events, &[]).await.unwrap(), 3);
        assert_eq!(db.restore_backup(&payload.events, &[]).await.unwrap(), 0);
        assert_eq!(db.restore_backup_media(&payload.media).await.unwrap(), 3);
        assert_eq!(db.sync_page(0, 100, Some(7)).await.unwrap().0.len(), 2);
        assert_eq!(db.sync_page(0, 100, Some(8)).await.unwrap().0.len(), 1);
        assert!(db.sync_page(0, 100, Some(0)).await.unwrap().0.is_empty());
        for (owner, dialog, text) in [(7, 42, "one"), (7, -42, "two"), (8, -42, "three")] {
            assert_eq!(db.archived_media(owner, dialog, 9).await.unwrap().unwrap().1, text.as_bytes());
        }
        assert!(db.archived_media(8, 42, 9).await.unwrap().is_none());
        assert!(db.get_message_media(42, 9).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn legacy_backup_never_claims_an_owner_and_invalid_scope_rolls_back() {
        let raw = serde_json::json!({
            "events": [{
                "seq": 5, "chat_id": 88, "message_id": 7, "sender_id": 77, "text": "old",
                "kind": "deleted", "new_text": null, "vault_media": null,
                "message_date": at(0), "observed_at": at(1)
            }],
            "media": [{"chat_id":88,"message_id":7,"mime_type":"image/png","data_base64":"YWJj"}]
        });
        let mut payload: crate::api::BackupPayload = serde_json::from_value(raw).unwrap();
        let db = memory_db().await;
        let mut invalid = payload.events[0].clone();
        invalid.owner_user_id = 5;
        invalid.dialog_id = 99;
        payload.events.push(invalid);
        assert!(db.restore_backup(&payload.events, &[]).await.is_err());
        assert_eq!(db.count_archived().await.unwrap(), 0);
        payload.events.pop();
        assert_eq!(db.restore_backup(&payload.events, &[]).await.unwrap(), 1);
        assert_eq!(db.restore_backup_media(&payload.media).await.unwrap(), 1);
        assert_eq!(db.sync_page(0, 10, Some(0)).await.unwrap().0[0].text, "old");
        assert!(db.sync_page(0, 10, Some(5)).await.unwrap().0.is_empty());
        assert_eq!(db.get_message_media(88, 7).await.unwrap().unwrap().1, b"abc");
    }

    #[tokio::test]
    async fn failed_archive_insert_keeps_the_cached_message_for_retry() {
        let db = memory_db().await;
        db.cache_message(ArchivePeer::user(5, 6), 7, 6, "still here", None, at(2)).await.unwrap();
        sqlx::query("CREATE TRIGGER reject_insert BEFORE INSERT ON archived_events
            BEGIN SELECT RAISE(ABORT, 'test write failure'); END").execute(&db.pool).await.unwrap();
        assert!(db.record_delete(5, None, 7).await.is_err());
        assert!(db.record_edit(ArchivePeer::user(5, 6), 7, "lost").await.is_err());
        sqlx::query("DROP TRIGGER reject_insert").execute(&db.pool).await.unwrap();
        let event = db.record_delete(5, None, 7).await.unwrap().unwrap();
        assert_eq!(event.text, "still here");
    }

    #[tokio::test]
    async fn private_deletes_do_not_consume_a_channel_or_another_accounts_message() {
        let db = memory_db().await;
        for (peer, text) in [
            (ArchivePeer::user(11, 42), "user A"),
            (ArchivePeer::channel(11, 42), "channel"),
            (ArchivePeer::user(22, 42), "user B"),
        ] {
            db.cache_message(peer, 15, 42, text, None, at(1)).await.unwrap();
        }
        let a = db.record_delete(11, None, 15).await.unwrap().unwrap();
        assert_eq!(a.text, "user A");
        assert!(db.record_delete(11, None, 15).await.unwrap().is_none());
        let b = db.record_delete(22, None, 15).await.unwrap().unwrap();
        assert_eq!(b.text, "user B");
        let c = db.record_delete(11, Some(42), 15).await.unwrap().unwrap();
        assert_eq!(c.text, "channel");
        assert_eq!(c.chat_id, 42, "legacy clients keep the raw peer id");
        let (first, more) = db.sync_page(0, 1, Some(11)).await.unwrap();
        assert!(more);
        assert_eq!(first, vec![a.clone()]);
        let (last, more) = db.sync_page(a.seq, 1, Some(11)).await.unwrap();
        assert!(!more);
        assert_eq!(last[0].chat_id, -42);
        assert_eq!(last[0].seq, c.seq);
        assert_eq!(db.sync_page(0, 10, Some(22)).await.unwrap().0, vec![b]);
        assert_eq!(db.fetch_since(0, 10).await.unwrap().0.len(), 3);
    }

    #[tokio::test]
    async fn archive_scope_migration_is_repeatable_and_keeps_unassigned_history_separate() {
        let db = memory_db().await;
        db.insert_pushed_event(&pushed(15, 29, MessageEventKind::Deleted, "old")).await.unwrap();
        db.migrate_archive_scope().await.unwrap();
        assert!(db.sync_page(0, 10, Some(11)).await.unwrap().0.is_empty());
        assert_eq!(db.sync_page(0, 10, Some(0)).await.unwrap().0[0].text, "old");
        let peer = ArchivePeer::group(11, 15);
        db.cache_message(peer, 29, 100, "v1", None, at(1)).await.unwrap();
        assert!(db.record_edit(ArchivePeer::user(11, 15), 29, "wrong").await.unwrap().is_none());
        db.record_edit(peer, 29, "v2").await.unwrap().unwrap();
        db.record_delete(11, None, 29).await.unwrap().unwrap();
        let scoped = db.sync_page(0, 10, Some(11)).await.unwrap().0;
        assert_eq!(scoped.len(), 2);
        assert!(scoped.iter().all(|e| e.chat_id == -15));
        assert_eq!(scoped[0].text, "v1");
        assert_eq!(scoped[1].text, "v2");
        assert_eq!(db.sync_page(0, 10, Some(0)).await.unwrap().0.len(), 1);
    }

    #[tokio::test]
    async fn ambiguous_nonchannel_updates_never_guess_a_dialog() {
        let db = memory_db().await;
        for id in [42, 43] {
            db.cache_message(ArchivePeer::user(3, id), 10, id, "cached", None, at(2)).await.unwrap();
        }
        assert!(db.record_delete(3, None, 10).await.unwrap().is_none());
        assert_eq!(db.count_archived().await.unwrap(), 0);
        db.purge_chat_events(42).await.unwrap();
        assert_eq!(db.record_delete(3, None, 10).await.unwrap().unwrap().chat_id, 43);
    }

    #[tokio::test]
    async fn media_requires_a_matching_owner_and_signed_dialog_for_a_deleted_event() {
        let db = memory_db().await;
        for (peer, bytes) in [
            (ArchivePeer::user(7, 42), "A"),
            (ArchivePeer::user(8, 42), "B"),
            (ArchivePeer::channel(7, 42), "C"),
        ] {
            db.cache_message(peer, 8, 101, "photo", None, at(1)).await.unwrap();
            db.save_watched_media(peer, 8, "image/jpeg", bytes.as_bytes()).await.unwrap();
        }
        assert!(db.archived_media(7, 42, 8).await.unwrap().is_none());
        for (owner, channel, dialog, bytes) in [
            (7, None, 42, "A"), (8, None, 42, "B"), (7, Some(42), -42, "C")
        ] {
            db.record_delete(owner, channel, 8).await.unwrap().unwrap();
            assert_eq!(db.archived_media(owner, dialog, 8).await.unwrap().unwrap().1, bytes.as_bytes());
        }
        assert!(db.archived_media(8, -42, 8).await.unwrap().is_none());
        assert!(db.archived_media(101, 42, 8).await.unwrap().is_none());
        db.purge_chat_events(42).await.unwrap();
        assert!(db.archived_media(7, -42, 8).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn cached_message_delete_archives_text_and_vault_media() {
        let db = memory_db().await;
        let media = VaultMediaRef {
            vault_chat_id: -1009,
            vault_message_id: 12,
            media_kind: "voice".to_string(),
            file_name: Some("audio.ogg".to_string()),
        };
        db.cache_message(ArchivePeer::channel(10, 100123), 42, 777, "burn after reading", Some(&media), at(5))
            .await
            .unwrap();

        let event = db
            .record_delete(10, Some(100123), 42)
            .await
            .unwrap()
            .expect("cached message should be archived on delete");

        assert_eq!(event.kind, MessageEventKind::Deleted);
        assert_eq!(event.chat_id, 100123);
        assert_eq!(db.sync_page(0, 10, Some(10)).await.unwrap().0[0].chat_id, -100123);
        assert_eq!(event.message_id, 42);
        assert_eq!(event.sender_id, 777);
        assert_eq!(event.text, "burn after reading");
        assert_eq!(event.new_text, None);
        assert_eq!(event.message_date, at(5));
        assert!(event.seq > 0);
        assert_eq!(
            event.vault_media.as_ref().map(|v| v.file_name.as_deref()),
            Some(Some("audio.ogg"))
        );

        let (events, has_more) = db.fetch_since(0, 10).await.unwrap();
        assert!(!has_more);
        assert_eq!(events, vec![event]);
        assert_eq!(db.count_archived().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn record_delete_without_cached_message_archives_nothing() {
        let db = memory_db().await;

        assert!(db.record_delete(10, Some(1), 999).await.unwrap().is_none());
        assert!(db.record_delete(10, None, 999).await.unwrap().is_none());
        assert_eq!(db.count_archived().await.unwrap(), 0);

        db.cache_message(ArchivePeer::user(10, 7), 3, 8, "known", None, at(1))
            .await
            .unwrap();
        let event = db
            .record_delete(10, None, 3)
            .await
            .unwrap()
            .expect("chat id should be resolved from cache");
        assert_eq!(event.chat_id, 7);
        assert_eq!(event.text, "known");
    }

    #[tokio::test]
    async fn record_edit_skips_noops_and_updates_cache() {
        let db = memory_db().await;

        assert!(db.record_edit(ArchivePeer::user(10, 5), 1, "revised").await.unwrap().is_none());

        db.cache_message(ArchivePeer::user(10, 5), 1, 9, "original", None, at(2))
            .await
            .unwrap();
        assert!(db
            .record_edit(ArchivePeer::user(10, 5), 1, "original")
            .await
            .unwrap()
            .is_none());

        let event = db
            .record_edit(ArchivePeer::user(10, 5), 1, "revised")
            .await
            .unwrap()
            .expect("changed text should produce an event");
        assert_eq!(event.kind, MessageEventKind::Edited);
        assert_eq!(event.text, "original");
        assert_eq!(event.new_text.as_deref(), Some("revised"));
        assert_eq!(event.sender_id, 9);
        assert_eq!(db.count_archived().await.unwrap(), 1);

        let deleted = db
            .record_delete(10, None, 1)
            .await
            .unwrap()
            .expect("message still cached");
        assert_eq!(deleted.text, "revised");
    }

    #[tokio::test]
    async fn insert_pushed_event_is_idempotent_per_payload() {
        let db = memory_db().await;
        let item = pushed(-1001, 10, MessageEventKind::Deleted, "gone");

        let first = db
            .insert_pushed_event(&item)
            .await
            .unwrap()
            .expect("first insert");
        assert_eq!(first.kind, MessageEventKind::Deleted);
        assert_eq!(first.text, "gone");

        assert!(db.insert_pushed_event(&item).await.unwrap().is_none());
        assert_eq!(db.count_archived().await.unwrap(), 1);

        assert!(db
            .insert_pushed_event(&pushed(-1001, 10, MessageEventKind::Edited, "gone"))
            .await
            .unwrap()
            .is_some());
        assert_eq!(db.count_archived().await.unwrap(), 2);

        assert!(db
            .insert_pushed_event(&pushed(-1001, 10, MessageEventKind::Deleted, "other"))
            .await
            .unwrap()
            .is_some());
        assert_eq!(db.count_archived().await.unwrap(), 3);

        assert!(db
            .insert_pushed_event(&pushed(-1002, 10, MessageEventKind::Deleted, "gone"))
            .await
            .unwrap()
            .is_some());
        assert_eq!(db.count_archived().await.unwrap(), 4);
    }

    #[tokio::test]
    async fn fetch_since_paginates_in_sequence_order() {
        let db = memory_db().await;
        for message_id in 0..5 {
            db.insert_pushed_event(&pushed(-100, message_id, MessageEventKind::Deleted, &format!("msg-{message_id}")))
                .await
                .unwrap()
                .expect("insert event");
        }

        let (page1, more1) = db.fetch_since(0, 2).await.unwrap();
        assert_eq!(page1.len(), 2);
        assert!(more1);
        assert!(page1[0].seq < page1[1].seq);
        assert_eq!(page1[0].text, "msg-0");
        assert_eq!(page1[1].text, "msg-1");

        let (page2, more2) = db.fetch_since(page1[1].seq, 2).await.unwrap();
        assert_eq!(page2.len(), 2);
        assert!(more2);
        assert!(page2[0].seq > page1[1].seq);
        assert_eq!(page2[0].text, "msg-2");
        assert_eq!(page2[1].text, "msg-3");

        let (page3, more3) = db.fetch_since(page2[1].seq, 2).await.unwrap();
        assert_eq!(page3.len(), 1);
        assert!(!more3);
        assert_eq!(page3[0].text, "msg-4");

        let (empty, more4) = db.fetch_since(page3[0].seq, 2).await.unwrap();
        assert!(empty.is_empty());
        assert!(!more4);

        let (exact, exact_more) = db.fetch_since(0, 5).await.unwrap();
        assert_eq!(exact.len(), 5);
        assert!(!exact_more);

        let seqs: Vec<i64> = exact.iter().map(|e| e.seq).collect();
        let mut sorted = seqs.clone();
        sorted.sort_unstable();
        assert_eq!(seqs, sorted);
    }

    #[tokio::test]
    async fn kv_store_roundtrips_and_overwrites() {
        let db = memory_db().await;

        assert_eq!(db.get_kv("missing").await.unwrap(), None);

        db.set_kv("device", "pc").await.unwrap();
        db.set_kv("device", "phone").await.unwrap();
        assert_eq!(db.get_kv("device").await.unwrap().as_deref(), Some("phone"));
        assert_eq!(db.get_kv("other").await.unwrap(), None);
    }

    #[tokio::test]
    async fn auto_reply_claim_prevents_double_send_and_releases_on_error() {
        let db = memory_db().await;
        let one_shot_id = db
            .create_auto_reply_rule(42, "Test", "hi", "hello", true, false, 4, true, 0)
            .await
            .unwrap();
        assert!(db.try_claim_auto_reply(one_shot_id, true, 1000).await.unwrap());
        assert!(!db.try_claim_auto_reply(one_shot_id, true, 1001).await.unwrap());

        db.release_auto_reply_claim(one_shot_id, true, 0, 1000).await.unwrap();
        assert!(db.try_claim_auto_reply(one_shot_id, true, 1002).await.unwrap());

        let repeat_id = db
            .create_auto_reply_rule(42, "Repeat", "", "ok", false, false, 4, true, 0)
            .await
            .unwrap();
        assert!(db.try_claim_auto_reply(repeat_id, false, 1000).await.unwrap());
        assert!(!db.try_claim_auto_reply(repeat_id, false, 1030).await.unwrap());
        assert!(db.try_claim_auto_reply(repeat_id, false, 1060).await.unwrap());
    }

    #[test]
    fn rewrite_placeholders_converts_positional_and_anonymous_params() {
        assert_eq!(
            rewrite_placeholders(true, "SELECT * FROM t WHERE a = ?1 AND b = ?2 AND c = '?'"),
            "SELECT * FROM t WHERE a = $1 AND b = $2 AND c = '?'"
        );
        assert_eq!(
            rewrite_placeholders(true, "INSERT INTO t VALUES (?, ?)"),
            "INSERT INTO t VALUES ($1, $2)"
        );
        assert_eq!(
            rewrite_placeholders(false, "SELECT * FROM t WHERE a = ?1"),
            "SELECT * FROM t WHERE a = ?1"
        );
    }
}
