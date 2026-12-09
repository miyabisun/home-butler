//! Pure domain models, file-type detection, and orchestration planning rules.

use std::collections::{HashMap, HashSet};

use rmcp::schemars;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::{
    Date, OffsetDateTime, PrimitiveDateTime, UtcOffset, format_description::well_known::Rfc3339,
};

pub use crate::service_catalog::{ServiceCategory, infer_service_category};

pub const MONEYTREE_SYNC_EXTERNAL_KEY: &str = "home-butler:moneytree-sync";
pub const HOME_BUTLER_SOURCE: &str = "home-butler";
/// Maximum total uploaded bytes accepted by `POST /api/ingest/file` (50 MiB).
pub const MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024;
/// Maximum number of image pages accepted in a single multipart document upload.
pub const MAX_UPLOAD_PHOTO_PAGES: usize = 20;
/// Maximum age (in days before `today`) for a past Shoebox document to still create open `ToDo`s.
pub const SHOEBOX_PAST_DOCUMENT_MAX_AGE_DAYS: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectedFileKind {
    MoneytreeCsv,
    MoneytreeXlsx,
    MoneyforwardCsv,
    PdfDocument,
    ImageDocument,
}

impl DetectedFileKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MoneytreeCsv => "moneytree_csv",
            Self::MoneytreeXlsx => "moneytree_xlsx",
            Self::MoneyforwardCsv => "moneyforward_csv",
            Self::PdfDocument => "pdf_document",
            Self::ImageDocument => "image_document",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

impl ImageFormat {
    #[must_use]
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
        }
    }

    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }
}

/// One raw `file` part extracted from a multipart upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedFilePart {
    pub bytes: Vec<u8>,
    pub filename: Option<String>,
}

/// Computes lowercase hex SHA-256 of raw bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    finalize_sha256_hex(hasher)
}

/// Computes an order-sensitive, length-delimited lowercase hex SHA-256 over uploaded file parts.
#[must_use]
pub fn ordered_parts_sha256_hex(parts: &[UploadedFilePart]) -> String {
    let mut hasher = Sha256::new();
    let count = u64::try_from(parts.len()).unwrap_or(u64::MAX);
    hasher.update(count.to_be_bytes());
    for part in parts {
        let len = u64::try_from(part.bytes.len()).unwrap_or(u64::MAX);
        hasher.update(len.to_be_bytes());
        hasher.update(&part.bytes);
    }
    finalize_sha256_hex(hasher)
}

fn finalize_sha256_hex(hasher: Sha256) -> String {
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Detects JPEG, PNG, or WebP from magic bytes.
#[must_use]
pub fn detect_image_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.len() >= 3 && bytes[0..3] == [0xFF, 0xD8, 0xFF] {
        return Some(ImageFormat::Jpeg);
    }
    if bytes.len() >= 8 && bytes[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some(ImageFormat::Png);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(ImageFormat::Webp);
    }
    None
}

/// Formats an integer yen amount with thousands separators (e.g. `35000` -> `"35,000"`).
#[must_use]
pub fn format_yen(amount: i64) -> String {
    let neg = amount < 0;
    let digits = amount.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + usize::from(neg));
    if neg {
        out.push('-');
    }
    for (idx, ch) in digits.chars().enumerate() {
        let rem = digits.len() - idx;
        if idx > 0 && rem.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Decodes UTF-8 (with optional BOM) or `Shift_JIS/CP932` text bytes.
#[must_use]
pub fn decode_csv_text(bytes: &[u8]) -> String {
    let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(stripped) {
        return s.to_owned();
    }
    let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(stripped);
    decoded.into_owned()
}

/// Detects whether an uploaded file is a PDF, image (JPEG/PNG/WebP), Moneytree CSV/XLSX, or `MoneyForward` CSV.
///
/// # Errors
/// Returns an error if the file is empty, malformed PDF/image, or unrecognized format.
pub fn detect_file_kind(bytes: &[u8], filename: Option<&str>) -> Result<DetectedFileKind, String> {
    if bytes.is_empty() {
        return Err("uploaded file is empty".to_owned());
    }
    let ext = filename
        .and_then(|name| name.trim().rsplit('.').next())
        .map(str::to_ascii_lowercase);

    if bytes.starts_with(b"%PDF-") {
        return Ok(DetectedFileKind::PdfDocument);
    }
    if ext.as_deref() == Some("pdf") {
        return Err("file has .pdf extension but does not start with %PDF-".to_owned());
    }

    if detect_image_format(bytes).is_some() {
        return Ok(DetectedFileKind::ImageDocument);
    }
    if matches!(ext.as_deref(), Some("jpg" | "jpeg" | "png" | "webp")) {
        return Err("file has image extension but is not a valid JPEG/PNG/WebP image".to_owned());
    }

    if (bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04") || ext.as_deref() == Some("xlsx") {
        return Ok(DetectedFileKind::MoneytreeXlsx);
    }

    let text = decode_csv_text(bytes);
    let header_line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| "uploaded CSV contains no header line".to_owned())?;

    let normalized = header_line
        .replace('（', "(")
        .replace('）', ")")
        .replace('　', " ")
        .to_ascii_lowercase();

    let is_moneyforward = normalized.contains("計算対象")
        && (normalized.contains("保有金融機関")
            || normalized.contains("大項目")
            || normalized.contains("金額(円)"));
    if is_moneyforward {
        return Ok(DetectedFileKind::MoneyforwardCsv);
    }

    let has_date = normalized.contains("日付") || normalized.contains("date");
    let has_amount = normalized.contains("金額") || normalized.contains("amount");
    if has_date && has_amount {
        return Ok(DetectedFileKind::MoneytreeCsv);
    }

    Err(
        "unsupported file format: expected Moneytree CSV/XLSX, MoneyForward CSV, PDF, or JPEG/PNG/WebP image"
            .to_owned(),
    )
}

/// Validates and classifies a single or multi-part file upload batch.
///
/// # Errors
/// Returns an error if the batch is empty, exceeds [`MAX_UPLOAD_PHOTO_PAGES`], contains any empty
/// file, exceeds [`MAX_UPLOAD_BYTES`] in total, or mixes images with non-image files.
pub fn classify_upload_batch(parts: &[UploadedFilePart]) -> Result<DetectedFileKind, String> {
    if parts.is_empty() {
        return Err("missing 'file' field in multipart upload".to_owned());
    }
    if parts.len() > MAX_UPLOAD_PHOTO_PAGES {
        return Err(format!(
            "too many files in one upload (max {MAX_UPLOAD_PHOTO_PAGES})"
        ));
    }

    let mut total_bytes = 0usize;
    for part in parts {
        if part.bytes.is_empty() {
            return Err("uploaded file is empty".to_owned());
        }
        total_bytes = total_bytes.saturating_add(part.bytes.len());
        if total_bytes > MAX_UPLOAD_BYTES {
            return Err("uploaded files exceed 50 MiB limit".to_owned());
        }
    }

    if parts.len() == 1 {
        return detect_file_kind(&parts[0].bytes, parts[0].filename.as_deref());
    }

    if parts
        .iter()
        .all(|p| detect_image_format(&p.bytes).is_some())
    {
        Ok(DetectedFileKind::ImageDocument)
    } else {
        Err(
            "multiple files are only supported for JPEG/PNG/WebP images; cannot mix with PDF/CSV/XLSX"
                .to_owned(),
        )
    }
}

// ---- Downstream service DTOs ----

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunwayEvent {
    pub bill_id: i64,
    pub title: String,
    pub issuer: String,
    pub due_date: String,
    pub effective_date: String,
    pub amount_yen: i64,
    pub balance_before_yen: i64,
    pub balance_after_yen: i64,
    pub shortfall_yen: i64,
    pub funding_deadline_at: String,
    #[serde(default)]
    pub retry_deadline_at: Option<String>,
    pub shortfall_key: String,
    #[serde(default)]
    pub evidence_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BankRunway {
    pub account_id: i64,
    pub account_name: String,
    #[serde(default)]
    pub institution: Option<String>,
    pub current_balance_yen: i64,
    pub funding_cutoff_days_before: i32,
    pub funding_cutoff_time: String,
    #[serde(default)]
    pub retry_cutoff_time: Option<String>,
    pub has_shortfall: bool,
    pub max_shortfall_yen: i64,
    #[serde(default)]
    pub events: Vec<RunwayEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManualBillEvent {
    pub bill_id: i64,
    pub title: String,
    pub issuer: String,
    pub due_date: String,
    pub effective_date: String,
    pub amount_yen: i64,
    #[serde(default)]
    pub evidence_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunwayReport {
    pub total_bank_cash_yen: i64,
    pub scheduled_bills_yen: i64,
    pub unbilled_card_spend_yen: i64,
    pub total_unpaid_debt_yen: i64,
    pub free_cash_yen: i64,
    #[serde(default)]
    pub last_reconciled_at: Option<String>,
    #[serde(default)]
    pub bank_runways: Vec<BankRunway>,
    #[serde(default)]
    pub manual_bills: Vec<ManualBillEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoneyLedgerBill {
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoneyLedgerAccount {
    pub id: i64,
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub institution: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoneyLedgerTransaction {
    pub id: i64,
    pub account_id: i64,
    pub occurred_on: String,
    pub kind: String,
    pub amount_yen: i64,
    pub status: String,
    #[serde(default)]
    pub merchant: String,
    #[serde(default)]
    pub memo: Option<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub external_key: Option<String>,
    #[serde(default)]
    pub evidence_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoneyLedgerHolding {
    pub id: i64,
    pub account_id: i64,
    pub asset_kind: String,
    pub symbol: String,
    pub name: String,
    pub currency: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoneyLedgerImportReport {
    pub provider: String,
    pub dry_run: bool,
    pub total_rows: usize,
    pub imported: usize,
    pub deduplicated: usize,
    pub reconciled_tentative: usize,
    pub needs_review: usize,
    pub settled_bills: usize,
    #[serde(default)]
    pub last_reconciled_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShoeboxDocument {
    pub id: i64,
    #[serde(default)]
    pub source_filename: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub doc_type: String,
    #[serde(default)]
    pub doc_nature: String,
    #[serde(default)]
    pub payment_status: String,
    #[serde(default)]
    pub payment_method: String,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub document_date: Option<String>,
    #[serde(default)]
    pub target_period: Option<String>,
    #[serde(default)]
    pub amount: Option<i64>,
    #[serde(default)]
    pub issuer: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: Option<String>,
}

impl ShoeboxDocument {
    #[must_use]
    pub fn label(&self) -> String {
        if let Some(issuer) = self
            .issuer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return issuer.to_owned();
        }
        if let Some(name) = self
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return name.to_owned();
        }
        if !self.source_filename.trim().is_empty() {
            return self.source_filename.trim().to_owned();
        }
        format!("書類 #{}", self.id)
    }

    #[must_use]
    pub fn cursor_timestamp(&self) -> &str {
        self.updated_at
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.created_at)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub due: Option<String>,
    #[serde(default)]
    pub remind_at: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub external_key: Option<String>,
    #[serde(default)]
    pub done_at: Option<String>,
    #[serde(default)]
    pub body: String,
}

fn default_stale_flag_kind() -> String {
    "stale_balance".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaleAccount {
    pub account_key: String,
    #[serde(default = "default_stale_flag_kind")]
    pub flag_kind: String,
    pub reason: String,
    pub flagged_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotificationInput {
    #[serde(default)]
    pub package_name: Option<String>,
    #[serde(default)]
    pub app_name: Option<String>,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub received_at: Option<String>,
    #[serde(default)]
    pub account_hint: Option<String>,
    #[serde(default)]
    pub amount_unknown: Option<bool>,
}

// ---- Pure planning rules ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReminderPlan {
    pub reason: String,
    pub title: String,
    pub body: String,
}

/// Parses an ISO date prefix (`YYYY-MM-DD`) from a date or timestamp string.
#[must_use]
pub fn parse_date_prefix(raw: &str) -> Option<Date> {
    let trimmed = raw.trim();
    let prefix = trimmed.get(..10)?;
    let format = time::macros::format_description!("[year]-[month]-[day]");
    Date::parse(prefix, format).ok()
}

/// Parses `YYYY-MM-DD` directly or `YYYY-MM` as the last calendar day of that month.
#[must_use]
pub fn parse_period_or_date_end(raw: &str) -> Option<Date> {
    if let Some(date) = parse_date_prefix(raw) {
        return Some(date);
    }
    let trimmed = raw.trim();
    let prefix = trimmed.as_bytes().get(..7)?;
    if !prefix[..4].iter().all(u8::is_ascii_digit)
        || prefix[4] != b'-'
        || !prefix[5..7].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let year: i32 = std::str::from_utf8(&prefix[..4]).ok()?.parse().ok()?;
    let month_num: u8 = std::str::from_utf8(&prefix[5..7]).ok()?.parse().ok()?;
    let month = time::Month::try_from(month_num).ok()?;
    let last_day = month.length(year);
    Date::from_calendar_date(year, month, last_day).ok()
}

/// Returns true when a Shoebox document's effective date (`due_date`, or if absent,
/// `document_date`, or if absent, the end of `target_period`) is strictly more than
/// [`SHOEBOX_PAST_DOCUMENT_MAX_AGE_DAYS`] days before `today`.
#[must_use]
pub fn is_stale_past_shoebox_document(doc: &ShoeboxDocument, today: Date) -> bool {
    let reference_date = doc
        .due_date
        .as_deref()
        .and_then(parse_date_prefix)
        .or_else(|| doc.document_date.as_deref().and_then(parse_date_prefix))
        .or_else(|| {
            doc.target_period
                .as_deref()
                .and_then(parse_period_or_date_end)
        });
    reference_date.is_some_and(|d| (today - d).whole_days() > SHOEBOX_PAST_DOCUMENT_MAX_AGE_DAYS)
}

/// Parses an RFC3339 timestamp or falls back to midnight UTC of a `YYYY-MM-DD` date prefix.
#[must_use]
pub fn parse_timestamp_or_date(raw: &str) -> Option<OffsetDateTime> {
    let trimmed = raw.trim();
    if let Ok(dt) = OffsetDateTime::parse(trimmed, &Rfc3339) {
        return Some(dt);
    }
    // Support SQLite-style "YYYY-MM-DD HH:MM:SS"
    if trimmed.len() >= 19 && trimmed.as_bytes()[10] == b' ' {
        let iso = format!("{}T{}Z", &trimmed[..10], &trimmed[11..19]);
        if let Ok(dt) = OffsetDateTime::parse(&iso, &Rfc3339) {
            return Some(dt);
        }
    }
    let date = parse_date_prefix(trimmed)?;
    Some(date.midnight().assume_utc())
}

/// Decides whether a Moneytree CSV sync reminder `ToDo` should be created/updated.
#[must_use]
pub fn evaluate_moneytree_sync_reminder<S: std::hash::BuildHasher>(
    runway: &RunwayReport,
    bill_created_at: &HashMap<i64, String, S>,
    stale_accounts: &[StaleAccount],
    now: OffsetDateTime,
    sync_interval_days: i64,
    pre_debit_days: i64,
) -> Option<SyncReminderPlan> {
    let last_dt = runway
        .last_reconciled_at
        .as_deref()
        .and_then(parse_timestamp_or_date);

    let mut reasons: Vec<String> = Vec::new();

    match last_dt {
        None => {
            reasons.push("Moneytree の残高突合がまだ実行されていません。".to_owned());
        }
        Some(dt) => {
            let elapsed_days = (now - dt).whole_days();
            if elapsed_days >= sync_interval_days {
                reasons.push(format!(
                    "最終突合から {elapsed_days} 日経過しています（基準: {sync_interval_days} 日）。"
                ));
            }
        }
    }

    for stale in stale_accounts {
        if stale.flag_kind == "unconfirmed_bill" {
            reasons.push(format!(
                "{} の金額伏せ字の請求確定通知が届いています（{}）。Moneytree で金額を確認してください。",
                stale.account_key, stale.reason
            ));
        }
    }

    let today = now.date();
    for bank in &runway.bank_runways {
        let is_stale = stale_accounts.iter().any(|s| {
            s.flag_kind != "unconfirmed_bill"
                && (s.account_key == "*"
                    || s.account_key.eq_ignore_ascii_case(&bank.account_name)
                    || s.account_key == bank.account_id.to_string()
                    || bank
                        .institution
                        .as_deref()
                        .is_some_and(|inst| s.account_key.eq_ignore_ascii_case(inst)))
        });

        for ev in &bank.events {
            let Some(deadline_date) = parse_date_prefix(&ev.funding_deadline_at)
                .or_else(|| parse_date_prefix(&ev.effective_date))
            else {
                continue;
            };
            let days_until = (deadline_date - today).whole_days();
            if days_until < 0 || days_until > pre_debit_days {
                continue;
            }

            let bill_newer_than_reconcile = match (
                last_dt,
                bill_created_at
                    .get(&ev.bill_id)
                    .and_then(|s| parse_timestamp_or_date(s)),
            ) {
                (None, _) => true,
                (Some(reconciled), Some(created)) => reconciled < created,
                (Some(_), None) => false,
            };

            if is_stale {
                reasons.push(format!(
                    "{} の引落（{} / ¥{}）の入金期限 {} が {} 日以内で、金額不明の入出金通知があります。",
                    bank.account_name,
                    ev.title,
                    format_yen(ev.amount_yen),
                    ev.funding_deadline_at,
                    pre_debit_days
                ));
            } else if bill_newer_than_reconcile {
                reasons.push(format!(
                    "{} の引落（{} / ¥{}）の入金期限 {} が {} 日以内で、請求登録後に未突合です。",
                    bank.account_name,
                    ev.title,
                    format_yen(ev.amount_yen),
                    ev.funding_deadline_at,
                    pre_debit_days
                ));
            }
        }
    }

    if reasons.is_empty() {
        return None;
    }

    let summary = reasons.join("\n");
    Some(SyncReminderPlan {
        reason: reasons[0].clone(),
        title: "Moneytree 明細を共有して残高を突合する".to_owned(),
        body: format!(
            "{summary}\n\nMoneytree アプリから CSV / XLSX を home-butler へ共有してください。"
        ),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetService {
    MoneyLedger,
    TodoList,
    Shoebox,
    ServiceLedger,
    MarketData,
    GoogleCalendar,
}

impl TargetService {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MoneyLedger => "money_ledger",
            Self::TodoList => "todo_list",
            Self::Shoebox => "shoebox",
            Self::ServiceLedger => "service_ledger",
            Self::MarketData => "market_data",
            Self::GoogleCalendar => "google_calendar",
        }
    }
}

/// Normalizes an external `http(s)` URL to a `scheme://host` origin (stripping path, query,
/// fragment, and default ports) while rejecting credentials, control characters, and private hosts.
#[must_use]
pub fn normalize_service_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let (raw_scheme, rest) = trimmed.split_once("://")?;
    let scheme = if raw_scheme.eq_ignore_ascii_case("https") {
        "https"
    } else if raw_scheme.eq_ignore_ascii_case("http") {
        "http"
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host_raw, port_raw) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        (&authority[..=end], &authority[end + 1..])
    } else if let Some((h, _)) = authority.split_once(':') {
        (h, &authority[h.len()..])
    } else {
        (authority, "")
    };
    let host = host_raw.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || crate::service_catalog::is_private_or_internal_host(&host) {
        return None;
    }
    if !port_raw.is_empty() {
        let port = port_raw.strip_prefix(':')?;
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    // Strip path, query, fragment, and port to keep strictly `scheme://host` origin.
    Some(format!("{scheme}://{host}"))
}

/// Sanitizes a service name for `service-ledger` (single-line, trimmed, max 200 chars).
/// Rejects undecoded RFC 2047 MIME words and raw `Name <email@host>` header strings.
#[must_use]
pub fn sanitize_service_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || looks_like_malformed_service_name(&collapsed) {
        return None;
    }
    let trimmed: String = collapsed.trim().chars().take(200).collect();
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}

fn looks_like_malformed_service_name(name: &str) -> bool {
    if let Some(start) = name.find("=?")
        && name[start + 2..].contains("?=")
    {
        return true;
    }
    let mut rest = name;
    while let Some((_, after_lt)) = rest.split_once('<') {
        if let Some((inside, after_gt)) = after_lt.split_once('>') {
            if inside.contains('@') {
                return true;
            }
            rest = after_gt;
        } else {
            break;
        }
    }
    false
}

/// Derives a service name from a `shoebox` document (`issuer` first, then `display_name`).
#[must_use]
pub fn derive_shoebox_service_name(doc: &ShoeboxDocument) -> Option<String> {
    if let Some(issuer) = doc.issuer.as_deref().and_then(sanitize_service_name) {
        return Some(issuer);
    }
    let raw_display = doc
        .display_name
        .as_deref()
        .and_then(sanitize_service_name)?;
    let stem = strip_document_extension(&raw_display);
    let mut candidate = stem.trim().to_owned();
    let noise_tokens = [
        "アカウント開設のご案内",
        "アカウント開設通知書",
        "アカウント開設通知",
        "アカウント開設",
        "口座開設のご案内",
        "口座開設通知書",
        "口座開設通知",
        "口座開設",
        "初期パスワードのご案内",
        "初期パスワード通知書",
        "初期パスワード",
        "ログイン情報のご案内",
        "ログイン情報",
        "会員登録完了のお知らせ",
        "会員登録のご案内",
        "会員登録",
        "のご案内",
        "のお知らせ",
        "通知書",
    ];
    for token in noise_tokens {
        candidate = candidate.replace(token, " ");
    }
    let stripped = candidate.trim_matches(|c: char| {
        matches!(
            c,
            ' ' | '_'
                | '-'
                | '　'
                | '・'
                | '：'
                | ':'
                | '/'
                | '（'
                | '）'
                | '('
                | ')'
                | '【'
                | '】'
        )
    });
    if let Some(name) = sanitize_service_name(stripped) {
        return Some(name);
    }
    sanitize_service_name(stem)
}

fn strip_document_extension(name: &str) -> &str {
    for ext in [".pdf", ".jpg", ".jpeg", ".png", ".webp"] {
        if name.len() > ext.len() && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext) {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

/// Builds a strictly allowlisted `POST /api/services` payload for `service-ledger`.
/// Never includes secrets, credentials, notes, address fields, or document full text.
#[must_use]
pub fn build_service_upsert_payload(
    name: &str,
    website_url: Option<&str>,
    source: &str,
    category: ServiceCategory,
) -> Option<Value> {
    let clean_name = sanitize_service_name(name)?;
    let clean_source: String = source
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(1000)
        .collect();
    if clean_source.is_empty() {
        return None;
    }
    let mut payload = json!({
        "name": clean_name,
        "source": clean_source,
        "category": category.as_str(),
    });
    if let Some(origin) = website_url.and_then(normalize_service_origin) {
        payload["website_url"] = json!(origin);
    }
    Some(payload)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAction {
    pub action_key: String,
    pub target_service: TargetService,
    pub action_type: String,
    pub request_json: Value,
}

/// Formats a user-facing `shoebox` document link (`<base>/documents/<id>`).
#[must_use]
pub fn shoebox_document_url(base_url: &str, doc_id: i64) -> String {
    format!("{}/documents/{doc_id}", base_url.trim_end_matches('/'))
}

/// Returns true when `due` is strictly more than `lead_days` after `today`.
#[must_use]
pub fn is_future_beyond_lead_days(due: Date, today: Date, lead_days: i64) -> bool {
    (due - today).whole_days() > lead_days
}

/// Parses a `todo-list` `remind_at` value (`YYYY-MM-DDTHH:MM`) in the given local timezone offset.
#[must_use]
pub fn parse_local_remind_at(raw: &str, tz_offset: UtcOffset) -> Option<OffsetDateTime> {
    let trimmed = raw.trim();
    if trimmed.len() != 16 {
        return None;
    }
    let format = time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]");
    let pdt = PrimitiveDateTime::parse(trimmed, format).ok()?;
    Some(pdt.assume_offset(tz_offset))
}

/// Returns `Some(remind_at)` when an open `ToDo` has a valid `remind_at <= now` in `tz_offset`.
/// Completed `ToDo` items (`done_at.is_some()`) and future timestamps return `None`.
#[must_use]
pub fn is_todo_remind_due(
    todo: &TodoItem,
    now: OffsetDateTime,
    tz_offset: UtcOffset,
) -> Option<String> {
    if todo.done_at.is_some() {
        return None;
    }
    let raw = todo.remind_at.as_deref()?.trim();
    let remind_dt = parse_local_remind_at(raw, tz_offset)?;
    if remind_dt <= now {
        Some(raw.to_owned())
    } else {
        None
    }
}

/// Calendar routing horizon parameters for deciding immediate `ToDo` vs. future calendar-only scheduling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarHorizon {
    pub today: Date,
    pub lead_days: i64,
    pub calendar_enabled: bool,
}

/// Plans idempotent downstream actions for a single Shoebox document (using current UTC date and calendar disabled).
#[must_use]
pub fn plan_shoebox_document_actions(
    doc: &ShoeboxDocument,
    shoebox_base_url: &str,
) -> Vec<PlannedAction> {
    plan_shoebox_document_actions_at(
        doc,
        shoebox_base_url,
        CalendarHorizon {
            today: OffsetDateTime::now_utc().date(),
            lead_days: 7,
            calendar_enabled: false,
        },
    )
}

/// Plans idempotent downstream actions for a single Shoebox document with explicit date, lead days,
/// and Google Calendar availability.
#[must_use]
pub fn plan_shoebox_document_actions_at(
    doc: &ShoeboxDocument,
    shoebox_public_base_url: &str,
    horizon: CalendarHorizon,
) -> Vec<PlannedAction> {
    let ext_key = format!("shoebox:doc:{}", doc.id);
    let mut actions = Vec::new();

    if doc.doc_type.eq_ignore_ascii_case("account_opening")
        && let Some(service_name) = derive_shoebox_service_name(doc)
    {
        let local_ctx = format!(
            "doc_type:{} {} {}",
            doc.doc_type,
            doc.display_name.as_deref().unwrap_or_default(),
            doc.summary.as_deref().unwrap_or_default()
        );
        let category = infer_service_category(&service_name, None, None, Some(&local_ctx));
        if let Some(payload) = build_service_upsert_payload(
            &service_name,
            None,
            &format!("shoebox (書類 #{})", doc.id),
            category,
        ) {
            actions.push(PlannedAction {
                action_key: format!("service:upsert:{ext_key}"),
                target_service: TargetService::ServiceLedger,
                action_type: "service_upsert".to_owned(),
                request_json: payload,
            });
        }
    }

    if doc.payment_status.eq_ignore_ascii_case("paid") {
        return actions;
    }
    if is_stale_past_shoebox_document(doc, horizon.today) {
        return actions;
    }

    let view_url = shoebox_document_url(shoebox_public_base_url, doc.id);
    let label = doc.label();
    let valid_due_date = doc.due_date.as_deref().and_then(parse_date_prefix);
    let valid_due = valid_due_date.map(|d| d.to_string());
    let positive_amount = doc.amount.filter(|&a| a > 0);

    if doc.doc_nature.eq_ignore_ascii_case("payment_request") {
        plan_payment_request_actions(
            &mut actions,
            doc,
            &ext_key,
            &label,
            &view_url,
            valid_due.as_deref(),
            positive_amount,
        );
    } else if doc.doc_nature.eq_ignore_ascii_case("procedure") {
        plan_procedure_document_actions(
            &mut actions,
            doc,
            &ext_key,
            &label,
            &view_url,
            valid_due_date,
            horizon,
        );
    } else if doc.payment_method.eq_ignore_ascii_case("auto_debit")
        && let (Some(amt), Some(due)) = (positive_amount, valid_due.as_ref())
    {
        let bill_payload = json!({
            "title": format!("{label} 引落予定"),
            "issuer": label,
            "payment_method": "auto_debit",
            "due_date": due,
            "amount_yen": amt,
            "source": "shoebox",
            "external_key": ext_key,
            "evidence_url": view_url,
        });
        actions.push(PlannedAction {
            action_key: format!("bill:upsert:{ext_key}:auto_debit"),
            target_service: TargetService::MoneyLedger,
            action_type: "bill_upsert".to_owned(),
            request_json: bill_payload,
        });
    }

    actions
}

fn plan_payment_request_actions(
    actions: &mut Vec<PlannedAction>,
    doc: &ShoeboxDocument,
    ext_key: &str,
    label: &str,
    view_url: &str,
    valid_due: Option<&str>,
    positive_amount: Option<i64>,
) {
    let title = match positive_amount {
        Some(amt) => format!("{label} の支払い（¥{}）", format_yen(amt)),
        None => format!("{label} の支払い"),
    };
    let mut body_parts = Vec::new();
    if let Some(summary) = doc
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body_parts.push(summary.to_owned());
    }
    body_parts.push(format!("書類ID: {}", doc.id));

    // Intentionally omit `done` so already-completed ToDos remain completed.
    let mut todo_payload = json!({
        "title": title,
        "external_key": ext_key,
        "source": HOME_BUTLER_SOURCE,
        "url": view_url,
        "body": body_parts.join("\n"),
    });
    if let Some(due) = valid_due {
        todo_payload["due"] = json!(due);
    }

    actions.push(PlannedAction {
        action_key: format!("todo:upsert:{ext_key}"),
        target_service: TargetService::TodoList,
        action_type: "todo_upsert".to_owned(),
        request_json: todo_payload,
    });

    if let (Some(amt), Some(due)) = (positive_amount, valid_due) {
        let bill_payload = json!({
            "title": format!("{label} 支払い"),
            "issuer": label,
            "payment_method": "manual_payment",
            "due_date": due,
            "amount_yen": amt,
            "source": "shoebox",
            "external_key": ext_key,
            "evidence_url": view_url,
        });
        actions.push(PlannedAction {
            action_key: format!("bill:upsert:{ext_key}:manual"),
            target_service: TargetService::MoneyLedger,
            action_type: "bill_upsert".to_owned(),
            request_json: bill_payload,
        });
    }
}

fn plan_procedure_document_actions(
    actions: &mut Vec<PlannedAction>,
    doc: &ShoeboxDocument,
    ext_key: &str,
    label: &str,
    view_url: &str,
    valid_due_date: Option<Date>,
    horizon: CalendarHorizon,
) {
    let title = derive_procedure_title(doc, label);
    let mut body_parts = Vec::new();
    if let Some(summary) = doc
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body_parts.push(summary.to_owned());
    }
    body_parts.push(format!("書類ID: {}", doc.id));
    body_parts.push(format!("書類リンク: {view_url}"));
    let body = body_parts.join("\n");

    let valid_due = valid_due_date.map(|d| d.to_string());
    let defer_to_calendar_only = valid_due_date
        .is_some_and(|d| is_future_beyond_lead_days(d, horizon.today, horizon.lead_days))
        && horizon.calendar_enabled;

    if let Some(ref due) = valid_due
        && horizon.calendar_enabled
    {
        actions.push(PlannedAction {
            action_key: format!("calendar:upsert:{ext_key}"),
            target_service: TargetService::GoogleCalendar,
            action_type: "calendar_upsert".to_owned(),
            request_json: json!({
                "home_butler_key": ext_key,
                "summary": title,
                "description": body,
                "date": due,
                "source": "shoebox",
                "url": view_url,
            }),
        });
    }

    if !defer_to_calendar_only {
        let mut todo_payload = json!({
            "title": title,
            "external_key": ext_key,
            "source": HOME_BUTLER_SOURCE,
            "url": view_url,
            "body": body,
        });
        if let Some(ref due) = valid_due {
            todo_payload["due"] = json!(due);
        }
        actions.push(PlannedAction {
            action_key: format!("todo:upsert:{ext_key}"),
            target_service: TargetService::TodoList,
            action_type: "todo_upsert".to_owned(),
            request_json: todo_payload,
        });
    }
}

fn derive_procedure_title(doc: &ShoeboxDocument, label: &str) -> String {
    if let Some(dn) = doc
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let stem = strip_document_extension(dn).trim();
        if !stem.is_empty() && !stem.eq_ignore_ascii_case(label) {
            return format!("{label}（{stem}）");
        }
    }
    format!("{label} の手続き")
}

/// Plans downstream actions (Google Calendar and/or `todo-list`) for a Gmail `ImportantNotice`.
#[must_use]
pub fn plan_important_notice_actions(
    ext_key: &str,
    title: &str,
    due_date: Option<&str>,
    url: Option<&str>,
    summary: &str,
    horizon: CalendarHorizon,
) -> Vec<PlannedAction> {
    let mut actions = Vec::new();
    let valid_due_date = due_date.and_then(parse_date_prefix);
    let valid_due = valid_due_date.map(|d| d.to_string());
    let defer_to_calendar_only = valid_due_date
        .is_some_and(|d| is_future_beyond_lead_days(d, horizon.today, horizon.lead_days))
        && horizon.calendar_enabled;

    if let Some(ref due) = valid_due
        && horizon.calendar_enabled
    {
        let mut cal_payload = json!({
            "home_butler_key": ext_key,
            "summary": title,
            "description": summary,
            "date": due,
            "source": "gmail",
        });
        if let Some(link) = url {
            cal_payload["url"] = json!(link);
        }
        actions.push(PlannedAction {
            action_key: format!("calendar:upsert:{ext_key}"),
            target_service: TargetService::GoogleCalendar,
            action_type: "calendar_upsert".to_owned(),
            request_json: cal_payload,
        });
    }

    if !defer_to_calendar_only {
        let mut todo_payload = json!({
            "title": title,
            "external_key": ext_key,
            "source": "gmail",
            "body": summary,
        });
        if let Some(ref due) = valid_due {
            todo_payload["due"] = json!(due);
        }
        if let Some(link) = url {
            todo_payload["url"] = json!(link);
        }
        actions.push(PlannedAction {
            action_key: format!("todo:upsert:{ext_key}"),
            target_service: TargetService::TodoList,
            action_type: "todo_upsert".to_owned(),
            request_json: todo_payload,
        });
    }

    actions
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortfallUpsert {
    pub shortfall_key: String,
    pub account_name: String,
    pub amount_yen: i64,
    pub deadline_at: String,
    pub todo_payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortfallSyncPlan {
    pub upserts: Vec<ShortfallUpsert>,
    pub resolve_keys: Vec<String>,
}

/// Computes which shortfall deposit `ToDos` to upsert and which previously tracked ones to complete.
#[must_use]
pub fn plan_shortfall_sync(
    runway: &RunwayReport,
    tracked_open_keys: &[String],
    open_todos: &[TodoItem],
) -> ShortfallSyncPlan {
    let mut active_keys = HashSet::new();
    let mut upserts = Vec::new();

    for bank in &runway.bank_runways {
        for ev in &bank.events {
            if ev.shortfall_yen <= 0 {
                continue;
            }
            if !active_keys.insert(ev.shortfall_key.clone()) {
                continue;
            }
            let title = format!(
                "{} へ {} までに ¥{} 入金する",
                bank.account_name,
                ev.funding_deadline_at,
                format_yen(ev.shortfall_yen)
            );
            let mut body_lines = vec![
                format!("対象請求: {}（¥{}）", ev.title, format_yen(ev.amount_yen)),
                format!("引落予定日: {}", ev.effective_date),
                format!("現在残高: ¥{}", format_yen(bank.current_balance_yen)),
                format!("入金期限: {}", ev.funding_deadline_at),
            ];
            if let Some(ref retry) = ev.retry_deadline_at {
                body_lines.push(format!("再引落期限: {retry}"));
            }
            let mut payload = json!({
                "title": title,
                "external_key": ev.shortfall_key,
                "source": HOME_BUTLER_SOURCE,
                "done": false,
                "body": body_lines.join("\n"),
            });
            if let Some(due) = parse_date_prefix(&ev.funding_deadline_at) {
                payload["due"] = json!(due.to_string());
            }
            if let Some(ref url) = ev.evidence_url {
                payload["url"] = json!(url);
            }
            upserts.push(ShortfallUpsert {
                shortfall_key: ev.shortfall_key.clone(),
                account_name: bank.account_name.clone(),
                amount_yen: ev.shortfall_yen,
                deadline_at: ev.funding_deadline_at.clone(),
                todo_payload: payload,
            });
        }
    }

    let mut resolve_set = HashSet::new();
    let mut resolve_keys = Vec::new();

    for key in tracked_open_keys {
        if !active_keys.contains(key) && resolve_set.insert(key.clone()) {
            resolve_keys.push(key.clone());
        }
    }
    for todo in open_todos {
        if todo.done_at.is_some() {
            continue;
        }
        if let Some(ref key) = todo.external_key
            && (key.starts_with("shortfall:") || key.starts_with("money-ledger:shortfall:"))
            && !active_keys.contains(key)
            && resolve_set.insert(key.clone())
        {
            resolve_keys.push(key.clone());
        }
    }

    ShortfallSyncPlan {
        upserts,
        resolve_keys,
    }
}

/// Returns true if an Android notification represents a bank movement whose yen amount is unknown.
#[must_use]
pub fn is_amount_unknown_bank_notification(input: &NotificationInput) -> bool {
    if let Some(explicit) = input.amount_unknown {
        return explicit;
    }
    let combined = format!("{} {}", input.title, input.body);
    let bank_keywords = [
        "入金",
        "出金",
        "振込",
        "引落",
        "引き落とし",
        "口座",
        "残高",
        "deposit",
        "withdrawal",
    ];
    let mentions_bank = bank_keywords
        .iter()
        .any(|kw| combined.to_ascii_lowercase().contains(kw));
    if !mentions_bank {
        return false;
    }
    let has_amount = combined.contains('¥')
        || combined.contains('￥')
        || combined.contains("円")
        || combined.to_ascii_lowercase().contains("jpy");
    !has_amount
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_file_kind_distinguishes_pdf_xlsx_moneytree_and_moneyforward() {
        assert_eq!(
            detect_file_kind(b"%PDF-1.7\nbody", Some("bill.pdf")),
            Ok(DetectedFileKind::PdfDocument),
            "PDF magic bytes should be detected as PdfDocument"
        );
        assert!(
            detect_file_kind(b"not a pdf", Some("fake.pdf")).is_err(),
            ".pdf without %PDF- header must be rejected"
        );
        assert_eq!(
            detect_file_kind(b"PK\x03\x04rest", Some("export.xlsx")),
            Ok(DetectedFileKind::MoneytreeXlsx),
            "ZIP magic bytes should be detected as MoneytreeXlsx"
        );
        let mf_utf8 = "計算対象,日付,内容,金額（円）,保有金融機関,大項目,中項目,メモ,振替,ID\n1,2026/04/01,ランチ,-1200,メイン銀行,食費,外食,,0,mf-1\n";
        assert_eq!(
            detect_file_kind(mf_utf8.as_bytes(), Some("mf.csv")),
            Ok(DetectedFileKind::MoneyforwardCsv),
            "MoneyForward 10-column UTF-8 CSV should be detected"
        );
        let (mf_sjis, _, _) = encoding_rs::SHIFT_JIS.encode(mf_utf8);
        assert_eq!(
            detect_file_kind(&mf_sjis, Some("mf_sjis.csv")),
            Ok(DetectedFileKind::MoneyforwardCsv),
            "MoneyForward Shift_JIS CSV should be detected"
        );
        let mt_csv = "日付,金額,内容,金融機関,アカウント,カテゴリー\n2026-04-01,-1500,スーパー,メイン銀行,普通,食費\n";
        assert_eq!(
            detect_file_kind(mt_csv.as_bytes(), Some("moneytree.csv")),
            Ok(DetectedFileKind::MoneytreeCsv),
            "Moneytree CSV should be detected"
        );
        assert!(
            detect_file_kind(b"col1,col2\n1,2\n", Some("unknown.csv")).is_err(),
            "Unknown CSV header must be rejected"
        );
    }

    #[test]
    fn detect_image_format_and_ordered_hash_distinguish_formats_and_order() {
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00];
        let webp = b"RIFF\x24\x00\x00\x00WEBPextra".to_vec();

        assert_eq!(detect_image_format(&jpeg), Some(ImageFormat::Jpeg));
        assert_eq!(detect_image_format(&png), Some(ImageFormat::Png));
        assert_eq!(detect_image_format(&webp), Some(ImageFormat::Webp));
        assert_eq!(detect_image_format(b"%PDF-1.7"), None);

        assert_eq!(
            detect_file_kind(&jpeg, Some("page1.jpg")),
            Ok(DetectedFileKind::ImageDocument)
        );
        assert_eq!(
            detect_file_kind(&png, None),
            Ok(DetectedFileKind::ImageDocument)
        );
        assert_eq!(
            detect_file_kind(&webp, Some("scan.webp")),
            Ok(DetectedFileKind::ImageDocument)
        );
        assert!(
            detect_file_kind(b"not an image", Some("fake.jpg")).is_err(),
            "spoofed image extension must be rejected"
        );

        let forward = vec![
            UploadedFilePart {
                bytes: jpeg.clone(),
                filename: None,
            },
            UploadedFilePart {
                bytes: png.clone(),
                filename: None,
            },
        ];
        let reversed = vec![
            UploadedFilePart {
                bytes: png,
                filename: None,
            },
            UploadedFilePart {
                bytes: jpeg,
                filename: None,
            },
        ];
        assert_eq!(
            ordered_parts_sha256_hex(&forward),
            ordered_parts_sha256_hex(&forward),
            "ordered hash must be deterministic"
        );
        assert_ne!(
            ordered_parts_sha256_hex(&forward),
            ordered_parts_sha256_hex(&reversed),
            "ordered hash must distinguish page order"
        );
    }

    #[test]
    fn classify_upload_batch_validates_image_batches_limits_and_mixing() {
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00];
        let webp = b"RIFF\x24\x00\x00\x00WEBPextra".to_vec();

        let two_pages = vec![
            UploadedFilePart {
                bytes: jpeg.clone(),
                filename: Some("p1.jpg".to_owned()),
            },
            UploadedFilePart {
                bytes: png.clone(),
                filename: Some("p2.png".to_owned()),
            },
        ];
        assert_eq!(
            classify_upload_batch(&two_pages),
            Ok(DetectedFileKind::ImageDocument)
        );

        let twenty_pages: Vec<UploadedFilePart> = (0..MAX_UPLOAD_PHOTO_PAGES)
            .map(|i| UploadedFilePart {
                bytes: webp.clone(),
                filename: Some(format!("p{i}.webp")),
            })
            .collect();
        assert_eq!(
            classify_upload_batch(&twenty_pages),
            Ok(DetectedFileKind::ImageDocument)
        );

        let mut twenty_one_pages = twenty_pages;
        twenty_one_pages.push(UploadedFilePart {
            bytes: jpeg.clone(),
            filename: Some("p21.jpg".to_owned()),
        });
        assert!(classify_upload_batch(&twenty_one_pages).is_err());
        assert!(classify_upload_batch(&[]).is_err());
        assert!(
            classify_upload_batch(&[UploadedFilePart {
                bytes: Vec::new(),
                filename: Some("empty.jpg".to_owned()),
            }])
            .is_err()
        );

        let mixed_pdf = vec![
            UploadedFilePart {
                bytes: jpeg,
                filename: Some("p1.jpg".to_owned()),
            },
            UploadedFilePart {
                bytes: b"%PDF-1.7\nbody".to_vec(),
                filename: Some("doc.pdf".to_owned()),
            },
        ];
        assert!(classify_upload_batch(&mixed_pdf).is_err());

        let mixed_csv = vec![
            UploadedFilePart {
                bytes: png,
                filename: Some("p1.png".to_owned()),
            },
            UploadedFilePart {
                bytes: "日付,金額\n2026-04-01,-100\n".as_bytes().to_vec(),
                filename: Some("mt.csv".to_owned()),
            },
        ];
        assert!(classify_upload_batch(&mixed_csv).is_err());
    }

    #[test]
    fn evaluate_moneytree_sync_reminder_triggers_on_interval_new_bill_or_stale_account() {
        let now = parse_timestamp_or_date("2026-05-10T10:00:00Z").expect("valid timestamp");
        let base_runway = RunwayReport {
            total_bank_cash_yen: 200_000,
            scheduled_bills_yen: 50_000,
            unbilled_card_spend_yen: 0,
            total_unpaid_debt_yen: 50_000,
            free_cash_yen: 150_000,
            last_reconciled_at: Some("2026-05-08T10:00:00Z".to_owned()),
            bank_runways: vec![BankRunway {
                account_id: 1,
                account_name: "メイン銀行".to_owned(),
                institution: Some("メイン銀行".to_owned()),
                current_balance_yen: 200_000,
                funding_cutoff_days_before: 1,
                funding_cutoff_time: "15:00".to_owned(),
                retry_cutoff_time: None,
                has_shortfall: false,
                max_shortfall_yen: 0,
                events: vec![RunwayEvent {
                    bill_id: 10,
                    title: "カード引落".to_owned(),
                    issuer: "カード会社".to_owned(),
                    due_date: "2026-05-14".to_owned(),
                    effective_date: "2026-05-14".to_owned(),
                    amount_yen: 50_000,
                    balance_before_yen: 200_000,
                    balance_after_yen: 150_000,
                    shortfall_yen: 0,
                    funding_deadline_at: "2026-05-13 15:00".to_owned(),
                    retry_deadline_at: None,
                    shortfall_key: "shortfall:1:10".to_owned(),
                    evidence_url: None,
                }],
            }],
            manual_bills: vec![],
        };

        // Recent reconciliation, bill created before reconciliation, no stale account -> None
        let mut bills = HashMap::new();
        bills.insert(10, "2026-05-01T00:00:00Z".to_owned());
        assert!(
            evaluate_moneytree_sync_reminder(&base_runway, &bills, &[], now, 14, 5).is_none(),
            "recent reconciliation with no newer bill or stale account should not remind"
        );

        // Bill registered AFTER last_reconciled_at within pre_debit_days -> triggers
        bills.insert(10, "2026-05-09T09:00:00Z".to_owned());
        assert!(
            evaluate_moneytree_sync_reminder(&base_runway, &bills, &[], now, 14, 5).is_some(),
            "bill created after last_reconciled_at within 5 days must trigger reminder"
        );

        // Bill older, but account is stale -> triggers
        bills.insert(10, "2026-05-01T00:00:00Z".to_owned());
        let stale = vec![StaleAccount {
            account_key: "メイン銀行".to_owned(),
            flag_kind: "stale_balance".to_owned(),
            reason: "amount-unknown notification".to_owned(),
            flagged_at: "2026-05-09T12:00:00Z".to_owned(),
        }];
        assert!(
            evaluate_moneytree_sync_reminder(&base_runway, &bills, &stale, now, 14, 5).is_some(),
            "stale_balance flag on upcoming debit account must trigger reminder"
        );

        // Unconfirmed bill (amount masked) triggers even with no upcoming debit in bank_runways
        let mut no_events_runway = base_runway.clone();
        no_events_runway.bank_runways.clear();
        let unconfirmed = vec![StaleAccount {
            account_key: "三井住友カード".to_owned(),
            flag_kind: "unconfirmed_bill".to_owned(),
            reason: "請求確定メール（金額伏せ字）".to_owned(),
            flagged_at: "2026-05-09T12:00:00Z".to_owned(),
        }];
        assert!(
            evaluate_moneytree_sync_reminder(
                &no_events_runway,
                &HashMap::new(),
                &unconfirmed,
                now,
                14,
                5
            )
            .is_some(),
            "unconfirmed_bill flag must trigger Moneytree sync reminder"
        );

        // Over 14 days elapsed -> triggers even with no upcoming debit
        let mut old_runway = base_runway;
        old_runway.last_reconciled_at = Some("2026-04-20T00:00:00Z".to_owned());
        old_runway.bank_runways.clear();
        assert!(
            evaluate_moneytree_sync_reminder(&old_runway, &HashMap::new(), &[], now, 14, 5)
                .is_some(),
            "elapsed >= 14 days must trigger reminder"
        );
    }

    #[test]
    fn plan_shoebox_document_actions_routes_payment_request_and_auto_debit() {
        let payment_doc = ShoeboxDocument {
            id: 42,
            source_filename: "tax.pdf".to_owned(),
            display_name: Some("固定資産税.pdf".to_owned()),
            doc_type: "tax".to_owned(),
            doc_nature: "payment_request".to_owned(),
            payment_status: "unpaid".to_owned(),
            payment_method: "bank_transfer".to_owned(),
            due_date: Some("2026-05-31".to_owned()),
            document_date: Some("2026-05-01".to_owned()),
            target_period: None,
            amount: Some(32_000),
            issuer: Some("市区町村".to_owned()),
            summary: Some("第1期分".to_owned()),
            created_at: "2026-05-01T00:00:00Z".to_owned(),
            updated_at: Some("2026-05-01T00:00:00Z".to_owned()),
        };
        let horizon = CalendarHorizon {
            today: parse_date_prefix("2026-05-10").expect("today"),
            lead_days: 7,
            calendar_enabled: false,
        };
        let actions =
            plan_shoebox_document_actions_at(&payment_doc, "http://shoebox.local:5001", horizon);
        assert_eq!(
            actions.len(),
            2,
            "unpaid payment_request with amount+due should create todo + manual_payment bill"
        );
        assert_eq!(actions[0].target_service, TargetService::TodoList);
        assert_eq!(
            actions[0].request_json["external_key"],
            json!("shoebox:doc:42")
        );
        assert!(
            actions[0].request_json.get("done").is_none(),
            "payment_request todo must omit done to preserve already-completed todos"
        );
        assert_eq!(actions[1].target_service, TargetService::MoneyLedger);
        assert_eq!(
            actions[1].request_json["payment_method"],
            json!("manual_payment")
        );

        let auto_debit_doc = ShoeboxDocument {
            id: 43,
            doc_nature: "billing_notice".to_owned(),
            payment_status: "unpaid".to_owned(),
            payment_method: "auto_debit".to_owned(),
            due_date: Some("2026-05-27".to_owned()),
            amount: Some(12_800),
            issuer: Some("電力会社".to_owned()),
            ..payment_doc
        };
        let actions =
            plan_shoebox_document_actions_at(&auto_debit_doc, "http://shoebox.local:5001", horizon);
        assert_eq!(
            actions.len(),
            1,
            "auto_debit document should register money-ledger auto_debit bill only"
        );
        assert_eq!(actions[0].target_service, TargetService::MoneyLedger);
        assert_eq!(
            actions[0].request_json["payment_method"],
            json!("auto_debit")
        );
    }

    #[test]
    fn plan_shoebox_document_actions_routes_account_opening_to_service_ledger() {
        let doc_with_issuer = ShoeboxDocument {
            id: 77,
            source_filename: "scan.pdf".to_owned(),
            display_name: Some("サンプル証券_口座開設のご案内.pdf".to_owned()),
            doc_type: "account_opening".to_owned(),
            doc_nature: "information".to_owned(),
            payment_status: "not_applicable".to_owned(),
            payment_method: "unknown".to_owned(),
            due_date: None,
            document_date: None,
            target_period: None,
            amount: None,
            issuer: Some("サンプル証券".to_owned()),
            summary: Some("初期パスワード: SecretPass123!".to_owned()),
            created_at: "2026-05-10T00:00:00Z".to_owned(),
            updated_at: Some("2026-05-10T00:00:00Z".to_owned()),
        };
        let actions = plan_shoebox_document_actions(&doc_with_issuer, "http://shoebox.local:5001");
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].target_service, TargetService::ServiceLedger);
        assert_eq!(actions[0].action_type, "service_upsert");
        assert_eq!(actions[0].action_key, "service:upsert:shoebox:doc:77");
        assert_eq!(
            actions[0].request_json,
            json!({
                "name": "サンプル証券",
                "source": "shoebox (書類 #77)",
                "category": "securities",
            })
        );
        assert!(
            !actions[0]
                .request_json
                .to_string()
                .contains("SecretPass123"),
            "summary or initial password must never leak into service-ledger payload"
        );

        let doc_from_display_name = ShoeboxDocument {
            id: 78,
            issuer: None,
            display_name: Some("クラウド銀行_口座開設のご案内.pdf".to_owned()),
            payment_status: "paid".to_owned(),
            ..doc_with_issuer
        };
        let actions2 =
            plan_shoebox_document_actions(&doc_from_display_name, "http://shoebox.local:5001");
        assert_eq!(actions2.len(), 1);
        assert_eq!(actions2[0].request_json["name"], json!("クラウド銀行"));
        assert_eq!(
            actions2[0].request_json["source"],
            json!("shoebox (書類 #78)")
        );
        assert_eq!(actions2[0].request_json["category"], json!("bank"));
    }

    #[test]
    fn normalize_service_origin_strips_path_query_fragment_and_blocks_unsafe_urls() {
        assert_eq!(
            normalize_service_origin(
                "https://App.Example.COM/activate?token=secret123&pw=abc#done"
            ),
            Some("https://app.example.com".to_owned())
        );
        assert_eq!(
            normalize_service_origin("http://example.jp:8080/login?code=999"),
            Some("http://example.jp".to_owned())
        );
        for unsafe_url in [
            "",
            "javascript:alert(1)",
            "https://user:pass@example.com/login",
            "http://127.0.0.1:5010/api/services",
            "http://localhost/admin",
            "http://192.168.1.10/login",
            "https://example.com\n/evil",
        ] {
            assert_eq!(
                normalize_service_origin(unsafe_url),
                None,
                "unsafe URL must be rejected: {unsafe_url}"
            );
        }
    }

    #[test]
    fn sanitize_service_name_rejects_raw_mime_and_email_angle_brackets() {
        let over_200_mime = format!("=?utf-8?q?{}?=", "=E3".repeat(80));
        for bad in [
            "=?ISO-2022-JP?Q?=22=1B=24B=24*L=3EA0=1B=28B=2Ecom=22?=",
            "=?utf-8?q?=E3=83=AA=E3=83=8D?=",
            over_200_mime.as_str(),
            "みずほ銀行 <mailnews@mm.mizuhobank.co.jp>",
            "<重要> みずほ銀行 <mailnews@mm.mizuhobank.co.jp>",
            "<info@example.com>",
        ] {
            assert_eq!(
                sanitize_service_name(bad),
                None,
                "malformed service name must be rejected: {bad}"
            );
        }
        assert_eq!(
            sanitize_service_name("お名前.com").as_deref(),
            Some("お名前.com")
        );
    }

    #[test]
    fn plan_shortfall_sync_creates_active_and_resolves_cleared_keys() {
        let runway = RunwayReport {
            total_bank_cash_yen: 10_000,
            scheduled_bills_yen: 45_000,
            unbilled_card_spend_yen: 0,
            total_unpaid_debt_yen: 45_000,
            free_cash_yen: -35_000,
            last_reconciled_at: None,
            bank_runways: vec![BankRunway {
                account_id: 1,
                account_name: "生活費口座".to_owned(),
                institution: None,
                current_balance_yen: 10_000,
                funding_cutoff_days_before: 1,
                funding_cutoff_time: "15:00".to_owned(),
                retry_cutoff_time: None,
                has_shortfall: true,
                max_shortfall_yen: 35_000,
                events: vec![RunwayEvent {
                    bill_id: 7,
                    title: "家賃".to_owned(),
                    issuer: "管理会社".to_owned(),
                    due_date: "2026-05-27".to_owned(),
                    effective_date: "2026-05-27".to_owned(),
                    amount_yen: 45_000,
                    balance_before_yen: 10_000,
                    balance_after_yen: -35_000,
                    shortfall_yen: 35_000,
                    funding_deadline_at: "2026-05-26 15:00".to_owned(),
                    retry_deadline_at: None,
                    shortfall_key: "shortfall:1:7".to_owned(),
                    evidence_url: None,
                }],
            }],
            manual_bills: vec![],
        };
        let tracked = vec!["shortfall:1:7".to_owned(), "shortfall:1:5".to_owned()];
        let plan = plan_shortfall_sync(&runway, &tracked, &[]);
        assert_eq!(plan.upserts.len(), 1, "one active shortfall should upsert");
        assert!(
            plan.upserts[0].todo_payload["title"]
                .as_str()
                .unwrap_or_default()
                .contains("¥35,000"),
            "title should contain formatted shortfall amount"
        );
        assert_eq!(
            plan.resolve_keys,
            vec!["shortfall:1:5".to_owned()],
            "cleared shortfall key should be marked for resolution"
        );
    }

    #[test]
    fn is_amount_unknown_bank_notification_detects_missing_amount() {
        let unknown = NotificationInput {
            package_name: Some("jp.bank.app".to_owned()),
            app_name: Some("メイン銀行".to_owned()),
            title: "口座から出金がありました".to_owned(),
            body: "詳細はアプリでご確認ください".to_owned(),
            received_at: None,
            account_hint: Some("メイン銀行".to_owned()),
            amount_unknown: None,
        };
        assert!(
            is_amount_unknown_bank_notification(&unknown),
            "withdrawal notification without yen amount should flag stale_balance"
        );
        let known = NotificationInput {
            body: "¥10,000 の出金がありました".to_owned(),
            ..unknown
        };
        assert!(
            !is_amount_unknown_bank_notification(&known),
            "notification with explicit yen amount should not flag stale_balance"
        );
    }

    #[test]
    fn procedure_document_routes_future_to_calendar_only_and_imminent_to_both() {
        let today = parse_date_prefix("2026-06-01").expect("today");
        let base_doc = ShoeboxDocument {
            id: 99,
            source_filename: "mynumber.pdf".to_owned(),
            display_name: Some("マイナンバーカード有効期限通知.pdf".to_owned()),
            doc_type: "other".to_owned(),
            doc_nature: "procedure".to_owned(),
            payment_status: "unknown".to_owned(),
            payment_method: "unknown".to_owned(),
            due_date: Some("2026-09-30".to_owned()),
            document_date: Some("2026-06-01".to_owned()),
            target_period: None,
            amount: None,
            issuer: Some("市区町村".to_owned()),
            summary: Some("電子証明書の更新手続き".to_owned()),
            created_at: "2026-06-01T00:00:00Z".to_owned(),
            updated_at: None,
        };

        let horizon = CalendarHorizon {
            today,
            lead_days: 7,
            calendar_enabled: true,
        };

        // > 7 days ahead with calendar enabled -> calendar ONLY, no todo-list
        let far_actions =
            plan_shoebox_document_actions_at(&base_doc, "http://homeserver:5001", horizon);
        assert_eq!(
            far_actions.len(),
            1,
            "future procedure (>7d) must only emit calendar_upsert"
        );
        assert_eq!(
            far_actions[0].target_service,
            TargetService::GoogleCalendar,
            "must target google_calendar"
        );
        assert_eq!(
            far_actions[0].request_json["url"], "http://homeserver:5001/documents/99",
            "document link must use /documents/<id>"
        );
        assert_eq!(
            far_actions[0].request_json["home_butler_key"], "shoebox:doc:99",
            "home_butler_key must match source key"
        );

        // <= 7 days ahead with calendar enabled -> calendar AND todo-list
        let near_doc = ShoeboxDocument {
            due_date: Some("2026-06-08".to_owned()),
            ..base_doc.clone()
        };
        let near_actions =
            plan_shoebox_document_actions_at(&near_doc, "http://homeserver:5001", horizon);
        assert_eq!(
            near_actions.len(),
            2,
            "imminent procedure (<=7d) must emit both calendar_upsert and todo_upsert"
        );
        assert_eq!(near_actions[0].action_type, "calendar_upsert");
        assert_eq!(near_actions[1].action_type, "todo_upsert");
        assert_eq!(
            near_actions[1].request_json["url"], "http://homeserver:5001/documents/99",
            "todo url must use /documents/<id>"
        );

        // No due date -> immediate todo-list only
        let nodue_doc = ShoeboxDocument {
            due_date: None,
            ..base_doc
        };
        let nodue_actions =
            plan_shoebox_document_actions_at(&nodue_doc, "http://homeserver:5001", horizon);
        assert_eq!(
            nodue_actions.len(),
            1,
            "procedure without due_date must emit todo_upsert immediately"
        );
        assert_eq!(nodue_actions[0].action_type, "todo_upsert");
    }

    fn sample_unpaid_shoebox_doc(id: i64) -> ShoeboxDocument {
        ShoeboxDocument {
            id,
            source_filename: "slip.pdf".to_owned(),
            display_name: Some("払込票.pdf".to_owned()),
            doc_type: "tax".to_owned(),
            doc_nature: "payment_request".to_owned(),
            payment_status: "unpaid".to_owned(),
            payment_method: "bank_transfer".to_owned(),
            due_date: None,
            document_date: None,
            target_period: None,
            amount: Some(15_000),
            issuer: Some("市区町村".to_owned()),
            summary: Some("過去の納付書".to_owned()),
            created_at: "2026-06-01T00:00:00Z".to_owned(),
            updated_at: Some("2026-06-01T00:00:00Z".to_owned()),
        }
    }

    #[test]
    fn plan_shoebox_document_actions_skips_todos_for_documents_older_than_30_days() {
        let horizon = CalendarHorizon {
            today: parse_date_prefix("2026-06-01").expect("today"),
            lead_days: 7,
            calendar_enabled: false,
        };

        // Overdue by 31 days (> 30 days): no ToDo or manual bill.
        let overdue_31 = ShoeboxDocument {
            due_date: Some("2026-05-01".to_owned()),
            ..sample_unpaid_shoebox_doc(501)
        };
        assert!(
            plan_shoebox_document_actions_at(&overdue_31, "http://shoebox.local:5001", horizon)
                .is_empty(),
            "payment_request with due_date > 30 days ago must not create ToDo"
        );

        // No due_date, old document_date (> 30 days ago): no ToDo.
        let old_doc_date = ShoeboxDocument {
            document_date: Some("2026-03-15".to_owned()),
            ..sample_unpaid_shoebox_doc(503)
        };
        assert!(
            plan_shoebox_document_actions_at(&old_doc_date, "http://shoebox.local:5001", horizon)
                .is_empty(),
            "payment_request without due_date and document_date > 30 days ago must not create ToDo"
        );

        // No due_date/document_date, old target_period (2026-04 ends 32 days before 2026-06-01): no ToDo.
        let old_target_period = ShoeboxDocument {
            target_period: Some("2026-04".to_owned()),
            ..sample_unpaid_shoebox_doc(504)
        };
        assert!(
            plan_shoebox_document_actions_at(
                &old_target_period,
                "http://shoebox.local:5001",
                horizon
            )
            .is_empty(),
            "payment_request with target_period ending > 30 days ago must not create ToDo"
        );

        // Old procedure document (> 30 days): no ToDo.
        let old_procedure = ShoeboxDocument {
            doc_nature: "procedure".to_owned(),
            due_date: Some("2026-02-28".to_owned()),
            ..sample_unpaid_shoebox_doc(507)
        };
        assert!(
            plan_shoebox_document_actions_at(&old_procedure, "http://shoebox.local:5001", horizon)
                .is_empty(),
            "past procedure document (> 30 days) must not create ToDo"
        );

        // Old account_opening still registers in service-ledger without creating a ToDo.
        let old_account_opening = ShoeboxDocument {
            doc_type: "account_opening".to_owned(),
            doc_nature: "procedure".to_owned(),
            document_date: Some("2025-11-01".to_owned()),
            issuer: Some("サンプル銀行".to_owned()),
            ..sample_unpaid_shoebox_doc(508)
        };
        let account_actions = plan_shoebox_document_actions_at(
            &old_account_opening,
            "http://shoebox.local:5001",
            horizon,
        );
        assert_eq!(
            account_actions.len(),
            1,
            "old account_opening document must emit service_upsert only"
        );
        assert_eq!(
            account_actions[0].target_service,
            TargetService::ServiceLedger,
            "old account_opening document must still register in service-ledger"
        );
    }

    #[test]
    fn plan_shoebox_document_actions_preserves_todos_for_recent_and_future_documents() {
        let horizon = CalendarHorizon {
            today: parse_date_prefix("2026-06-01").expect("today"),
            lead_days: 7,
            calendar_enabled: false,
        };

        // Overdue by exactly 30 days (boundary): still emits ToDo + manual bill.
        let overdue_30 = ShoeboxDocument {
            due_date: Some("2026-05-02".to_owned()),
            ..sample_unpaid_shoebox_doc(502)
        };
        let boundary_actions =
            plan_shoebox_document_actions_at(&overdue_30, "http://shoebox.local:5001", horizon);
        assert_eq!(
            boundary_actions.len(),
            2,
            "payment_request with due_date exactly 30 days ago must still create ToDo and bill"
        );
        assert_eq!(
            boundary_actions[0].action_type, "todo_upsert",
            "boundary document must emit todo_upsert"
        );

        // Recent target_period (2026-05 ends 1 day before 2026-06-01): still creates ToDo.
        let recent_target_period = ShoeboxDocument {
            target_period: Some("2026-05".to_owned()),
            ..sample_unpaid_shoebox_doc(505)
        };
        let recent_period_actions = plan_shoebox_document_actions_at(
            &recent_target_period,
            "http://shoebox.local:5001",
            horizon,
        );
        assert_eq!(
            recent_period_actions.len(),
            1,
            "recent target_period without due_date must still emit todo_upsert"
        );
        assert_eq!(
            recent_period_actions[0].action_type, "todo_upsert",
            "recent target_period must emit todo_upsert"
        );

        // Future due_date overrides an older document_date (e.g. annual tax installments).
        let annual_tax_future = ShoeboxDocument {
            due_date: Some("2026-06-30".to_owned()),
            document_date: Some("2026-04-01".to_owned()),
            ..sample_unpaid_shoebox_doc(506)
        };
        let future_actions = plan_shoebox_document_actions_at(
            &annual_tax_future,
            "http://shoebox.local:5001",
            horizon,
        );
        assert_eq!(
            future_actions.len(),
            2,
            "future due_date must still emit todo_upsert and bill_upsert even with old document_date"
        );
        assert_eq!(
            future_actions[0].request_json["external_key"],
            json!("shoebox:doc:506"),
            "external_key dedup must be preserved"
        );

        // Non-ASCII strings in date fields must never panic.
        assert_eq!(
            parse_period_or_date_end("2026年5月1日"),
            None,
            "non-ISO Japanese date string must safely return None"
        );
    }

    #[test]
    fn important_notice_routes_future_to_calendar_only() {
        let horizon = CalendarHorizon {
            today: parse_date_prefix("2026-06-01").expect("today"),
            lead_days: 7,
            calendar_enabled: true,
        };
        let far = plan_important_notice_actions(
            "gmail:msg:abc",
            "保険満期更新手続き",
            Some("2026-10-01"),
            Some("https://ins.example.com/renew"),
            "満期更新のご案内",
            horizon,
        );
        assert_eq!(far.len(), 1, "far notice should only create calendar event");
        assert_eq!(far[0].action_type, "calendar_upsert");

        let near = plan_important_notice_actions(
            "gmail:msg:def",
            "口座更新手続き",
            Some("2026-06-05"),
            None,
            "5日までに手続きしてください",
            horizon,
        );
        assert_eq!(
            near.len(),
            2,
            "near notice should create calendar event and todo"
        );
        assert_eq!(near[0].action_type, "calendar_upsert");
        assert_eq!(near[1].action_type, "todo_upsert");
    }

    #[test]
    fn is_todo_remind_due_respects_timezone_and_done_status() {
        let jst = UtcOffset::from_hms(9, 0, 0).expect("jst");
        // 2026-12-09T12:00+09:00 == 2026-12-09T03:00:00Z
        let now_before =
            OffsetDateTime::parse("2026-12-09T02:59:00Z", &Rfc3339).expect("now_before");
        let now_exact = OffsetDateTime::parse("2026-12-09T03:00:00Z", &Rfc3339).expect("now_exact");

        let open_todo = TodoItem {
            id: "t-1".to_owned(),
            title: "電話する".to_owned(),
            url: None,
            due: Some("2026-12-09".to_owned()),
            remind_at: Some("2026-12-09T12:00".to_owned()),
            source: None,
            external_key: None,
            done_at: None,
            body: String::new(),
        };
        assert_eq!(
            is_todo_remind_due(&open_todo, now_before, jst),
            None,
            "future remind_at must not fire"
        );
        assert_eq!(
            is_todo_remind_due(&open_todo, now_exact, jst).as_deref(),
            Some("2026-12-09T12:00"),
            "exact JST remind_at must fire"
        );

        let done_todo = TodoItem {
            done_at: Some("2026-12-09T01:00:00Z".to_owned()),
            ..open_todo
        };
        assert_eq!(
            is_todo_remind_due(&done_todo, now_exact, jst),
            None,
            "completed todo must not fire remind_at"
        );
    }
}
