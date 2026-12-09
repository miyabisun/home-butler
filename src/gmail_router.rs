//! Gmail synchronization, attachment intake, email routing, and idempotent re-execution.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{
    db::{EventWithActions, GmailServiceCursorUpdate, NewGmailMessageRecord},
    domain::{
        DetectedFileKind, MoneyLedgerAccount, MoneyLedgerTransaction, ServiceCategory,
        TargetService, build_service_upsert_payload, detect_file_kind, format_yen,
        infer_service_category, parse_date_prefix, plan_important_notice_actions,
        plan_shoebox_document_actions_at, sha256_hex, shoebox_document_url,
    },
    email_classifier::{
        ClassificationSource, EmailClassification, classify_deterministic, infer_service_name,
        validate_classification,
    },
    email_parse::{
        EmailAttachment, ParsedEmail, extract_display_name, parse_email_headers, parse_rfc822_email,
    },
    error::Error,
    gmail::DEFAULT_HEADER_CHUNK_SIZE,
    gmail_service_audit::{clean_display_name, extract_service_candidate_from_headers},
    orchestrator::Orchestrator,
};

#[derive(Debug, Clone, Serialize)]
pub struct GmailSyncResponse {
    pub enabled: bool,
    pub mailbox: String,
    pub uidvalidity: Option<u32>,
    pub last_uid: Option<u32>,
    pub fetched: usize,
    pub processed: usize,
    pub deduplicated: usize,
    pub failed: usize,
    pub event_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GmailServiceAuditResponse {
    pub enabled: bool,
    pub service_ledger_enabled: bool,
    pub event_id: Option<i64>,
    pub mailbox: String,
    pub uidvalidity: Option<u32>,
    pub last_uid: Option<u32>,
    pub completed: bool,
    pub scanned_messages: usize,
    pub chunks_fetched: usize,
    pub candidate_services: usize,
    pub registered: usize,
    pub skipped_duplicate: usize,
    pub failed: usize,
}

/// Returns true if a transaction merchant name is empty or generic (eligible for EC receipt enrichment).
#[must_use]
pub fn is_generic_or_blank_merchant(merchant: &str) -> bool {
    let trimmed = merchant.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    trimmed.contains("加盟店")
        || trimmed.contains("カード利用")
        || trimmed.contains("クレジット利用")
        || trimmed.contains("不明")
        || lower == "visa"
        || lower == "mastercard"
        || lower == "jcb"
        || lower == "unknown"
}

/// Finds a tentative card transaction within ±24h (±1 day) with the exact same yen amount
/// and a blank or generic merchant name.
#[must_use]
pub fn find_matching_tentative_card_tx<'a>(
    transactions: &'a [MoneyLedgerTransaction],
    amount_yen: i64,
    ordered_on: &str,
) -> Option<&'a MoneyLedgerTransaction> {
    let order_date = parse_date_prefix(ordered_on)?;
    let mut best: Option<(i64, &'a MoneyLedgerTransaction)> = None;
    for tx in transactions {
        if !tx.status.eq_ignore_ascii_case("tentative")
            || tx.amount_yen != amount_yen
            || !is_generic_or_blank_merchant(&tx.merchant)
        {
            continue;
        }
        let Some(tx_date) = parse_date_prefix(&tx.occurred_on) else {
            continue;
        };
        let diff_days = (tx_date - order_date).whole_days().abs();
        if diff_days > 1 {
            continue;
        }
        match best {
            None => best = Some((diff_days, tx)),
            Some((best_diff, best_tx)) => {
                if diff_days < best_diff || (diff_days == best_diff && tx.id > best_tx.id) {
                    best = Some((diff_days, tx));
                }
            }
        }
    }
    best.map(|(_, tx)| tx)
}

/// Resolves an account ID from `money-ledger` accounts matching `kind` and optional `hint`.
#[must_use]
pub fn resolve_account_id(
    accounts: &[MoneyLedgerAccount],
    kind: &str,
    hint: Option<&str>,
) -> Option<i64> {
    let matching_kind: Vec<&MoneyLedgerAccount> = accounts
        .iter()
        .filter(|a| a.kind.eq_ignore_ascii_case(kind))
        .collect();
    if let Some(h) = hint.map(str::trim).filter(|s| !s.is_empty()) {
        let h_lower = h.to_ascii_lowercase();
        if let Some(acc) = matching_kind.iter().find(|a| {
            a.name.to_ascii_lowercase().contains(&h_lower)
                || h_lower.contains(&a.name.to_ascii_lowercase())
                || a.institution.as_deref().is_some_and(|i| {
                    i.to_ascii_lowercase().contains(&h_lower)
                        || h_lower.contains(&i.to_ascii_lowercase())
                })
        }) {
            return Some(acc.id);
        }
    }
    matching_kind.first().map(|a| a.id)
}

impl Orchestrator {
    /// Polls Gmail via the configured `GmailFetcher`, deduplicates by `Message-ID`,
    /// routes attachments and bodies to downstream services, and persists UID cursors.
    ///
    /// # Errors
    /// Returns `Error::Downstream` if IMAP fetch fails.
    pub async fn sync_gmail(&self) -> Result<GmailSyncResponse, Error> {
        let mailbox = self.config().gmail_mailbox.clone();
        let Some(imap) = self.gmail_fetcher() else {
            return Ok(GmailSyncResponse {
                enabled: false,
                mailbox,
                uidvalidity: None,
                last_uid: None,
                fetched: 0,
                processed: 0,
                deduplicated: 0,
                failed: 0,
                event_ids: Vec::new(),
            });
        };

        let cursor = self.store().get_gmail_cursor(&mailbox)?;
        let (last_uv, last_uid) = cursor
            .as_ref()
            .map_or((None, 0), |c| (Some(c.uidvalidity), c.last_uid));

        let batch = imap
            .fetch_since(&mailbox, last_uv, last_uid)
            .await
            .map_err(Error::Downstream)?;

        let mut processed = 0usize;
        let mut deduplicated = 0usize;
        let mut failed = 0usize;
        let mut event_ids = Vec::new();
        let mut max_uid = if last_uv == Some(batch.uidvalidity) {
            last_uid
        } else {
            0
        };

        for raw_msg in &batch.messages {
            let parsed = parse_rfc822_email(
                &raw_msg.raw_rfc822,
                &batch.mailbox,
                batch.uidvalidity,
                raw_msg.uid,
                self.now_utc(),
            );

            if self.store().has_gmail_message_id(&parsed.message_id)? {
                deduplicated += 1;
                if raw_msg.uid > max_uid {
                    max_uid = raw_msg.uid;
                    self.store()
                        .set_gmail_cursor(&batch.mailbox, batch.uidvalidity, max_uid)?;
                }
                continue;
            }

            let ev = self.process_parsed_email(&parsed, None).await?;
            if ev.event.status != "succeeded" {
                failed += 1;
            }
            event_ids.push(ev.event.id);
            processed += 1;

            if raw_msg.uid > max_uid {
                max_uid = raw_msg.uid;
                self.store()
                    .set_gmail_cursor(&batch.mailbox, batch.uidvalidity, max_uid)?;
            }
        }

        if cursor.is_none() || last_uv != Some(batch.uidvalidity) {
            self.store()
                .set_gmail_cursor(&batch.mailbox, batch.uidvalidity, max_uid)?;
        }

        Ok(GmailSyncResponse {
            enabled: true,
            mailbox: batch.mailbox,
            uidvalidity: Some(batch.uidvalidity),
            last_uid: Some(max_uid),
            fetched: batch.messages.len(),
            processed,
            deduplicated,
            failed,
            event_ids,
        })
    }

    /// Scans Gmail message headers in chunks without invoking any LLM, extracts contracted
    /// services statically, and registers only missing entries into `service-ledger`.
    /// Never writes to `money-ledger`, `todo-list`, or `shoebox`, and uses an independent
    /// resumable cursor separate from `sync_gmail`.
    ///
    /// # Errors
    /// Returns `Error::Downstream` if IMAP header scanning fails (after persisting any
    /// completed chunk cursors).
    pub async fn sync_gmail_services(&self) -> Result<GmailServiceAuditResponse, Error> {
        self.sync_gmail_services_with_chunk_size(DEFAULT_HEADER_CHUNK_SIZE)
            .await
    }

    /// Same as [`Self::sync_gmail_services`] with an explicit IMAP `UID FETCH` chunk size.
    ///
    /// # Errors
    /// Returns `Error::Downstream` if IMAP header scanning fails.
    pub async fn sync_gmail_services_with_chunk_size(
        &self,
        chunk_size: usize,
    ) -> Result<GmailServiceAuditResponse, Error> {
        let mailbox = self.config().gmail_mailbox.clone();
        let service_ledger_enabled = self.config().service_ledger_url.is_some();
        let Some(imap) = self.gmail_fetcher() else {
            return Ok(disabled_service_audit_response(
                false,
                service_ledger_enabled,
                mailbox,
            ));
        };
        if !service_ledger_enabled {
            return Ok(disabled_service_audit_response(true, false, mailbox));
        }

        let prev_cursor = self.store().get_gmail_service_cursor(&mailbox)?;
        let (last_uv, last_uid) = prev_cursor
            .as_ref()
            .map_or((None, 0), |c| (Some(c.uidvalidity), c.last_uid));

        let event_id = self.store().create_event(
            "gmail_service_audit",
            "gmail",
            None,
            "Gmail サービス棚卸し実行中…",
            &json!({
                "mailbox": mailbox,
                "resumed_from_uid": last_uid,
            }),
            "pending",
        )?;

        let (tx, rx) = mpsc::channel(4);
        let fetch_fut = imap.stream_headers_since(&mailbox, last_uv, last_uid, chunk_size, tx);
        let consume_fut = self.consume_gmail_service_chunks(
            event_id,
            prev_cursor.as_ref(),
            last_uv,
            last_uid,
            rx,
        );

        let (fetch_res, consume_res) = tokio::join!(fetch_fut, consume_fut);
        let stats = consume_res?;
        self.finalize_gmail_service_audit(event_id, mailbox, stats, fetch_res)
    }

    async fn consume_gmail_service_chunks(
        &self,
        event_id: i64,
        prev_cursor: Option<&crate::db::GmailServiceCursor>,
        last_uv: Option<u32>,
        last_uid: u32,
        mut rx: mpsc::Receiver<crate::gmail::GmailHeaderChunk>,
    ) -> Result<ServiceAuditRunStats, Error> {
        let mut seen_dedup_keys: HashSet<String> = HashSet::new();
        let mut stats = ServiceAuditRunStats {
            uidvalidity: last_uv,
            last_uid,
            ..ServiceAuditRunStats::default()
        };

        while let Some(chunk) = rx.recv().await {
            if stats.uidvalidity != Some(chunk.uidvalidity) {
                stats.last_uid = 0;
            }
            stats.uidvalidity = Some(chunk.uidvalidity);
            if !chunk.headers.is_empty() {
                stats.chunks_fetched += 1;
            }

            for raw_hdr in &chunk.headers {
                stats.scanned_messages += 1;
                let parsed = parse_email_headers(
                    &raw_hdr.raw_headers,
                    &chunk.mailbox,
                    chunk.uidvalidity,
                    raw_hdr.uid,
                    self.now_utc(),
                );
                let Some(candidate) = extract_service_candidate_from_headers(&parsed) else {
                    continue;
                };
                if !seen_dedup_keys.insert(candidate.dedup_key.clone()) {
                    continue;
                }
                stats.candidate_services += 1;
                self.upsert_audit_candidate(event_id, &candidate, &mut stats)
                    .await?;
            }

            stats.last_uid = stats.last_uid.max(chunk.max_uid);
            stats.completed = chunk.is_last_chunk;
            self.persist_service_audit_cursor(
                prev_cursor,
                &chunk.mailbox,
                chunk.uidvalidity,
                &stats,
            )?;
        }

        Ok(stats)
    }

    async fn upsert_audit_candidate(
        &self,
        event_id: i64,
        candidate: &crate::gmail_service_audit::ServiceAuditCandidate,
        stats: &mut ServiceAuditRunStats,
    ) -> Result<(), Error> {
        let source = format_gmail_service_source(&candidate.received_at);
        let Some(payload) = build_service_upsert_payload(
            &candidate.service_name,
            Some(&candidate.website_url),
            &source,
            candidate.category,
        ) else {
            return Ok(());
        };
        let aid = self.store().upsert_action(
            event_id,
            &format!("service:audit:{}", candidate.dedup_key),
            TargetService::ServiceLedger.as_str(),
            "service_upsert",
            &payload,
        )?;
        match self.clients().service_ledger_upsert(&payload).await {
            Ok(res) => {
                self.try_auto_link_vault_for_service(&res, &payload).await;
                self.store().mark_action_succeeded(
                    aid,
                    res.remote_id.as_deref(),
                    Some(&res.response_json),
                )?;
                if res.duplicate {
                    stats.skipped_duplicate += 1;
                } else {
                    stats.registered += 1;
                }
            }
            Err(err) => {
                self.store().mark_action_failed(aid, &err)?;
                stats.failed += 1;
            }
        }
        Ok(())
    }

    fn persist_service_audit_cursor(
        &self,
        prev_cursor: Option<&crate::db::GmailServiceCursor>,
        mailbox: &str,
        uidvalidity: u32,
        stats: &ServiceAuditRunStats,
    ) -> Result<(), Error> {
        let (base_scanned, base_reg, base_skip, base_fail) = match prev_cursor {
            Some(prev)
                if prev.uidvalidity == uidvalidity
                    && (!prev.completed || stats.scanned_messages == 0) =>
            {
                (
                    prev.scanned_messages,
                    prev.registered,
                    prev.skipped_duplicate,
                    prev.failed,
                )
            }
            _ => (0, 0, 0, 0),
        };
        self.store()
            .set_gmail_service_cursor(&GmailServiceCursorUpdate {
                mailbox,
                uidvalidity,
                last_uid: stats.last_uid,
                completed: stats.completed,
                scanned_messages: base_scanned.saturating_add(stats.scanned_messages),
                registered: base_reg.saturating_add(stats.registered),
                skipped_duplicate: base_skip.saturating_add(stats.skipped_duplicate),
                failed: base_fail.saturating_add(stats.failed),
            })
    }

    fn finalize_gmail_service_audit(
        &self,
        event_id: i64,
        mailbox: String,
        stats: ServiceAuditRunStats,
        fetch_res: Result<crate::gmail::GmailHeaderScanSummary, String>,
    ) -> Result<GmailServiceAuditResponse, Error> {
        let payload = json!({
            "mailbox": mailbox,
            "uidvalidity": stats.uidvalidity,
            "last_uid": stats.last_uid,
            "completed": stats.completed && fetch_res.is_ok(),
            "scanned_messages": stats.scanned_messages,
            "chunks_fetched": stats.chunks_fetched,
            "candidate_services": stats.candidate_services,
            "registered": stats.registered,
            "skipped_duplicate": stats.skipped_duplicate,
            "failed": stats.failed,
        });
        self.store().update_event_payload(event_id, &payload)?;

        if let Err(imap_err) = fetch_res {
            let aid = self.store().upsert_action(
                event_id,
                "gmail:header_scan",
                "gmail",
                "imap_header_scan",
                &json!({"mailbox": mailbox, "last_uid": stats.last_uid}),
            )?;
            self.store().mark_action_failed(aid, &imap_err)?;
            let event_status = if stats.chunks_fetched > 0 {
                "partial_failure"
            } else {
                "failed"
            };
            let summary = format!(
                "Gmail サービス棚卸し中断（走査 {} 件 / 新規登録 {} 件 / 重複スキップ {} 件）",
                stats.scanned_messages, stats.registered, stats.skipped_duplicate
            );
            self.store()
                .update_event_status(event_id, event_status, Some(&summary))?;
            return Err(Error::Downstream(imap_err));
        }

        let event_status = if stats.failed > 0 {
            if stats.registered + stats.skipped_duplicate > 0 {
                "partial_failure"
            } else {
                "failed"
            }
        } else {
            "succeeded"
        };
        let summary = if stats.failed > 0 {
            format!(
                "Gmail サービス棚卸し完了（走査 {} 件 / 新規登録 {} 件 / 重複スキップ {} 件 / 失敗 {} 件）",
                stats.scanned_messages, stats.registered, stats.skipped_duplicate, stats.failed
            )
        } else {
            format!(
                "Gmail サービス棚卸し完了（走査 {} 件 / 新規登録 {} 件 / 重複スキップ {} 件）",
                stats.scanned_messages, stats.registered, stats.skipped_duplicate
            )
        };
        self.store()
            .update_event_status(event_id, event_status, Some(&summary))?;

        Ok(GmailServiceAuditResponse {
            enabled: true,
            service_ledger_enabled: true,
            event_id: Some(event_id),
            mailbox,
            uidvalidity: stats.uidvalidity,
            last_uid: Some(stats.last_uid),
            completed: stats.completed,
            scanned_messages: stats.scanned_messages,
            chunks_fetched: stats.chunks_fetched,
            candidate_services: stats.candidate_services,
            registered: stats.registered,
            skipped_duplicate: stats.skipped_duplicate,
            failed: stats.failed,
        })
    }

    /// Re-runs classification and downstream routing for a previously ingested Gmail event,
    /// or falls back to `retry_event` for non-Gmail events.
    ///
    /// # Errors
    /// Returns `Error::NotFound` if the event does not exist.
    pub async fn rerun_event(&self, event_id: i64) -> Result<EventWithActions, Error> {
        let Some(stored) = self.store().get_gmail_message_by_event_id(event_id)? else {
            return self.retry_event(event_id).await;
        };

        let parsed = ParsedEmail {
            mailbox: stored.mailbox,
            uidvalidity: stored.uidvalidity,
            uid: stored.uid,
            message_id: stored.message_id,
            from_raw: stored.from_address.clone(),
            from_email: stored.from_address,
            from_domain: stored.from_domain,
            subject: stored.subject,
            received_at: stored.received_at,
            has_list_unsubscribe: false,
            body_text: stored.body_text,
            attachments: Vec::new(),
        };

        self.process_parsed_email(&parsed, Some(event_id)).await
    }

    async fn process_parsed_email(
        &self,
        email: &ParsedEmail,
        existing_event_id: Option<i64>,
    ) -> Result<EventWithActions, Error> {
        let dedup_key = format!("gmail:msg:{}", email.message_id);
        let event_id = match existing_event_id {
            Some(id) => id,
            None => self.store().create_event(
                "gmail_message",
                "gmail",
                Some(&dedup_key),
                &format!("Gmail 受信: {}", email.subject),
                &json!({
                    "message_id": email.message_id,
                    "from": email.from_email,
                    "from_domain": email.from_domain,
                    "subject": email.subject,
                    "received_at": email.received_at,
                    "uid": email.uid,
                    "attachment_count": email.attachments.len(),
                }),
                "pending",
            )?,
        };

        let (evidence_url, attachment_meta, mut any_failed) =
            self.process_email_attachments(event_id, email).await?;

        let (raw_classification, cls_source, llm_failed) =
            self.classify_email_body(event_id, email).await?;
        if llm_failed {
            any_failed = true;
        }

        let classification = validate_classification(raw_classification, email);
        let cls_json = serde_json::to_value(&classification).unwrap_or(Value::Null);
        let att_json = Value::Array(attachment_meta);

        self.store().save_gmail_message(&NewGmailMessageRecord {
            message_id: &email.message_id,
            mailbox: &email.mailbox,
            uidvalidity: email.uidvalidity,
            uid: email.uid,
            from_address: &email.from_email,
            from_domain: &email.from_domain,
            subject: &email.subject,
            received_at: &email.received_at,
            body_text: &email.body_text,
            attachments_json: &att_json,
            classification_kind: classification.kind_str(),
            classification_source: cls_source.as_str(),
            classification_json: &cls_json,
            event_id: Some(event_id),
        })?;

        self.store().update_event_payload(
            event_id,
            &json!({
                "message_id": email.message_id,
                "from": email.from_email,
                "from_domain": email.from_domain,
                "subject": email.subject,
                "received_at": email.received_at,
                "uid": email.uid,
                "classification_kind": classification.kind_str(),
                "classification_source": cls_source.as_str(),
                "classification": cls_json,
                "evidence_url": evidence_url,
            }),
        )?;

        let (route_summary, route_failed) = self
            .route_email_classification(event_id, email, &classification, evidence_url.as_deref())
            .await?;
        if route_failed {
            any_failed = true;
        }

        let status = if any_failed {
            let refreshed = self.store().get_event(event_id)?;
            if refreshed.actions.iter().any(|a| a.status == "succeeded") {
                "partial_failure"
            } else {
                "failed"
            }
        } else {
            "succeeded"
        };

        self.store()
            .update_event_status(event_id, status, Some(&route_summary))?;
        self.store().get_event(event_id)
    }

    async fn classify_email_body(
        &self,
        event_id: i64,
        email: &ParsedEmail,
    ) -> Result<(EmailClassification, ClassificationSource, bool), Error> {
        if let Some(cls) = classify_deterministic(email) {
            return Ok((cls, ClassificationSource::Deterministic, false));
        }
        let Some(llm) = self.llm_classifier() else {
            return Ok((
                EmailClassification::Ignore {
                    reason: "unclassified_no_llm".to_owned(),
                },
                ClassificationSource::Fallback,
                false,
            ));
        };
        match llm.classify(email).await {
            Ok(cls) => Ok((cls, ClassificationSource::Llm, false)),
            Err(err) => {
                let aid = self.store().upsert_action(
                    event_id,
                    &format!("llm:classify:{}", email.message_id),
                    "llm",
                    "llm_classify",
                    &json!({"subject": email.subject}),
                )?;
                self.store().mark_action_failed(aid, &err)?;
                Ok((
                    EmailClassification::Ignore {
                        reason: format!("llm_error: {err}"),
                    },
                    ClassificationSource::Fallback,
                    true,
                ))
            }
        }
    }

    async fn process_email_attachments(
        &self,
        event_id: i64,
        email: &ParsedEmail,
    ) -> Result<(Option<String>, Vec<Value>, bool), Error> {
        let mut any_failed = false;
        let mut evidence_url: Option<String> = None;
        let mut attachment_meta = Vec::new();

        for (idx, att) in email.attachments.iter().enumerate() {
            attachment_meta.push(json!({
                "index": idx,
                "filename": att.filename,
                "content_type": att.content_type,
                "size": att.bytes.len(),
            }));
            let Ok(kind) = detect_file_kind(&att.bytes, Some(&att.filename)) else {
                continue;
            };
            let (doc_url, failed) = self
                .process_single_attachment(event_id, &email.message_id, idx, att, kind)
                .await?;
            if evidence_url.is_none() {
                evidence_url = doc_url;
            }
            if failed {
                any_failed = true;
            }
        }

        Ok((evidence_url, attachment_meta, any_failed))
    }

    async fn process_single_attachment(
        &self,
        event_id: i64,
        message_id: &str,
        idx: usize,
        att: &EmailAttachment,
        kind: DetectedFileKind,
    ) -> Result<(Option<String>, bool), Error> {
        match kind {
            DetectedFileKind::PdfDocument => {
                let att_key = format!("gmail:att:{message_id}:{idx}");
                let upload_aid = self.store().upsert_action(
                    event_id,
                    &format!("shoebox:upload:{att_key}"),
                    TargetService::Shoebox.as_str(),
                    "shoebox_upload",
                    &json!({"filename": att.filename, "external_key": att_key}),
                )?;
                match self
                    .clients()
                    .shoebox_upload_pdf(att.bytes.clone(), &att.filename, "gmail", &att_key)
                    .await
                {
                    Ok(doc) => {
                        let doc_val = serde_json::to_value(&doc).unwrap_or(Value::Null);
                        self.store().mark_action_succeeded(
                            upload_aid,
                            Some(&doc.id.to_string()),
                            Some(&doc_val),
                        )?;
                        let shoebox_public_base = self.config().shoebox_public_base_url();
                        let doc_url = shoebox_document_url(shoebox_public_base, doc.id);
                        let planned = plan_shoebox_document_actions_at(
                            &doc,
                            shoebox_public_base,
                            self.calendar_horizon(),
                        );
                        let (_, fail_cnt) =
                            self.execute_planned_actions_pub(event_id, &planned).await?;
                        Ok((Some(doc_url), fail_cnt > 0))
                    }
                    Err(err) => {
                        self.store().mark_action_failed(upload_aid, &err)?;
                        Ok((None, true))
                    }
                }
            }
            DetectedFileKind::MoneytreeCsv | DetectedFileKind::MoneytreeXlsx => {
                let digest = sha256_hex(&att.bytes);
                let import_aid = self.store().upsert_action(
                    event_id,
                    &format!("import:moneytree:{digest}"),
                    TargetService::MoneyLedger.as_str(),
                    "import_moneytree",
                    &json!({"filename": att.filename}),
                )?;
                match self
                    .clients()
                    .money_ledger_import_moneytree(att.bytes.clone(), &att.filename)
                    .await
                {
                    Ok(rep) => {
                        let rep_val = serde_json::to_value(&rep).unwrap_or(Value::Null);
                        self.store()
                            .mark_action_succeeded(import_aid, None, Some(&rep_val))?;
                        let _ = self.store().clear_all_stale_accounts();
                        let (_, _, post_failed) =
                            self.finish_moneytree_post_import_pub(event_id).await?;
                        Ok((None, post_failed))
                    }
                    Err(err) => {
                        self.store().mark_action_failed(import_aid, &err)?;
                        Ok((None, true))
                    }
                }
            }
            DetectedFileKind::MoneyforwardCsv => {
                let digest = sha256_hex(&att.bytes);
                let import_aid = self.store().upsert_action(
                    event_id,
                    &format!("import:moneyforward:{digest}"),
                    TargetService::MoneyLedger.as_str(),
                    "import_moneyforward",
                    &json!({"filename": att.filename}),
                )?;
                match self
                    .clients()
                    .money_ledger_import_moneyforward(att.bytes.clone(), &att.filename)
                    .await
                {
                    Ok(rep) => {
                        let rep_val = serde_json::to_value(&rep).unwrap_or(Value::Null);
                        self.store()
                            .mark_action_succeeded(import_aid, None, Some(&rep_val))?;
                        Ok((None, false))
                    }
                    Err(err) => {
                        self.store().mark_action_failed(import_aid, &err)?;
                        Ok((None, true))
                    }
                }
            }
            DetectedFileKind::ImageDocument => Ok((None, false)),
        }
    }

    async fn route_email_classification(
        &self,
        event_id: i64,
        email: &ParsedEmail,
        cls: &EmailClassification,
        evidence_url: Option<&str>,
    ) -> Result<(String, bool), Error> {
        let ext_key = format!("gmail:msg:{}", email.message_id);
        match cls {
            EmailClassification::CardSpendAlert { .. } => {
                self.route_card_spend_alert(event_id, &ext_key, cls, evidence_url)
                    .await
            }
            EmailClassification::EcOrderReceipt { .. } => {
                self.route_ec_receipt(event_id, email, &ext_key, cls, evidence_url)
                    .await
            }
            EmailClassification::BillConfirmed { .. } => {
                self.route_bill_confirmed(event_id, email, &ext_key, cls, evidence_url)
                    .await
            }
            EmailClassification::BankMovement { .. } => {
                self.route_bank_movement(event_id, email, &ext_key, cls, evidence_url)
                    .await
            }
            EmailClassification::SecuritiesTrade { .. } => {
                self.route_securities_trade(event_id, email, &ext_key, cls)
                    .await
            }
            EmailClassification::ImportantNotice { .. } => {
                self.route_important_notice(event_id, email, &ext_key, cls, evidence_url)
                    .await
            }
            EmailClassification::ServiceRegistration { .. } => {
                self.route_service_registration(event_id, email, &ext_key, cls)
                    .await
            }
            EmailClassification::Ignore { reason } => {
                Ok((format!("メール無視（{reason}）: {}", email.subject), false))
            }
        }
    }

    async fn route_card_spend_alert(
        &self,
        event_id: i64,
        ext_key: &str,
        cls: &EmailClassification,
        evidence_url: Option<&str>,
    ) -> Result<(String, bool), Error> {
        let EmailClassification::CardSpendAlert {
            card_hint,
            amount_yen,
            occurred_on,
            merchant,
            memo,
        } = cls
        else {
            return Ok((String::new(), false));
        };
        let accounts = self
            .clients()
            .money_ledger_list_accounts()
            .await
            .unwrap_or_default();
        let account_id =
            resolve_account_id(&accounts, "credit_card", card_hint.as_deref()).unwrap_or(1);
        let mut payload = json!({
            "account_id": account_id,
            "occurred_on": occurred_on,
            "kind": "expense",
            "amount_yen": amount_yen,
            "status": "tentative",
            "merchant": merchant,
            "source": "gmail",
            "external_key": ext_key,
        });
        if let Some(m) = memo {
            payload["memo"] = json!(m);
        }
        if let Some(url) = evidence_url {
            payload["evidence_url"] = json!(url);
        }
        let aid = self.store().upsert_action(
            event_id,
            &format!("tx:upsert:{ext_key}"),
            TargetService::MoneyLedger.as_str(),
            "tx_upsert",
            &payload,
        )?;
        match self
            .clients()
            .money_ledger_upsert_transaction(&payload)
            .await
        {
            Ok(resp) => {
                let remote = resp
                    .get("id")
                    .and_then(Value::as_i64)
                    .map(|n| n.to_string());
                self.store()
                    .mark_action_succeeded(aid, remote.as_deref(), Some(&resp))?;
                let label = if merchant.is_empty() {
                    "店名不明"
                } else {
                    merchant
                };
                Ok((
                    format!("クレカ速報登録: {label}（¥{}）", format_yen(*amount_yen)),
                    false,
                ))
            }
            Err(err) => {
                self.store().mark_action_failed(aid, &err)?;
                Ok((
                    format!("クレカ速報登録失敗（¥{}）", format_yen(*amount_yen)),
                    true,
                ))
            }
        }
    }

    async fn route_ec_receipt(
        &self,
        event_id: i64,
        email: &ParsedEmail,
        ext_key: &str,
        cls: &EmailClassification,
        evidence_url: Option<&str>,
    ) -> Result<(String, bool), Error> {
        let EmailClassification::EcOrderReceipt {
            store_name,
            item_summary,
            amount_yen,
            ordered_on,
            order_url,
        } = cls
        else {
            return Ok((String::new(), false));
        };
        let txs = match self
            .clients()
            .money_ledger_list_tentative_transactions()
            .await
        {
            Ok(list) => list,
            Err(err) => {
                let aid = self.store().upsert_action(
                    event_id,
                    &format!("tx:enrich_lookup:{ext_key}"),
                    TargetService::MoneyLedger.as_str(),
                    "tx_enrich",
                    &json!({"amount_yen": amount_yen, "ordered_on": ordered_on}),
                )?;
                self.store().mark_action_failed(aid, &err)?;
                return Ok((format!("EC領収書照合失敗: {store_name}"), true));
            }
        };
        let Some(matched) = find_matching_tentative_card_tx(&txs, *amount_yen, ordered_on) else {
            return Ok((
                format!(
                    "EC領収書記録（一致する仮明細なし）: {store_name} / {item_summary}（¥{}）",
                    format_yen(*amount_yen)
                ),
                false,
            ));
        };

        let mut patch = json!({
            "merchant": store_name,
            "memo": item_summary,
        });
        if let Some(url) = evidence_url.or(order_url.as_deref()) {
            patch["evidence_url"] = json!(url);
        }
        let aid = self.store().upsert_action(
            event_id,
            &format!("tx:enrich:{}:{}", matched.id, email.message_id),
            TargetService::MoneyLedger.as_str(),
            "tx_enrich",
            &json!({"transaction_id": matched.id, "patch": patch}),
        )?;
        match self
            .clients()
            .money_ledger_patch_transaction(matched.id, &patch)
            .await
        {
            Ok(resp) => {
                self.store().mark_action_succeeded(
                    aid,
                    Some(&matched.id.to_string()),
                    Some(&resp),
                )?;
                Ok((
                    format!(
                        "EC領収書で明細補完: {store_name} / {item_summary}（¥{}）",
                        format_yen(*amount_yen)
                    ),
                    false,
                ))
            }
            Err(err) => {
                self.store().mark_action_failed(aid, &err)?;
                Ok((format!("EC領収書補完失敗: {store_name}"), true))
            }
        }
    }

    async fn route_bill_confirmed(
        &self,
        event_id: i64,
        email: &ParsedEmail,
        ext_key: &str,
        cls: &EmailClassification,
        evidence_url: Option<&str>,
    ) -> Result<(String, bool), Error> {
        let EmailClassification::BillConfirmed {
            issuer,
            title,
            amount_yen,
            due_date,
            account_hint,
            payment_method,
            amount_masked,
        } = cls
        else {
            return Ok((String::new(), false));
        };
        if *amount_masked || amount_yen.is_none() {
            return self
                .handle_masked_bill(
                    event_id,
                    ext_key,
                    issuer,
                    title,
                    account_hint.as_deref(),
                    email,
                )
                .await;
        }

        let amt = amount_yen.unwrap_or(0);
        let due = due_date
            .clone()
            .or_else(|| parse_date_prefix(&email.received_at).map(|d| d.to_string()))
            .unwrap_or_else(|| "1970-01-01".to_owned());
        let accounts = self
            .clients()
            .money_ledger_list_accounts()
            .await
            .unwrap_or_default();
        let withdrawal_id = resolve_account_id(&accounts, "bank", account_hint.as_deref());
        let mut payload = json!({
            "title": title,
            "issuer": issuer,
            "payment_method": payment_method.as_deref().unwrap_or("auto_debit"),
            "due_date": due,
            "amount_yen": amt,
            "source": "gmail",
            "external_key": ext_key,
        });
        if let Some(wid) = withdrawal_id {
            payload["withdrawal_account_id"] = json!(wid);
        }
        if let Some(url) = evidence_url {
            payload["evidence_url"] = json!(url);
        }
        let aid = self.store().upsert_action(
            event_id,
            &format!("bill:upsert:{ext_key}"),
            TargetService::MoneyLedger.as_str(),
            "bill_upsert",
            &payload,
        )?;
        match self.clients().money_ledger_upsert_bill(&payload).await {
            Ok(resp) => {
                let remote = resp
                    .get("id")
                    .and_then(Value::as_i64)
                    .map(|n| n.to_string());
                self.store()
                    .mark_action_succeeded(aid, remote.as_deref(), Some(&resp))?;
                let runway_failed = match self.sync_runway_into_event_pub(event_id).await {
                    Ok(sum) => sum.failed_actions > 0,
                    Err(_) => true,
                };
                let svc_failed = self
                    .maybe_upsert_confirmed_service(
                        event_id,
                        ext_key,
                        issuer,
                        email,
                        Some("bill_confirmed"),
                    )
                    .await?;
                Ok((
                    format!("請求確定登録: {issuer}（¥{}）", format_yen(amt)),
                    runway_failed || svc_failed,
                ))
            }
            Err(err) => {
                self.store().mark_action_failed(aid, &err)?;
                let _ = self
                    .maybe_upsert_confirmed_service(
                        event_id,
                        ext_key,
                        issuer,
                        email,
                        Some("bill_confirmed"),
                    )
                    .await?;
                Ok((format!("請求確定登録失敗: {issuer}"), true))
            }
        }
    }

    async fn route_bank_movement(
        &self,
        event_id: i64,
        email: &ParsedEmail,
        ext_key: &str,
        cls: &EmailClassification,
        evidence_url: Option<&str>,
    ) -> Result<(String, bool), Error> {
        let EmailClassification::BankMovement {
            bank_name,
            account_hint,
            direction,
            amount_yen,
            occurred_on,
            summary,
            amount_masked,
        } = cls
        else {
            return Ok((String::new(), false));
        };
        if *amount_masked || amount_yen.is_none() {
            return self
                .handle_masked_bank_movement(
                    event_id,
                    ext_key,
                    bank_name,
                    summary,
                    account_hint.as_deref(),
                    email,
                )
                .await;
        }

        let amt = amount_yen.unwrap_or(0);
        let accounts = self
            .clients()
            .money_ledger_list_accounts()
            .await
            .unwrap_or_default();
        let account_id = resolve_account_id(
            &accounts,
            "bank",
            account_hint.as_deref().or(Some(bank_name.as_str())),
        )
        .unwrap_or(1);
        let tx_kind = if direction == "income" {
            "income"
        } else {
            "expense"
        };
        let mut payload = json!({
            "account_id": account_id,
            "occurred_on": occurred_on,
            "kind": tx_kind,
            "amount_yen": amt,
            "status": "confirmed",
            "merchant": bank_name,
            "memo": summary,
            "source": "gmail",
            "external_key": ext_key,
        });
        if let Some(url) = evidence_url {
            payload["evidence_url"] = json!(url);
        }
        let aid = self.store().upsert_action(
            event_id,
            &format!("tx:upsert:{ext_key}"),
            TargetService::MoneyLedger.as_str(),
            "tx_upsert",
            &payload,
        )?;
        let (msg, tx_failed) = match self
            .clients()
            .money_ledger_upsert_transaction(&payload)
            .await
        {
            Ok(resp) => {
                let remote = resp
                    .get("id")
                    .and_then(Value::as_i64)
                    .map(|n| n.to_string());
                self.store()
                    .mark_action_succeeded(aid, remote.as_deref(), Some(&resp))?;
                (
                    format!("銀行取引登録: {bank_name}（¥{}）", format_yen(amt)),
                    false,
                )
            }
            Err(err) => {
                self.store().mark_action_failed(aid, &err)?;
                (format!("銀行取引登録失敗: {bank_name}"), true)
            }
        };
        let svc_failed = self
            .maybe_upsert_confirmed_service(
                event_id,
                ext_key,
                bank_name,
                email,
                Some("bank_movement"),
            )
            .await?;
        Ok((msg, tx_failed || svc_failed))
    }

    async fn route_securities_trade(
        &self,
        event_id: i64,
        email: &ParsedEmail,
        ext_key: &str,
        cls: &EmailClassification,
    ) -> Result<(String, bool), Error> {
        let EmailClassification::SecuritiesTrade {
            broker_hint,
            asset_kind,
            symbol,
            name,
            currency,
            side,
            quantity,
            traded_on,
        } = cls
        else {
            return Ok((String::new(), false));
        };
        let accounts = self
            .clients()
            .money_ledger_list_accounts()
            .await
            .unwrap_or_default();
        let account_id =
            resolve_account_id(&accounts, "securities", broker_hint.as_deref()).unwrap_or(1);
        let mut payload = json!({
            "account_id": account_id,
            "asset_kind": asset_kind,
            "symbol": symbol,
            "currency": currency,
            "side": side,
            "quantity": quantity,
            "traded_on": traded_on,
            "external_key": ext_key,
        });
        if let Some(n) = name {
            payload["name"] = json!(n);
        }
        let aid = self.store().upsert_action(
            event_id,
            &format!("holding:trade:{ext_key}"),
            TargetService::MoneyLedger.as_str(),
            "holding_trade",
            &payload,
        )?;
        match self
            .clients()
            .money_ledger_apply_holding_trade(&payload)
            .await
        {
            Ok(resp) => {
                self.store()
                    .mark_action_succeeded(aid, Some(symbol), Some(&resp))?;
                let svc_failed = if let Some(broker) = broker_hint.as_deref() {
                    self.maybe_upsert_confirmed_service(
                        event_id,
                        ext_key,
                        broker,
                        email,
                        Some("securities_trade"),
                    )
                    .await?
                } else {
                    false
                };
                Ok((
                    format!("証券約定反映: {symbol}（{side} {quantity}）"),
                    svc_failed,
                ))
            }
            Err(err) => {
                self.store().mark_action_failed(aid, &err)?;
                if let Some(broker) = broker_hint.as_deref() {
                    let _ = self
                        .maybe_upsert_confirmed_service(
                            event_id,
                            ext_key,
                            broker,
                            email,
                            Some("securities_trade"),
                        )
                        .await?;
                }
                Ok((format!("証券約定反映失敗: {symbol}"), true))
            }
        }
    }

    async fn route_important_notice(
        &self,
        event_id: i64,
        email: &ParsedEmail,
        ext_key: &str,
        cls: &EmailClassification,
        evidence_url: Option<&str>,
    ) -> Result<(String, bool), Error> {
        let EmailClassification::ImportantNotice {
            title,
            due_date,
            url,
            summary,
        } = cls
        else {
            return Ok((String::new(), false));
        };
        let (enriched_title, enriched_body) =
            enrich_important_notice_with_sender(email, title, summary);
        let link = evidence_url.or(url.as_deref());
        let planned = plan_important_notice_actions(
            ext_key,
            &enriched_title,
            due_date.as_deref(),
            link,
            &enriched_body,
            self.calendar_horizon(),
        );
        let (_, failed) = self.execute_planned_actions_pub(event_id, &planned).await?;
        let calendar_only = planned.len() == 1 && planned[0].action_type == "calendar_upsert";
        if failed > 0 {
            if calendar_only {
                Ok((
                    format!("重要連絡 カレンダー登録失敗: {enriched_title}"),
                    true,
                ))
            } else {
                Ok((format!("重要連絡 ToDo 登録失敗: {enriched_title}"), true))
            }
        } else if calendar_only {
            Ok((format!("重要連絡 カレンダー登録: {enriched_title}"), false))
        } else {
            Ok((format!("重要連絡 ToDo 登録: {enriched_title}"), false))
        }
    }

    async fn route_service_registration(
        &self,
        event_id: i64,
        email: &ParsedEmail,
        ext_key: &str,
        cls: &EmailClassification,
    ) -> Result<(String, bool), Error> {
        let EmailClassification::ServiceRegistration {
            service_name,
            website_url,
        } = cls
        else {
            return Ok((String::new(), false));
        };
        if self.config().service_ledger_url.is_none() {
            return Ok((
                format!("サービス登録スキップ（service-ledger 未設定）: {service_name}"),
                false,
            ));
        }
        let category = infer_service_category(
            service_name,
            website_url.as_deref(),
            Some(&email.from_domain),
            Some(&email.subject),
        );
        let failed = self
            .upsert_service_for_email(
                event_id,
                &format!("service:upsert:{ext_key}"),
                service_name,
                website_url.as_deref(),
                &email.received_at,
                category,
            )
            .await?;
        if failed {
            Ok((format!("サービス登録失敗: {service_name}"), true))
        } else {
            Ok((format!("サービス登録: {service_name}"), false))
        }
    }

    async fn handle_masked_bill(
        &self,
        event_id: i64,
        ext_key: &str,
        issuer: &str,
        title: &str,
        account_hint: Option<&str>,
        email: &ParsedEmail,
    ) -> Result<(String, bool), Error> {
        let key = account_hint
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(issuer);
        self.store()
            .flag_stale_account_with_kind(key, "unconfirmed_bill", title)?;
        let (_, _, rem_failed) = self.maybe_issue_sync_reminder_for_event(event_id).await?;
        let svc_failed = self
            .maybe_upsert_confirmed_service(
                event_id,
                ext_key,
                issuer,
                email,
                Some("bill_confirmed"),
            )
            .await?;
        Ok((
            format!("未確定請求到着（金額伏せ字・要突合）: {issuer}"),
            rem_failed || svc_failed,
        ))
    }

    async fn handle_masked_bank_movement(
        &self,
        event_id: i64,
        ext_key: &str,
        bank_name: &str,
        summary: &str,
        account_hint: Option<&str>,
        email: &ParsedEmail,
    ) -> Result<(String, bool), Error> {
        let key = account_hint
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(bank_name);
        self.store()
            .flag_stale_account_with_kind(key, "stale_balance", summary)?;
        let (_, _, rem_failed) = self.maybe_issue_sync_reminder_for_event(event_id).await?;
        let svc_failed = self
            .maybe_upsert_confirmed_service(
                event_id,
                ext_key,
                bank_name,
                email,
                Some("bank_movement"),
            )
            .await?;
        Ok((
            format!("銀行変動検知（金額伏せ字・stale_balance 記録）: {key}"),
            rem_failed || svc_failed,
        ))
    }

    async fn maybe_upsert_confirmed_service(
        &self,
        event_id: i64,
        ext_key: &str,
        service_name: &str,
        email: &ParsedEmail,
        category_hint: Option<&str>,
    ) -> Result<bool, Error> {
        let trimmed = service_name.trim();
        if trimmed.is_empty() || matches!(trimmed, "請求元" | "銀行") {
            return Ok(false);
        }
        let website_url = crate::gmail_service_audit::extract_root_domain(&email.from_domain)
            .filter(|root| {
                !crate::gmail_service_audit::is_excluded_domain(&email.from_domain, root)
            })
            .map(|root| format!("https://{root}"));
        let local_context = match category_hint {
            Some(hint) => format!("{hint} {}", email.subject),
            None => email.subject.clone(),
        };
        let category = infer_service_category(
            trimmed,
            website_url.as_deref(),
            Some(&email.from_domain),
            Some(&local_context),
        );
        self.upsert_service_for_email(
            event_id,
            &format!("service:upsert:{ext_key}"),
            trimmed,
            website_url.as_deref(),
            &email.received_at,
            category,
        )
        .await
    }

    async fn upsert_service_for_email(
        &self,
        event_id: i64,
        action_key: &str,
        service_name: &str,
        website_url: Option<&str>,
        received_at: &str,
        category: ServiceCategory,
    ) -> Result<bool, Error> {
        if self.config().service_ledger_url.is_none() {
            return Ok(false);
        }
        let source = format_gmail_service_source(received_at);
        let Some(payload) =
            build_service_upsert_payload(service_name, website_url, &source, category)
        else {
            return Ok(false);
        };
        let aid = self.store().upsert_action(
            event_id,
            action_key,
            TargetService::ServiceLedger.as_str(),
            "service_upsert",
            &payload,
        )?;
        match self.clients().service_ledger_upsert(&payload).await {
            Ok(res) => {
                self.try_auto_link_vault_for_service(&res, &payload).await;
                self.store().mark_action_succeeded(
                    aid,
                    res.remote_id.as_deref(),
                    Some(&res.response_json),
                )?;
                Ok(false)
            }
            Err(err) => {
                self.store().mark_action_failed(aid, &err)?;
                Ok(true)
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct ServiceAuditRunStats {
    uidvalidity: Option<u32>,
    last_uid: u32,
    completed: bool,
    scanned_messages: usize,
    chunks_fetched: usize,
    candidate_services: usize,
    registered: usize,
    skipped_duplicate: usize,
    failed: usize,
}

fn disabled_service_audit_response(
    enabled: bool,
    service_ledger_enabled: bool,
    mailbox: String,
) -> GmailServiceAuditResponse {
    GmailServiceAuditResponse {
        enabled,
        service_ledger_enabled,
        event_id: None,
        mailbox,
        uidvalidity: None,
        last_uid: None,
        completed: false,
        scanned_messages: 0,
        chunks_fetched: 0,
        candidate_services: 0,
        registered: 0,
        skipped_duplicate: 0,
        failed: 0,
    }
}

/// Enriches an `ImportantNotice` title and body with the sender service name derived from
/// `From` display name / domain so `ToDos` are identifiable even when the subject omits the issuer.
#[must_use]
pub fn enrich_important_notice_with_sender(
    email: &ParsedEmail,
    title: &str,
    summary: &str,
) -> (String, String) {
    let trimmed_title = title.trim();
    let base_title = if trimmed_title.is_empty() {
        "重要なお知らせ"
    } else {
        trimmed_title
    };
    let sender_name = infer_service_name(email);
    let cleaned_display =
        extract_display_name(&email.from_raw).and_then(|d| clean_display_name(&d));

    let enriched_title = match sender_name.as_deref() {
        Some(sender) if !title_mentions_sender(base_title, sender, cleaned_display.as_deref()) => {
            format!("【{sender}】{base_title}")
        }
        _ => base_title.to_owned(),
    };

    let from_email = email.from_email.trim();
    let sender_line = match sender_name.as_deref() {
        Some(sender) if !from_email.is_empty() && !sender.eq_ignore_ascii_case(from_email) => {
            Some(format!("送信元: {sender} ({from_email})"))
        }
        Some(sender) => Some(format!("送信元: {sender}")),
        None if !from_email.is_empty() => Some(format!("送信元: {from_email}")),
        None => None,
    };

    let trimmed_summary = summary.trim();
    let enriched_body = match sender_line {
        Some(_) if trimmed_summary.starts_with("送信元:") => trimmed_summary.to_owned(),
        Some(line) if trimmed_summary.is_empty() => line,
        Some(line) => format!("{line}\n{trimmed_summary}"),
        None => trimmed_summary.to_owned(),
    };

    (enriched_title, enriched_body)
}

fn title_mentions_sender(title: &str, sender: &str, cleaned_display: Option<&str>) -> bool {
    let title_lower = title.to_ascii_lowercase();
    let sender_lower = sender.to_ascii_lowercase();
    if !sender_lower.is_empty() && title_lower.contains(&sender_lower) {
        return true;
    }
    if let Some(display) = cleaned_display
        && display.chars().count() >= 2
        && title_lower.contains(&display.to_ascii_lowercase())
    {
        return true;
    }
    false
}

fn format_gmail_service_source(received_at: &str) -> String {
    if let Some(date) = parse_date_prefix(received_at) {
        let month = u8::from(date.month());
        return format!("Gmail ({:04}-{:02})", date.year(), month);
    }
    "Gmail".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_tentative_card_tx_within_24h_same_amount_and_generic_merchant() {
        let txs = vec![
            MoneyLedgerTransaction {
                id: 1,
                account_id: 2,
                occurred_on: "2026-05-10".to_owned(),
                kind: "expense".to_owned(),
                amount_yen: 4980,
                status: "tentative".to_owned(),
                merchant: "Visa加盟店".to_owned(),
                memo: None,
                source: "gmail".to_owned(),
                external_key: Some("gmail:msg:1".to_owned()),
                evidence_url: None,
            },
            MoneyLedgerTransaction {
                id: 2,
                account_id: 2,
                occurred_on: "2026-05-10".to_owned(),
                kind: "expense".to_owned(),
                amount_yen: 4980,
                status: "tentative".to_owned(),
                merchant: "スターバックス".to_owned(),
                memo: None,
                source: "gmail".to_owned(),
                external_key: Some("gmail:msg:2".to_owned()),
                evidence_url: None,
            },
        ];

        let matched = find_matching_tentative_card_tx(&txs, 4980, "2026-05-11");
        assert_eq!(
            matched.map(|t| t.id),
            Some(1),
            "should match tentative Visa加盟店 tx within 1 day"
        );
        assert!(
            find_matching_tentative_card_tx(&txs, 4980, "2026-05-13").is_none(),
            "tx older than ±24h must not match"
        );
    }

    fn mk_email(from_raw: &str, from_email: &str, from_domain: &str, subject: &str) -> ParsedEmail {
        ParsedEmail {
            mailbox: "INBOX".to_owned(),
            uidvalidity: 1,
            uid: 1,
            message_id: "notice-1@test".to_owned(),
            from_raw: from_raw.to_owned(),
            from_email: from_email.to_owned(),
            from_domain: from_domain.to_owned(),
            subject: subject.to_owned(),
            received_at: "2026-05-10T00:00:00Z".to_owned(),
            has_list_unsubscribe: false,
            body_text: String::new(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn enriches_important_notice_when_subject_omits_sender_name() {
        let known = mk_email(
            "info@sbisec.co.jp",
            "info@sbisec.co.jp",
            "sbisec.co.jp",
            "本人確認手続きのお願い",
        );
        let (title, body) = enrich_important_notice_with_sender(
            &known,
            "本人確認手続きのお願い",
            "2026/05/31 までに提出してください。",
        );
        assert_eq!(
            title, "【SBI証券】本人確認手続きのお願い",
            "known domain sender must prefix subject lacking service name"
        );
        assert_eq!(
            body, "送信元: SBI証券 (info@sbisec.co.jp)\n2026/05/31 までに提出してください。",
            "body must include sender service and address"
        );

        let display = mk_email(
            "\"Acme証券 カスタマーサポート\" <noreply@acme-sec.jp>",
            "noreply@acme-sec.jp",
            "acme-sec.jp",
            "本人確認手続きのお願い",
        );
        let (title2, body2) =
            enrich_important_notice_with_sender(&display, "本人確認手続きのお願い", "");
        assert_eq!(
            title2, "【Acme証券】本人確認手続きのお願い",
            "cleaned From display name must prefix subject"
        );
        assert_eq!(
            body2, "送信元: Acme証券 (noreply@acme-sec.jp)",
            "empty summary still carries sender line"
        );

        let domain_only = mk_email(
            "noreply@mail.example-bank.co.jp",
            "noreply@mail.example-bank.co.jp",
            "mail.example-bank.co.jp",
            "本人確認手続きのお願い",
        );
        let (title3, body3) = enrich_important_notice_with_sender(
            &domain_only,
            "本人確認手続きのお願い",
            "手続きが必要です。",
        );
        assert_eq!(
            title3, "【example-bank.co.jp】本人確認手続きのお願い",
            "root domain must be used as fallback sender name"
        );
        assert!(
            body3.starts_with("送信元: example-bank.co.jp (noreply@mail.example-bank.co.jp)\n"),
            "body must carry root domain sender line"
        );
    }

    #[test]
    fn preserves_title_when_subject_already_mentions_sender_and_still_annotates_body() {
        let sbi = mk_email(
            "SBI証券 <info@sbisec.co.jp>",
            "info@sbisec.co.jp",
            "sbisec.co.jp",
            "【SBI証券】本人確認手続きのお願い",
        );
        let (title, body) = enrich_important_notice_with_sender(
            &sbi,
            "【SBI証券】本人確認手続きのお願い",
            "書類を提出してください。",
        );
        assert_eq!(
            title, "【SBI証券】本人確認手続きのお願い",
            "must not double-prefix when sender name is already in title"
        );
        assert_eq!(
            body, "送信元: SBI証券 (info@sbisec.co.jp)\n書類を提出してください。",
            "body still records explicit sender attribution"
        );

        let jcb = mk_email(
            "JCB <info@jcb.co.jp>",
            "info@jcb.co.jp",
            "jcb.co.jp",
            "【JCB】カード利用停止のお知らせ",
        );
        let (title_jcb, _) =
            enrich_important_notice_with_sender(&jcb, "【JCB】カード利用停止のお知らせ", "確認");
        assert_eq!(
            title_jcb, "【JCB】カード利用停止のお知らせ",
            "must not double-prefix when cleaned display name is already in title"
        );
    }
}
