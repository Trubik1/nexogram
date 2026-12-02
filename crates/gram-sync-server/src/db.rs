use anyhow::Result;
use chrono::{DateTime, Utc};
use gram_protocol::{ArchivedMessageEvent, MessageEventKind, PushEventItem, VaultMediaRef};
use sqlx::{sqlite::SqlitePoolOptions, Row, SqlitePool};

#[derive(Clone)]
pub struct SyncDb {
    pool: SqlitePool,
}

impl SyncDb {
    pub async fn connect(database_url: &str) -> Result<Self> {
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect(database_url)
            .await?;

        let db = Self { pool };
        db.migrate().await?;
        Ok(db)
    }

    async fn migrate(&self) -> Result<()> {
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

        Ok(())
    }

    pub async fn cache_message(
        &self,
        chat_id: i64,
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

        sqlx::query(
            r#"
            INSERT INTO cached_messages (
                chat_id, message_id, sender_id, text,
                vault_chat_id, vault_message_id, media_kind, file_name, message_date
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(chat_id, message_id) DO UPDATE SET
                text = excluded.text,
                vault_chat_id = COALESCE(excluded.vault_chat_id, cached_messages.vault_chat_id),
                vault_message_id = COALESCE(excluded.vault_message_id, cached_messages.vault_message_id),
                media_kind = COALESCE(excluded.media_kind, cached_messages.media_kind),
                file_name = COALESCE(excluded.file_name, cached_messages.file_name);
            "#,
        )
        .bind(chat_id)
        .bind(message_id)
        .bind(sender_id)
        .bind(text)
        .bind(v_chat)
        .bind(v_msg)
        .bind(v_kind)
        .bind(v_name)
        .bind(message_date.to_rfc3339())
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn record_edit(
        &self,
        chat_id: i64,
        message_id: i32,
        new_text: &str,
    ) -> Result<Option<ArchivedMessageEvent>> {
        let existing = sqlx::query(
            "SELECT sender_id, text, message_date FROM cached_messages WHERE chat_id = ?1 AND message_id = ?2",
        )
        .bind(chat_id)
        .bind(message_id)
        .fetch_optional(&self.pool)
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

        sqlx::query("UPDATE cached_messages SET text = ?1 WHERE chat_id = ?2 AND message_id = ?3")
            .bind(new_text)
            .bind(chat_id)
            .bind(message_id)
            .execute(&self.pool)
            .await?;

        let observed_at = Utc::now();
        let res = sqlx::query(
            r#"
            INSERT INTO archived_events (
                chat_id, message_id, sender_id, kind, text, new_text, message_date, observed_at
            ) VALUES (?1, ?2, ?3, 'edited', ?4, ?5, ?6, ?7)
            "#,
        )
        .bind(chat_id)
        .bind(message_id)
        .bind(sender_id)
        .bind(&old_text)
        .bind(new_text)
        .bind(message_date.to_rfc3339())
        .bind(observed_at.to_rfc3339())
        .execute(&self.pool)
        .await?;

        Ok(Some(ArchivedMessageEvent {
            seq: res.last_insert_rowid(),
            chat_id,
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
        chat_id: Option<i64>,
        message_id: i32,
        vault_media: Option<VaultMediaRef>,
    ) -> Result<Option<ArchivedMessageEvent>> {
        let row = match chat_id {
            Some(cid) => {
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
                    "SELECT chat_id, sender_id, text, vault_chat_id, vault_message_id, media_kind, file_name, message_date FROM cached_messages WHERE chat_id = ?1 AND message_id = ?2",
                )
                .bind(cid)
                .bind(message_id)
                .fetch_optional(&self.pool)
                .await?
            }
            None => {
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
                    "SELECT chat_id, sender_id, text, vault_chat_id, vault_message_id, media_kind, file_name, message_date FROM cached_messages WHERE message_id = ?1 LIMIT 1",
                )
                .bind(message_id)
                .fetch_optional(&self.pool)
                .await?
            }
        };

        let Some(row) = row else {
            return Ok(None);
        };

        let resolved_chat_id: i64 = row.get("chat_id");
        let sender_id: i64 = row.get("sender_id");
        let text: String = row.get("text");
        let message_date_str: String = row.get("message_date");
        let message_date = DateTime::parse_from_rfc3339(&message_date_str)?.with_timezone(&Utc);
        let observed_at = Utc::now();

        let cached_vault = match (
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
        let vault_media = vault_media.or(cached_vault);

        let (v_chat, v_msg, v_kind, v_name) = match &vault_media {
            Some(v) => (
                Some(v.vault_chat_id),
                Some(v.vault_message_id),
                Some(v.media_kind.clone()),
                v.file_name.clone(),
            ),
            None => (None, None, None, None),
        };

        let res = sqlx::query(
            r#"
            INSERT INTO archived_events (
                chat_id, message_id, sender_id, kind, text,
                vault_chat_id, vault_message_id, media_kind, file_name,
                message_date, observed_at
            ) VALUES (?1, ?2, ?3, 'deleted', ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            "#,
        )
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
        .execute(&self.pool)
        .await?;

        Ok(Some(ArchivedMessageEvent {
            seq: res.last_insert_rowid(),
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
        let rows = sqlx::query(
            r#"
            SELECT seq, chat_id, message_id, sender_id, kind, text, new_text,
                   vault_chat_id, vault_message_id, media_kind, file_name,
                   message_date, observed_at
            FROM archived_events
            WHERE seq > ?1
            ORDER BY seq ASC
            LIMIT ?2
            "#,
        )
        .bind(since_seq)
        .bind(limit + 1)
        .fetch_all(&self.pool)
        .await?;

        let has_more = rows.len() as i64 > limit;
        let mut events = Vec::with_capacity(rows.len().min(limit as usize));

        for row in rows.into_iter().take(limit as usize) {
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

        Ok((events, has_more))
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

        let existing = sqlx::query(
            r#"
            SELECT seq FROM archived_events
            WHERE chat_id = ?1 AND message_id = ?2 AND kind = ?3 AND text = ?4
            LIMIT 1
            "#,
        )
        .bind(item.chat_id)
        .bind(item.message_id)
        .bind(kind_str)
        .bind(&item.text)
        .fetch_optional(&self.pool)
        .await?;

        if existing.is_some() {
            return Ok(None);
        }

        let observed_at = Utc::now();
        let res = sqlx::query(
            r#"
            INSERT INTO archived_events (
                chat_id, message_id, sender_id, kind, text, new_text, message_date, observed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
        )
        .bind(item.chat_id)
        .bind(item.message_id)
        .bind(item.sender_id)
        .bind(kind_str)
        .bind(&item.text)
        .bind(&item.new_text)
        .bind(item.message_date.to_rfc3339())
        .bind(observed_at.to_rfc3339())
        .execute(&self.pool)
        .await?;

        Ok(Some(ArchivedMessageEvent {
            seq: res.last_insert_rowid(),
            chat_id: item.chat_id,
            message_id: item.message_id,
            sender_id: item.sender_id,
            kind: item.kind,
            text: item.text.clone(),
            new_text: item.new_text.clone(),
            vault_media: None,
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
        let res = sqlx::query(
            "INSERT INTO scheduled_online_tasks (execute_at_unix, duration_sec, label, status) VALUES (?1, ?2, ?3, 'pending')",
        )
        .bind(execute_at_unix)
        .bind(dur)
        .bind(label)
        .execute(&self.pool)
        .await?;

        Ok(ScheduledOnlineTask {
            id: res.last_insert_rowid(),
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
        let res = sqlx::query("DELETE FROM scheduled_online_tasks WHERE id = ?1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn claim_due_online_tasks(&self, now_unix: i64) -> Result<Vec<ScheduledOnlineTask>> {
        let rows = sqlx::query(
            "SELECT id, execute_at_unix, duration_sec, label, status FROM scheduled_online_tasks WHERE status = 'pending' AND execute_at_unix <= ?1 ORDER BY execute_at_unix ASC",
        )
        .bind(now_unix)
        .fetch_all(&self.pool)
        .await?;

        let mut tasks = Vec::with_capacity(rows.len());
        for r in rows {
            let id: i64 = r.get("id");
            sqlx::query("UPDATE scheduled_online_tasks SET status = 'done' WHERE id = ?1")
                .bind(id)
                .execute(&self.pool)
                .await?;
            tasks.push(ScheduledOnlineTask {
                id,
                execute_at_unix: r.get("execute_at_unix"),
                duration_sec: r.get("duration_sec"),
                label: r.get("label"),
                status: "done".to_string(),
            });
        }
        Ok(tasks)
    }

    pub async fn add_tracked_user(&self, user_id: i64, label: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO tracked_users (user_id, label) VALUES (?1, ?2) ON CONFLICT(user_id) DO UPDATE SET label = excluded.label",
        )
        .bind(user_id)
        .bind(label)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn remove_tracked_user(&self, user_id: i64) -> Result<bool> {
        let res = sqlx::query("DELETE FROM tracked_users WHERE user_id = ?1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn is_user_tracked(&self, user_id: i64) -> Result<bool> {
        let row = sqlx::query("SELECT 1 FROM tracked_users WHERE user_id = ?1 LIMIT 1")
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
        let res = sqlx::query(
            "INSERT INTO user_status_events (user_id, status, observed_at_unix) VALUES (?1, ?2, ?3)",
        )
        .bind(user_id)
        .bind(status)
        .bind(observed_at_unix)
        .execute(&self.pool)
        .await?;
        Ok(UserStatusEvent {
            id: res.last_insert_rowid(),
            user_id,
            status: status.to_string(),
            observed_at_unix,
        })
    }

    pub async fn list_user_status_events(
        &self,
        user_id: Option<i64>,
        limit: i64,
    ) -> Result<Vec<UserStatusEvent>> {
        let lim = limit.clamp(1, 200);
        let rows = if let Some(uid) = user_id {
            sqlx::query(
                "SELECT id, user_id, status, observed_at_unix FROM user_status_events WHERE user_id = ?1 ORDER BY id DESC LIMIT ?2",
            )
            .bind(uid)
            .bind(lim)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT id, user_id, status, observed_at_unix FROM user_status_events ORDER BY id DESC LIMIT ?1",
            )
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
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TrackedUser {
    pub user_id: i64,
    pub label: String,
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
