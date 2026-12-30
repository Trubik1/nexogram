use super::SyncDb;
use anyhow::Result;
use sqlx::Row;

/// The watcher's Telegram user, the raw peer used by desktop, and the signed Android dialog.
/// Private chats and basic groups share an id space for message ids. Channels do not.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ArchivePeer {
    pub owner: i64,
    pub chat: i64,
    pub dialog: i64,
    pub channel: bool,
}

impl ArchivePeer {
    pub fn user(owner: i64, chat: i64) -> Self {
        Self {
            owner,
            chat,
            dialog: chat,
            channel: false,
        }
    }

    pub fn group(owner: i64, chat: i64) -> Self {
        Self {
            owner,
            chat,
            dialog: -chat,
            channel: false,
        }
    }

    pub fn channel(owner: i64, chat: i64) -> Self {
        Self {
            owner,
            chat,
            dialog: -chat,
            channel: true,
        }
    }
}

impl SyncDb {
    /// Old rows have no reliable owner. They stay in the legacy stream and are never assigned
    /// to the first Telegram account to connect after the upgrade.
    pub(super) async fn migrate_archive_scope(&self) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for column in ["owner_user_id", "dialog_id"] {
            if self.is_postgres {
                sqlx::query(&format!("ALTER TABLE archived_events ADD COLUMN IF NOT EXISTS {column} BIGINT NOT NULL DEFAULT 0"))
                    .execute(&mut *tx).await?;
            } else {
                let info = sqlx::query("PRAGMA table_info(archived_events)")
                    .fetch_all(&mut *tx)
                    .await?;
                if !info.iter().any(|r| r.get::<String, _>("name") == column) {
                    sqlx::query(&format!("ALTER TABLE archived_events ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"))
                        .execute(&mut *tx).await?;
                }
            }
        }
        let blob = if self.is_postgres { "BYTEA" } else { "BLOB" };
        for ddl in [
            "CREATE INDEX IF NOT EXISTS idx_archive_owner_seq ON archived_events(owner_user_id, seq)",
            "CREATE INDEX IF NOT EXISTS idx_archive_owner_mid ON archived_events(owner_user_id, dialog_id, message_id, kind)",
            "CREATE TABLE IF NOT EXISTS watched_messages (
                owner_user_id BIGINT NOT NULL, chat_id BIGINT NOT NULL, dialog_id BIGINT NOT NULL,
                is_channel INTEGER NOT NULL, message_id INTEGER NOT NULL, sender_id BIGINT NOT NULL,
                text TEXT NOT NULL, vault_chat_id BIGINT, vault_message_id INTEGER, media_kind TEXT,
                file_name TEXT, message_date TEXT NOT NULL,
                PRIMARY KEY(owner_user_id, dialog_id, message_id))",
            "CREATE INDEX IF NOT EXISTS idx_watch_delete ON watched_messages(owner_user_id, message_id, is_channel)",
            "CREATE INDEX IF NOT EXISTS idx_watch_chat ON watched_messages(chat_id)",
            &format!("CREATE TABLE IF NOT EXISTS watched_media (
                owner_user_id BIGINT NOT NULL, chat_id BIGINT NOT NULL, dialog_id BIGINT NOT NULL,
                message_id INTEGER NOT NULL, mime_type TEXT NOT NULL, media_blob {blob} NOT NULL,
                created_at BIGINT NOT NULL, PRIMARY KEY(owner_user_id, dialog_id, message_id))"),
            "CREATE INDEX IF NOT EXISTS idx_watch_media_chat ON watched_media(chat_id, message_id)",
        ] {
            sqlx::query(ddl).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn save_watched_media(
        &self,
        peer: ArchivePeer,
        mid: i32,
        mime: &str,
        data: &[u8],
    ) -> Result<()> {
        let sql = self.sql("INSERT INTO watched_media
            (owner_user_id, chat_id, dialog_id, message_id, mime_type, media_blob, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(owner_user_id, dialog_id, message_id) DO UPDATE SET
            mime_type=excluded.mime_type, media_blob=excluded.media_blob, created_at=excluded.created_at");
        sqlx::query(&sql)
            .bind(peer.owner)
            .bind(peer.chat)
            .bind(peer.dialog)
            .bind(mid)
            .bind(mime)
            .bind(data)
            .bind(chrono::Utc::now().timestamp_millis())
            .execute(&self.pool)
            .await?;

        // Limit pending media separately for every owner. Archived media is retained.
        let skip = if self.is_postgres {
            "OFFSET 150"
        } else {
            "LIMIT -1 OFFSET 150"
        };
        let sql = self.sql(&format!(
            "DELETE FROM watched_media WHERE owner_user_id = ?1 AND (dialog_id, message_id) IN (
                SELECT m.dialog_id, m.message_id FROM watched_media m
                WHERE m.owner_user_id = ?1 AND NOT EXISTS (
                    SELECT 1 FROM archived_events e WHERE e.owner_user_id = m.owner_user_id
                    AND e.dialog_id = m.dialog_id AND e.message_id = m.message_id AND e.kind = 'deleted'
                ) ORDER BY created_at DESC, dialog_id, message_id {skip})"
        ));
        sqlx::query(&sql)
            .bind(peer.owner)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub(crate) async fn archived_media(
        &self,
        owner: i64,
        dialog: i64,
        mid: i32,
    ) -> Result<Option<(String, Vec<u8>)>> {
        let sql = self.sql(
            "SELECT m.mime_type, m.media_blob FROM watched_media m
            INNER JOIN archived_events e ON e.owner_user_id = m.owner_user_id
                AND e.dialog_id = m.dialog_id AND e.message_id = m.message_id AND e.kind = 'deleted'
            WHERE m.owner_user_id = ?1 AND m.dialog_id = ?2 AND m.message_id = ?3 LIMIT 1",
        );
        let row = sqlx::query(&sql)
            .bind(owner)
            .bind(dialog)
            .bind(mid)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| (r.get("mime_type"), r.get("media_blob"))))
    }
}
