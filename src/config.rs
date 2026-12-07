//! Runtime configuration loaded from environment variables.

use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Config {
    pub shoebox_url: Option<String>,
    pub todo_list_url: Option<String>,
    pub money_ledger_url: Option<String>,
    pub moneytree_sync_interval_days: i64,
    pub pre_debit_sync_days: i64,
    pub poll_interval: Duration,
    pub market_sync_interval: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            shoebox_url: None,
            todo_list_url: None,
            money_ledger_url: None,
            moneytree_sync_interval_days: 14,
            pre_debit_sync_days: 5,
            poll_interval: Duration::from_hours(1),
            market_sync_interval: Duration::from_hours(24),
        }
    }
}

impl Config {
    /// Loads configuration from environment variables.
    ///
    /// # Errors
    /// Returns an error if a numeric environment variable is malformed or out of range.
    pub fn from_env() -> Result<Self, String> {
        let shoebox_url = read_optional_url("SHOEBOX_URL")?;
        let todo_list_url = read_optional_url("TODO_LIST_URL")?;
        let money_ledger_url = read_optional_url("MONEY_LEDGER_URL")?;

        let moneytree_sync_interval_days =
            read_positive_i64("MONEYTREE_SYNC_INTERVAL_DAYS", 14, 1..=365)?;
        let pre_debit_sync_days = read_positive_i64("PRE_DEBIT_SYNC_DAYS", 5, 1..=60)?;
        let poll_secs = read_positive_i64("POLL_INTERVAL_SECS", 3600, 10..=86400)?;
        let market_secs = read_positive_i64("MARKET_SYNC_INTERVAL_SECS", 86400, 60..=604_800)?;

        Ok(Self {
            shoebox_url,
            todo_list_url,
            money_ledger_url,
            moneytree_sync_interval_days,
            pre_debit_sync_days,
            poll_interval: Duration::from_secs(u64::try_from(poll_secs).unwrap_or(3600)),
            market_sync_interval: Duration::from_secs(u64::try_from(market_secs).unwrap_or(86400)),
        })
    }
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
