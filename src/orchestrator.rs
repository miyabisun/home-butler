//! Core orchestration workflows: file ingestion, Moneytree sync reminder checks,
//! Shoebox document routing, cashflow shortfall `ToDo` sync, daily market price sync,
//! notification intake, dashboard aggregation, and idempotent event retry.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use rmcp::schemars;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{Date, Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::broadcast;

use crate::{
    clients::{
        DownstreamClients, MarketQuoteProvider, ServiceLedgerUpsertResult, ShoeboxUploadPart,
    },
    config::Config,
    db::{EventAction, EventWithActions, GmailServiceCursor, PushNotification, Store},
    domain::{
        CalendarHorizon, DetectedFileKind, HOME_BUTLER_SOURCE, MONEYTREE_SYNC_EXTERNAL_KEY,
        MoneyLedgerImportReport, NotificationInput, PlannedAction, RunwayEvent, RunwayReport,
        ServiceCategory, ShoeboxDocument, TargetService, TodoItem, UploadedFilePart,
        build_service_upsert_payload, classify_upload_batch, detect_image_format,
        evaluate_moneytree_sync_reminder, format_yen, is_amount_unknown_bank_notification,
        is_todo_remind_due, ordered_parts_sha256_hex, parse_date_prefix,
        plan_shoebox_document_actions_at, plan_shortfall_sync, sha256_hex,
    },
    email_classifier::{LlmClassifier, OpenAiLlmClassifier},
    error::Error,
    gmail::{GmailFetcher, ImapGmailFetcher},
    google_calendar::{CalendarEvent, CalendarUpsertRequest},
    service_catalog::{
        FinancialAccountCandidate, MatchedFinancialAccount, ServiceLedgerRecord,
        ServiceReclassifyPlan, VaultBackfillPlan, VaultLinkPlan, plan_existing_service_vault_links,
        plan_service_reclassifications, plan_vault_major_service_backfills,
        reconcile_financial_account_candidates,
    },
};

pub type Clock = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;

#[derive(Clone)]
pub struct Orchestrator {
    store: Arc<Store>,
    clients: DownstreamClients,
    quotes: Arc<dyn MarketQuoteProvider>,
    gmail: Option<Arc<dyn GmailFetcher>>,
    llm: Option<Arc<dyn LlmClassifier>>,
    clock: Clock,
    notify_tx: broadcast::Sender<PushNotification>,
    briefing_cache: Arc<Mutex<Option<BriefingResponse>>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunwaySyncSummary {
    pub event_id: Option<i64>,
    pub has_shortfall: bool,
    pub shortfall_count: usize,
    pub free_cash_yen: i64,
    pub upserted_shortfalls: usize,
    pub resolved_shortfalls: usize,
    pub failed_actions: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileIngestResponse {
    pub event_id: i64,
    pub detected_kind: DetectedFileKind,
    pub status: String,
    pub import_report: Option<MoneyLedgerImportReport>,
    pub moneytree_sync_todo_closed: bool,
    pub runway_summary: Option<RunwaySyncSummary>,
    pub document: Option<ShoeboxDocument>,
    pub event: EventWithActions,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReconcileCheckResponse {
    pub event_id: i64,
    pub status: String,
    pub reminder_triggered: bool,
    pub reminder_reason: Option<String>,
    pub runway_summary: RunwaySyncSummary,
    pub event: EventWithActions,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShoeboxSyncResponse {
    pub event_id: Option<i64>,
    pub processed_documents: usize,
    pub actions_succeeded: usize,
    pub actions_failed: usize,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MarketSyncResponse {
    pub event_id: i64,
    pub status: String,
    pub holdings_checked: usize,
    pub updated: usize,
    pub failed: usize,
    pub event: EventWithActions,
}

#[derive(Debug, Clone, Serialize)]
pub struct NotificationIngestResponse {
    pub event_id: i64,
    pub stale_balance_flagged: bool,
    pub account_key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CalendarSyncResponse {
    pub enabled: bool,
    pub event_id: Option<i64>,
    pub checked_events: usize,
    pub promoted_todos: usize,
    pub notifications_sent: usize,
    pub already_notified: usize,
    pub failed_actions: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TodoReminderCheckResponse {
    pub checked_todos: usize,
    pub notified_count: usize,
    pub notifications: Vec<PushNotification>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefingResponse {
    pub date: String,
    pub latest_seq: i64,
    pub count: usize,
    pub open_todos: Vec<TodoItem>,
    pub due_this_week: Vec<TodoItem>,
    pub unread_reminders: Vec<PushNotification>,
    pub notifications: Vec<PushNotification>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefingNotifyResponse {
    pub status: String,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notification: Option<PushNotification>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub briefing: Option<BriefingResponse>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TodoCompleteResponse {
    pub todo: TodoItem,
    pub briefing: BriefingResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceHealth {
    pub money_ledger: String,
    pub todo_list: String,
    pub shoebox: String,
    pub service_ledger: String,
    pub google_calendar: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShortfallItem {
    pub account_id: i64,
    pub account_name: String,
    pub bill_id: i64,
    pub title: String,
    pub amount_yen: i64,
    pub shortfall_yen: i64,
    pub funding_deadline_at: String,
    pub retry_deadline_at: Option<String>,
    pub shortfall_key: String,
    pub evidence_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DashboardRunway {
    pub total_bank_cash_yen: i64,
    pub scheduled_bills_yen: i64,
    pub unbilled_card_spend_yen: i64,
    pub free_cash_yen: i64,
    pub last_reconciled_at: Option<String>,
    pub has_shortfall: bool,
    pub shortfalls: Vec<ShortfallItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DashboardResponse {
    pub service_health: ServiceHealth,
    pub gmail_enabled: bool,
    pub calendar_enabled: bool,
    pub gmail_service_audit: Option<GmailServiceCursor>,
    pub runway: Option<DashboardRunway>,
    pub review_count: Option<usize>,
    pub open_todos: Vec<TodoItem>,
    pub moneytree_sync_pending: bool,
    pub recent_documents: Vec<ShoeboxDocument>,
    pub recent_events: Vec<EventWithActions>,
    pub stale_accounts: Vec<crate::domain::StaleAccount>,
}

impl Orchestrator {
    /// Creates an orchestrator with real wall-clock UTC time.
    ///
    /// # Errors
    /// Returns an error if HTTP clients fail to initialize.
    pub fn new(
        store: Arc<Store>,
        config: Config,
        quotes: Arc<dyn MarketQuoteProvider>,
    ) -> Result<Self, String> {
        Self::with_clock(store, config, quotes, Arc::new(OffsetDateTime::now_utc))
    }

    /// Creates an orchestrator with an injectable clock (for deterministic testing).
    ///
    /// # Errors
    /// Returns an error if HTTP clients fail to initialize.
    pub fn with_clock(
        store: Arc<Store>,
        config: Config,
        quotes: Arc<dyn MarketQuoteProvider>,
        clock: Clock,
    ) -> Result<Self, String> {
        let gmail: Option<Arc<dyn GmailFetcher>> =
            match (config.gmail_user.clone(), config.gmail_app_password.clone()) {
                (Some(user), Some(pass)) => {
                    let fetcher = if let Some(addr) = config
                        .gmail_imap_host
                        .strip_prefix("plain://")
                        .filter(|a| a.starts_with("127.0.0.1:") || a.starts_with("[::1]:"))
                    {
                        ImapGmailFetcher::new_plain(addr.to_owned(), user, pass)
                    } else {
                        ImapGmailFetcher::new_tls(config.gmail_imap_host.clone(), user, pass)
                    };
                    Some(Arc::new(fetcher))
                }
                _ => None,
            };
        let llm: Option<Arc<dyn LlmClassifier>> = OpenAiLlmClassifier::from_config(&config)?
            .map(|c| Arc::new(c) as Arc<dyn LlmClassifier>);
        let clients = DownstreamClients::new(config)?;
        let (notify_tx, _) = broadcast::channel(256);
        Ok(Self {
            store,
            clients,
            quotes,
            gmail,
            llm,
            clock,
            notify_tx,
            briefing_cache: Arc::new(Mutex::new(None)),
        })
    }

    /// Returns the most recently computed briefing snapshot cached in memory, if any.
    #[must_use]
    pub fn cached_briefing(&self) -> Option<BriefingResponse> {
        self.briefing_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn store_cached_briefing(&self, briefing: &BriefingResponse) {
        *self
            .briefing_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(briefing.clone());
    }

    /// Subscribes to live smartphone push notifications for SSE delivery.
    #[must_use]
    pub fn subscribe_notifications(&self) -> broadcast::Receiver<PushNotification> {
        self.notify_tx.subscribe()
    }

    pub(crate) fn local_today(&self) -> Date {
        self.now().to_offset(self.config().tz_offset).date()
    }

    pub(crate) fn calendar_horizon(&self) -> CalendarHorizon {
        CalendarHorizon {
            today: self.local_today(),
            lead_days: self.config().calendar_remind_lead_days,
            calendar_enabled: self.clients.google_calendar_enabled(),
        }
    }

    fn publish_push_notification(
        &self,
        kind: &str,
        dedup_key: Option<&str>,
        title: &str,
        body: &str,
        url: Option<&str>,
        payload: &Value,
    ) -> Result<Option<PushNotification>, Error> {
        let Some(notif) = self
            .store
            .insert_push_notification(kind, dedup_key, title, body, url, payload)?
        else {
            return Ok(None);
        };
        let _ = self.notify_tx.send(notif.clone());
        Ok(Some(notif))
    }

    #[must_use]
    pub fn with_gmail_fetcher(mut self, fetcher: Arc<dyn GmailFetcher>) -> Self {
        self.gmail = Some(fetcher);
        self
    }

    #[must_use]
    pub fn with_llm_classifier(mut self, classifier: Arc<dyn LlmClassifier>) -> Self {
        self.llm = Some(classifier);
        self
    }

    #[must_use]
    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    #[must_use]
    pub fn config(&self) -> &Config {
        self.clients.config()
    }

    pub(crate) fn clients(&self) -> &DownstreamClients {
        &self.clients
    }

    pub(crate) fn gmail_fetcher(&self) -> Option<&Arc<dyn GmailFetcher>> {
        self.gmail.as_ref()
    }

    pub(crate) fn llm_classifier(&self) -> Option<&Arc<dyn LlmClassifier>> {
        self.llm.as_ref()
    }

    pub(crate) fn now_utc(&self) -> OffsetDateTime {
        (self.clock)()
    }

    pub(crate) async fn execute_planned_actions_pub(
        &self,
        event_id: i64,
        planned: &[PlannedAction],
    ) -> Result<(usize, usize), Error> {
        self.execute_planned_actions(event_id, planned).await
    }

    pub(crate) async fn finish_moneytree_post_import_pub(
        &self,
        event_id: i64,
    ) -> Result<(bool, Option<RunwaySyncSummary>, bool), Error> {
        self.finish_moneytree_post_import(event_id).await
    }

    pub(crate) async fn sync_runway_into_event_pub(
        &self,
        event_id: i64,
    ) -> Result<RunwaySyncSummary, String> {
        self.sync_runway_into_event(event_id).await
    }

    pub(crate) async fn maybe_issue_sync_reminder_for_event(
        &self,
        event_id: i64,
    ) -> Result<(bool, Option<String>, bool), Error> {
        if self.config().money_ledger_url.is_none() || self.config().todo_list_url.is_none() {
            return Ok((false, None, false));
        }
        let Ok(runway) = self.clients.money_ledger_get_runway().await else {
            return Ok((false, None, false));
        };
        self.maybe_issue_sync_reminder(event_id, &runway, self.now())
            .await
    }

    fn now(&self) -> OffsetDateTime {
        (self.clock)()
    }

    /// Unified intake for a single file (Moneytree CSV/XLSX, `MoneyForward` CSV, PDF, or image).
    ///
    /// # Errors
    /// Returns `Error::Invalid` for unrecognized/empty files or `Error::Downstream` if the primary
    /// ingest upload itself fails.
    pub async fn ingest_file(
        &self,
        bytes: Vec<u8>,
        filename: Option<&str>,
        source: &str,
    ) -> Result<FileIngestResponse, Error> {
        self.ingest_files(
            vec![UploadedFilePart {
                bytes,
                filename: filename.map(str::to_owned),
            }],
            filename,
            source,
        )
        .await
    }

    /// Unified intake for single-file statements/PDFs or single/multi-page document images.
    ///
    /// # Errors
    /// Returns `Error::Invalid` for invalid/empty/mixed/oversized uploads or `Error::Downstream`
    /// if the primary ingest upload itself fails.
    pub async fn ingest_files(
        &self,
        parts: Vec<UploadedFilePart>,
        explicit_filename: Option<&str>,
        source: &str,
    ) -> Result<FileIngestResponse, Error> {
        let kind = classify_upload_batch(&parts).map_err(Error::Invalid)?;
        let raw_name = explicit_filename
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| parts.first().and_then(|p| p.filename.clone()));

        match kind {
            DetectedFileKind::MoneytreeCsv | DetectedFileKind::MoneytreeXlsx => {
                let first = parts.into_iter().next().ok_or_else(|| {
                    Error::Invalid("missing 'file' field in multipart upload".to_owned())
                })?;
                let digest = sha256_hex(&first.bytes);
                let safe_filename = sanitize_filename(raw_name.as_deref(), kind);
                self.ingest_moneytree(first.bytes, &safe_filename, source, &digest, kind)
                    .await
            }
            DetectedFileKind::MoneyforwardCsv => {
                let first = parts.into_iter().next().ok_or_else(|| {
                    Error::Invalid("missing 'file' field in multipart upload".to_owned())
                })?;
                let digest = sha256_hex(&first.bytes);
                let safe_filename = sanitize_filename(raw_name.as_deref(), kind);
                self.ingest_moneyforward(first.bytes, &safe_filename, source, &digest)
                    .await
            }
            DetectedFileKind::PdfDocument => {
                let first = parts.into_iter().next().ok_or_else(|| {
                    Error::Invalid("missing 'file' field in multipart upload".to_owned())
                })?;
                let digest = sha256_hex(&first.bytes);
                let safe_filename = sanitize_filename(raw_name.as_deref(), kind);
                let upload_parts = vec![ShoeboxUploadPart {
                    bytes: first.bytes,
                    filename: safe_filename.clone(),
                    mime_type: "application/pdf",
                }];
                self.ingest_shoebox_document(
                    upload_parts,
                    &safe_filename,
                    source,
                    &digest,
                    DetectedFileKind::PdfDocument,
                )
                .await
            }
            DetectedFileKind::ImageDocument => {
                let digest = ordered_parts_sha256_hex(&parts);
                let first_ext = parts
                    .first()
                    .and_then(|p| detect_image_format(&p.bytes))
                    .map_or("jpg", crate::domain::ImageFormat::extension);
                let safe_filename = sanitize_filename_with_fallback(
                    raw_name.as_deref(),
                    &format!("document.{first_ext}"),
                );
                let mut upload_parts = Vec::with_capacity(parts.len());
                for (idx, part) in parts.into_iter().enumerate() {
                    let fmt = detect_image_format(&part.bytes).ok_or_else(|| {
                        Error::Invalid(
                            "unsupported image format: expected JPEG, PNG, or WebP".to_owned(),
                        )
                    })?;
                    let fallback = format!("page-{}.{}", idx + 1, fmt.extension());
                    let part_name =
                        sanitize_filename_with_fallback(part.filename.as_deref(), &fallback);
                    upload_parts.push(ShoeboxUploadPart {
                        bytes: part.bytes,
                        filename: part_name,
                        mime_type: fmt.mime_type(),
                    });
                }
                self.ingest_shoebox_document(
                    upload_parts,
                    &safe_filename,
                    source,
                    &digest,
                    DetectedFileKind::ImageDocument,
                )
                .await
            }
        }
    }

    async fn ingest_moneytree(
        &self,
        bytes: Vec<u8>,
        filename: &str,
        source: &str,
        digest: &str,
        kind: DetectedFileKind,
    ) -> Result<FileIngestResponse, Error> {
        let event_id = self.store.create_event(
            "file_moneytree",
            source,
            Some(&format!("moneytree:{digest}")),
            &format!("Moneytree 明細取り込み: {filename}"),
            &json!({"filename": filename, "sha256": digest, "kind": kind.as_str()}),
            "pending",
        )?;

        let import_action_id = self.store.upsert_action(
            event_id,
            &format!("import:moneytree:{digest}"),
            TargetService::MoneyLedger.as_str(),
            "import_moneytree",
            &json!({"filename": filename}),
        )?;

        let report = match self
            .clients
            .money_ledger_import_moneytree(bytes, filename)
            .await
        {
            Ok(rep) => {
                let rep_val = serde_json::to_value(&rep).unwrap_or(Value::Null);
                self.store
                    .mark_action_succeeded(import_action_id, None, Some(&rep_val))?;
                rep
            }
            Err(err) => {
                self.store.mark_action_failed(import_action_id, &err)?;
                self.store.update_event_status(event_id, "failed", None)?;
                return Err(Error::Downstream(err));
            }
        };

        // Clear stale balance flags after successful reconciliation.
        let _ = self.store.clear_all_stale_accounts();

        let (sync_todo_closed, runway_summary, any_failed) =
            self.finish_moneytree_post_import(event_id).await?;

        let status = if any_failed {
            "partial_failure"
        } else {
            "succeeded"
        };
        let summary_text = format!(
            "Moneytree 取り込み完了（新規 {} / 突合 {} / 要確認 {}）",
            report.imported, report.reconciled_tentative, report.needs_review
        );
        self.store
            .update_event_status(event_id, status, Some(&summary_text))?;

        let event = self.store.get_event(event_id)?;
        Ok(FileIngestResponse {
            event_id,
            detected_kind: kind,
            status: status.to_owned(),
            import_report: Some(report),
            moneytree_sync_todo_closed: sync_todo_closed,
            runway_summary,
            document: None,
            event,
        })
    }

    async fn finish_moneytree_post_import(
        &self,
        event_id: i64,
    ) -> Result<(bool, Option<RunwaySyncSummary>, bool), Error> {
        let mut any_failed = false;
        let mut sync_todo_closed = false;

        if self.config().todo_list_url.is_some() {
            let close_action_id = self.store.upsert_action(
                event_id,
                &format!("todo:close:{MONEYTREE_SYNC_EXTERNAL_KEY}"),
                TargetService::TodoList.as_str(),
                "todo_complete_by_key",
                &json!({"external_key": MONEYTREE_SYNC_EXTERNAL_KEY}),
            )?;
            match self
                .complete_open_todos_by_key(MONEYTREE_SYNC_EXTERNAL_KEY)
                .await
            {
                Ok(closed_ids) => {
                    sync_todo_closed = !closed_ids.is_empty();
                    let remote = closed_ids.first().map(String::as_str);
                    self.store.mark_action_succeeded(
                        close_action_id,
                        remote,
                        Some(&json!({"closed_ids": closed_ids})),
                    )?;
                }
                Err(err) => {
                    any_failed = true;
                    self.store.mark_action_failed(close_action_id, &err)?;
                }
            }
        }

        let runway_summary = match self.sync_runway_into_event(event_id).await {
            Ok(summary) => {
                if summary.failed_actions > 0 {
                    any_failed = true;
                }
                Some(summary)
            }
            Err(err) => {
                any_failed = true;
                let aid = self.store.upsert_action(
                    event_id,
                    "runway:fetch",
                    TargetService::MoneyLedger.as_str(),
                    "runway_sync",
                    &json!({}),
                )?;
                self.store.mark_action_failed(aid, &err)?;
                None
            }
        };

        Ok((sync_todo_closed, runway_summary, any_failed))
    }

    async fn ingest_moneyforward(
        &self,
        bytes: Vec<u8>,
        filename: &str,
        source: &str,
        digest: &str,
    ) -> Result<FileIngestResponse, Error> {
        let event_id = self.store.create_event(
            "file_moneyforward",
            source,
            Some(&format!("moneyforward:{digest}")),
            &format!("MoneyForward 明細取り込み: {filename}"),
            &json!({"filename": filename, "sha256": digest}),
            "pending",
        )?;
        let action_id = self.store.upsert_action(
            event_id,
            &format!("import:moneyforward:{digest}"),
            TargetService::MoneyLedger.as_str(),
            "import_moneyforward",
            &json!({"filename": filename}),
        )?;

        let report = match self
            .clients
            .money_ledger_import_moneyforward(bytes, filename)
            .await
        {
            Ok(rep) => {
                let rep_val = serde_json::to_value(&rep).unwrap_or(Value::Null);
                self.store
                    .mark_action_succeeded(action_id, None, Some(&rep_val))?;
                rep
            }
            Err(err) => {
                self.store.mark_action_failed(action_id, &err)?;
                self.store.update_event_status(event_id, "failed", None)?;
                return Err(Error::Downstream(err));
            }
        };

        let summary_text = format!(
            "MoneyForward 取り込み完了（新規 {} / 重複 {} / 要確認 {}）",
            report.imported, report.deduplicated, report.needs_review
        );
        self.store
            .update_event_status(event_id, "succeeded", Some(&summary_text))?;
        let event = self.store.get_event(event_id)?;

        Ok(FileIngestResponse {
            event_id,
            detected_kind: DetectedFileKind::MoneyforwardCsv,
            status: "succeeded".to_owned(),
            import_report: Some(report),
            moneytree_sync_todo_closed: false,
            runway_summary: None,
            document: None,
            event,
        })
    }

    async fn ingest_shoebox_document(
        &self,
        parts: Vec<ShoeboxUploadPart>,
        filename: &str,
        source: &str,
        digest: &str,
        kind: DetectedFileKind,
    ) -> Result<FileIngestResponse, Error> {
        let ext_key = format!("home-butler:sha256:{digest}");
        let page_count = parts.len();
        let (event_type, initial_summary, event_payload) = match kind {
            DetectedFileKind::ImageDocument => {
                let summary = if page_count > 1 {
                    format!("画像書類取り込み: {filename}（{page_count} ページ）")
                } else {
                    format!("画像書類取り込み: {filename}")
                };
                (
                    "file_image",
                    summary,
                    json!({"filename": filename, "sha256": digest, "page_count": page_count}),
                )
            }
            _ => (
                "file_pdf",
                format!("PDF 書類取り込み: {filename}"),
                json!({"filename": filename, "sha256": digest}),
            ),
        };

        let event_id = self.store.create_event(
            event_type,
            source,
            Some(&ext_key),
            &initial_summary,
            &event_payload,
            "pending",
        )?;

        let upload_action_id = self.store.upsert_action(
            event_id,
            &format!("shoebox:upload:{digest}"),
            TargetService::Shoebox.as_str(),
            "shoebox_upload",
            &json!({"filename": filename, "external_key": ext_key, "page_count": page_count}),
        )?;

        let doc = match self
            .clients
            .shoebox_upload_document(parts, filename, source, &ext_key)
            .await
        {
            Ok(doc) => {
                let val = serde_json::to_value(&doc).unwrap_or(Value::Null);
                self.store.mark_action_succeeded(
                    upload_action_id,
                    Some(&doc.id.to_string()),
                    Some(&val),
                )?;
                doc
            }
            Err(err) => {
                self.store.mark_action_failed(upload_action_id, &err)?;
                self.store.update_event_status(event_id, "failed", None)?;
                return Err(Error::Downstream(err));
            }
        };

        let shoebox_public_base = self.config().shoebox_public_base_url();
        let planned = plan_shoebox_document_actions_at(
            &doc,
            shoebox_public_base,
            CalendarHorizon {
                today: self.local_today(),
                lead_days: self.config().calendar_remind_lead_days,
                calendar_enabled: self.clients.google_calendar_enabled(),
            },
        );
        let (_, failed) = self.execute_planned_actions(event_id, &planned).await?;

        let status = if failed > 0 {
            "partial_failure"
        } else {
            "succeeded"
        };
        let summary_text = format!(
            "書類登録完了: {}（連携 {} 件中 {} 件失敗）",
            doc.label(),
            planned.len(),
            failed
        );
        self.store
            .update_event_status(event_id, status, Some(&summary_text))?;
        let event = self.store.get_event(event_id)?;

        Ok(FileIngestResponse {
            event_id,
            detected_kind: kind,
            status: status.to_owned(),
            import_report: None,
            moneytree_sync_todo_closed: false,
            runway_summary: None,
            document: Some(doc),
            event,
        })
    }

    /// Runs the periodic/manual reconciliation check: evaluates Moneytree sync reminder
    /// conditions and synchronizes bank shortfall `ToDos`.
    ///
    /// # Errors
    /// Returns an error if `money-ledger` runway cannot be fetched.
    pub async fn run_reconcile_check(&self) -> Result<ReconcileCheckResponse, Error> {
        let now = self.now();
        let now_str = now
            .format(&Rfc3339)
            .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned());

        let event_id = self.store.create_event(
            "reconcile_check",
            HOME_BUTLER_SOURCE,
            None,
            "突合・資金繰りチェック",
            &json!({"checked_at": now_str}),
            "pending",
        )?;

        let runway = match self.clients.money_ledger_get_runway().await {
            Ok(r) => r,
            Err(err) => {
                let aid = self.store.upsert_action(
                    event_id,
                    "money_ledger:get_runway",
                    TargetService::MoneyLedger.as_str(),
                    "get_runway",
                    &json!({}),
                )?;
                self.store.mark_action_failed(aid, &err)?;
                self.store.update_event_status(event_id, "failed", None)?;
                return Err(Error::Downstream(err));
            }
        };

        let (reminder_triggered, reminder_reason, mut any_failed) = self
            .maybe_issue_sync_reminder(event_id, &runway, now)
            .await?;

        let runway_summary = self.apply_shortfall_sync(event_id, &runway).await?;
        if runway_summary.failed_actions > 0 {
            any_failed = true;
        }

        let status = if any_failed {
            "partial_failure"
        } else {
            "succeeded"
        };
        let summary_text = format!(
            "突合チェック完了（催促: {} / 口座不足: {} 件 / 自由資金: ¥{}）",
            if reminder_triggered {
                "発行"
            } else {
                "不要"
            },
            runway_summary.shortfall_count,
            format_yen(runway_summary.free_cash_yen)
        );
        self.store
            .update_event_status(event_id, status, Some(&summary_text))?;
        let _ = self
            .store
            .set_sync_state("last_reconcile_check_at", &now_str);

        let event = self.store.get_event(event_id)?;
        Ok(ReconcileCheckResponse {
            event_id,
            status: status.to_owned(),
            reminder_triggered,
            reminder_reason,
            runway_summary,
            event,
        })
    }

    async fn maybe_issue_sync_reminder(
        &self,
        event_id: i64,
        runway: &RunwayReport,
        now: OffsetDateTime,
    ) -> Result<(bool, Option<String>, bool), Error> {
        let bill_created_at: HashMap<i64, String> = self
            .clients
            .money_ledger_list_scheduled_bills()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|b| (b.id, b.created_at))
            .collect();

        let stale_accounts = self.store.list_stale_accounts()?;
        let Some(plan) = evaluate_moneytree_sync_reminder(
            runway,
            &bill_created_at,
            &stale_accounts,
            now,
            self.config().moneytree_sync_interval_days,
            self.config().pre_debit_sync_days,
        ) else {
            return Ok((false, None, false));
        };

        let payload = json!({
            "title": plan.title,
            "body": plan.body,
            "external_key": MONEYTREE_SYNC_EXTERNAL_KEY,
            "source": HOME_BUTLER_SOURCE,
            "done": false,
        });
        let aid = self.store.upsert_action(
            event_id,
            &format!("todo:upsert:{MONEYTREE_SYNC_EXTERNAL_KEY}"),
            TargetService::TodoList.as_str(),
            "todo_upsert",
            &payload,
        )?;
        match self.clients.todo_list_upsert(&payload).await {
            Ok(todo) => {
                let val = serde_json::to_value(&todo).unwrap_or(Value::Null);
                self.store
                    .mark_action_succeeded(aid, Some(&todo.id), Some(&val))?;
                Ok((true, Some(plan.reason), false))
            }
            Err(err) => {
                self.store.mark_action_failed(aid, &err)?;
                Ok((true, Some(plan.reason), true))
            }
        }
    }

    async fn sync_runway_into_event(&self, event_id: i64) -> Result<RunwaySyncSummary, String> {
        let runway = self.clients.money_ledger_get_runway().await?;
        self.apply_shortfall_sync(event_id, &runway)
            .await
            .map_err(|e| e.to_string())
    }

    async fn apply_shortfall_sync(
        &self,
        event_id: i64,
        runway: &RunwayReport,
    ) -> Result<RunwaySyncSummary, Error> {
        let tracked_open = self.store.list_open_shortfall_keys()?;
        let open_todos = if self.config().todo_list_url.is_some() {
            self.clients
                .todo_list_list(Some(false), None, Some(HOME_BUTLER_SOURCE))
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let plan = plan_shortfall_sync(runway, &tracked_open, &open_todos);
        let mut upserted = 0usize;
        let mut resolved = 0usize;
        let mut failed = 0usize;

        if self.config().todo_list_url.is_some() {
            for item in &plan.upserts {
                let aid = self.store.upsert_action(
                    event_id,
                    &format!("todo:upsert:{}", item.shortfall_key),
                    TargetService::TodoList.as_str(),
                    "todo_upsert",
                    &item.todo_payload,
                )?;
                match self.clients.todo_list_upsert(&item.todo_payload).await {
                    Ok(todo) => {
                        let val = serde_json::to_value(&todo).unwrap_or(Value::Null);
                        self.store
                            .mark_action_succeeded(aid, Some(&todo.id), Some(&val))?;
                        self.store.upsert_tracked_shortfall(
                            &item.shortfall_key,
                            Some(&todo.id),
                            &item.account_name,
                            item.amount_yen,
                            &item.deadline_at,
                        )?;
                        upserted += 1;
                    }
                    Err(err) => {
                        failed += 1;
                        self.store.mark_action_failed(aid, &err)?;
                    }
                }
            }

            for key in &plan.resolve_keys {
                let aid = self.store.upsert_action(
                    event_id,
                    &format!("todo:close:{key}"),
                    TargetService::TodoList.as_str(),
                    "todo_complete_by_key",
                    &json!({"external_key": key}),
                )?;
                match self.complete_open_todos_by_key(key).await {
                    Ok(closed_ids) => {
                        let remote = closed_ids.first().map(String::as_str);
                        self.store.mark_action_succeeded(
                            aid,
                            remote,
                            Some(&json!({"closed_ids": closed_ids})),
                        )?;
                        self.store.mark_shortfall_resolved(key)?;
                        resolved += 1;
                    }
                    Err(err) => {
                        failed += 1;
                        self.store.mark_action_failed(aid, &err)?;
                    }
                }
            }
        }

        let shortfall_count = plan.upserts.len();
        Ok(RunwaySyncSummary {
            event_id: Some(event_id),
            has_shortfall: shortfall_count > 0,
            shortfall_count,
            free_cash_yen: runway.free_cash_yen,
            upserted_shortfalls: upserted,
            resolved_shortfalls: resolved,
            failed_actions: failed,
        })
    }

    /// Polls `shoebox` for documents updated since the persisted cursor and routes them idempotently.
    ///
    /// # Errors
    /// Returns an error if `shoebox` is unreachable.
    pub async fn sync_shoebox(&self) -> Result<ShoeboxSyncResponse, Error> {
        if self.config().shoebox_url.is_none() {
            return Ok(ShoeboxSyncResponse {
                event_id: None,
                processed_documents: 0,
                actions_succeeded: 0,
                actions_failed: 0,
                cursor: self.store.get_sync_state("shoebox_cursor")?,
            });
        }

        let cursor = self.store.get_sync_state("shoebox_cursor")?;
        let docs = self
            .clients
            .shoebox_list_documents(cursor.as_deref(), Some(100))
            .await
            .map_err(Error::Downstream)?;

        if docs.is_empty() {
            return Ok(ShoeboxSyncResponse {
                event_id: None,
                processed_documents: 0,
                actions_succeeded: 0,
                actions_failed: 0,
                cursor,
            });
        }

        let event_id = self.store.create_event(
            "shoebox_poll",
            "shoebox",
            None,
            &format!("書面ポーリング（{} 件）", docs.len()),
            &json!({"cursor_before": cursor, "document_count": docs.len()}),
            "pending",
        )?;

        let mut total_succeeded = 0usize;
        let mut total_failed = 0usize;
        let mut new_cursor = cursor.clone();
        let mut cursor_blocked = false;

        let shoebox_public_base = self.config().shoebox_public_base_url().to_owned();
        let horizon = CalendarHorizon {
            today: self.local_today(),
            lead_days: self.config().calendar_remind_lead_days,
            calendar_enabled: self.clients.google_calendar_enabled(),
        };
        for doc in &docs {
            let planned = plan_shoebox_document_actions_at(doc, &shoebox_public_base, horizon);
            let (ok, fail) = self.execute_planned_actions(event_id, &planned).await?;
            total_succeeded += ok;
            total_failed += fail;
            if fail > 0 {
                cursor_blocked = true;
            } else if !cursor_blocked {
                let ts = doc.cursor_timestamp();
                if !ts.is_empty() {
                    new_cursor = Some(ts.to_owned());
                }
            }
        }

        if let Some(ref c) = new_cursor {
            self.store.set_sync_state("shoebox_cursor", c)?;
        }

        let status = if total_failed > 0 {
            "partial_failure"
        } else {
            "succeeded"
        };
        let summary_text = format!(
            "書面同期完了（対象 {} 件 / 成功 {} / 失敗 {}）",
            docs.len(),
            total_succeeded,
            total_failed
        );
        self.store
            .update_event_status(event_id, status, Some(&summary_text))?;

        Ok(ShoeboxSyncResponse {
            event_id: Some(event_id),
            processed_documents: docs.len(),
            actions_succeeded: total_succeeded,
            actions_failed: total_failed,
            cursor: new_cursor,
        })
    }

    /// Fetches public market prices for holdings in `money-ledger` and pushes updates.
    ///
    /// # Errors
    /// Returns an error if holdings cannot be fetched from `money-ledger`.
    pub async fn sync_market_prices(&self) -> Result<MarketSyncResponse, Error> {
        let holdings = self
            .clients
            .money_ledger_list_holdings()
            .await
            .map_err(Error::Downstream)?;

        let event_id = self.store.create_event(
            "market_prices",
            HOME_BUTLER_SOURCE,
            None,
            &format!("証券時価更新（{} 銘柄）", holdings.len()),
            &json!({"holdings_count": holdings.len()}),
            "pending",
        )?;

        let mut seen = HashSet::new();
        let mut updated = 0usize;
        let mut failed = 0usize;

        for h in &holdings {
            if !seen.insert(h.symbol.clone()) {
                continue;
            }
            let quote = match self
                .quotes
                .fetch_quote(&h.symbol, &h.asset_kind, &h.currency)
                .await
            {
                Ok(q) => q,
                Err(err) => {
                    failed += 1;
                    let aid = self.store.upsert_action(
                        event_id,
                        &format!("market:fetch:{}", h.symbol),
                        TargetService::MarketData.as_str(),
                        "fetch_market_quote",
                        &json!({"symbol": h.symbol, "asset_kind": h.asset_kind, "currency": h.currency}),
                    )?;
                    self.store.mark_action_failed(aid, &err)?;
                    continue;
                }
            };

            let payload = json!({
                "symbol": quote.symbol,
                "price": quote.price,
                "currency": quote.currency,
                "fx_rate_jpy": quote.fx_rate_jpy,
                "as_of": quote.as_of,
            });
            let aid = self.store.upsert_action(
                event_id,
                &format!("market:upsert:{}", h.symbol),
                TargetService::MoneyLedger.as_str(),
                "market_price_upsert",
                &payload,
            )?;
            match self
                .clients
                .money_ledger_upsert_market_price(&payload)
                .await
            {
                Ok(resp) => {
                    self.store
                        .mark_action_succeeded(aid, Some(&h.symbol), Some(&resp))?;
                    updated += 1;
                }
                Err(err) => {
                    failed += 1;
                    self.store.mark_action_failed(aid, &err)?;
                }
            }
        }

        let status = if failed == 0 {
            "succeeded"
        } else if updated > 0 {
            "partial_failure"
        } else {
            "failed"
        };
        let summary_text = format!("証券時価更新完了（成功 {updated} / 失敗 {failed}）");
        self.store
            .update_event_status(event_id, status, Some(&summary_text))?;
        let now_str = self
            .now()
            .format(&Rfc3339)
            .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned());
        let _ = self.store.set_sync_state("last_market_sync_at", &now_str);

        let event = self.store.get_event(event_id)?;
        Ok(MarketSyncResponse {
            event_id,
            status: status.to_owned(),
            holdings_checked: seen.len(),
            updated,
            failed,
            event,
        })
    }

    /// Records an optional Android notification and flags `stale_balance` when applicable.
    ///
    /// # Errors
    /// Returns `Error::Invalid` if title is blank.
    pub fn ingest_notification(
        &self,
        input: &NotificationInput,
    ) -> Result<NotificationIngestResponse, Error> {
        if input.title.trim().is_empty() {
            return Err(Error::Invalid(
                "notification title must not be empty".to_owned(),
            ));
        }
        let stale = is_amount_unknown_bank_notification(input);
        let account_key = if stale {
            let key = input
                .account_hint
                .as_deref()
                .or(input.app_name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("*")
                .to_owned();
            self.store.flag_stale_account(&key, &input.title)?;
            Some(key)
        } else {
            None
        };

        let payload = serde_json::to_value(input).unwrap_or(Value::Null);
        let summary = if stale {
            format!("通知受信（残高要確認フラグ付与）: {}", input.title)
        } else {
            format!("通知受信: {}", input.title)
        };
        let event_id = self.store.create_event(
            "notification",
            input
                .app_name
                .as_deref()
                .or(input.package_name.as_deref())
                .unwrap_or("android"),
            None,
            &summary,
            &payload,
            "succeeded",
        )?;

        Ok(NotificationIngestResponse {
            event_id,
            stale_balance_flagged: stale,
            account_key,
        })
    }

    /// Retries ONLY incomplete (`status != 'succeeded'`) actions for a previously recorded event.
    ///
    /// # Errors
    /// Returns `Error::NotFound` if the event does not exist.
    pub async fn retry_event(&self, event_id: i64) -> Result<EventWithActions, Error> {
        let existing = self.store.get_event(event_id)?;
        let mut any_failed = false;

        for action in &existing.actions {
            if action.status == "succeeded" {
                continue;
            }
            if let Err(err) = self.execute_stored_action(action).await {
                any_failed = true;
                self.store.mark_action_failed(action.id, &err)?;
            }
        }

        let refreshed = self.store.get_event(event_id)?;
        let all_ok = refreshed.actions.iter().all(|a| a.status == "succeeded");
        let new_status = if !any_failed && all_ok {
            "succeeded"
        } else if refreshed.actions.iter().any(|a| a.status == "succeeded") {
            "partial_failure"
        } else {
            "failed"
        };
        self.store.update_event_status(event_id, new_status, None)?;
        self.store.get_event(event_id)
    }

    /// Aggregates live state across `money-ledger`, `todo-list`, `shoebox`, and local `SQLite` audit log.
    ///
    /// # Errors
    /// Returns a DB error if local `SQLite` queries fail.
    pub async fn get_dashboard(&self) -> Result<DashboardResponse, Error> {
        let (ml_health, runway, review_count) = self.fetch_dashboard_runway().await;

        let (todo_health, open_todos) = if self.config().todo_list_url.is_some() {
            match self.clients.todo_list_list(Some(false), None, None).await {
                Ok(items) => ("ok".to_owned(), items),
                Err(_) => ("error".to_owned(), Vec::new()),
            }
        } else {
            ("unconfigured".to_owned(), Vec::new())
        };

        let (shoebox_health, recent_documents) = if self.config().shoebox_url.is_some() {
            match self.clients.shoebox_list_documents(None, Some(10)).await {
                Ok(items) => ("ok".to_owned(), items),
                Err(_) => ("error".to_owned(), Vec::new()),
            }
        } else {
            ("unconfigured".to_owned(), Vec::new())
        };

        let service_ledger_health = if self.config().service_ledger_url.is_some() {
            match self.clients.service_ledger_health().await {
                Ok(_) => "ok".to_owned(),
                Err(_) => "error".to_owned(),
            }
        } else {
            "unconfigured".to_owned()
        };

        let moneytree_sync_pending = open_todos
            .iter()
            .any(|t| t.external_key.as_deref() == Some(MONEYTREE_SYNC_EXTERNAL_KEY));
        let recent_events = self.store.list_events(20, None)?;
        let stale_accounts = self.store.list_stale_accounts()?;
        let gmail_service_audit = self
            .store
            .get_gmail_service_cursor(&self.config().gmail_mailbox)?;

        let google_calendar_health = if self.clients.google_calendar_enabled() {
            "ok".to_owned()
        } else {
            "unconfigured".to_owned()
        };

        Ok(DashboardResponse {
            service_health: ServiceHealth {
                money_ledger: ml_health,
                todo_list: todo_health,
                shoebox: shoebox_health,
                service_ledger: service_ledger_health,
                google_calendar: google_calendar_health,
            },
            gmail_enabled: self.gmail.is_some(),
            calendar_enabled: self.clients.google_calendar_enabled(),
            gmail_service_audit,
            runway,
            review_count,
            open_todos,
            moneytree_sync_pending,
            recent_documents,
            recent_events,
            stale_accounts,
        })
    }

    async fn fetch_dashboard_runway(&self) -> (String, Option<DashboardRunway>, Option<usize>) {
        if self.config().money_ledger_url.is_none() {
            return ("unconfigured".to_owned(), None, None);
        }
        let Ok(rep) = self.clients.money_ledger_get_runway().await else {
            return ("error".to_owned(), None, None);
        };
        let reviews = self
            .clients
            .money_ledger_list_reviews()
            .await
            .ok()
            .map(|v| v.len());
        let shortfalls: Vec<ShortfallItem> = rep
            .bank_runways
            .iter()
            .flat_map(|b| {
                b.events
                    .iter()
                    .filter(|e| e.shortfall_yen > 0)
                    .map(|e| ShortfallItem {
                        account_id: b.account_id,
                        account_name: b.account_name.clone(),
                        bill_id: e.bill_id,
                        title: e.title.clone(),
                        amount_yen: e.amount_yen,
                        shortfall_yen: e.shortfall_yen,
                        funding_deadline_at: e.funding_deadline_at.clone(),
                        retry_deadline_at: e.retry_deadline_at.clone(),
                        shortfall_key: e.shortfall_key.clone(),
                        evidence_url: e.evidence_url.clone(),
                    })
            })
            .collect();
        let has_shortfall = !shortfalls.is_empty();
        let dash_runway = DashboardRunway {
            total_bank_cash_yen: rep.total_bank_cash_yen,
            scheduled_bills_yen: rep.scheduled_bills_yen,
            unbilled_card_spend_yen: rep.unbilled_card_spend_yen,
            free_cash_yen: rep.free_cash_yen,
            last_reconciled_at: rep.last_reconciled_at,
            has_shortfall,
            shortfalls,
        };
        ("ok".to_owned(), Some(dash_runway), reviews)
    }

    /// Scans Google Calendar events within `[today, today + CALENDAR_REMIND_LEAD_DAYS]`,
    /// idempotently promotes each unnotified event to `todo-list`, and emits a push notification.
    ///
    /// # Errors
    /// Returns `Error::Downstream` if listing Google Calendar events fails.
    pub async fn sync_calendar_reminders(&self) -> Result<CalendarSyncResponse, Error> {
        if !self.clients.google_calendar_enabled() {
            return Ok(CalendarSyncResponse {
                enabled: false,
                event_id: None,
                checked_events: 0,
                promoted_todos: 0,
                notifications_sent: 0,
                already_notified: 0,
                failed_actions: 0,
            });
        }

        let today = self.local_today();
        let lead_days = self.config().calendar_remind_lead_days;
        let end_date = today + Duration::days(lead_days);
        let events = self
            .clients
            .google_calendar_list_events(today, end_date, self.config().tz_offset)
            .await
            .map_err(Error::Downstream)?;

        let mut checked_events = 0usize;
        let mut promoted_todos = 0usize;
        let mut notifications_sent = 0usize;
        let mut already_notified = 0usize;
        let mut failed_actions = 0usize;
        let mut audit_event_id: Option<i64> = None;

        for cal_ev in &events {
            let Some(start_date) = cal_ev.start_date() else {
                continue;
            };
            let days_until = (start_date - today).whole_days();
            if days_until < 0 || days_until > lead_days {
                continue;
            }
            checked_events += 1;

            let source_key = cal_ev
                .home_butler_key()
                .map_or_else(|| format!("gcal:event:{}", cal_ev.id), str::to_owned);
            let due_str = start_date.to_string();
            let dedup_key = format!("calendar_lead:{source_key}:{due_str}");
            if self.store.has_push_notification_dedup_key(&dedup_key)? {
                already_notified += 1;
                continue;
            }

            let event_id = if let Some(id) = audit_event_id {
                id
            } else {
                let id = self.store.create_event(
                    "calendar_sync",
                    HOME_BUTLER_SOURCE,
                    None,
                    "Google カレンダー期限巡回",
                    &json!({
                        "today": today.to_string(),
                        "lead_days": lead_days,
                    }),
                    "pending",
                )?;
                audit_event_id = Some(id);
                id
            };

            let (promoted, notified, failed) = self
                .promote_calendar_event(event_id, cal_ev, &source_key, &due_str, &dedup_key)
                .await?;
            promoted_todos += usize::from(promoted);
            notifications_sent += usize::from(notified);
            failed_actions += usize::from(failed);
        }

        if let Some(event_id) = audit_event_id {
            let status = if failed_actions == 0 {
                "succeeded"
            } else if promoted_todos > 0 || notifications_sent > 0 {
                "partial_failure"
            } else {
                "failed"
            };
            let summary_text = format!(
                "カレンダー期限巡回完了（対象 {checked_events} 件 / ToDo投入 {promoted_todos} 件 / 通知 {notifications_sent} 件 / 失敗 {failed_actions} 件）"
            );
            self.store
                .update_event_status(event_id, status, Some(&summary_text))?;
        }

        Ok(CalendarSyncResponse {
            enabled: true,
            event_id: audit_event_id,
            checked_events,
            promoted_todos,
            notifications_sent,
            already_notified,
            failed_actions,
        })
    }

    async fn promote_calendar_event(
        &self,
        event_id: i64,
        cal_ev: &CalendarEvent,
        source_key: &str,
        due_str: &str,
        dedup_key: &str,
    ) -> Result<(bool, bool, bool), Error> {
        let summary = if cal_ev.summary.trim().is_empty() {
            "予定".to_owned()
        } else {
            cal_ev.summary.trim().to_owned()
        };
        let url = cal_ev
            .home_butler_url()
            .or(cal_ev.html_link.as_deref())
            .map(str::to_owned);
        let body = cal_ev
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || format!("Google カレンダー予定（{due_str}）"),
                str::to_owned,
            );

        let mut todo_id: Option<String> = None;
        let mut promoted = false;
        let mut failed = false;
        if self.config().todo_list_url.is_some() {
            let mut payload = json!({
                "title": summary,
                "due": due_str,
                "external_key": source_key,
                "source": HOME_BUTLER_SOURCE,
                "body": body,
            });
            if let Some(ref link) = url {
                payload["url"] = json!(link);
            }
            let aid = self.store.upsert_action(
                event_id,
                &format!("todo:upsert:{source_key}"),
                TargetService::TodoList.as_str(),
                "todo_upsert",
                &payload,
            )?;
            match self.clients.todo_list_upsert(&payload).await {
                Ok(todo) => {
                    let val = serde_json::to_value(&todo).unwrap_or(Value::Null);
                    self.store
                        .mark_action_succeeded(aid, Some(&todo.id), Some(&val))?;
                    todo_id = Some(todo.id);
                    promoted = true;
                }
                Err(err) => {
                    self.store.mark_action_failed(aid, &err)?;
                    failed = true;
                }
            }
        }

        if failed {
            return Ok((promoted, false, true));
        }

        let notif_title = format!("今週やったほうがよくないですか？（{due_str}: {summary}）");
        let notif_payload = json!({
            "calendar_event_id": cal_ev.id,
            "source_key": source_key,
            "due_date": due_str,
            "summary": summary,
            "todo_id": todo_id,
        });
        let notified = self
            .publish_push_notification(
                "calendar_lead",
                Some(dedup_key),
                &notif_title,
                &body,
                url.as_deref(),
                &notif_payload,
            )?
            .is_some();
        Ok((promoted, notified, false))
    }

    /// Checks open `todo-list` items for due `remind_at` timestamps (`YYYY-MM-DDTHH:MM` in configured TZ),
    /// permanently deduplicating per `(todo_id, remind_at)` and emitting push notifications via SSE.
    ///
    /// # Errors
    /// Returns `Error::Downstream` if `todo-list` is unreachable.
    pub async fn check_todo_reminders(&self) -> Result<TodoReminderCheckResponse, Error> {
        if self.config().todo_list_url.is_none() {
            return Ok(TodoReminderCheckResponse {
                checked_todos: 0,
                notified_count: 0,
                notifications: Vec::new(),
            });
        }

        let open_todos = self
            .clients
            .todo_list_list(Some(false), None, None)
            .await
            .map_err(Error::Downstream)?;
        let now = self.now();
        let tz_offset = self.config().tz_offset;
        let checked_todos = open_todos.len();
        let mut notifications = Vec::new();

        for todo in &open_todos {
            let Some(remind_at) = is_todo_remind_due(todo, now, tz_offset) else {
                continue;
            };
            let dedup_key = format!("todo_remind:{}:{remind_at}", todo.id);
            let title = format!("リマインド: {}", todo.title);
            let body = if todo.body.trim().is_empty() {
                format!("予定時刻 {remind_at} になりました。")
            } else {
                todo.body.clone()
            };
            let payload = json!({
                "todo_id": todo.id,
                "title": todo.title,
                "remind_at": remind_at,
                "due": todo.due,
            });
            if let Some(notif) = self.publish_push_notification(
                "todo_remind",
                Some(&dedup_key),
                &title,
                &body,
                todo.url.as_deref(),
                &payload,
            )? {
                notifications.push(notif);
            }
        }

        if !notifications.is_empty() {
            let summary = format!("ToDo 時刻リマインド送信（{} 件）", notifications.len());
            let _ = self.store.create_event(
                "todo_reminder",
                HOME_BUTLER_SOURCE,
                None,
                &summary,
                &json!({
                    "notified_count": notifications.len(),
                    "seqs": notifications.iter().map(|n| n.seq).collect::<Vec<_>>(),
                }),
                "succeeded",
            )?;
        }

        Ok(TodoReminderCheckResponse {
            checked_todos,
            notified_count: notifications.len(),
            notifications,
        })
    }

    /// Builds the current briefing snapshot (latest `seq`, unread reminders, due-this-week, open `ToDos`)
    /// and updates the in-memory briefing cache.
    ///
    /// # Errors
    /// Returns `Error::Downstream` if `todo-list` is configured and unreachable.
    pub async fn get_briefing(&self, since_seq: Option<i64>) -> Result<BriefingResponse, Error> {
        let open_todos = if self.config().todo_list_url.is_some() {
            self.clients
                .todo_list_list(Some(false), None, None)
                .await
                .map_err(Error::Downstream)?
        } else {
            Vec::new()
        };
        let requested_since = since_seq.unwrap_or(0);
        let briefing = self.build_briefing_from_todos(open_todos, requested_since)?;
        if requested_since == 0 {
            self.store_cached_briefing(&briefing);
        } else {
            let full_notifications = self.store.list_push_notifications_since(0, 50)?;
            let full_unread = full_notifications
                .iter()
                .filter(|n| n.kind == "todo_remind")
                .cloned()
                .collect();
            let cached = BriefingResponse {
                unread_reminders: full_unread,
                notifications: full_notifications,
                ..briefing.clone()
            };
            self.store_cached_briefing(&cached);
        }
        Ok(briefing)
    }

    /// Marks a `ToDo` item as completed via `todo-list`, immediately recalculates and updates the
    /// briefing cache, and broadcasts a `briefing_updated` notification to SSE subscribers.
    ///
    /// # Errors
    /// Returns `Error::Invalid` for malformed IDs, `Error::NotFound` if the `ToDo` does not exist
    /// upstream, or `Error::Downstream` if `todo-list` is unconfigured or fails.
    pub async fn complete_todo(&self, id: &str) -> Result<TodoCompleteResponse, Error> {
        let completed = self.clients.todo_list_complete_by_id(id).await?;
        let open_todos = match self.clients.todo_list_list(Some(false), None, None).await {
            Ok(items) => items
                .into_iter()
                .filter(|t| t.id != completed.id && t.done_at.is_none())
                .collect(),
            Err(err) => {
                tracing::warn!(
                    todo_id = %completed.id,
                    error = %err,
                    "failed to refresh open todos after completion; updating cached briefing locally"
                );
                self.cached_briefing()
                    .map(|b| {
                        b.open_todos
                            .into_iter()
                            .filter(|t| t.id != completed.id)
                            .collect()
                    })
                    .unwrap_or_default()
            }
        };

        let pre_briefing = self.build_briefing_from_todos(open_todos, 0)?;
        let title = format!("ToDo 完了: {}", completed.title);
        let body = format!("未完了 ToDo: 残り {} 件", pre_briefing.count);
        let notif_payload = json!({
            "action": "todo_completed",
            "todo_id": completed.id,
            "todo_title": completed.title,
            "date": pre_briefing.date,
            "count": pre_briefing.count,
            "due_this_week_count": pre_briefing.due_this_week.len(),
            "open_todos": pre_briefing.open_todos,
            "due_this_week": pre_briefing.due_this_week,
        });
        let notif = self.publish_push_notification(
            "briefing_updated",
            None,
            &title,
            &body,
            completed.url.as_deref(),
            &notif_payload,
        )?;
        let seq = notif.as_ref().map(|n| n.seq);
        let latest_seq = self.store.latest_push_notification_seq()?;
        let updated_notifications = self.store.list_push_notifications_since(0, 50)?;
        let briefing = BriefingResponse {
            latest_seq,
            notifications: updated_notifications,
            ..pre_briefing
        };
        self.store_cached_briefing(&briefing);

        let _ = self.store.create_event(
            "todo_complete",
            HOME_BUTLER_SOURCE,
            None,
            &title,
            &json!({
                "todo_id": completed.id,
                "todo_title": completed.title,
                "remaining_count": briefing.count,
                "seq": seq,
            }),
            "succeeded",
        )?;

        Ok(TodoCompleteResponse {
            todo: completed,
            briefing,
            seq,
        })
    }

    fn build_briefing_from_todos(
        &self,
        open_todos: Vec<TodoItem>,
        since_seq: i64,
    ) -> Result<BriefingResponse, Error> {
        let today = self.local_today();
        let horizon = today + Duration::days(self.config().calendar_remind_lead_days);
        let due_this_week: Vec<TodoItem> = open_todos
            .iter()
            .filter(|t| {
                t.due
                    .as_deref()
                    .and_then(parse_date_prefix)
                    .is_some_and(|d| d <= horizon)
            })
            .cloned()
            .collect();
        let latest_seq = self.store.latest_push_notification_seq()?;
        let notifications = self.store.list_push_notifications_since(since_seq, 50)?;
        let unread_reminders: Vec<PushNotification> = notifications
            .iter()
            .filter(|n| n.kind == "todo_remind")
            .cloned()
            .collect();
        let count = open_todos.len();

        Ok(BriefingResponse {
            date: today.to_string(),
            latest_seq,
            count,
            open_todos,
            due_this_week,
            unread_reminders,
            notifications,
        })
    }

    /// Issues the morning "おはよう" briefing notification when at least 1 open `ToDo` exists.
    /// Returns `{"status": "empty", "count": 0}` without emitting any notification when 0 open `ToDo`s exist.
    ///
    /// # Errors
    /// Returns `Error::Downstream` if `todo-list` is configured and unreachable.
    pub async fn notify_morning_briefing(&self) -> Result<BriefingNotifyResponse, Error> {
        let open_todos = if self.config().todo_list_url.is_some() {
            self.clients
                .todo_list_list(Some(false), None, None)
                .await
                .map_err(Error::Downstream)?
        } else {
            Vec::new()
        };

        if open_todos.is_empty() {
            let empty_briefing = self.build_briefing_from_todos(Vec::new(), 0)?;
            self.store_cached_briefing(&empty_briefing);
            return Ok(BriefingNotifyResponse {
                status: "empty".to_owned(),
                count: 0,
                seq: None,
                notification: None,
                briefing: None,
            });
        }

        let count = open_todos.len();
        let pre_briefing = self.build_briefing_from_todos(open_todos, 0)?;
        let title = format!("おはようブリーフィング（未完了 ToDo {count} 件）");
        let mut lines = Vec::new();
        if !pre_briefing.due_this_week.is_empty() {
            lines.push(format!("今週期限: {} 件", pre_briefing.due_this_week.len()));
        }
        for todo in pre_briefing.open_todos.iter().take(5) {
            if let Some(ref due) = todo.due {
                lines.push(format!("・{}（期限: {due}）", todo.title));
            } else {
                lines.push(format!("・{}", todo.title));
            }
        }
        let body = lines.join("\n");
        let payload = json!({
            "date": pre_briefing.date,
            "count": count,
            "due_this_week_count": pre_briefing.due_this_week.len(),
            "unread_reminders_count": pre_briefing.unread_reminders.len(),
        });

        let notif = self.publish_push_notification(
            "morning_briefing",
            None,
            &title,
            &body,
            None,
            &payload,
        )?;
        let seq = notif.as_ref().map(|n| n.seq);
        let latest_seq = self.store.latest_push_notification_seq()?;
        let updated_notifications = self.store.list_push_notifications_since(0, 50)?;
        let briefing = BriefingResponse {
            latest_seq,
            notifications: updated_notifications,
            ..pre_briefing
        };
        self.store_cached_briefing(&briefing);

        let _ = self.store.create_event(
            "morning_briefing",
            HOME_BUTLER_SOURCE,
            None,
            &title,
            &payload,
            "succeeded",
        )?;

        Ok(BriefingNotifyResponse {
            status: "notified".to_owned(),
            count,
            seq,
            notification: notif,
            briefing: Some(briefing),
        })
    }

    async fn execute_planned_actions(
        &self,
        event_id: i64,
        planned: &[PlannedAction],
    ) -> Result<(usize, usize), Error> {
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        for plan in planned {
            if plan.target_service == TargetService::ServiceLedger
                && self.config().service_ledger_url.is_none()
            {
                continue;
            }
            if plan.target_service == TargetService::GoogleCalendar
                && !self.clients.google_calendar_enabled()
            {
                continue;
            }
            let aid = self.store.upsert_action(
                event_id,
                &plan.action_key,
                plan.target_service.as_str(),
                &plan.action_type,
                &plan.request_json,
            )?;
            let action = EventAction {
                id: aid,
                event_id,
                action_key: plan.action_key.clone(),
                target_service: plan.target_service.as_str().to_owned(),
                action_type: plan.action_type.clone(),
                request_json: plan.request_json.clone(),
                status: "pending".to_owned(),
                remote_id: None,
                response_json: None,
                error_message: None,
                attempts: 0,
                created_at: String::new(),
                updated_at: String::new(),
            };
            match self.execute_stored_action(&action).await {
                Ok(()) => succeeded += 1,
                Err(err) => {
                    failed += 1;
                    self.store.mark_action_failed(aid, &err)?;
                }
            }
        }
        Ok((succeeded, failed))
    }

    async fn execute_stored_action(&self, action: &EventAction) -> Result<(), String> {
        match action.action_type.as_str() {
            "todo_upsert" => {
                let todo = self.clients.todo_list_upsert(&action.request_json).await?;
                let val = serde_json::to_value(&todo).unwrap_or(Value::Null);
                self.store
                    .mark_action_succeeded(action.id, Some(&todo.id), Some(&val))
                    .map_err(|e| e.to_string())
            }
            "todo_complete_by_key" => {
                let key = action
                    .request_json
                    .get("external_key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing external_key in stored action".to_owned())?;
                let closed = self.complete_open_todos_by_key(key).await?;
                let remote = closed.first().map(String::as_str);
                self.store
                    .mark_action_succeeded(action.id, remote, Some(&json!({"closed_ids": closed})))
                    .map_err(|e| e.to_string())?;
                if key.starts_with("shortfall:") || key.starts_with("money-ledger:shortfall:") {
                    let _ = self.store.mark_shortfall_resolved(key);
                }
                Ok(())
            }
            "bill_upsert" => {
                let resp = self
                    .clients
                    .money_ledger_upsert_bill(&action.request_json)
                    .await?;
                let remote = resp
                    .get("id")
                    .and_then(Value::as_i64)
                    .map(|n| n.to_string());
                self.store
                    .mark_action_succeeded(action.id, remote.as_deref(), Some(&resp))
                    .map_err(|e| e.to_string())
            }
            "market_price_upsert" => {
                let resp = self
                    .clients
                    .money_ledger_upsert_market_price(&action.request_json)
                    .await?;
                let remote = action.request_json.get("symbol").and_then(Value::as_str);
                self.store
                    .mark_action_succeeded(action.id, remote, Some(&resp))
                    .map_err(|e| e.to_string())
            }
            "runway_sync" => {
                let summary = self.sync_runway_into_event(action.event_id).await?;
                let val = serde_json::to_value(&summary).unwrap_or(Value::Null);
                self.store
                    .mark_action_succeeded(action.id, None, Some(&val))
                    .map_err(|e| e.to_string())
            }
            "service_upsert" => {
                let res = self
                    .clients
                    .service_ledger_upsert(&action.request_json)
                    .await?;
                self.try_auto_link_vault_for_service(&res, &action.request_json)
                    .await;
                self.store
                    .mark_action_succeeded(
                        action.id,
                        res.remote_id.as_deref(),
                        Some(&res.response_json),
                    )
                    .map_err(|e| e.to_string())
            }
            "service_reclassify" => self.execute_service_reclassify_action(action).await,
            "service_vault_link" => self.execute_service_vault_link_action(action).await,
            "calendar_upsert" => {
                let req: CalendarUpsertRequest =
                    serde_json::from_value(action.request_json.clone())
                        .map_err(|e| format!("invalid calendar_upsert request: {e}"))?;
                let ev = self.clients.google_calendar_upsert_event(&req).await?;
                let val = serde_json::to_value(&ev).unwrap_or(Value::Null);
                self.store
                    .mark_action_succeeded(action.id, Some(&ev.id), Some(&val))
                    .map_err(|e| e.to_string())
            }
            "tx_upsert" | "tx_enrich" | "holding_trade" => {
                self.execute_gmail_stored_action(action).await
            }
            other => Err(format!(
                "action type '{other}' cannot be automatically retried"
            )),
        }
    }

    async fn execute_gmail_stored_action(&self, action: &EventAction) -> Result<(), String> {
        match action.action_type.as_str() {
            "tx_upsert" => {
                let resp = self
                    .clients
                    .money_ledger_upsert_transaction(&action.request_json)
                    .await?;
                let remote = resp
                    .get("id")
                    .and_then(Value::as_i64)
                    .map(|n| n.to_string());
                self.store
                    .mark_action_succeeded(action.id, remote.as_deref(), Some(&resp))
                    .map_err(|e| e.to_string())
            }
            "tx_enrich" => {
                let tx_id = action
                    .request_json
                    .get("transaction_id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "missing transaction_id in tx_enrich action".to_owned())?;
                let patch = action
                    .request_json
                    .get("patch")
                    .ok_or_else(|| "missing patch in tx_enrich action".to_owned())?;
                let resp = self
                    .clients
                    .money_ledger_patch_transaction(tx_id, patch)
                    .await?;
                self.store
                    .mark_action_succeeded(action.id, Some(&tx_id.to_string()), Some(&resp))
                    .map_err(|e| e.to_string())
            }
            "holding_trade" => {
                let resp = self
                    .clients
                    .money_ledger_apply_holding_trade(&action.request_json)
                    .await?;
                let remote = action.request_json.get("symbol").and_then(Value::as_str);
                self.store
                    .mark_action_succeeded(action.id, remote, Some(&resp))
                    .map_err(|e| e.to_string())
            }
            other => Err(format!(
                "action type '{other}' cannot be automatically retried"
            )),
        }
    }

    async fn complete_open_todos_by_key(&self, external_key: &str) -> Result<Vec<String>, String> {
        let open = self
            .clients
            .todo_list_list(Some(false), Some(external_key), None)
            .await?;
        let mut closed = Vec::new();
        for todo in open {
            self.clients.todo_list_complete(&todo.id).await?;
            closed.push(todo.id);
        }
        Ok(closed)
    }

    async fn execute_service_reclassify_action(&self, action: &EventAction) -> Result<(), String> {
        let service_id = action
            .request_json
            .get("service_id")
            .and_then(Value::as_i64)
            .ok_or_else(|| "missing service_id in service_reclassify action".to_owned())?;
        let cat_str = action
            .request_json
            .get("category")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing category in service_reclassify action".to_owned())?;
        let category = ServiceCategory::parse(cat_str)
            .ok_or_else(|| format!("invalid category in service_reclassify: {cat_str}"))?;
        let updated = self
            .clients
            .service_ledger_patch_category(service_id, category)
            .await?;
        let val = serde_json::to_value(&updated).unwrap_or(Value::Null);
        self.store
            .mark_action_succeeded(action.id, Some(&service_id.to_string()), Some(&val))
            .map_err(|e| e.to_string())
    }

    async fn execute_service_vault_link_action(&self, action: &EventAction) -> Result<(), String> {
        let service_id = action
            .request_json
            .get("service_id")
            .and_then(Value::as_i64)
            .ok_or_else(|| "missing service_id in service_vault_link action".to_owned())?;
        let cipher_id = action
            .request_json
            .get("cipher_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing cipher_id in service_vault_link action".to_owned())?;
        let updated = self
            .clients
            .service_ledger_confirm_vault_link(service_id, cipher_id)
            .await?;
        let val = serde_json::to_value(&updated).unwrap_or(Value::Null);
        self.store
            .mark_action_succeeded(action.id, Some(&service_id.to_string()), Some(&val))
            .map_err(|e| e.to_string())
    }

    /// Best-effort cross-domain Vaultwarden auto-linking after a service upsert (Gmail / Shoebox).
    /// Silently skips when `SERVICE_LEDGER_URL` is unset or when Vaultwarden cache is unavailable.
    pub(crate) async fn try_auto_link_vault_for_service(
        &self,
        res: &ServiceLedgerUpsertResult,
        payload: &Value,
    ) {
        if self.config().service_ledger_url.is_none() {
            return;
        }
        let Some(service_id) = res
            .remote_id
            .as_deref()
            .and_then(|id| id.parse::<i64>().ok())
        else {
            return;
        };
        let Ok(vault_items) = self.clients.service_ledger_list_vault_items().await else {
            return;
        };
        if vault_items.is_empty() {
            return;
        }
        let services = if let Ok(mut list) = self.clients.service_ledger_list_services().await {
            if !list.iter().any(|s| s.id == service_id)
                && let Some(rec) = synthetic_service_record(service_id, payload)
            {
                list.push(rec);
            }
            list
        } else {
            let Some(rec) = synthetic_service_record(service_id, payload) else {
                return;
            };
            vec![rec]
        };
        let plans = plan_existing_service_vault_links(&services, &vault_items);
        for plan in plans.into_iter().filter(|p| p.service_id == service_id) {
            if let Err(err) = self
                .clients
                .service_ledger_confirm_vault_link(plan.service_id, &plan.cipher_id)
                .await
            {
                tracing::warn!(
                    service_id = plan.service_id,
                    cipher_id = %plan.cipher_id,
                    error = %err,
                    "failed to auto-confirm vault link after service upsert"
                );
            }
        }
    }

    /// Bulk-reclassifies existing unclassified/misclassified records in `service-ledger`,
    /// confirms cross-domain Vaultwarden links for existing services, and backfills unlinked
    /// major services from `service-ledger`'s Vaultwarden sync cache.
    /// Idempotent and degrades gracefully when `service-ledger` is not configured.
    ///
    /// # Errors
    /// Returns `Error::Downstream` if fetching current services or vault items fails.
    pub async fn organize_services(
        &self,
        req: &OrganizeServicesRequest,
    ) -> Result<OrganizeServicesResponse, Error> {
        if self.config().service_ledger_url.is_none() {
            return Ok(OrganizeServicesResponse::disabled(req.dry_run));
        }

        let services = self
            .clients
            .service_ledger_list_services()
            .await
            .map_err(Error::Downstream)?;
        let planned_reclassifications = if req.reclassify {
            plan_service_reclassifications(&services)
        } else {
            Vec::new()
        };
        let link_vault = req.link_vault_enabled();
        let vault_items = if link_vault || req.backfill_vault {
            self.clients
                .service_ledger_list_vault_items()
                .await
                .map_err(Error::Downstream)?
        } else {
            Vec::new()
        };
        let planned_vault_links = if link_vault {
            plan_existing_service_vault_links(&services, &vault_items)
        } else {
            Vec::new()
        };
        let planned_backfills = if req.backfill_vault {
            plan_vault_major_service_backfills(&services, &vault_items)
        } else {
            Vec::new()
        };

        if req.dry_run {
            return Ok(OrganizeServicesResponse {
                service_ledger_enabled: true,
                dry_run: true,
                event_id: None,
                total_services: services.len(),
                reclassified: 0,
                vault_linked: 0,
                vault_registered: 0,
                vault_skipped_duplicate: 0,
                failed: 0,
                planned_reclassifications,
                planned_vault_links,
                planned_backfills,
            });
        }

        let event_id = self.store.create_event(
            "service_ledger_organize",
            "service_ledger",
            None,
            "サービス台帳の一括分類・補完を実行中…",
            &json!({
                "total_services": services.len(),
                "planned_reclassifications": planned_reclassifications.len(),
                "planned_vault_links": planned_vault_links.len(),
                "planned_backfills": planned_backfills.len(),
            }),
            "pending",
        )?;

        let (reclassified, reclassify_failed) = self
            .apply_service_reclassifications(event_id, &planned_reclassifications)
            .await?;
        let (vault_linked, link_failed) = self
            .apply_vault_links(event_id, &planned_vault_links)
            .await?;
        let (vault_registered, vault_skipped_duplicate, backfill_failed) = self
            .apply_vault_backfills(event_id, &planned_backfills)
            .await?;
        let counts = OrganizeRunCounts {
            total_services: services.len(),
            reclassified,
            vault_linked,
            vault_registered,
            vault_skipped_duplicate,
            failed: reclassify_failed + link_failed + backfill_failed,
        };

        self.finalize_organize_event(event_id, counts)?;

        Ok(OrganizeServicesResponse {
            service_ledger_enabled: true,
            dry_run: false,
            event_id: Some(event_id),
            total_services: counts.total_services,
            reclassified: counts.reclassified,
            vault_linked: counts.vault_linked,
            vault_registered: counts.vault_registered,
            vault_skipped_duplicate: counts.vault_skipped_duplicate,
            failed: counts.failed,
            planned_reclassifications,
            planned_vault_links,
            planned_backfills,
        })
    }

    async fn apply_service_reclassifications(
        &self,
        event_id: i64,
        plans: &[ServiceReclassifyPlan],
    ) -> Result<(usize, usize), Error> {
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        for plan in plans {
            let req_json = json!({
                "service_id": plan.service_id,
                "category": plan.to_category.as_str(),
            });
            let aid = self.store.upsert_action(
                event_id,
                &format!("service:reclassify:{}", plan.service_id),
                TargetService::ServiceLedger.as_str(),
                "service_reclassify",
                &req_json,
            )?;
            match self
                .clients
                .service_ledger_patch_category(plan.service_id, plan.to_category)
                .await
            {
                Ok(updated) => {
                    let val = serde_json::to_value(&updated).unwrap_or(Value::Null);
                    self.store.mark_action_succeeded(
                        aid,
                        Some(&plan.service_id.to_string()),
                        Some(&val),
                    )?;
                    succeeded += 1;
                }
                Err(err) => {
                    self.store.mark_action_failed(aid, &err)?;
                    failed += 1;
                }
            }
        }
        Ok((succeeded, failed))
    }

    async fn apply_vault_links(
        &self,
        event_id: i64,
        plans: &[VaultLinkPlan],
    ) -> Result<(usize, usize), Error> {
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        for plan in plans {
            let req_json = json!({
                "service_id": plan.service_id,
                "cipher_id": plan.cipher_id,
            });
            let aid = self.store.upsert_action(
                event_id,
                &format!("service:vault_link:{}:{}", plan.service_id, plan.cipher_id),
                TargetService::ServiceLedger.as_str(),
                "service_vault_link",
                &req_json,
            )?;
            match self
                .clients
                .service_ledger_confirm_vault_link(plan.service_id, &plan.cipher_id)
                .await
            {
                Ok(updated) => {
                    let val = serde_json::to_value(&updated).unwrap_or(Value::Null);
                    self.store.mark_action_succeeded(
                        aid,
                        Some(&plan.service_id.to_string()),
                        Some(&val),
                    )?;
                    succeeded += 1;
                }
                Err(err) => {
                    self.store.mark_action_failed(aid, &err)?;
                    failed += 1;
                }
            }
        }
        Ok((succeeded, failed))
    }

    async fn apply_vault_backfills(
        &self,
        event_id: i64,
        plans: &[VaultBackfillPlan],
    ) -> Result<(usize, usize, usize), Error> {
        let mut registered = 0usize;
        let mut skipped_duplicate = 0usize;
        let mut failed = 0usize;
        for plan in plans {
            let Some(payload) = build_service_upsert_payload(
                &plan.service_name,
                plan.website_url.as_deref(),
                &plan.source,
                plan.category,
            ) else {
                continue;
            };
            let aid = self.store.upsert_action(
                event_id,
                &format!("service:vault_backfill:{}", plan.cipher_id),
                TargetService::ServiceLedger.as_str(),
                "service_upsert",
                &payload,
            )?;
            match self.clients.service_ledger_upsert(&payload).await {
                Ok(res) => {
                    if let Some(target_id) = res
                        .remote_id
                        .as_deref()
                        .and_then(|id| id.parse::<i64>().ok())
                        && let Err(link_err) = self
                            .clients
                            .service_ledger_confirm_vault_link(target_id, &plan.cipher_id)
                            .await
                    {
                        tracing::warn!(
                            service_id = target_id,
                            cipher_id = %plan.cipher_id,
                            error = %link_err,
                            "failed to confirm vault link after backfill"
                        );
                    }
                    self.store.mark_action_succeeded(
                        aid,
                        res.remote_id.as_deref(),
                        Some(&res.response_json),
                    )?;
                    if res.duplicate {
                        skipped_duplicate += 1;
                    } else {
                        registered += 1;
                    }
                }
                Err(err) => {
                    self.store.mark_action_failed(aid, &err)?;
                    failed += 1;
                }
            }
        }
        Ok((registered, skipped_duplicate, failed))
    }

    fn finalize_organize_event(
        &self,
        event_id: i64,
        counts: OrganizeRunCounts,
    ) -> Result<(), Error> {
        let applied = counts.reclassified
            + counts.vault_linked
            + counts.vault_registered
            + counts.vault_skipped_duplicate;
        let event_status = if counts.failed > 0 {
            if applied > 0 {
                "partial_failure"
            } else {
                "failed"
            }
        } else {
            "succeeded"
        };
        let summary = if counts.failed > 0 {
            format!(
                "サービス台帳整理完了（再分類 {} 件 / Vault紐付け {} 件 / Vault補完 {} 件 / 重複 {} 件 / 失敗 {} 件）",
                counts.reclassified,
                counts.vault_linked,
                counts.vault_registered,
                counts.vault_skipped_duplicate,
                counts.failed
            )
        } else {
            format!(
                "サービス台帳整理完了（再分類 {} 件 / Vault紐付け {} 件 / Vault補完 {} 件 / 重複 {} 件）",
                counts.reclassified,
                counts.vault_linked,
                counts.vault_registered,
                counts.vault_skipped_duplicate
            )
        };
        self.store.update_event_payload(
            event_id,
            &json!({
                "total_services": counts.total_services,
                "reclassified": counts.reclassified,
                "vault_linked": counts.vault_linked,
                "vault_registered": counts.vault_registered,
                "vault_skipped_duplicate": counts.vault_skipped_duplicate,
                "failed": counts.failed,
            }),
        )?;
        self.store
            .update_event_status(event_id, event_status, Some(&summary))
    }

    /// Reconciles `bank`, `securities`, and `credit_card` services in `service-ledger` against
    /// `money-ledger` accounts and returns unregistered financial account candidates read-only.
    /// Degrades gracefully when either `service-ledger` or `money-ledger` is not configured.
    ///
    /// # Errors
    /// Returns `Error::Downstream` if a configured downstream API call fails.
    pub async fn list_financial_account_candidates(
        &self,
    ) -> Result<FinancialAccountCandidatesResponse, Error> {
        let service_ledger_enabled = self.config().service_ledger_url.is_some();
        let money_ledger_enabled = self.config().money_ledger_url.is_some();
        if !service_ledger_enabled {
            return Ok(FinancialAccountCandidatesResponse {
                service_ledger_enabled: false,
                money_ledger_enabled,
                total_financial_services: 0,
                matched_accounts: 0,
                unregistered_count: 0,
                candidates: Vec::new(),
                matched: Vec::new(),
            });
        }

        let services = self
            .clients
            .service_ledger_list_services()
            .await
            .map_err(Error::Downstream)?;
        let accounts = if money_ledger_enabled {
            self.clients
                .money_ledger_list_accounts()
                .await
                .map_err(Error::Downstream)?
        } else {
            Vec::new()
        };

        let recon = reconcile_financial_account_candidates(&services, &accounts);
        Ok(FinancialAccountCandidatesResponse {
            service_ledger_enabled: true,
            money_ledger_enabled,
            total_financial_services: recon.total_financial_services,
            matched_accounts: recon.matched_accounts,
            unregistered_count: recon.unregistered_count,
            candidates: recon.candidates,
            matched: recon.matched,
        })
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Default, Clone, Copy)]
struct OrganizeRunCounts {
    total_services: usize,
    reclassified: usize,
    vault_linked: usize,
    vault_registered: usize,
    vault_skipped_duplicate: usize,
    failed: usize,
}

fn synthetic_service_record(service_id: i64, payload: &Value) -> Option<ServiceLedgerRecord> {
    let name = payload.get("name").and_then(Value::as_str)?.trim();
    if name.is_empty() {
        return None;
    }
    Some(ServiceLedgerRecord {
        id: service_id,
        name: name.to_owned(),
        website_url: payload
            .get("website_url")
            .and_then(Value::as_str)
            .map(str::to_owned),
        address_change_url: None,
        change_method: "unknown".to_owned(),
        address_status: "unknown".to_owned(),
        category: payload
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("other")
            .to_owned(),
        source: payload
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        note: String::new(),
        vault_links: Vec::new(),
    })
}

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrganizeServicesRequest {
    /// Preview planned category updates, Vaultwarden links, and backfills without writing to `service-ledger`.
    #[serde(default)]
    pub dry_run: bool,
    /// Reclassify existing `other` or known-misclassified records in `service-ledger` (default `true`).
    #[serde(default = "default_true")]
    pub reclassify: bool,
    /// Confirm cross-domain / catalog-matched Vaultwarden links for existing services
    /// (defaults to `backfill_vault`, which is `true`).
    #[serde(default)]
    pub link_vault: Option<bool>,
    /// Backfill unlinked major household/financial services from Vaultwarden sync cache (default `true`).
    #[serde(default = "default_true")]
    pub backfill_vault: bool,
}

impl OrganizeServicesRequest {
    #[must_use]
    pub fn link_vault_enabled(&self) -> bool {
        self.link_vault.unwrap_or(self.backfill_vault)
    }
}

impl Default for OrganizeServicesRequest {
    fn default() -> Self {
        Self {
            dry_run: false,
            reclassify: true,
            link_vault: None,
            backfill_vault: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizeServicesResponse {
    pub service_ledger_enabled: bool,
    pub dry_run: bool,
    pub event_id: Option<i64>,
    pub total_services: usize,
    pub reclassified: usize,
    #[serde(default)]
    pub vault_linked: usize,
    pub vault_registered: usize,
    pub vault_skipped_duplicate: usize,
    pub failed: usize,
    pub planned_reclassifications: Vec<ServiceReclassifyPlan>,
    #[serde(default)]
    pub planned_vault_links: Vec<VaultLinkPlan>,
    pub planned_backfills: Vec<VaultBackfillPlan>,
}

impl OrganizeServicesResponse {
    fn disabled(dry_run: bool) -> Self {
        Self {
            service_ledger_enabled: false,
            dry_run,
            event_id: None,
            total_services: 0,
            reclassified: 0,
            vault_linked: 0,
            vault_registered: 0,
            vault_skipped_duplicate: 0,
            failed: 0,
            planned_reclassifications: Vec::new(),
            planned_vault_links: Vec::new(),
            planned_backfills: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinancialAccountCandidatesResponse {
    pub service_ledger_enabled: bool,
    pub money_ledger_enabled: bool,
    pub total_financial_services: usize,
    pub matched_accounts: usize,
    pub unregistered_count: usize,
    pub candidates: Vec<FinancialAccountCandidate>,
    pub matched: Vec<MatchedFinancialAccount>,
}

fn sanitize_filename(raw: Option<&str>, kind: DetectedFileKind) -> String {
    let fallback = match kind {
        DetectedFileKind::MoneytreeCsv => "moneytree.csv",
        DetectedFileKind::MoneytreeXlsx => "moneytree.xlsx",
        DetectedFileKind::MoneyforwardCsv => "moneyforward.csv",
        DetectedFileKind::PdfDocument => "document.pdf",
        DetectedFileKind::ImageDocument => "document.jpg",
    };
    sanitize_filename_with_fallback(raw, fallback)
}

fn sanitize_filename_with_fallback(raw: Option<&str>, fallback: &str) -> String {
    let Some(name) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback.to_owned();
    };
    let base = std::path::Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback);
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .take(160)
        .collect();
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned
    }
}

/// Helper to summarize shortfall events for testing or logging.
#[must_use]
pub fn count_shortfall_events(events: &[RunwayEvent]) -> usize {
    events.iter().filter(|e| e.shortfall_yen > 0).count()
}
