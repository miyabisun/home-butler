//! Google Calendar API v3 client with RS256 Service Account JWT authentication.

use std::{fmt::Write as _, fs, sync::Arc, time::Duration};

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD},
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{Date, OffsetDateTime, Time, UtcOffset, format_description::well_known::Rfc3339};
use tokio::sync::Mutex;

use crate::{
    config::{Config, DEFAULT_GOOGLE_OAUTH_TOKEN_URL},
    domain::parse_date_prefix,
};

pub const GOOGLE_CALENDAR_SCOPE: &str = "https://www.googleapis.com/auth/calendar.events";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarUpsertRequest {
    pub home_butler_key: String,
    pub summary: String,
    #[serde(default)]
    pub description: String,
    /// All-day event date in `YYYY-MM-DD` format.
    pub date: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CalendarEventDate {
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default, rename = "dateTime")]
    pub date_time: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CalendarExtendedProperties {
    #[serde(default)]
    pub private: std::collections::HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub id: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "htmlLink")]
    pub html_link: Option<String>,
    #[serde(default)]
    pub start: CalendarEventDate,
    #[serde(default)]
    pub end: CalendarEventDate,
    #[serde(default, rename = "extendedProperties")]
    pub extended_properties: Option<CalendarExtendedProperties>,
}

impl CalendarEvent {
    /// Returns the event start date (`YYYY-MM-DD`) parsed from `start.date` or `start.dateTime`.
    #[must_use]
    pub fn start_date(&self) -> Option<Date> {
        self.start
            .date
            .as_deref()
            .and_then(parse_date_prefix)
            .or_else(|| self.start.date_time.as_deref().and_then(parse_date_prefix))
    }

    /// Returns the `extendedProperties.private.home_butler_key` if set.
    #[must_use]
    pub fn home_butler_key(&self) -> Option<&str> {
        self.extended_properties
            .as_ref()
            .and_then(|ep| ep.private.get("home_butler_key"))
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
    }

    /// Returns the `extendedProperties.private.home_butler_url` if set.
    #[must_use]
    pub fn home_butler_url(&self) -> Option<&str> {
        self.extended_properties
            .as_ref()
            .and_then(|ep| ep.private.get("home_butler_url"))
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
    }
}

#[derive(Deserialize)]
struct CalendarEventListResponse {
    #[serde(default)]
    items: Vec<CalendarEvent>,
}

#[derive(Deserialize)]
struct ServiceAccountJson {
    client_email: String,
    private_key: String,
    #[serde(default)]
    token_uri: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default = "default_expires_in")]
    expires_in: i64,
}

fn default_expires_in() -> i64 {
    3600
}

#[derive(Clone)]
struct CachedToken {
    access_token: String,
    expires_at_unix: i64,
}

#[derive(Clone)]
pub struct GoogleCalendarClient {
    http: Client,
    calendar_id: String,
    api_base: String,
    token_uri: String,
    client_email: String,
    private_key_der: Arc<Vec<u8>>,
    cached_token: Arc<Mutex<Option<CachedToken>>>,
}

impl std::fmt::Debug for GoogleCalendarClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleCalendarClient")
            .field("calendar_id", &self.calendar_id)
            .field("api_base", &self.api_base)
            .field("token_uri", &self.token_uri)
            .field("client_email", &self.client_email)
            .field("private_key_der", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl GoogleCalendarClient {
    /// Initializes a Google Calendar client from [`Config`].
    /// Returns `Ok(None)` when Google Calendar is not configured so startup continues safely.
    ///
    /// # Errors
    /// Returns an error if credentials are configured but unreadable or malformed.
    pub fn from_config(config: &Config, http: Client) -> Result<Option<Self>, String> {
        let Some(calendar_id) = config.google_calendar_id.clone() else {
            return Ok(None);
        };
        let raw_json = if let Some(ref inline) = config.google_calendar_credentials_json {
            inline.clone()
        } else if let Some(ref path) = config.google_calendar_credentials_file {
            fs::read_to_string(path).map_err(|e| {
                format!("failed to read GOOGLE_CALENDAR_CREDENTIALS_FILE ({path}): {e}")
            })?
        } else {
            return Ok(None);
        };

        let sa: ServiceAccountJson = serde_json::from_str(&raw_json)
            .map_err(|e| format!("invalid Google service account JSON: {e}"))?;
        if sa.client_email.trim().is_empty() {
            return Err("Google service account JSON missing client_email".to_owned());
        }
        let der = decode_pem_pkcs8(&sa.private_key)?;
        // Validate the RSA key eagerly so invalid credentials fail fast.
        RsaKeyPair::from_pkcs8(&der)
            .map_err(|_| "Google service account private_key is not valid PKCS#8 RSA".to_owned())?;

        let token_uri = config
            .google_oauth_token_url
            .clone()
            .or_else(|| sa.token_uri.filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| DEFAULT_GOOGLE_OAUTH_TOKEN_URL.to_owned());

        Ok(Some(Self {
            http,
            calendar_id,
            api_base: config
                .google_calendar_api_base
                .trim_end_matches('/')
                .to_owned(),
            token_uri,
            client_email: sa.client_email,
            private_key_der: Arc::new(der),
            cached_token: Arc::new(Mutex::new(None)),
        }))
    }

    async fn access_token(&self) -> Result<String, String> {
        let now_unix = OffsetDateTime::now_utc().unix_timestamp();
        let mut guard = self.cached_token.lock().await;
        if let Some(ref cached) = *guard
            && cached.expires_at_unix > now_unix + 60
        {
            return Ok(cached.access_token.clone());
        }

        let assertion = sign_service_account_jwt(
            &self.client_email,
            &self.private_key_der,
            &self.token_uri,
            GOOGLE_CALENDAR_SCOPE,
            now_unix,
        )?;

        let form_body = format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}"
        );
        let resp = self
            .http
            .post(&self.token_uri)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(form_body)
            .send()
            .await
            .map_err(|e| format!("google oauth token request failed: {e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("google oauth read body failed: {e}"))?;
        if !status.is_success() {
            let snippet: String = text.chars().take(240).collect();
            return Err(format!("google oauth HTTP {status}: {snippet}"));
        }
        let parsed: TokenResponse =
            serde_json::from_str(&text).map_err(|e| format!("google oauth invalid JSON ({e})"))?;
        let ttl = parsed.expires_in.clamp(60, 86400);
        *guard = Some(CachedToken {
            access_token: parsed.access_token.clone(),
            expires_at_unix: now_unix + ttl,
        });
        Ok(parsed.access_token)
    }

    fn events_base_url(&self) -> String {
        format!(
            "{}/calendars/{}/events",
            self.api_base,
            percent_encode_segment(&self.calendar_id)
        )
    }

    /// Idempotently upserts an all-day event keyed by `extendedProperties.private.home_butler_key`.
    ///
    /// # Errors
    /// Returns an error if authentication, lookup, or creation/update fails.
    pub async fn upsert_all_day_event(
        &self,
        req: &CalendarUpsertRequest,
    ) -> Result<CalendarEvent, String> {
        let start_date = parse_date_prefix(&req.date)
            .ok_or_else(|| format!("invalid calendar event date: {}", req.date))?;
        let end_date = start_date
            .next_day()
            .ok_or_else(|| format!("calendar event date overflow: {}", req.date))?;
        let token = self.access_token().await?;
        let base_url = self.events_base_url();

        // Lookup existing event by privateExtendedProperty.
        let prop_filter = format!("home_butler_key={}", req.home_butler_key);
        let list_resp = self
            .http
            .get(&base_url)
            .bearer_auth(&token)
            .query(&[
                ("privateExtendedProperty", prop_filter.as_str()),
                ("singleEvents", "true"),
            ])
            .send()
            .await
            .map_err(|e| format!("google calendar lookup failed: {e}"))?;
        let list: CalendarEventListResponse =
            parse_google_json(list_resp, "google_calendar").await?;
        let existing = list
            .items
            .into_iter()
            .find(|ev| ev.status.as_deref() != Some("cancelled"));

        let mut private_props = serde_json::Map::new();
        private_props.insert("home_butler_key".to_owned(), json!(req.home_butler_key));
        if !req.source.trim().is_empty() {
            private_props.insert("home_butler_source".to_owned(), json!(req.source));
        }
        if let Some(ref url) = req.url {
            private_props.insert("home_butler_url".to_owned(), json!(url));
        }

        let body = json!({
            "summary": req.summary,
            "description": req.description,
            "start": { "date": start_date.to_string() },
            "end": { "date": end_date.to_string() },
            "extendedProperties": {
                "private": Value::Object(private_props),
            },
        });

        let resp = if let Some(ev) = existing {
            let patch_url = format!("{base_url}/{}", percent_encode_segment(&ev.id));
            self.http
                .patch(patch_url)
                .bearer_auth(&token)
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("google calendar patch failed: {e}"))?
        } else {
            self.http
                .post(&base_url)
                .bearer_auth(&token)
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("google calendar create failed: {e}"))?
        };

        parse_google_json(resp, "google_calendar").await
    }

    /// Lists non-cancelled events overlapping `[start_date, end_date_inclusive]` in the configured timezone.
    ///
    /// # Errors
    /// Returns an error if authentication or the Google Calendar list request fails.
    pub async fn list_events_in_range(
        &self,
        start_date: Date,
        end_date_inclusive: Date,
        tz_offset: UtcOffset,
    ) -> Result<Vec<CalendarEvent>, String> {
        let token = self.access_token().await?;
        let base_url = self.events_base_url();
        let time_min = start_date
            .with_time(Time::MIDNIGHT)
            .assume_offset(tz_offset)
            .format(&Rfc3339)
            .map_err(|e| format!("format timeMin failed: {e}"))?;
        let end_exclusive = end_date_inclusive
            .next_day()
            .ok_or_else(|| "calendar end_date overflow".to_owned())?;
        let time_max = end_exclusive
            .with_time(Time::MIDNIGHT)
            .assume_offset(tz_offset)
            .format(&Rfc3339)
            .map_err(|e| format!("format timeMax failed: {e}"))?;

        let resp = self
            .http
            .get(&base_url)
            .bearer_auth(&token)
            .query(&[
                ("singleEvents", "true"),
                ("orderBy", "startTime"),
                ("timeMin", time_min.as_str()),
                ("timeMax", time_max.as_str()),
            ])
            .send()
            .await
            .map_err(|e| format!("google calendar list failed: {e}"))?;

        let list: CalendarEventListResponse = parse_google_json(resp, "google_calendar").await?;
        Ok(list
            .items
            .into_iter()
            .filter(|ev| ev.status.as_deref() != Some("cancelled"))
            .collect())
    }
}

async fn parse_google_json<T: for<'de> Deserialize<'de>>(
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

/// Decodes a PEM-encoded PKCS#8 private key (`-----BEGIN PRIVATE KEY-----`) into DER bytes.
///
/// # Errors
/// Returns an error if the PEM has no base64 payload or invalid base64.
pub fn decode_pem_pkcs8(pem: &str) -> Result<Vec<u8>, String> {
    let mut b64 = String::with_capacity(pem.len());
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("-----") {
            continue;
        }
        b64.push_str(trimmed);
    }
    if b64.is_empty() {
        return Err("PEM private key is empty".to_owned());
    }
    BASE64_STANDARD
        .decode(b64.as_bytes())
        .map_err(|e| format!("invalid base64 in PEM private key: {e}"))
}

/// Signs a Google Service Account `OAuth2` assertion JWT using RS256 (`RSA_PKCS1_SHA256`).
///
/// # Errors
/// Returns an error if the key is invalid or signing fails.
pub fn sign_service_account_jwt(
    client_email: &str,
    private_key_der: &[u8],
    token_uri: &str,
    scope: &str,
    now_unix: i64,
) -> Result<String, String> {
    let header_json = json!({
        "alg": "RS256",
        "typ": "JWT",
    });
    let claims_json = json!({
        "iss": client_email,
        "scope": scope,
        "aud": token_uri,
        "iat": now_unix,
        "exp": now_unix + 3600,
    });
    let header_b64 = URL_SAFE_NO_PAD.encode(header_json.to_string().as_bytes());
    let claims_b64 = URL_SAFE_NO_PAD.encode(claims_json.to_string().as_bytes());
    let signing_input = format!("{header_b64}.{claims_b64}");

    let key_pair = RsaKeyPair::from_pkcs8(private_key_der)
        .map_err(|_| "invalid PKCS#8 RSA private key".to_owned())?;
    let rng = SystemRandom::new();
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair
        .sign(
            &RSA_PKCS1_SHA256,
            &rng,
            signing_input.as_bytes(),
            &mut signature,
        )
        .map_err(|_| "RS256 JWT signing failed".to_owned())?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(&signature);
    Ok(format!("{signing_input}.{sig_b64}"))
}

/// Percent-encodes a single URL path segment (RFC 3986 unreserved characters pass through).
#[must_use]
pub fn percent_encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Builds a shared `reqwest::Client` with standard timeouts for Google Calendar requests.
///
/// # Errors
/// Returns an error if the HTTP client fails to initialize.
pub fn build_calendar_http_client() -> Result<Client, String> {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("failed to build Google Calendar HTTP client: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};

    #[test]
    fn percent_encode_segment_encodes_calendar_id_chars() {
        assert_eq!(
            percent_encode_segment("family@group.calendar.google.com"),
            "family%40group.calendar.google.com",
            "@ in calendar ID must be percent-encoded"
        );
        assert_eq!(
            percent_encode_segment("a/b c#d"),
            "a%2Fb%20c%23d",
            "slash, space, and hash must be percent-encoded"
        );
    }

    #[test]
    fn sign_service_account_jwt_produces_verifiable_rs256_token() {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048).expect("generate 2048-bit RSA");
        let pkcs8_der: Pkcs8V1Der<'_> = key.as_der().expect("export pkcs8");
        let jwt = sign_service_account_jwt(
            "butler@test.iam.gserviceaccount.com",
            pkcs8_der.as_ref(),
            "https://oauth2.googleapis.com/token",
            GOOGLE_CALENDAR_SCOPE,
            1_700_000_000,
        )
        .expect("sign jwt");

        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3, "JWT must have 3 dot-separated segments");

        let header: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).expect("header b64"))
                .expect("header json");
        assert_eq!(header["alg"], "RS256", "header alg must be RS256");

        let claims: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).expect("claims b64"))
                .expect("claims json");
        assert_eq!(
            claims["iss"], "butler@test.iam.gserviceaccount.com",
            "claims iss must match client_email"
        );
        assert_eq!(claims["iat"], 1_700_000_000, "claims iat must match");
        assert_eq!(
            claims["exp"], 1_700_003_600,
            "claims exp must be iat + 3600"
        );

        let sig = URL_SAFE_NO_PAD.decode(parts[2]).expect("sig b64");
        let signing_input = format!("{}.{}", parts[0], parts[1]);
        let rsa_pair = RsaKeyPair::from_pkcs8(pkcs8_der.as_ref()).expect("rsa key pair");
        let pub_key = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, rsa_pair.public_key());
        pub_key
            .verify(signing_input.as_bytes(), &sig)
            .expect("RS256 signature must verify against public key");
    }
}
