//! Pure RFC 5322 / MIME email parser with RFC 2047 header decoding,
//! `base64`/`quoted-printable` transfer decoding, Japanese charset decoding,
//! and attachment extraction.

use base64::Engine as _;
use time::{
    OffsetDateTime,
    format_description::well_known::{Rfc2822, Rfc3339},
};

use crate::domain::sha256_hex;

const MAX_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;
const MAX_MIME_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailAttachment {
    pub filename: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEmailHeaders {
    pub mailbox: String,
    pub uidvalidity: u32,
    pub uid: u32,
    pub message_id: String,
    pub from_raw: String,
    pub from_display_name: Option<String>,
    pub from_email: String,
    pub from_domain: String,
    pub subject: String,
    pub received_at: String,
    pub has_list_unsubscribe: bool,
    pub has_list_id: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEmail {
    pub mailbox: String,
    pub uidvalidity: u32,
    pub uid: u32,
    pub message_id: String,
    pub from_raw: String,
    pub from_email: String,
    pub from_domain: String,
    pub subject: String,
    pub received_at: String,
    pub has_list_unsubscribe: bool,
    pub body_text: String,
    pub attachments: Vec<EmailAttachment>,
}

/// Parses raw RFC 5322 header bytes (e.g. from `BODY.PEEK[HEADER.FIELDS (...)]`)
/// into normalized `ParsedEmailHeaders` without decoding any body or attachments.
#[must_use]
pub fn parse_email_headers(
    raw_headers: &[u8],
    mailbox: &str,
    uidvalidity: u32,
    uid: u32,
    fallback_now: OffsetDateTime,
) -> ParsedEmailHeaders {
    let (headers_raw, _) = split_headers_and_body(raw_headers);
    let headers = parse_headers(headers_raw);
    build_parsed_headers(
        &headers,
        raw_headers,
        mailbox,
        uidvalidity,
        uid,
        fallback_now,
    )
}

fn build_parsed_headers(
    headers: &[(String, String)],
    raw_fallback_bytes: &[u8],
    mailbox: &str,
    uidvalidity: u32,
    uid: u32,
    fallback_now: OffsetDateTime,
) -> ParsedEmailHeaders {
    let message_id = get_header(headers, "message-id")
        .map(|s| normalize_message_id(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("sha256:{}", sha256_hex(raw_fallback_bytes)));

    let from_raw = get_header(headers, "from")
        .map(|s| decode_rfc2047(&s))
        .unwrap_or_default();
    let from_display_name = extract_display_name(&from_raw);
    let (from_email, from_domain) = extract_email_and_domain(&from_raw);

    let subject = get_header(headers, "subject")
        .map(|s| decode_rfc2047(&s))
        .unwrap_or_default();

    let received_at = get_header(headers, "date")
        .and_then(|d| parse_email_date(&d))
        .unwrap_or_else(|| {
            fallback_now
                .format(&Rfc3339)
                .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
        });

    let has_list_unsubscribe = get_header(headers, "list-unsubscribe").is_some();
    let has_list_id = get_header(headers, "list-id").is_some();

    ParsedEmailHeaders {
        mailbox: mailbox.to_owned(),
        uidvalidity,
        uid,
        message_id,
        from_raw,
        from_display_name,
        from_email,
        from_domain,
        subject,
        received_at,
        has_list_unsubscribe,
        has_list_id,
    }
}

/// Extracts the display name portion before `<email>` from a decoded `From` header, if present.
#[must_use]
pub fn extract_display_name(from: &str) -> Option<String> {
    let (display, _) = from.split_once('<')?;
    let cleaned = display.trim().trim_matches('"').trim_matches('\'').trim();
    if cleaned.is_empty() || cleaned.contains('@') {
        return None;
    }
    Some(cleaned.to_owned())
}

/// Parses raw RFC 5322 email bytes into a normalized `ParsedEmail`.
#[must_use]
pub fn parse_rfc822_email(
    raw: &[u8],
    mailbox: &str,
    uidvalidity: u32,
    uid: u32,
    fallback_now: OffsetDateTime,
) -> ParsedEmail {
    let (headers_raw, body_raw) = split_headers_and_body(raw);
    let headers = parse_headers(headers_raw);
    let parsed_headers =
        build_parsed_headers(&headers, raw, mailbox, uidvalidity, uid, fallback_now);

    let mut plain_parts = Vec::new();
    let mut html_parts = Vec::new();
    let mut attachments = Vec::new();

    extract_mime_parts(
        &headers,
        body_raw,
        0,
        &mut plain_parts,
        &mut html_parts,
        &mut attachments,
    );

    let body_text = if !plain_parts.is_empty() {
        plain_parts.join("\n").trim().to_owned()
    } else if !html_parts.is_empty() {
        strip_html_tags(&html_parts.join("\n")).trim().to_owned()
    } else {
        String::new()
    };

    ParsedEmail {
        mailbox: parsed_headers.mailbox,
        uidvalidity: parsed_headers.uidvalidity,
        uid: parsed_headers.uid,
        message_id: parsed_headers.message_id,
        from_raw: parsed_headers.from_raw,
        from_email: parsed_headers.from_email,
        from_domain: parsed_headers.from_domain,
        subject: parsed_headers.subject,
        received_at: parsed_headers.received_at,
        has_list_unsubscribe: parsed_headers.has_list_unsubscribe,
        body_text,
        attachments,
    }
}

fn split_headers_and_body(raw: &[u8]) -> (&[u8], &[u8]) {
    if let Some(pos) = find_subslice(raw, b"\r\n\r\n") {
        return (&raw[..pos], &raw[pos + 4..]);
    }
    if let Some(pos) = find_subslice(raw, b"\n\n") {
        return (&raw[..pos], &raw[pos + 2..]);
    }
    (raw, b"")
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_headers(raw: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(raw);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some((_, val)) = out.last_mut() {
                val.push(' ');
                val.push_str(line.trim());
            }
        } else if let Some((name, val)) = line.split_once(':') {
            out.push((name.trim().to_ascii_lowercase(), val.trim().to_owned()));
        }
    }
    out
}

fn get_header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn normalize_message_id(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_owned()
}

/// Extracts `(email, domain)` in lowercase from a `From` header value.
#[must_use]
pub fn extract_email_and_domain(from: &str) -> (String, String) {
    let candidate = if let (Some(start), Some(end)) = (from.find('<'), from.rfind('>'))
        && start < end
    {
        &from[start + 1..end]
    } else {
        from
    };
    for token in candidate.split_whitespace() {
        let cleaned = token
            .trim_matches(|c: char| matches!(c, '<' | '>' | '"' | '\'' | ',' | ';' | '(' | ')'));
        if let Some((_, domain)) = cleaned.split_once('@')
            && !domain.is_empty()
        {
            return (cleaned.to_ascii_lowercase(), domain.to_ascii_lowercase());
        }
    }
    (String::new(), String::new())
}

fn parse_email_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Ok(dt) = OffsetDateTime::parse(trimmed, &Rfc2822) {
        return dt.to_offset(time::UtcOffset::UTC).format(&Rfc3339).ok();
    }
    // Strip trailing parenthetical timezone comment like "(JST)"
    if let Some((before, _)) = trimmed.split_once('(')
        && let Ok(dt) = OffsetDateTime::parse(before.trim(), &Rfc2822)
    {
        return dt.to_offset(time::UtcOffset::UTC).format(&Rfc3339).ok();
    }
    None
}

/// Parses one RFC 2047 encoded-word starting at the beginning of `s` (after `=?`).
/// Returns `(charset, decoded_bytes, remaining_slice)` when valid.
fn parse_encoded_word(after_start: &str) -> Option<(&str, Vec<u8>, &str)> {
    let q1 = after_start.find('?')?;
    let charset = &after_start[..q1];
    if charset.is_empty()
        || charset
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return None;
    }
    let after_charset = &after_start[q1 + 1..];
    let q2 = after_charset.find('?')?;
    let enc = &after_charset[..q2];
    if enc.len() != 1 {
        return None;
    }
    let payload_and_rest = &after_charset[q2 + 1..];
    // Search for `?=` strictly inside the payload so `?Q?=` (Q-encoded payload starting
    // with `=XX`) is never misread as the closing delimiter.
    let end = payload_and_rest.find("?=")?;
    let payload = &payload_and_rest[..end];
    if payload
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return None;
    }
    let decoded_bytes = match enc.to_ascii_uppercase().as_str() {
        "B" => base64::engine::general_purpose::STANDARD
            .decode(payload.as_bytes())
            .ok()?,
        "Q" => decode_q_encoding(payload),
        _ => return None,
    };
    Some((charset, decoded_bytes, &payload_and_rest[end + 2..]))
}

/// Decodes RFC 2047 encoded-words (`=?charset?B?...?=` and `=?charset?Q?...?=`).
#[must_use]
pub fn decode_rfc2047(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut pending_charset: Option<String> = None;
    let mut pending_bytes: Vec<u8> = Vec::new();

    let flush_pending =
        |out: &mut String, pending_charset: &mut Option<String>, pending_bytes: &mut Vec<u8>| {
            if let Some(charset) = pending_charset.take() {
                out.push_str(&decode_charset(pending_bytes, Some(&charset)));
                pending_bytes.clear();
            }
        };

    while let Some(start) = rest.find("=?") {
        let prefix = &rest[..start];
        let after_start = &rest[start + 2..];
        if let Some((charset, bytes, next_rest)) = parse_encoded_word(after_start) {
            let between_adjacent = pending_charset.is_some() && prefix.trim().is_empty();
            if between_adjacent {
                if pending_charset
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(charset))
                {
                    pending_bytes.extend_from_slice(&bytes);
                } else {
                    flush_pending(&mut out, &mut pending_charset, &mut pending_bytes);
                    pending_charset = Some(charset.to_owned());
                    pending_bytes = bytes;
                }
            } else {
                flush_pending(&mut out, &mut pending_charset, &mut pending_bytes);
                out.push_str(prefix);
                pending_charset = Some(charset.to_owned());
                pending_bytes = bytes;
            }
            rest = next_rest;
        } else {
            flush_pending(&mut out, &mut pending_charset, &mut pending_bytes);
            out.push_str(&rest[..start + 2]);
            rest = after_start;
        }
    }
    flush_pending(&mut out, &mut pending_charset, &mut pending_bytes);
    out.push_str(rest);
    out
}

fn decode_q_encoding(payload: &str) -> Vec<u8> {
    let bytes = payload.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'_' => {
                out.push(b' ');
                i += 1;
            }
            b'=' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'=');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn decode_quoted_printable(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'=' {
            if i + 2 < input.len() && input[i + 1] == b'\r' && input[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 1 < input.len() && input[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < input.len()
                && let (Some(hi), Some(lo)) = (hex_val(input[i + 1]), hex_val(input[i + 2]))
            {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_transfer(body: &[u8], encoding: Option<&str>) -> Vec<u8> {
    match encoding.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("base64") => {
            let cleaned: Vec<u8> = body
                .iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            base64::engine::general_purpose::STANDARD
                .decode(&cleaned)
                .unwrap_or_else(|_| body.to_vec())
        }
        Some("quoted-printable") => decode_quoted_printable(body),
        _ => body.to_vec(),
    }
}

fn decode_charset(bytes: &[u8], charset: Option<&str>) -> String {
    if let Some(label) = charset.map(str::trim).filter(|s| !s.is_empty())
        && let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes())
    {
        let (decoded, _, _) = enc.decode(bytes);
        return decoded.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(bytes);
    decoded.into_owned()
}

fn parse_header_param(header_val: &str, param_name: &str) -> Option<String> {
    let target = param_name.to_ascii_lowercase();
    for segment in header_val.split(';').skip(1) {
        let segment = segment.trim();
        let Some((k, v)) = segment.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        if key == target {
            let val = v.trim().trim_matches('"').trim_matches('\'');
            return Some(decode_rfc2047(val));
        }
    }
    None
}

fn extract_mime_parts(
    headers: &[(String, String)],
    body: &[u8],
    depth: usize,
    plain_parts: &mut Vec<String>,
    html_parts: &mut Vec<String>,
    attachments: &mut Vec<EmailAttachment>,
) {
    if depth >= MAX_MIME_DEPTH {
        return;
    }

    let content_type_raw = get_header(headers, "content-type")
        .unwrap_or_else(|| "text/plain; charset=utf-8".to_owned());
    let media_type = content_type_raw
        .split(';')
        .next()
        .unwrap_or("text/plain")
        .trim()
        .to_ascii_lowercase();

    if media_type.starts_with("multipart/") {
        let Some(boundary) = parse_header_param(&content_type_raw, "boundary") else {
            return;
        };
        for part in split_multipart(body, &boundary) {
            let (part_headers_raw, part_body_raw) = split_headers_and_body(part);
            let part_headers = parse_headers(part_headers_raw);
            extract_mime_parts(
                &part_headers,
                part_body_raw,
                depth + 1,
                plain_parts,
                html_parts,
                attachments,
            );
        }
        return;
    }

    let encoding = get_header(headers, "content-transfer-encoding");
    let disposition = get_header(headers, "content-disposition").unwrap_or_default();
    let filename = parse_header_param(&disposition, "filename")
        .or_else(|| parse_header_param(&content_type_raw, "name"));

    let is_attachment = disposition
        .trim()
        .to_ascii_lowercase()
        .starts_with("attachment")
        || media_type == "application/pdf"
        || media_type == "text/csv"
        || media_type == "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        || filename.as_deref().is_some_and(|name| {
            std::path::Path::new(name).extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("pdf")
                    || ext.eq_ignore_ascii_case("csv")
                    || ext.eq_ignore_ascii_case("xlsx")
            })
        });

    let decoded = decode_transfer(body, encoding.as_deref());

    if is_attachment {
        if !decoded.is_empty() && decoded.len() <= MAX_ATTACHMENT_BYTES {
            let default_name = match media_type.as_str() {
                "application/pdf" => "attachment.pdf",
                "text/csv" => "attachment.csv",
                _ => "attachment.bin",
            };
            attachments.push(EmailAttachment {
                filename: filename.unwrap_or_else(|| default_name.to_owned()),
                content_type: media_type,
                bytes: decoded,
            });
        }
        return;
    }

    let charset = parse_header_param(&content_type_raw, "charset");
    if media_type == "text/plain" {
        plain_parts.push(decode_charset(&decoded, charset.as_deref()));
    } else if media_type == "text/html" {
        html_parts.push(decode_charset(&decoded, charset.as_deref()));
    }
}

fn split_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let delimiter = format!("--{boundary}");
    let delim_bytes = delimiter.as_bytes();
    let mut parts = Vec::new();
    let mut pos = 0;

    while let Some(found) = find_subslice(&body[pos..], delim_bytes) {
        let start = pos + found + delim_bytes.len();
        if start + 2 <= body.len() && &body[start..start + 2] == b"--" {
            break;
        }
        let content_start = if start + 2 <= body.len() && &body[start..start + 2] == b"\r\n" {
            start + 2
        } else if start < body.len() && body[start] == b'\n' {
            start + 1
        } else {
            start
        };
        if let Some(next) = find_subslice(&body[content_start..], delim_bytes) {
            let mut end = content_start + next;
            if end >= 2 && &body[end - 2..end] == b"\r\n" {
                end -= 2;
            } else if end >= 1 && body[end - 1] == b'\n' {
                end -= 1;
            }
            parts.push(&body[content_start..end]);
            pos = content_start + next;
        } else {
            parts.push(&body[content_start..]);
            break;
        }
    }
    parts
}

fn strip_html_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&yen;", "¥")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multipart_email_with_rfc2047_subject_and_pdf_attachment() {
        let subject_b64 =
            base64::engine::general_purpose::STANDARD.encode("ご利用のお知らせ".as_bytes());
        let pdf_b64 = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7\nhello");
        let raw = format!(
            "From: \"SMBC Card\" <info@vpass.ne.jp>\r\n\
             Subject: =?UTF-8?B?{subject_b64}?=\r\n\
             Message-ID: <msg-001@vpass.ne.jp>\r\n\
             Date: Sun, 10 May 2026 09:00:00 +0900\r\n\
             Content-Type: multipart/mixed; boundary=\"BOUND\"\r\n\
             \r\n\
             --BOUND\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             \r\n\
             ご利用金額: 4,980円\r\n\
             --BOUND\r\n\
             Content-Type: application/pdf; name=\"invoice.pdf\"\r\n\
             Content-Disposition: attachment; filename=\"invoice.pdf\"\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             {pdf_b64}\r\n\
             --BOUND--\r\n"
        );

        let parsed =
            parse_rfc822_email(raw.as_bytes(), "INBOX", 100, 5, OffsetDateTime::UNIX_EPOCH);
        assert_eq!(
            parsed.message_id, "msg-001@vpass.ne.jp",
            "message-id normalized"
        );
        assert_eq!(
            parsed.from_email, "info@vpass.ne.jp",
            "from email extracted"
        );
        assert_eq!(parsed.from_domain, "vpass.ne.jp", "from domain extracted");
        assert_eq!(
            parsed.subject, "ご利用のお知らせ",
            "RFC2047 subject decoded"
        );
        assert_eq!(
            parsed.received_at, "2026-05-10T00:00:00Z",
            "RFC2822 date converted to UTC RFC3339"
        );
        assert!(
            parsed.body_text.contains("4,980円"),
            "plain text body extracted"
        );
        assert_eq!(parsed.attachments.len(), 1, "one PDF attachment extracted");
        assert_eq!(parsed.attachments[0].filename, "invoice.pdf");
        assert_eq!(parsed.attachments[0].bytes, b"%PDF-1.7\nhello");
    }

    #[test]
    fn decodes_rfc2047_q_encoding_starting_with_hex_escape_and_adjacent_words() {
        let onamae = "=?ISO-2022-JP?Q?=22=1B=24B=24*L=3EA0=1B=28B=2Ecom=22?=";
        assert_eq!(decode_rfc2047(onamae), "\"お名前.com\"");

        let renet = "=?utf-8?q?=E3=83=AA=E3=83=8D=E3=83=83=E3=83=88=E3=82=B8=E3=83=A3=E3=83=91?= =?utf-8?q?=E3=83=B3?=";
        assert_eq!(decode_rfc2047(renet), "リネットジャパン");

        // Adjacent encoded-words splitting a multi-byte UTF-8 character across words.
        let split_utf8 = "=?utf-8?q?=E3=81?= =?utf-8?q?=82?=";
        assert_eq!(decode_rfc2047(split_utf8), "あ");

        let raw = format!(
            "From: {onamae} <info@onamae.com>\r\n\
             Subject: =?utf-8?q?=E3=81=94=E7=99=BB=E9=8C=B2=E5=AE=8C=E4=BA=86?=\r\n\
             Date: Sun, 10 May 2026 09:00:00 +0900\r\n\r\n"
        );
        let hdrs = parse_email_headers(raw.as_bytes(), "INBOX", 1, 1, OffsetDateTime::UNIX_EPOCH);
        assert_eq!(hdrs.from_display_name.as_deref(), Some("お名前.com"));
        assert_eq!(hdrs.from_domain, "onamae.com");
        assert_eq!(hdrs.subject, "ご登録完了");
    }
}
