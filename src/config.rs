//! Runtime configuration loaded from environment variables.

use std::{fmt, time::Duration};

use time::UtcOffset;

pub const DEFAULT_GMAIL_IMAP_HOST: &str = "imap.gmail.com:993";
pub const DEFAULT_GMAIL_MAILBOX: &str = "INBOX";
pub const DEFAULT_LLM_API_BASE: &str = "http://agent-hub:5023/v1";
pub const DEFAULT_LLM_MODEL: &str = "gemini-4-neon-low";
pub const DEFAULT_LLM_REASONING_EFFORT: &str = "low";
pub const DEFAULT_GOOGLE_CALENDAR_API_BASE: &str = "https://www.googleapis.com/calendar/v3";
pub const DEFAULT_GOOGLE_OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const DEFAULT_TZ: &str = "Asia/Tokyo";
pub const DEFAULT_CALENDAR_REMIND_LEAD_DAYS: i64 = 7;

#[derive(Clone)]
pub struct Config {
    pub shoebox_url: Option<String>,
    pub shoebox_public_url: Option<String>,
    pub todo_list_url: Option<String>,
    pub money_ledger_url: Option<String>,
    pub service_ledger_url: Option<String>,
    pub moneytree_sync_interval_days: i64,
    pub pre_debit_sync_days: i64,
    pub poll_interval: Duration,
    pub market_sync_interval: Duration,
    pub remind_poll_interval: Duration,
    pub gmail_imap_host: String,
    pub gmail_user: Option<String>,
    pub gmail_app_password: Option<String>,
    pub gmail_mailbox: String,
    pub gmail_poll_interval: Duration,
    pub llm_api_base: Option<String>,
    pub llm_model: String,
    pub llm_api_key: Option<String>,
    pub llm_reasoning_effort: String,
    pub google_calendar_id: Option<String>,
    pub google_calendar_credentials_file: Option<String>,
    pub google_calendar_credentials_json: Option<String>,
    pub google_calendar_api_base: String,
    pub google_oauth_token_url: Option<String>,
    pub calendar_remind_lead_days: i64,
    pub tz: String,
    pub tz_offset: UtcOffset,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("shoebox_url", &self.shoebox_url)
            .field("shoebox_public_url", &self.shoebox_public_url)
            .field("todo_list_url", &self.todo_list_url)
            .field("money_ledger_url", &self.money_ledger_url)
            .field("service_ledger_url", &self.service_ledger_url)
            .field(
                "moneytree_sync_interval_days",
                &self.moneytree_sync_interval_days,
            )
            .field("pre_debit_sync_days", &self.pre_debit_sync_days)
            .field("poll_interval", &self.poll_interval)
            .field("market_sync_interval", &self.market_sync_interval)
            .field("remind_poll_interval", &self.remind_poll_interval)
            .field("gmail_imap_host", &self.gmail_imap_host)
            .field("gmail_user", &self.gmail_user)
            .field(
                "gmail_app_password",
                &self.gmail_app_password.as_ref().map(|_| "[REDACTED]"),
            )
            .field("gmail_mailbox", &self.gmail_mailbox)
            .field("gmail_poll_interval", &self.gmail_poll_interval)
            .field("llm_api_base", &self.llm_api_base)
            .field("llm_model", &self.llm_model)
            .field(
                "llm_api_key",
                &self.llm_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("llm_reasoning_effort", &self.llm_reasoning_effort)
            .field("google_calendar_id", &self.google_calendar_id)
            .field(
                "google_calendar_credentials_file",
                &self.google_calendar_credentials_file,
            )
            .field(
                "google_calendar_credentials_json",
                &self
                    .google_calendar_credentials_json
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .field("google_calendar_api_base", &self.google_calendar_api_base)
            .field("google_oauth_token_url", &self.google_oauth_token_url)
            .field("calendar_remind_lead_days", &self.calendar_remind_lead_days)
            .field("tz", &self.tz)
            .field("tz_offset", &self.tz_offset)
            .finish()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            shoebox_url: None,
            shoebox_public_url: None,
            todo_list_url: None,
            money_ledger_url: None,
            service_ledger_url: None,
            moneytree_sync_interval_days: 14,
            pre_debit_sync_days: 5,
            poll_interval: Duration::from_hours(1),
            market_sync_interval: Duration::from_hours(24),
            remind_poll_interval: Duration::from_mins(1),
            gmail_imap_host: DEFAULT_GMAIL_IMAP_HOST.to_owned(),
            gmail_user: None,
            gmail_app_password: None,
            gmail_mailbox: DEFAULT_GMAIL_MAILBOX.to_owned(),
            gmail_poll_interval: Duration::from_mins(5),
            llm_api_base: Some(DEFAULT_LLM_API_BASE.to_owned()),
            llm_model: DEFAULT_LLM_MODEL.to_owned(),
            llm_api_key: None,
            llm_reasoning_effort: DEFAULT_LLM_REASONING_EFFORT.to_owned(),
            google_calendar_id: None,
            google_calendar_credentials_file: None,
            google_calendar_credentials_json: None,
            google_calendar_api_base: DEFAULT_GOOGLE_CALENDAR_API_BASE.to_owned(),
            google_oauth_token_url: None,
            calendar_remind_lead_days: DEFAULT_CALENDAR_REMIND_LEAD_DAYS,
            tz: DEFAULT_TZ.to_owned(),
            tz_offset: UtcOffset::from_hms(9, 0, 0).unwrap_or(UtcOffset::UTC),
        }
    }
}

impl Config {
    /// Returns true when both `GMAIL_USER` and `GMAIL_APP_PASSWORD` are configured.
    #[must_use]
    pub fn gmail_enabled(&self) -> bool {
        self.gmail_user.is_some() && self.gmail_app_password.is_some()
    }

    /// Returns true when `GOOGLE_CALENDAR_ID` and either credentials file or JSON are configured.
    #[must_use]
    pub fn google_calendar_enabled(&self) -> bool {
        self.google_calendar_id.is_some()
            && (self.google_calendar_credentials_file.is_some()
                || self.google_calendar_credentials_json.is_some())
    }

    /// Returns the public base URL used to build user-facing `shoebox` document links.
    #[must_use]
    pub fn shoebox_public_base_url(&self) -> &str {
        self.shoebox_public_url
            .as_deref()
            .or(self.shoebox_url.as_deref())
            .unwrap_or("http://localhost:5001")
    }

    /// Loads configuration from environment variables.
    ///
    /// # Errors
    /// Returns an error if a numeric, timezone, or URL environment variable is malformed or out of range.
    pub fn from_env() -> Result<Self, String> {
        let shoebox_url = read_optional_url("SHOEBOX_URL")?;
        let shoebox_public_url = read_optional_url("SHOEBOX_PUBLIC_URL")?;
        let todo_list_url = read_optional_url("TODO_LIST_URL")?;
        let money_ledger_url = read_optional_url("MONEY_LEDGER_URL")?;
        let service_ledger_url = read_optional_url("SERVICE_LEDGER_URL")?;

        let moneytree_sync_interval_days =
            read_positive_i64("MONEYTREE_SYNC_INTERVAL_DAYS", 14, 1..=365)?;
        let pre_debit_sync_days = read_positive_i64("PRE_DEBIT_SYNC_DAYS", 5, 1..=60)?;
        let poll_secs = read_positive_i64("POLL_INTERVAL_SECS", 3600, 10..=86400)?;
        let market_secs = read_positive_i64("MARKET_SYNC_INTERVAL_SECS", 86400, 60..=604_800)?;
        let remind_secs = read_positive_i64("REMIND_POLL_INTERVAL_SECS", 60, 5..=3600)?;

        let gmail_imap_host = read_optional_string("GMAIL_IMAP_HOST")
            .unwrap_or_else(|| DEFAULT_GMAIL_IMAP_HOST.to_owned());
        let gmail_user = read_optional_string("GMAIL_USER");
        let gmail_app_password = read_optional_string("GMAIL_APP_PASSWORD");
        let gmail_mailbox = read_optional_string("GMAIL_MAILBOX")
            .unwrap_or_else(|| DEFAULT_GMAIL_MAILBOX.to_owned());
        let gmail_poll_secs = read_positive_i64("GMAIL_POLL_INTERVAL_SECS", 300, 10..=86400)?;

        let llm_api_base = match std::env::var("LLM_API_BASE") {
            Ok(raw) => {
                let trimmed = raw.trim().trim_end_matches('/');
                if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                    None
                } else {
                    let lower = trimmed.to_ascii_lowercase();
                    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
                        return Err("LLM_API_BASE must start with http:// or https://".to_owned());
                    }
                    Some(trimmed.to_owned())
                }
            }
            Err(_) => Some(DEFAULT_LLM_API_BASE.to_owned()),
        };
        let llm_model =
            read_optional_string("LLM_MODEL").unwrap_or_else(|| DEFAULT_LLM_MODEL.to_owned());
        let llm_api_key = read_optional_string("LLM_API_KEY");
        let llm_reasoning_effort = read_optional_string("LLM_REASONING_EFFORT")
            .unwrap_or_else(|| DEFAULT_LLM_REASONING_EFFORT.to_owned());

        let google_calendar_id = read_optional_string("GOOGLE_CALENDAR_ID");
        let google_calendar_credentials_file =
            read_optional_string("GOOGLE_CALENDAR_CREDENTIALS_FILE");
        let google_calendar_credentials_json =
            read_optional_string("GOOGLE_CALENDAR_CREDENTIALS_JSON");
        let google_calendar_api_base = read_optional_url("GOOGLE_CALENDAR_API_BASE")?
            .unwrap_or_else(|| DEFAULT_GOOGLE_CALENDAR_API_BASE.to_owned());
        let google_oauth_token_url = read_optional_url("GOOGLE_OAUTH_TOKEN_URL")?;
        let calendar_remind_lead_days = read_positive_i64(
            "CALENDAR_REMIND_LEAD_DAYS",
            DEFAULT_CALENDAR_REMIND_LEAD_DAYS,
            1..=60,
        )?;
        let tz = read_optional_string("TZ").unwrap_or_else(|| DEFAULT_TZ.to_owned());
        let tz_offset = parse_tz_offset(&tz)?;

        Ok(Self {
            shoebox_url,
            shoebox_public_url,
            todo_list_url,
            money_ledger_url,
            service_ledger_url,
            moneytree_sync_interval_days,
            pre_debit_sync_days,
            poll_interval: Duration::from_secs(u64::try_from(poll_secs).unwrap_or(3600)),
            market_sync_interval: Duration::from_secs(u64::try_from(market_secs).unwrap_or(86400)),
            remind_poll_interval: Duration::from_secs(u64::try_from(remind_secs).unwrap_or(60)),
            gmail_imap_host,
            gmail_user,
            gmail_app_password,
            gmail_mailbox,
            gmail_poll_interval: Duration::from_secs(u64::try_from(gmail_poll_secs).unwrap_or(300)),
            llm_api_base,
            llm_model,
            llm_api_key,
            llm_reasoning_effort,
            google_calendar_id,
            google_calendar_credentials_file,
            google_calendar_credentials_json,
            google_calendar_api_base,
            google_oauth_token_url,
            calendar_remind_lead_days,
            tz,
            tz_offset,
        })
    }
}

/// Parses a `TZ` string (`Asia/Tokyo`, `UTC`, `JST`, `+09:00`, `-05:00`, etc.) into a [`UtcOffset`].
///
/// # Errors
/// Returns an error if the timezone identifier or numeric offset is unsupported or out of range.
pub fn parse_tz_offset(raw: &str) -> Result<UtcOffset, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("Asia/Tokyo")
        || trimmed.eq_ignore_ascii_case("JST")
        || trimmed.eq_ignore_ascii_case("JST-9")
    {
        return UtcOffset::from_hms(9, 0, 0).map_err(|e| format!("invalid JST offset: {e}"));
    }
    if trimmed.eq_ignore_ascii_case("UTC")
        || trimmed.eq_ignore_ascii_case("Etc/UTC")
        || trimmed.eq_ignore_ascii_case("GMT")
        || trimmed.eq_ignore_ascii_case("Z")
    {
        return Ok(UtcOffset::UTC);
    }
    let normalized = trimmed
        .strip_prefix("UTC")
        .or_else(|| trimmed.strip_prefix("utc"))
        .unwrap_or(trimmed);
    let (sign, rest) = if let Some(r) = normalized.strip_prefix('+') {
        (1i8, r)
    } else if let Some(r) = normalized.strip_prefix('-') {
        (-1i8, r)
    } else {
        return Err(format!("unsupported TZ value: {trimmed}"));
    };
    let (h_str, m_str) = rest.split_once(':').unwrap_or((rest, "0"));
    let hours: i8 = h_str
        .parse()
        .map_err(|_| format!("invalid TZ offset hours: {trimmed}"))?;
    let mins: i8 = m_str
        .parse()
        .map_err(|_| format!("invalid TZ offset minutes: {trimmed}"))?;
    if !(0..=14).contains(&hours) || !(0..=59).contains(&mins) {
        return Err(format!("TZ offset out of range: {trimmed}"));
    }
    UtcOffset::from_hms(sign * hours, sign * mins, 0)
        .map_err(|e| format!("invalid TZ offset {trimmed}: {e}"))
}

fn read_optional_string(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn read_optional_url(key: &str) -> Result<Option<String>, String> {
    let Ok(raw) = std::env::var(key) else {
        return Ok(None);
    };
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(None);
    }
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(format!("{key} must start with http:// or https://"));
    }
    Ok(Some(trimmed.to_owned()))
}

fn read_positive_i64(
    key: &str,
    default: i64,
    range: std::ops::RangeInclusive<i64>,
) -> Result<i64, String> {
    let Ok(raw) = std::env::var(key) else {
        return Ok(default);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(default);
    }
    let val: i64 = trimmed
        .parse()
        .map_err(|_| format!("{key} must be an integer: {trimmed}"))?;
    if !range.contains(&val) {
        return Err(format!(
            "{key} must be between {} and {}",
            range.start(),
            range.end()
        ));
    }
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_secrets() {
        let cfg = Config {
            gmail_user: Some("user@example.com".to_owned()),
            gmail_app_password: Some("super-secret-app-pw".to_owned()),
            llm_api_key: Some("sk-secret-key".to_owned()),
            google_calendar_credentials_json: Some(
                r#"{"private_key":"-----BEGIN PRIVATE KEY-----\nSECRET"}"#.to_owned(),
            ),
            ..Config::default()
        };
        let rendered = format!("{cfg:?}");
        assert!(
            !rendered.contains("super-secret-app-pw"),
            "gmail_app_password must never appear in Debug output"
        );
        assert!(
            !rendered.contains("sk-secret-key"),
            "llm_api_key must never appear in Debug output"
        );
        assert!(
            !rendered.contains("BEGIN PRIVATE KEY"),
            "google_calendar_credentials_json must never appear in Debug output"
        );
        assert!(
            rendered.contains("[REDACTED]"),
            "Debug output should indicate redaction"
        );
    }

    #[test]
    fn parse_tz_offset_handles_asia_tokyo_utc_and_numeric_offsets() {
        assert_eq!(
            parse_tz_offset("Asia/Tokyo").expect("Asia/Tokyo"),
            UtcOffset::from_hms(9, 0, 0).expect("+09:00"),
            "Asia/Tokyo should resolve to +09:00"
        );
        assert_eq!(
            parse_tz_offset("UTC").expect("UTC"),
            UtcOffset::UTC,
            "UTC should resolve to +00:00"
        );
        assert_eq!(
            parse_tz_offset("+09:30").expect("+09:30"),
            UtcOffset::from_hms(9, 30, 0).expect("+09:30"),
            "+09:30 should parse"
        );
        assert_eq!(
            parse_tz_offset("-05:00").expect("-05:00"),
            UtcOffset::from_hms(-5, 0, 0).expect("-05:00"),
            "-05:00 should parse"
        );
        assert!(
            parse_tz_offset("Mars/Olympus").is_err(),
            "unsupported timezone must error"
        );
    }

    #[test]
    fn google_calendar_enabled_and_shoebox_public_url_fallback() {
        let mut cfg = Config::default();
        assert!(
            !cfg.google_calendar_enabled(),
            "disabled when calendar id and creds are absent"
        );
        cfg.google_calendar_id = Some("family@group.calendar.google.com".to_owned());
        assert!(
            !cfg.google_calendar_enabled(),
            "still disabled when creds are absent"
        );
        cfg.google_calendar_credentials_json = Some("{}".to_owned());
        assert!(
            cfg.google_calendar_enabled(),
            "enabled when calendar id and credentials json are present"
        );

        cfg.shoebox_url = Some("http://shoebox:5001".to_owned());
        assert_eq!(
            cfg.shoebox_public_base_url(),
            "http://shoebox:5001",
            "falls back to shoebox_url when SHOEBOX_PUBLIC_URL is unset"
        );
        cfg.shoebox_public_url = Some("http://homeserver:5001".to_owned());
        assert_eq!(
            cfg.shoebox_public_base_url(),
            "http://homeserver:5001",
            "prefers SHOEBOX_PUBLIC_URL when set"
        );
    }
}
