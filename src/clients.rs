//! HTTP clients for downstream services (`money-ledger`, `todo-list`, `shoebox`, `service-ledger`)
//! and public market quote fetching behind an injectable trait.

use std::{future::Future, pin::Pin, time::Duration};

use reqwest::{Client, multipart};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{Date, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use crate::{
    config::Config,
    domain::{
        MoneyLedgerAccount, MoneyLedgerBill, MoneyLedgerHolding, MoneyLedgerImportReport,
        MoneyLedgerTransaction, RunwayReport, ServiceCategory, ShoeboxDocument, TodoItem,
    },
    error::Error,
    google_calendar::{CalendarEvent, CalendarUpsertRequest, GoogleCalendarClient},
    service_catalog::{ServiceLedgerRecord, ServiceLedgerVaultItem},
};

const CHROME_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";
/// Extended HTTP timeout for `shoebox` document uploads (photo-to-PDF conversion + LLM extraction).
pub const SHOEBOX_UPLOAD_TIMEOUT: Duration = Duration::from_mins(2);

/// Result of calling `service-ledger` `POST /api/services`.
#[derive(Debug, Clone)]
pub struct ServiceLedgerUpsertResult {
    pub remote_id: Option<String>,
    pub duplicate: bool,
    pub response_json: Value,
}

/// One `file` part forwarded to `shoebox` `POST /api/documents`.
#[derive(Debug, Clone)]
pub struct ShoeboxUploadPart {
    pub bytes: Vec<u8>,
    pub filename: String,
    pub mime_type: &'static str,
}

#[derive(Debug, Clone)]
pub struct DownstreamClients {
    http: Client,
    config: Config,
    google_calendar: Option<GoogleCalendarClient>,
}

impl DownstreamClients {
    /// Builds HTTP clients from runtime config.
    ///
    /// # Errors
    /// Returns an error if the underlying TLS/HTTP client or Google Calendar credentials fail to initialize.
    pub fn new(config: Config) -> Result<Self, String> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent(CHROME_USER_AGENT)
            .build()
            .map_err(|e| format!("failed to build HTTP client: {e}"))?;
        let google_calendar = GoogleCalendarClient::from_config(&config, http.clone())?;
        Ok(Self {
            http,
            config,
            google_calendar,
        })
    }

    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    #[must_use]
    pub fn google_calendar_enabled(&self) -> bool {
        self.google_calendar.is_some()
    }

    /// Idempotently upserts an all-day event into Google Calendar.
    ///
    /// # Errors
    /// Returns an error if Google Calendar is not configured or the API request fails.
    pub async fn google_calendar_upsert_event(
        &self,
        req: &CalendarUpsertRequest,
    ) -> Result<CalendarEvent, String> {
        let cal = self
            .google_calendar
            .as_ref()
            .ok_or_else(|| "GOOGLE_CALENDAR_ID is not configured".to_owned())?;
        cal.upsert_all_day_event(req).await
    }

    /// Lists Google Calendar events in `[start_date, end_date_inclusive]`.
    ///
    /// # Errors
    /// Returns an error if Google Calendar is not configured or the API request fails.
    pub async fn google_calendar_list_events(
        &self,
        start_date: Date,
        end_date_inclusive: Date,
        tz_offset: UtcOffset,
    ) -> Result<Vec<CalendarEvent>, String> {
        let cal = self
            .google_calendar
            .as_ref()
            .ok_or_else(|| "GOOGLE_CALENDAR_ID is not configured".to_owned())?;
        cal.list_events_in_range(start_date, end_date_inclusive, tz_offset)
            .await
    }

    fn require_url<'a>(opt: Option<&'a str>, name: &str) -> Result<&'a str, String> {
        opt.ok_or_else(|| format!("{name} is not configured"))
    }

    /// Forwards a Moneytree CSV/XLSX upload to `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_import_moneytree(
        &self,
        bytes: Vec<u8>,
        filename: &str,
    ) -> Result<MoneyLedgerImportReport, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        self.post_statement_import(&format!("{base}/api/import/moneytree"), bytes, filename)
            .await
    }

    /// Forwards a `MoneyForward` CSV upload to `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_import_moneyforward(
        &self,
        bytes: Vec<u8>,
        filename: &str,
    ) -> Result<MoneyLedgerImportReport, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        self.post_statement_import(&format!("{base}/api/import/moneyforward"), bytes, filename)
            .await
    }

    async fn post_statement_import(
        &self,
        url: &str,
        bytes: Vec<u8>,
        filename: &str,
    ) -> Result<MoneyLedgerImportReport, String> {
        let part = multipart::Part::bytes(bytes).file_name(filename.to_owned());
        let form = multipart::Form::new().part("file", part);
        let resp = self
            .http
            .post(url)
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("money-ledger request failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Fetches cashflow runway report from `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_get_runway(&self) -> Result<RunwayReport, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .get(format!("{base}/api/runway"))
            .send()
            .await
            .map_err(|e| format!("money-ledger runway failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Fetches scheduled bills from `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_list_scheduled_bills(&self) -> Result<Vec<MoneyLedgerBill>, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .get(format!("{base}/api/bills"))
            .query(&[("status", "scheduled")])
            .send()
            .await
            .map_err(|e| format!("money-ledger bills failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Fetches reconciliation review items from `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_list_reviews(&self) -> Result<Vec<Value>, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .get(format!("{base}/api/reconciliation/reviews"))
            .send()
            .await
            .map_err(|e| format!("money-ledger reviews failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Upserts a bill into `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_upsert_bill(&self, payload: &Value) -> Result<Value, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .post(format!("{base}/api/bills"))
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("money-ledger upsert bill failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Lists securities holdings from `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_list_holdings(&self) -> Result<Vec<MoneyLedgerHolding>, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .get(format!("{base}/api/holdings"))
            .send()
            .await
            .map_err(|e| format!("money-ledger holdings failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Upserts a market price into `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_upsert_market_price(&self, payload: &Value) -> Result<Value, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .post(format!("{base}/api/market-prices"))
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("money-ledger market-prices failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Lists accounts from `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_list_accounts(&self) -> Result<Vec<MoneyLedgerAccount>, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .get(format!("{base}/api/accounts"))
            .send()
            .await
            .map_err(|e| format!("money-ledger accounts failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Upserts a transaction into `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_upsert_transaction(&self, payload: &Value) -> Result<Value, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .post(format!("{base}/api/transactions"))
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("money-ledger upsert transaction failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Lists tentative transactions from `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_list_tentative_transactions(
        &self,
    ) -> Result<Vec<MoneyLedgerTransaction>, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .get(format!("{base}/api/transactions"))
            .query(&[("status", "tentative")])
            .send()
            .await
            .map_err(|e| format!("money-ledger list transactions failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Patches an existing transaction in `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_patch_transaction(
        &self,
        id: i64,
        payload: &Value,
    ) -> Result<Value, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .patch(format!("{base}/api/transactions/{id}"))
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("money-ledger patch transaction failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Applies a securities holding trade in `money-ledger`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn money_ledger_apply_holding_trade(&self, payload: &Value) -> Result<Value, String> {
        let base = Self::require_url(self.config.money_ledger_url.as_deref(), "MONEY_LEDGER_URL")?;
        let resp = self
            .http
            .post(format!("{base}/api/holdings/trade"))
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("money-ledger holding trade failed: {e}"))?;
        parse_json_response(resp, "money-ledger").await
    }

    /// Upserts a `ToDo` item into `todo-list`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn todo_list_upsert(&self, payload: &Value) -> Result<TodoItem, String> {
        let base = Self::require_url(self.config.todo_list_url.as_deref(), "TODO_LIST_URL")?;
        let resp = self
            .http
            .post(format!("{base}/api/todos"))
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("todo-list upsert failed: {e}"))?;
        parse_json_response(resp, "todo-list").await
    }

    /// Lists `ToDo` items from `todo-list`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn todo_list_list(
        &self,
        done: Option<bool>,
        external_key: Option<&str>,
        source: Option<&str>,
    ) -> Result<Vec<TodoItem>, String> {
        let base = Self::require_url(self.config.todo_list_url.as_deref(), "TODO_LIST_URL")?;
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(d) = done {
            params.push(("done", d.to_string()));
        }
        if let Some(k) = external_key {
            params.push(("external_key", k.to_owned()));
        }
        if let Some(s) = source {
            params.push(("source", s.to_owned()));
        }
        let resp = self
            .http
            .get(format!("{base}/api/todos"))
            .query(&params)
            .send()
            .await
            .map_err(|e| format!("todo-list list failed: {e}"))?;
        parse_json_response(resp, "todo-list").await
    }

    /// Marks an existing `ToDo` item as completed (`done: true`).
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn todo_list_complete(&self, id: &str) -> Result<TodoItem, String> {
        self.todo_list_complete_by_id(id)
            .await
            .map_err(|e| e.to_string())
    }

    /// Marks an existing `ToDo` item as completed (`done: true`), preserving structured HTTP error
    /// kinds (`Error::Invalid`, `Error::NotFound`, `Error::Downstream`).
    ///
    /// # Errors
    /// Returns `Error::Invalid` for malformed IDs or HTTP 400, `Error::NotFound` for HTTP 404,
    /// and `Error::Downstream` when `TODO_LIST_URL` is unset or upstream fails.
    pub async fn todo_list_complete_by_id(&self, id: &str) -> Result<TodoItem, Error> {
        let clean_id = validate_todo_id(id)?;
        let base = self
            .config
            .todo_list_url
            .as_deref()
            .ok_or_else(|| Error::Downstream("TODO_LIST_URL is not configured".to_owned()))?;
        let resp = self
            .http
            .patch(format!("{base}/api/todos/{clean_id}"))
            .json(&json!({"done": true}))
            .send()
            .await
            .map_err(|e| Error::Downstream(format!("todo-list complete failed: {e}")))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| Error::Downstream(format!("todo-list read body failed: {e}")))?;
        if status == reqwest::StatusCode::NOT_FOUND {
            let detail = extract_error_detail(&text);
            let msg = if detail.is_empty() {
                format!("todo '{clean_id}' not found")
            } else {
                detail
            };
            return Err(Error::NotFound(msg));
        }
        if status == reqwest::StatusCode::BAD_REQUEST {
            let detail = extract_error_detail(&text);
            let msg = if detail.is_empty() {
                format!("invalid todo id '{clean_id}'")
            } else {
                detail
            };
            return Err(Error::Invalid(msg));
        }
        if !status.is_success() {
            let snippet: String = text.chars().take(240).collect();
            return Err(Error::Downstream(format!(
                "todo-list HTTP {status}: {snippet}"
            )));
        }
        serde_json::from_str(&text).map_err(|e| {
            Error::Downstream(format!(
                "todo-list invalid JSON ({e}): {}",
                &text[..text.len().min(160)]
            ))
        })
    }

    /// Uploads one PDF or one-or-more image `file` parts to `shoebox`.
    ///
    /// # Errors
    /// Returns an error on connection failure, invalid MIME type, or non-2xx response.
    pub async fn shoebox_upload_document(
        &self,
        parts: Vec<ShoeboxUploadPart>,
        filename: &str,
        source: &str,
        external_key: &str,
    ) -> Result<ShoeboxDocument, String> {
        let base = Self::require_url(self.config.shoebox_url.as_deref(), "SHOEBOX_URL")?;
        let mut form = multipart::Form::new();
        for item in parts {
            let part = multipart::Part::bytes(item.bytes)
                .file_name(item.filename)
                .mime_str(item.mime_type)
                .map_err(|e| format!("invalid upload mime {}: {e}", item.mime_type))?;
            form = form.part("file", part);
        }
        form = form
            .text("filename", filename.to_owned())
            .text("source", source.to_owned())
            .text("external_key", external_key.to_owned());
        let resp = self
            .http
            .post(format!("{base}/api/documents"))
            .timeout(SHOEBOX_UPLOAD_TIMEOUT)
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("shoebox upload failed: {e}"))?;
        parse_json_response(resp, "shoebox").await
    }

    /// Uploads a single PDF document to `shoebox`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn shoebox_upload_pdf(
        &self,
        bytes: Vec<u8>,
        filename: &str,
        source: &str,
        external_key: &str,
    ) -> Result<ShoeboxDocument, String> {
        self.shoebox_upload_document(
            vec![ShoeboxUploadPart {
                bytes,
                filename: filename.to_owned(),
                mime_type: "application/pdf",
            }],
            filename,
            source,
            external_key,
        )
        .await
    }

    /// Lists documents from `shoebox` with optional `updated_since` cursor and `limit`.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn shoebox_list_documents(
        &self,
        updated_since: Option<&str>,
        limit: Option<i64>,
    ) -> Result<Vec<ShoeboxDocument>, String> {
        let base = Self::require_url(self.config.shoebox_url.as_deref(), "SHOEBOX_URL")?;
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(since) = updated_since.filter(|s| !s.trim().is_empty()) {
            params.push(("updated_since", since.to_owned()));
        }
        if let Some(n) = limit {
            params.push(("limit", n.to_string()));
        }
        let resp = self
            .http
            .get(format!("{base}/api/documents"))
            .query(&params)
            .send()
            .await
            .map_err(|e| format!("shoebox list failed: {e}"))?;
        parse_json_response(resp, "shoebox").await
    }

    /// Checks `service-ledger` health endpoint (`GET /api/health`).
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn service_ledger_health(&self) -> Result<Value, String> {
        let base = Self::require_url(
            self.config.service_ledger_url.as_deref(),
            "SERVICE_LEDGER_URL",
        )?;
        let resp = self
            .http
            .get(format!("{base}/api/health"))
            .send()
            .await
            .map_err(|e| format!("service-ledger health failed: {e}"))?;
        parse_json_response(resp, "service-ledger").await
    }

    /// Registers a service into `service-ledger` (`POST /api/services`).
    /// HTTP 409 with `{"code": "duplicate", "existing_id": ...}` is treated as idempotent success
    /// without overwriting the existing record.
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx/non-duplicate HTTP response.
    pub async fn service_ledger_upsert(
        &self,
        payload: &Value,
    ) -> Result<ServiceLedgerUpsertResult, String> {
        let base = Self::require_url(
            self.config.service_ledger_url.as_deref(),
            "SERVICE_LEDGER_URL",
        )?;
        let resp = self
            .http
            .post(format!("{base}/api/services"))
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("service-ledger upsert failed: {e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("service-ledger read body failed: {e}"))?;

        if status == reqwest::StatusCode::CONFLICT
            && let Ok(mut parsed) = serde_json::from_str::<Value>(&text)
            && parsed.get("code").and_then(Value::as_str) == Some("duplicate")
        {
            let existing_id = parsed
                .get("existing_id")
                .and_then(Value::as_i64)
                .map(|n| n.to_string());
            if let Some(obj) = parsed.as_object_mut() {
                obj.insert("duplicate".to_owned(), json!(true));
            }
            return Ok(ServiceLedgerUpsertResult {
                remote_id: existing_id,
                duplicate: true,
                response_json: parsed,
            });
        }

        if !status.is_success() {
            let snippet: String = text.chars().take(240).collect();
            return Err(format!("service-ledger HTTP {status}: {snippet}"));
        }

        let parsed: Value = serde_json::from_str(&text).map_err(|e| {
            format!(
                "service-ledger invalid JSON ({e}): {}",
                &text[..text.len().min(160)]
            )
        })?;
        let remote_id = parsed
            .get("id")
            .and_then(Value::as_i64)
            .map(|n| n.to_string());
        Ok(ServiceLedgerUpsertResult {
            remote_id,
            duplicate: false,
            response_json: parsed,
        })
    }

    /// Lists all services from `service-ledger` (`GET /api/services`).
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn service_ledger_list_services(&self) -> Result<Vec<ServiceLedgerRecord>, String> {
        #[derive(Deserialize)]
        struct SearchPayload {
            #[serde(default)]
            services: Vec<ServiceLedgerRecord>,
        }
        let base = Self::require_url(
            self.config.service_ledger_url.as_deref(),
            "SERVICE_LEDGER_URL",
        )?;
        let resp = self
            .http
            .get(format!("{base}/api/services"))
            .send()
            .await
            .map_err(|e| format!("service-ledger list services failed: {e}"))?;
        let parsed: SearchPayload = parse_json_response(resp, "service-ledger").await?;
        Ok(parsed.services)
    }

    /// Updates a single service's category in `service-ledger` (`PATCH /api/services/{id}`).
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn service_ledger_patch_category(
        &self,
        id: i64,
        category: ServiceCategory,
    ) -> Result<ServiceLedgerRecord, String> {
        let base = Self::require_url(
            self.config.service_ledger_url.as_deref(),
            "SERVICE_LEDGER_URL",
        )?;
        let resp = self
            .http
            .patch(format!("{base}/api/services/{id}"))
            .json(&json!({ "category": category.as_str() }))
            .send()
            .await
            .map_err(|e| format!("service-ledger patch category failed: {e}"))?;
        parse_json_response(resp, "service-ledger").await
    }

    /// Lists cached non-secret Vaultwarden items from `service-ledger` (`GET /api/vaultwarden/items`).
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn service_ledger_list_vault_items(
        &self,
    ) -> Result<Vec<ServiceLedgerVaultItem>, String> {
        #[derive(Deserialize)]
        struct VaultItemsPayload {
            #[serde(default)]
            items: Vec<ServiceLedgerVaultItem>,
        }
        let base = Self::require_url(
            self.config.service_ledger_url.as_deref(),
            "SERVICE_LEDGER_URL",
        )?;
        let resp = self
            .http
            .get(format!("{base}/api/vaultwarden/items"))
            .send()
            .await
            .map_err(|e| format!("service-ledger list vault items failed: {e}"))?;
        let parsed: VaultItemsPayload = parse_json_response(resp, "service-ledger").await?;
        Ok(parsed.items)
    }

    /// Confirms a Vaultwarden link on a service in `service-ledger`
    /// (`PUT /api/services/{service_id}/vault-links/{cipher_id}`).
    ///
    /// # Errors
    /// Returns an error on connection failure or non-2xx response.
    pub async fn service_ledger_confirm_vault_link(
        &self,
        service_id: i64,
        cipher_id: &str,
    ) -> Result<ServiceLedgerRecord, String> {
        let base = Self::require_url(
            self.config.service_ledger_url.as_deref(),
            "SERVICE_LEDGER_URL",
        )?;
        let resp = self
            .http
            .put(format!(
                "{base}/api/services/{service_id}/vault-links/{cipher_id}"
            ))
            .send()
            .await
            .map_err(|e| format!("service-ledger confirm vault link failed: {e}"))?;
        parse_json_response(resp, "service-ledger").await
    }
}

/// Validates a `todo-list` item ID so it cannot traverse or inject URL path segments.
///
/// # Errors
/// Returns `Error::Invalid` when empty, overly long, or containing path/query/control characters.
pub fn validate_todo_id(raw: &str) -> Result<&str, Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(Error::Invalid("todo id must not be empty".to_owned()));
    }
    if trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '?' | '#' | '%')
        })
    {
        return Err(Error::Invalid("invalid todo id".to_owned()));
    }
    Ok(trimmed)
}

fn extract_error_detail(body: &str) -> String {
    if let Ok(parsed) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = parsed.get("message").and_then(Value::as_str) {
            let trimmed = msg.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(240).collect();
            }
        }
        if let Some(err) = parsed.get("error").and_then(Value::as_str) {
            let trimmed = err.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(240).collect();
            }
        }
    }
    body.trim().chars().take(240).collect()
}

async fn parse_json_response<T: for<'de> Deserialize<'de>>(
    resp: reqwest::Response,
    service: &str,
) -> Result<T, String> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("{service} read body failed: {e}"))?;
    if !status.is_success() {
        let snippet: String = text.chars().take(240).collect();
        return Err(format!("{service} HTTP {status}: {snippet}"));
    }
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "{service} invalid JSON ({e}): {}",
            &text[..text.len().min(160)]
        )
    })
}

// ---- Market quote provider trait ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketQuote {
    pub symbol: String,
    pub price: f64,
    pub currency: String,
    pub fx_rate_jpy: f64,
    pub as_of: String,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait MarketQuoteProvider: Send + Sync {
    fn fetch_quote<'a>(
        &'a self,
        symbol: &'a str,
        asset_kind: &'a str,
        currency: &'a str,
    ) -> BoxFuture<'a, Result<MarketQuote, String>>;
}

#[derive(Debug, Clone)]
pub struct HttpMarketQuoteProvider {
    http: Client,
}

impl HttpMarketQuoteProvider {
    /// Creates a public HTTP market quote provider using latest Chrome User-Agent.
    ///
    /// # Errors
    /// Returns an error if the HTTP client cannot be built.
    pub fn new() -> Result<Self, String> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .user_agent(CHROME_USER_AGENT)
            .build()
            .map_err(|e| format!("failed to build market HTTP client: {e}"))?;
        Ok(Self { http })
    }

    async fn fetch_yahoo_price(&self, yahoo_symbol: &str) -> Result<(f64, String), String> {
        let url = format!(
            "https://query1.finance.yahoo.com/v8/finance/chart/{yahoo_symbol}?interval=1d&range=5d"
        );
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("quote fetch {yahoo_symbol} failed: {e}"))?;
        let v: Value = parse_json_response(resp, "market_data").await?;
        let meta = v
            .pointer("/chart/result/0/meta")
            .ok_or_else(|| format!("missing chart meta for {yahoo_symbol}"))?;
        let price = meta
            .get("regularMarketPrice")
            .and_then(Value::as_f64)
            .or_else(|| meta.get("chartPreviousClose").and_then(Value::as_f64))
            .ok_or_else(|| format!("missing price for {yahoo_symbol}"))?;
        let as_of = meta
            .get("regularMarketTime")
            .and_then(Value::as_i64)
            .and_then(|ts| OffsetDateTime::from_unix_timestamp(ts).ok())
            .and_then(|dt| dt.format(&Rfc3339).ok())
            .unwrap_or_else(|| {
                OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
            });
        Ok((price, as_of))
    }
}

impl MarketQuoteProvider for HttpMarketQuoteProvider {
    fn fetch_quote<'a>(
        &'a self,
        symbol: &'a str,
        asset_kind: &'a str,
        currency: &'a str,
    ) -> BoxFuture<'a, Result<MarketQuote, String>> {
        Box::pin(async move {
            let query_symbol = if asset_kind == "jp_stock" && !symbol.contains('.') {
                format!("{symbol}.T")
            } else {
                symbol.to_owned()
            };
            let (price, as_of) = self.fetch_yahoo_price(&query_symbol).await?;
            let fx_rate_jpy = if currency.eq_ignore_ascii_case("JPY") {
                1.0
            } else {
                let pair = format!("{}JPY=X", currency.to_ascii_uppercase());
                let (rate, _) = self.fetch_yahoo_price(&pair).await?;
                rate
            };
            Ok(MarketQuote {
                symbol: symbol.to_owned(),
                price,
                currency: currency.to_ascii_uppercase(),
                fx_rate_jpy,
                as_of,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_todo_id_accepts_normal_ids_and_rejects_traversal_or_blank() {
        assert_eq!(
            validate_todo_id("todo-1").expect("valid slug"),
            "todo-1",
            "slug todo id must be accepted"
        );
        assert_eq!(
            validate_todo_id("550e8400-e29b-41d4-a716-446655440000").expect("valid uuid"),
            "550e8400-e29b-41d4-a716-446655440000",
            "uuid todo id must be accepted"
        );
        for bad in [
            "", "   ", "..", "../other", "a/b", "a\\b", "a?b=1", "a#frag", "a%2fb", "a b", "a\nb",
        ] {
            assert!(
                matches!(validate_todo_id(bad), Err(Error::Invalid(_))),
                "bad id '{bad}' must be rejected with Error::Invalid"
            );
        }
    }
}
