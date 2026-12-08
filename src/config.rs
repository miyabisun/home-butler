//! Runtime configuration loaded from environment variables.

use std::{fmt, time::Duration};

pub const DEFAULT_GMAIL_IMAP_HOST: &str = "imap.gmail.com:993";
pub const DEFAULT_GMAIL_MAILBOX: &str = "INBOX";
pub const DEFAULT_LLM_API_BASE: &str = "http://agent-hub:5023/v1";
pub const DEFAULT_LLM_MODEL: &str = "gemini-4-neon-low";
pub const DEFAULT_LLM_REASONING_EFFORT: &str = "low";

#[derive(Clone)]
pub struct Config {
    pub shoebox_url: Option<String>,
    pub todo_list_url: Option<String>,
    pub money_ledger_url: Option<String>,
    pub service_ledger_url: Option<String>,
    pub moneytree_sync_interval_days: i64,
    pub pre_debit_sync_days: i64,
    pub poll_interval: Duration,
    pub market_sync_interval: Duration,
    pub gmail_imap_host: String,
    pub gmail_user: Option<String>,
    pub gmail_app_password: Option<String>,
    pub gmail_mailbox: String,
    pub gmail_poll_interval: Duration,
    pub llm_api_base: Option<String>,
    pub llm_model: String,
    pub llm_api_key: Option<String>,
    pub llm_reasoning_effort: String,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("shoebox_url", &self.shoebox_url)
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
            .finish()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            shoebox_url: None,
            todo_list_url: None,
            money_ledger_url: None,
            service_ledger_url: None,
            moneytree_sync_interval_days: 14,
            pre_debit_sync_days: 5,
            poll_interval: Duration::from_hours(1),
            market_sync_interval: Duration::from_hours(24),
            gmail_imap_host: DEFAULT_GMAIL_IMAP_HOST.to_owned(),
            gmail_user: None,
            gmail_app_password: None,
            gmail_mailbox: DEFAULT_GMAIL_MAILBOX.to_owned(),
            gmail_poll_interval: Duration::from_mins(5),
            llm_api_base: Some(DEFAULT_LLM_API_BASE.to_owned()),
            llm_model: DEFAULT_LLM_MODEL.to_owned(),
            llm_api_key: None,
            llm_reasoning_effort: DEFAULT_LLM_REASONING_EFFORT.to_owned(),
        }
    }
}

impl Config {
    /// Returns true when both `GMAIL_USER` and `GMAIL_APP_PASSWORD` are configured.
    #[must_use]
    pub fn gmail_enabled(&self) -> bool {
        self.gmail_user.is_some() && self.gmail_app_password.is_some()
    }

    /// Loads configuration from environment variables.
    ///
    /// # Errors
    /// Returns an error if a numeric or URL environment variable is malformed or out of range.
    pub fn from_env() -> Result<Self, String> {
        let shoebox_url = read_optional_url("SHOEBOX_URL")?;
        let todo_list_url = read_optional_url("TODO_LIST_URL")?;
        let money_ledger_url = read_optional_url("MONEY_LEDGER_URL")?;
        let service_ledger_url = read_optional_url("SERVICE_LEDGER_URL")?;

        let moneytree_sync_interval_days =
            read_positive_i64("MONEYTREE_SYNC_INTERVAL_DAYS", 14, 1..=365)?;
        let pre_debit_sync_days = read_positive_i64("PRE_DEBIT_SYNC_DAYS", 5, 1..=60)?;
        let poll_secs = read_positive_i64("POLL_INTERVAL_SECS", 3600, 10..=86400)?;
        let market_secs = read_positive_i64("MARKET_SYNC_INTERVAL_SECS", 86400, 60..=604_800)?;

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

        Ok(Self {
            shoebox_url,
            todo_list_url,
            money_ledger_url,
            service_ledger_url,
            moneytree_sync_interval_days,
            pre_debit_sync_days,
            poll_interval: Duration::from_secs(u64::try_from(poll_secs).unwrap_or(3600)),
            market_sync_interval: Duration::from_secs(u64::try_from(market_secs).unwrap_or(86400)),
            gmail_imap_host,
            gmail_user,
            gmail_app_password,
            gmail_mailbox,
            gmail_poll_interval: Duration::from_secs(u64::try_from(gmail_poll_secs).unwrap_or(300)),
            llm_api_base,
            llm_model,
            llm_api_key,
            llm_reasoning_effort,
        })
    }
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
            rendered.contains("[REDACTED]"),
            "Debug output should indicate redaction"
        );
    }
}
