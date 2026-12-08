//! `SQLite` persistence for audit events, downstream action tracking, cursors,
//! shortfall tracking, and stale-balance flags.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{domain::StaleAccount, error::Error};

const SCHEMA_VERSION: i32 = 4;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PushNotification {
    pub seq: i64,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dedup_key: Option<String>,
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub payload_json: Value,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GmailCursor {
    pub mailbox: String,
    pub uidvalidity: u32,
    pub last_uid: u32,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GmailServiceCursor {
    pub mailbox: String,
    pub uidvalidity: u32,
    pub last_uid: u32,
    pub completed: bool,
    pub scanned_messages: usize,
    pub registered: usize,
    pub skipped_duplicate: usize,
    pub failed: usize,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy)]
pub struct GmailServiceCursorUpdate<'a> {
    pub mailbox: &'a str,
    pub uidvalidity: u32,
    pub last_uid: u32,
    pub completed: bool,
    pub scanned_messages: usize,
    pub registered: usize,
    pub skipped_duplicate: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredGmailMessage {
    pub id: i64,
    pub message_id: String,
    pub mailbox: String,
    pub uidvalidity: u32,
    pub uid: u32,
    pub from_address: String,
    pub from_domain: String,
    pub subject: String,
    pub received_at: String,
    pub body_text: String,
    pub attachments_json: Value,
    pub classification_kind: String,
    pub classification_source: String,
    pub classification_json: Value,
    pub event_id: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct NewGmailMessageRecord<'a> {
    pub message_id: &'a str,
    pub mailbox: &'a str,
    pub uidvalidity: u32,
    pub uid: u32,
    pub from_address: &'a str,
    pub from_domain: &'a str,
    pub subject: &'a str,
    pub received_at: &'a str,
    pub body_text: &'a str,
    pub attachments_json: &'a Value,
    pub classification_kind: &'a str,
    pub classification_source: &'a str,
    pub classification_json: &'a Value,
    pub event_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestEvent {
    pub id: i64,
    pub event_type: String,
    pub source: String,
    pub dedup_key: Option<String>,
    pub summary: String,
    pub payload_json: Value,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventAction {
    pub id: i64,
    pub event_id: i64,
    pub action_key: String,
    pub target_service: String,
    pub action_type: String,
    pub request_json: Value,
    pub status: String,
    pub remote_id: Option<String>,
    pub response_json: Option<Value>,
    pub error_message: Option<String>,
    pub attempts: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventWithActions {
    #[serde(flatten)]
    pub event: IngestEvent,
    pub actions: Vec<EventAction>,
}

pub struct Store {
    conn: Mutex<Connection>,
    path: PathBuf,
}

fn now_iso() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
}

impl Store {
    /// Opens or creates the `SQLite` database with WAL mode, `0600` permissions, and migrations.
    ///
    /// # Errors
    /// Returns an error if the directory/file cannot be opened or migration fails.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| Error::Db(format!("failed to create db dir: {e}")))?;
        }
        let conn = Connection::open(&path)?;
        configure_connection(&conn)?;
        migrate(&conn)?;
        enforce_permissions(&path)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path,
        })
    }

    /// Opens an in-memory database for fast unit tests.
    ///
    /// # Errors
    /// Returns an error if schema initialization fails.
    pub fn open_in_memory() -> Result<Self, Error> {
        let conn = Connection::open_in_memory()?;
        configure_connection(&conn)?;
        migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: PathBuf::from(":memory:"),
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Creates a new audit event record.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn create_event(
        &self,
        event_type: &str,
        source: &str,
        dedup_key: Option<&str>,
        summary: &str,
        payload: &Value,
        status: &str,
    ) -> Result<i64, Error> {
        let now = now_iso();
        let payload_str = serde_json::to_string(payload)
            .map_err(|e| Error::Internal(format!("serialize event payload: {e}")))?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO ingest_events
             (event_type, source, dedup_key, summary, payload_json, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                event_type,
                source,
                dedup_key,
                summary,
                payload_str,
                status,
                now,
                now
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Updates an event's status and summary.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn update_event_status(
        &self,
        event_id: i64,
        status: &str,
        summary: Option<&str>,
    ) -> Result<(), Error> {
        let now = now_iso();
        let conn = self.lock();
        if let Some(text) = summary {
            conn.execute(
                "UPDATE ingest_events SET status = ?1, summary = ?2, updated_at = ?3 WHERE id = ?4",
                params![status, text, now, event_id],
            )?;
        } else {
            conn.execute(
                "UPDATE ingest_events SET status = ?1, updated_at = ?2 WHERE id = ?3",
                params![status, now, event_id],
            )?;
        }
        Ok(())
    }

    /// Updates an event's JSON payload.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn update_event_payload(&self, event_id: i64, payload: &Value) -> Result<(), Error> {
        let now = now_iso();
        let payload_str = serde_json::to_string(payload)
            .map_err(|e| Error::Internal(format!("serialize event payload: {e}")))?;
        let conn = self.lock();
        conn.execute(
            "UPDATE ingest_events SET payload_json = ?1, updated_at = ?2 WHERE id = ?3",
            params![payload_str, now, event_id],
        )?;
        Ok(())
    }

    /// Records a downstream action (pending, succeeded, or failed) for an event.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn upsert_action(
        &self,
        event_id: i64,
        action_key: &str,
        target_service: &str,
        action_type: &str,
        request_json: &Value,
    ) -> Result<i64, Error> {
        let now = now_iso();
        let req_str = serde_json::to_string(request_json)
            .map_err(|e| Error::Internal(format!("serialize action request: {e}")))?;
        let conn = self.lock();
        if let Some(existing_id) = conn
            .query_row(
                "SELECT id FROM event_actions WHERE event_id = ?1 AND action_key = ?2",
                params![event_id, action_key],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
        {
            return Ok(existing_id);
        }
        conn.execute(
            "INSERT INTO event_actions
             (event_id, action_key, target_service, action_type, request_json, status, attempts, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', 0, ?6, ?7)",
            params![event_id, action_key, target_service, action_type, req_str, now, now],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Marks an action as succeeded and records its remote ID and response JSON.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn mark_action_succeeded(
        &self,
        action_id: i64,
        remote_id: Option<&str>,
        response_json: Option<&Value>,
    ) -> Result<(), Error> {
        let now = now_iso();
        let resp_str = response_json
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("serialize action response: {e}")))?;
        let conn = self.lock();
        conn.execute(
            "UPDATE event_actions
             SET status = 'succeeded', remote_id = ?1, response_json = ?2, error_message = NULL,
                 attempts = attempts + 1, updated_at = ?3
             WHERE id = ?4",
            params![remote_id, resp_str, now, action_id],
        )?;
        Ok(())
    }

    /// Marks an action as failed with an error message.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn mark_action_failed(&self, action_id: i64, error_message: &str) -> Result<(), Error> {
        let now = now_iso();
        let conn = self.lock();
        conn.execute(
            "UPDATE event_actions
             SET status = 'failed', error_message = ?1, attempts = attempts + 1, updated_at = ?2
             WHERE id = ?3",
            params![error_message, now, action_id],
        )?;
        Ok(())
    }

    /// Fetches a single event with all its actions.
    ///
    /// # Errors
    /// Returns `Error::NotFound` if missing.
    pub fn get_event(&self, event_id: i64) -> Result<EventWithActions, Error> {
        let conn = self.lock();
        let event = conn
            .query_row(
                "SELECT id, event_type, source, dedup_key, summary, payload_json, status, created_at, updated_at
                 FROM ingest_events WHERE id = ?1",
                params![event_id],
                row_to_event,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("event {event_id} not found")))?;
        let actions = load_actions(&conn, event.id)?;
        Ok(EventWithActions { event, actions })
    }

    /// Lists recent events (newest first) along with their actions.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn list_events(
        &self,
        limit: i64,
        status_filter: Option<&str>,
    ) -> Result<Vec<EventWithActions>, Error> {
        let conn = self.lock();
        let limit = limit.clamp(1, 200);
        let events: Vec<IngestEvent> = if let Some(status) = status_filter.filter(|s| !s.is_empty())
        {
            let mut stmt = conn.prepare(
                "SELECT id, event_type, source, dedup_key, summary, payload_json, status, created_at, updated_at
                 FROM ingest_events WHERE status = ?1 ORDER BY id DESC LIMIT ?2",
            )?;
            stmt.query_map(params![status, limit], row_to_event)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, event_type, source, dedup_key, summary, payload_json, status, created_at, updated_at
                 FROM ingest_events ORDER BY id DESC LIMIT ?1",
            )?;
            stmt.query_map(params![limit], row_to_event)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };

        let mut out = Vec::with_capacity(events.len());
        for event in events {
            let actions = load_actions(&conn, event.id)?;
            out.push(EventWithActions { event, actions });
        }
        Ok(out)
    }

    /// Gets a persisted key from `sync_state`.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn get_sync_state(&self, key: &str) -> Result<Option<String>, Error> {
        let conn = self.lock();
        let val = conn
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                params![key],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(val)
    }

    /// Upserts a persisted key into `sync_state`.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn set_sync_state(&self, key: &str, value: &str) -> Result<(), Error> {
        let now = now_iso();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, now],
        )?;
        Ok(())
    }

    /// Lists currently open (unresolved) tracked shortfall keys.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn list_open_shortfall_keys(&self) -> Result<Vec<String>, Error> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT shortfall_key FROM tracked_shortfalls WHERE resolved_at IS NULL ORDER BY shortfall_key",
        )?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Upserts an active shortfall tracking record.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn upsert_tracked_shortfall(
        &self,
        shortfall_key: &str,
        todo_id: Option<&str>,
        account_name: &str,
        amount_yen: i64,
        deadline_at: &str,
    ) -> Result<(), Error> {
        let now = now_iso();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO tracked_shortfalls
             (shortfall_key, todo_id, account_name, amount_yen, deadline_at, resolved_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)
             ON CONFLICT(shortfall_key) DO UPDATE SET
               todo_id = COALESCE(excluded.todo_id, tracked_shortfalls.todo_id),
               account_name = excluded.account_name,
               amount_yen = excluded.amount_yen,
               deadline_at = excluded.deadline_at,
               resolved_at = NULL,
               updated_at = excluded.updated_at",
            params![shortfall_key, todo_id, account_name, amount_yen, deadline_at, now],
        )?;
        Ok(())
    }

    /// Marks a tracked shortfall as resolved.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn mark_shortfall_resolved(&self, shortfall_key: &str) -> Result<(), Error> {
        let now = now_iso();
        let conn = self.lock();
        conn.execute(
            "UPDATE tracked_shortfalls SET resolved_at = ?1, updated_at = ?1 WHERE shortfall_key = ?2",
            params![now, shortfall_key],
        )?;
        Ok(())
    }

    /// Flags an account as having a stale (amount-unknown) balance.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn flag_stale_account(&self, account_key: &str, reason: &str) -> Result<(), Error> {
        self.flag_stale_account_with_kind(account_key, "stale_balance", reason)
    }

    /// Flags an account with an explicit `flag_kind` (`stale_balance` or `unconfirmed_bill`).
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn flag_stale_account_with_kind(
        &self,
        account_key: &str,
        flag_kind: &str,
        reason: &str,
    ) -> Result<(), Error> {
        let now = now_iso();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO stale_accounts (account_key, flag_kind, reason, flagged_at, cleared_at)
             VALUES (?1, ?2, ?3, ?4, NULL)
             ON CONFLICT(account_key) DO UPDATE SET
               flag_kind = excluded.flag_kind,
               reason = excluded.reason,
               flagged_at = excluded.flagged_at,
               cleared_at = NULL",
            params![account_key, flag_kind, reason, now],
        )?;
        Ok(())
    }

    /// Clears all stale account flags (e.g. after a successful Moneytree reconciliation).
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn clear_all_stale_accounts(&self) -> Result<(), Error> {
        let now = now_iso();
        let conn = self.lock();
        conn.execute(
            "UPDATE stale_accounts SET cleared_at = ?1 WHERE cleared_at IS NULL",
            params![now],
        )?;
        Ok(())
    }

    /// Lists all active stale account flags.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn list_stale_accounts(&self) -> Result<Vec<StaleAccount>, Error> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT account_key, flag_kind, reason, flagged_at FROM stale_accounts WHERE cleared_at IS NULL ORDER BY account_key",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(StaleAccount {
                    account_key: r.get(0)?,
                    flag_kind: r.get(1)?,
                    reason: r.get(2)?,
                    flagged_at: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Gets the saved IMAP UID cursor for a mailbox.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn get_gmail_cursor(&self, mailbox: &str) -> Result<Option<GmailCursor>, Error> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT mailbox, uidvalidity, last_uid, updated_at FROM gmail_cursors WHERE mailbox = ?1",
                params![mailbox],
                |r| {
                    let uv: i64 = r.get(1)?;
                    let uid: i64 = r.get(2)?;
                    Ok(GmailCursor {
                        mailbox: r.get(0)?,
                        uidvalidity: u32::try_from(uv).unwrap_or(0),
                        last_uid: u32::try_from(uid).unwrap_or(0),
                        updated_at: r.get(3)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Upserts the IMAP UID cursor for a mailbox.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn set_gmail_cursor(
        &self,
        mailbox: &str,
        uidvalidity: u32,
        last_uid: u32,
    ) -> Result<(), Error> {
        let now = now_iso();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO gmail_cursors (mailbox, uidvalidity, last_uid, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(mailbox) DO UPDATE SET
               uidvalidity = excluded.uidvalidity,
               last_uid = excluded.last_uid,
               updated_at = excluded.updated_at",
            params![mailbox, i64::from(uidvalidity), i64::from(last_uid), now],
        )?;
        Ok(())
    }

    /// Gets the saved IMAP header-audit cursor for a mailbox (independent from regular Gmail sync).
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn get_gmail_service_cursor(
        &self,
        mailbox: &str,
    ) -> Result<Option<GmailServiceCursor>, Error> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT mailbox, uidvalidity, last_uid, completed, scanned_messages,
                        registered, skipped_duplicate, failed, updated_at
                 FROM gmail_service_cursors WHERE mailbox = ?1",
                params![mailbox],
                |r| {
                    let uv: i64 = r.get(1)?;
                    let uid: i64 = r.get(2)?;
                    let completed: i64 = r.get(3)?;
                    let scanned: i64 = r.get(4)?;
                    let registered: i64 = r.get(5)?;
                    let skipped: i64 = r.get(6)?;
                    let failed: i64 = r.get(7)?;
                    Ok(GmailServiceCursor {
                        mailbox: r.get(0)?,
                        uidvalidity: u32::try_from(uv).unwrap_or(0),
                        last_uid: u32::try_from(uid).unwrap_or(0),
                        completed: completed != 0,
                        scanned_messages: usize::try_from(scanned).unwrap_or(0),
                        registered: usize::try_from(registered).unwrap_or(0),
                        skipped_duplicate: usize::try_from(skipped).unwrap_or(0),
                        failed: usize::try_from(failed).unwrap_or(0),
                        updated_at: r.get(8)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Upserts the IMAP header-audit cursor for a mailbox.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn set_gmail_service_cursor(
        &self,
        upd: &GmailServiceCursorUpdate<'_>,
    ) -> Result<(), Error> {
        let now = now_iso();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO gmail_service_cursors (
                mailbox, uidvalidity, last_uid, completed, scanned_messages,
                registered, skipped_duplicate, failed, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(mailbox) DO UPDATE SET
               uidvalidity = excluded.uidvalidity,
               last_uid = excluded.last_uid,
               completed = excluded.completed,
               scanned_messages = excluded.scanned_messages,
               registered = excluded.registered,
               skipped_duplicate = excluded.skipped_duplicate,
               failed = excluded.failed,
               updated_at = excluded.updated_at",
            params![
                upd.mailbox,
                i64::from(upd.uidvalidity),
                i64::from(upd.last_uid),
                i64::from(upd.completed),
                i64::try_from(upd.scanned_messages).unwrap_or(i64::MAX),
                i64::try_from(upd.registered).unwrap_or(i64::MAX),
                i64::try_from(upd.skipped_duplicate).unwrap_or(i64::MAX),
                i64::try_from(upd.failed).unwrap_or(i64::MAX),
                now
            ],
        )?;
        Ok(())
    }

    /// Returns true if a Gmail `Message-ID` has already been ingested.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn has_gmail_message_id(&self, message_id: &str) -> Result<bool, Error> {
        let conn = self.lock();
        let found: Option<i64> = conn
            .query_row(
                "SELECT id FROM gmail_messages WHERE message_id = ?1",
                params![message_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Inserts or updates a processed Gmail message record.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn save_gmail_message(&self, rec: &NewGmailMessageRecord<'_>) -> Result<i64, Error> {
        let now = now_iso();
        let att_str = serde_json::to_string(rec.attachments_json)
            .map_err(|e| Error::Internal(format!("serialize gmail attachments: {e}")))?;
        let cls_str = serde_json::to_string(rec.classification_json)
            .map_err(|e| Error::Internal(format!("serialize gmail classification: {e}")))?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO gmail_messages (
                message_id, mailbox, uidvalidity, uid, from_address, from_domain, subject,
                received_at, body_text, attachments_json, classification_kind,
                classification_source, classification_json, event_id, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
             ON CONFLICT(message_id) DO UPDATE SET
                classification_kind = excluded.classification_kind,
                classification_source = excluded.classification_source,
                classification_json = excluded.classification_json,
                event_id = COALESCE(excluded.event_id, gmail_messages.event_id),
                updated_at = excluded.updated_at",
            params![
                rec.message_id,
                rec.mailbox,
                i64::from(rec.uidvalidity),
                i64::from(rec.uid),
                rec.from_address,
                rec.from_domain,
                rec.subject,
                rec.received_at,
                rec.body_text,
                att_str,
                rec.classification_kind,
                rec.classification_source,
                cls_str,
                rec.event_id,
                now,
                now
            ],
        )?;
        let id: i64 = conn.query_row(
            "SELECT id FROM gmail_messages WHERE message_id = ?1",
            params![rec.message_id],
            |r| r.get(0),
        )?;
        Ok(id)
    }

    /// Loads a stored Gmail message by its associated audit `event_id`.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn get_gmail_message_by_event_id(
        &self,
        event_id: i64,
    ) -> Result<Option<StoredGmailMessage>, Error> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT id, message_id, mailbox, uidvalidity, uid, from_address, from_domain,
                        subject, received_at, body_text, attachments_json, classification_kind,
                        classification_source, classification_json, event_id, created_at, updated_at
                 FROM gmail_messages WHERE event_id = ?1",
                params![event_id],
                |r| {
                    let uv: i64 = r.get(3)?;
                    let uid: i64 = r.get(4)?;
                    let att_raw: String = r.get(10)?;
                    let cls_raw: String = r.get(13)?;
                    Ok(StoredGmailMessage {
                        id: r.get(0)?,
                        message_id: r.get(1)?,
                        mailbox: r.get(2)?,
                        uidvalidity: u32::try_from(uv).unwrap_or(0),
                        uid: u32::try_from(uid).unwrap_or(0),
                        from_address: r.get(5)?,
                        from_domain: r.get(6)?,
                        subject: r.get(7)?,
                        received_at: r.get(8)?,
                        body_text: r.get(9)?,
                        attachments_json: serde_json::from_str(&att_raw).unwrap_or(Value::Null),
                        classification_kind: r.get(11)?,
                        classification_source: r.get(12)?,
                        classification_json: serde_json::from_str(&cls_raw).unwrap_or(Value::Null),
                        event_id: r.get(14)?,
                        created_at: r.get(15)?,
                        updated_at: r.get(16)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Returns true if a push notification with `dedup_key` has already been recorded.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn has_push_notification_dedup_key(&self, dedup_key: &str) -> Result<bool, Error> {
        let conn = self.lock();
        let found: Option<i64> = conn
            .query_row(
                "SELECT seq FROM push_notifications WHERE dedup_key = ?1",
                params![dedup_key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Inserts a push notification with a monotonically increasing `seq`.
    /// When `dedup_key` is `Some` and already exists, returns `Ok(None)` without inserting.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn insert_push_notification(
        &self,
        kind: &str,
        dedup_key: Option<&str>,
        title: &str,
        body: &str,
        url: Option<&str>,
        payload: &Value,
    ) -> Result<Option<PushNotification>, Error> {
        let now = now_iso();
        let payload_str = serde_json::to_string(payload)
            .map_err(|e| Error::Internal(format!("serialize push notification payload: {e}")))?;
        let conn = self.lock();
        let changed = conn.execute(
            "INSERT OR IGNORE INTO push_notifications
             (kind, dedup_key, title, body, url, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![kind, dedup_key, title, body, url, payload_str, now],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let seq = conn.last_insert_rowid();
        Ok(Some(PushNotification {
            seq,
            kind: kind.to_owned(),
            dedup_key: dedup_key.map(str::to_owned),
            title: title.to_owned(),
            body: body.to_owned(),
            url: url.map(str::to_owned),
            payload_json: payload.clone(),
            created_at: now,
        }))
    }

    /// Lists push notifications with `seq > since_seq` in ascending `seq` order.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn list_push_notifications_since(
        &self,
        since_seq: i64,
        limit: i64,
    ) -> Result<Vec<PushNotification>, Error> {
        let conn = self.lock();
        let limit = limit.clamp(1, 200);
        let mut stmt = conn.prepare(
            "SELECT seq, kind, dedup_key, title, body, url, payload_json, created_at
             FROM push_notifications
             WHERE seq > ?1
             ORDER BY seq ASC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![since_seq, limit], |r| {
                let payload_raw: String = r.get(6)?;
                Ok(PushNotification {
                    seq: r.get(0)?,
                    kind: r.get(1)?,
                    dedup_key: r.get(2)?,
                    title: r.get(3)?,
                    body: r.get(4)?,
                    url: r.get(5)?,
                    payload_json: serde_json::from_str(&payload_raw).unwrap_or(Value::Null),
                    created_at: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Returns the highest persisted push notification `seq`, or `0` if none exist.
    ///
    /// # Errors
    /// Returns a DB error on failure.
    pub fn latest_push_notification_seq(&self) -> Result<i64, Error> {
        let conn = self.lock();
        let seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM push_notifications",
            [],
            |r| r.get(0),
        )?;
        Ok(seq)
    }
}

fn configure_connection(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(())
}

fn migrate(conn: &Connection) -> Result<(), Error> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(Error::Db(format!(
            "database schema version {version} is newer than supported {SCHEMA_VERSION}"
        )));
    }
    if version < 1 {
        migrate_v1(conn)?;
    }
    if version < 2 {
        migrate_v2(conn)?;
    }
    if version < 3 {
        migrate_v3(conn)?;
    }
    if version < 4 {
        migrate_v4(conn)?;
    }
    Ok(())
}

fn migrate_v1(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ingest_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            event_type TEXT NOT NULL,
            source TEXT NOT NULL,
            dedup_key TEXT,
            summary TEXT NOT NULL,
            payload_json TEXT NOT NULL,
            status TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_ingest_events_status ON ingest_events(status);
        CREATE INDEX IF NOT EXISTS idx_ingest_events_dedup ON ingest_events(dedup_key);

        CREATE TABLE IF NOT EXISTS event_actions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            event_id INTEGER NOT NULL REFERENCES ingest_events(id) ON DELETE CASCADE,
            action_key TEXT NOT NULL,
            target_service TEXT NOT NULL,
            action_type TEXT NOT NULL,
            request_json TEXT NOT NULL,
            status TEXT NOT NULL,
            remote_id TEXT,
            response_json TEXT,
            error_message TEXT,
            attempts INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            UNIQUE(event_id, action_key)
        );
        CREATE INDEX IF NOT EXISTS idx_event_actions_event_id ON event_actions(event_id);

        CREATE TABLE IF NOT EXISTS sync_state (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS tracked_shortfalls (
            shortfall_key TEXT PRIMARY KEY,
            todo_id TEXT,
            account_name TEXT NOT NULL,
            amount_yen INTEGER NOT NULL,
            deadline_at TEXT NOT NULL,
            resolved_at TEXT,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS stale_accounts (
            account_key TEXT PRIMARY KEY,
            reason TEXT NOT NULL,
            flagged_at TEXT NOT NULL,
            cleared_at TEXT
        );

        PRAGMA user_version = 1;",
    )?;
    Ok(())
}

fn migrate_v2(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(
        "ALTER TABLE stale_accounts ADD COLUMN flag_kind TEXT NOT NULL DEFAULT 'stale_balance';

        CREATE TABLE IF NOT EXISTS gmail_cursors (
            mailbox TEXT PRIMARY KEY,
            uidvalidity INTEGER NOT NULL,
            last_uid INTEGER NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS gmail_messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            message_id TEXT NOT NULL UNIQUE,
            mailbox TEXT NOT NULL,
            uidvalidity INTEGER NOT NULL,
            uid INTEGER NOT NULL,
            from_address TEXT NOT NULL,
            from_domain TEXT NOT NULL,
            subject TEXT NOT NULL,
            received_at TEXT NOT NULL,
            body_text TEXT NOT NULL,
            attachments_json TEXT NOT NULL,
            classification_kind TEXT NOT NULL,
            classification_source TEXT NOT NULL,
            classification_json TEXT NOT NULL,
            event_id INTEGER REFERENCES ingest_events(id) ON DELETE SET NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_gmail_messages_event_id ON gmail_messages(event_id);

        PRAGMA user_version = 2;",
    )?;
    Ok(())
}

fn migrate_v3(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS gmail_service_cursors (
            mailbox TEXT PRIMARY KEY,
            uidvalidity INTEGER NOT NULL,
            last_uid INTEGER NOT NULL,
            completed INTEGER NOT NULL DEFAULT 0,
            scanned_messages INTEGER NOT NULL DEFAULT 0,
            registered INTEGER NOT NULL DEFAULT 0,
            skipped_duplicate INTEGER NOT NULL DEFAULT 0,
            failed INTEGER NOT NULL DEFAULT 0,
            updated_at TEXT NOT NULL
        );

        PRAGMA user_version = 3;",
    )?;
    Ok(())
}

fn migrate_v4(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS push_notifications (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            kind TEXT NOT NULL,
            dedup_key TEXT UNIQUE,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            url TEXT,
            payload_json TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_push_notifications_kind ON push_notifications(kind);

        PRAGMA user_version = 4;",
    )?;
    Ok(())
}

fn enforce_permissions(path: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if path.exists() {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .map_err(|e| Error::Db(format!("failed to chmod db 0600: {e}")))?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn row_to_event(r: &rusqlite::Row<'_>) -> rusqlite::Result<IngestEvent> {
    let payload_raw: String = r.get(5)?;
    let payload_json = serde_json::from_str(&payload_raw).unwrap_or(Value::Null);
    Ok(IngestEvent {
        id: r.get(0)?,
        event_type: r.get(1)?,
        source: r.get(2)?,
        dedup_key: r.get(3)?,
        summary: r.get(4)?,
        payload_json,
        status: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

fn load_actions(conn: &Connection, event_id: i64) -> Result<Vec<EventAction>, Error> {
    let mut stmt = conn.prepare(
        "SELECT id, event_id, action_key, target_service, action_type, request_json, status,
                remote_id, response_json, error_message, attempts, created_at, updated_at
         FROM event_actions WHERE event_id = ?1 ORDER BY id ASC",
    )?;
    let rows = stmt
        .query_map(params![event_id], |r| {
            let req_raw: String = r.get(5)?;
            let resp_raw: Option<String> = r.get(8)?;
            Ok(EventAction {
                id: r.get(0)?,
                event_id: r.get(1)?,
                action_key: r.get(2)?,
                target_service: r.get(3)?,
                action_type: r.get(4)?,
                request_json: serde_json::from_str(&req_raw).unwrap_or(Value::Null),
                status: r.get(6)?,
                remote_id: r.get(7)?,
                response_json: resp_raw.and_then(|s| serde_json::from_str(&s).ok()),
                error_message: r.get(9)?,
                attempts: r.get(10)?,
                created_at: r.get(11)?,
                updated_at: r.get(12)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn open_sets_wal_user_version_and_0600_permissions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("home-butler.db");
        let store = Store::open(&db_path).expect("open store");
        store
            .set_sync_state("shoebox_cursor", "2026-05-01T00:00:00Z")
            .expect("set cursor");
        assert_eq!(
            store
                .get_sync_state("shoebox_cursor")
                .expect("get cursor")
                .as_deref(),
            Some("2026-05-01T00:00:00Z"),
            "sync_state cursor must round-trip"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&db_path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "SQLite file must have 0600 permissions");
        }
    }

    #[test]
    fn event_actions_track_success_failure_and_stale_accounts() {
        let store = Store::open_in_memory().expect("in-memory store");
        let ev_id = store
            .create_event(
                "file_pdf",
                "web",
                Some("sha1"),
                "PDF取り込み",
                &json!({}),
                "partial_failure",
            )
            .expect("create event");
        let a1 = store
            .upsert_action(
                ev_id,
                "todo:1",
                "todo_list",
                "todo_upsert",
                &json!({"title": "t"}),
            )
            .expect("action 1");
        let a2 = store
            .upsert_action(
                ev_id,
                "bill:1",
                "money_ledger",
                "bill_upsert",
                &json!({"title": "b"}),
            )
            .expect("action 2");
        store
            .mark_action_succeeded(a1, Some("todo-uuid"), Some(&json!({"id": "todo-uuid"})))
            .expect("ok");
        store
            .mark_action_failed(a2, "503 service unavailable")
            .expect("fail");

        let fetched = store.get_event(ev_id).expect("get event");
        assert_eq!(fetched.actions.len(), 2, "should have 2 actions");
        assert_eq!(
            fetched.actions[0].status, "succeeded",
            "first action succeeded"
        );
        assert_eq!(fetched.actions[1].status, "failed", "second action failed");

        store
            .flag_stale_account("メイン銀行", "amount unknown")
            .expect("flag");
        assert_eq!(
            store.list_stale_accounts().expect("list").len(),
            1,
            "one stale account"
        );
        store.clear_all_stale_accounts().expect("clear");
        assert!(
            store.list_stale_accounts().expect("list").is_empty(),
            "stale accounts cleared"
        );
    }

    #[test]
    fn gmail_service_cursor_is_independent_from_regular_gmail_cursor() {
        let store = Store::open_in_memory().expect("in-memory store");
        store
            .set_gmail_cursor("INBOX", 100, 500)
            .expect("set regular");
        store
            .set_gmail_service_cursor(&GmailServiceCursorUpdate {
                mailbox: "INBOX",
                uidvalidity: 100,
                last_uid: 120,
                completed: false,
                scanned_messages: 120,
                registered: 4,
                skipped_duplicate: 2,
                failed: 0,
            })
            .expect("set service cursor");

        let regular = store
            .get_gmail_cursor("INBOX")
            .expect("get regular")
            .expect("regular exists");
        assert_eq!(
            regular.last_uid, 500,
            "regular cursor must remain untouched"
        );

        let audit = store
            .get_gmail_service_cursor("INBOX")
            .expect("get audit")
            .expect("audit exists");
        assert_eq!(audit.uidvalidity, 100);
        assert_eq!(audit.last_uid, 120);
        assert!(!audit.completed);
        assert_eq!(audit.scanned_messages, 120);
        assert_eq!(audit.registered, 4);
        assert_eq!(audit.skipped_duplicate, 2);
        assert_eq!(audit.failed, 0);
    }
}
