//! Async IMAP client over TLS (with plain-TCP mode for local mock testing)
//! and injectable `GmailFetcher` trait.

use std::sync::Arc;

use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::ServerName;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

use crate::clients::BoxFuture;

const MAX_MESSAGES_PER_SYNC: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawImapMessage {
    pub uid: u32,
    pub raw_rfc822: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailFetchResult {
    pub mailbox: String,
    pub uidvalidity: u32,
    pub messages: Vec<RawImapMessage>,
}

/// Injectable Gmail message fetcher so tests can run with either a mock IMAP TCP server
/// or an in-memory stub.
pub trait GmailFetcher: Send + Sync {
    fn fetch_since<'a>(
        &'a self,
        mailbox: &'a str,
        last_uidvalidity: Option<u32>,
        last_uid: u32,
    ) -> BoxFuture<'a, Result<GmailFetchResult, String>>;
}

/// Returns true if the mailbox name is a spam/junk/trash folder that must be excluded.
#[must_use]
pub fn is_excluded_spam_mailbox(mailbox: &str) -> bool {
    let lower = mailbox.trim().to_ascii_lowercase();
    let trimmed = mailbox.trim();
    lower == "[gmail]/spam"
        || lower == "spam"
        || lower == "junk"
        || lower == "[gmail]/trash"
        || lower == "trash"
        || lower.ends_with("/spam")
        || lower.ends_with("/junk")
        || trimmed.contains("迷惑メール")
        || trimmed.contains("ゴミ箱")
}

/// Real IMAP fetcher connecting to `GMAIL_IMAP_HOST` (default `imap.gmail.com:993`) over TLS.
#[derive(Clone)]
pub struct ImapGmailFetcher {
    host_port: String,
    user: String,
    app_password: String,
    use_tls: bool,
}

impl ImapGmailFetcher {
    #[must_use]
    pub fn new_tls(host_port: String, user: String, app_password: String) -> Self {
        Self {
            host_port,
            user,
            app_password,
            use_tls: true,
        }
    }

    #[must_use]
    pub fn new_plain(host_port: String, user: String, app_password: String) -> Self {
        Self {
            host_port,
            user,
            app_password,
            use_tls: false,
        }
    }

    fn split_host_port(&self) -> (String, String) {
        if let Some((host, port)) = self.host_port.rsplit_once(':')
            && !host.is_empty()
            && port.chars().all(|c| c.is_ascii_digit())
        {
            return (host.to_owned(), format!("{host}:{port}"));
        }
        (self.host_port.clone(), format!("{}:993", self.host_port))
    }
}

impl GmailFetcher for ImapGmailFetcher {
    fn fetch_since<'a>(
        &'a self,
        mailbox: &'a str,
        last_uidvalidity: Option<u32>,
        last_uid: u32,
    ) -> BoxFuture<'a, Result<GmailFetchResult, String>> {
        Box::pin(async move {
            if is_excluded_spam_mailbox(mailbox) {
                return Err(format!("mailbox '{mailbox}' is excluded (spam/trash)"));
            }
            let (host, addr) = self.split_host_port();
            let tcp = TcpStream::connect(&addr)
                .await
                .map_err(|e| format!("IMAP connect to {addr} failed: {e}"))?;

            if self.use_tls {
                let tls_cfg = build_tls_client_config()?;
                let connector = TlsConnector::from(Arc::new(tls_cfg));
                let server_name = ServerName::try_from(host.clone())
                    .map_err(|_| format!("invalid IMAP TLS hostname: {host}"))?;
                let tls_stream = connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|e| format!("IMAP TLS handshake failed: {e}"))?;
                run_imap_session(
                    tls_stream,
                    &self.user,
                    &self.app_password,
                    mailbox,
                    last_uidvalidity,
                    last_uid,
                )
                .await
            } else {
                run_imap_session(
                    tcp,
                    &self.user,
                    &self.app_password,
                    mailbox,
                    last_uidvalidity,
                    last_uid,
                )
                .await
            }
        })
    }
}

/// Runs a minimal RFC 3501 IMAP fetch session over any async stream.
///
/// # Errors
/// Returns an error if login, select, search, or fetch fails. Never includes the password.
pub async fn run_imap_session<S>(
    stream: S,
    user: &str,
    app_password: &str,
    mailbox: &str,
    last_uidvalidity: Option<u32>,
    last_uid: u32,
) -> Result<GmailFetchResult, String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(stream);

    // 1. Server greeting
    let mut greeting = String::new();
    let n = reader
        .read_line(&mut greeting)
        .await
        .map_err(|e| format!("IMAP greeting read failed: {e}"))?;
    if n == 0 || !greeting.starts_with("* OK") {
        return Err(format!("unexpected IMAP greeting: {}", greeting.trim()));
    }

    // 2. LOGIN (never include password in any error message)
    let login_cmd = format!(
        "A001 LOGIN {} {}\r\n",
        quote_imap(user),
        quote_imap(app_password)
    );
    reader
        .get_mut()
        .write_all(login_cmd.as_bytes())
        .await
        .map_err(|e| format!("IMAP LOGIN write failed: {e}"))?;
    reader
        .get_mut()
        .flush()
        .await
        .map_err(|e| format!("IMAP LOGIN flush failed: {e}"))?;
    let (_, login_status) = read_until_tag(&mut reader, "A001").await?;
    if !login_status.starts_with("A001 OK") {
        return Err("IMAP LOGIN rejected (check GMAIL_USER / GMAIL_APP_PASSWORD)".to_owned());
    }

    // 3. SELECT mailbox (read-only EXAMINE or SELECT)
    let select_cmd = format!("A002 EXAMINE {}\r\n", quote_imap(mailbox));
    write_cmd(&mut reader, &select_cmd).await?;
    let (select_lines, select_status) = read_until_tag(&mut reader, "A002").await?;
    if !select_status.starts_with("A002 OK") {
        return Err(format!(
            "IMAP EXAMINE {mailbox} failed: {}",
            select_status.trim()
        ));
    }

    let uidvalidity = parse_uidvalidity(&select_lines).unwrap_or(1);
    let has_valid_cursor = last_uidvalidity == Some(uidvalidity) && last_uid > 0;
    let search_from = if has_valid_cursor {
        last_uid.saturating_add(1).max(1)
    } else {
        1
    };

    // 4. UID SEARCH UID <search_from>:*
    let search_cmd = format!("A003 UID SEARCH UID {search_from}:*\r\n");
    write_cmd(&mut reader, &search_cmd).await?;
    let (search_lines, search_status) = read_until_tag(&mut reader, "A003").await?;
    if !search_status.starts_with("A003 OK") {
        return Err(format!("IMAP UID SEARCH failed: {}", search_status.trim()));
    }

    let mut uids = parse_search_uids(&search_lines);
    uids.retain(|&u| u >= search_from);
    uids.sort_unstable();
    uids.dedup();
    if uids.len() > MAX_MESSAGES_PER_SYNC {
        if has_valid_cursor {
            uids.truncate(MAX_MESSAGES_PER_SYNC);
        } else {
            let skip = uids.len() - MAX_MESSAGES_PER_SYNC;
            uids.drain(..skip);
        }
    }

    // 5. UID FETCH each message
    let mut messages = Vec::with_capacity(uids.len());
    for (idx, uid) in uids.into_iter().enumerate() {
        let tag = format!("F{:04}", idx + 1);
        let fetch_cmd = format!("{tag} UID FETCH {uid} (UID RFC822)\r\n");
        write_cmd(&mut reader, &fetch_cmd).await?;
        let raw = read_fetch_literal(&mut reader, &tag).await?;
        if let Some(bytes) = raw {
            messages.push(RawImapMessage {
                uid,
                raw_rfc822: bytes,
            });
        }
    }

    // 6. LOGOUT (best effort)
    let _ = write_cmd(&mut reader, "A999 LOGOUT\r\n").await;

    Ok(GmailFetchResult {
        mailbox: mailbox.to_owned(),
        uidvalidity,
        messages,
    })
}

fn build_tls_client_config() -> Result<ClientConfig, String> {
    let mut roots = RootCertStore::empty();
    let _ =
        roots.add_parsable_certificates(webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned());
    let cfg = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("IMAP TLS protocol config failed: {e}"))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(cfg)
}

fn quote_imap(val: &str) -> String {
    let escaped = val.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

async fn write_cmd<S: AsyncRead + AsyncWrite + Unpin>(
    reader: &mut BufReader<S>,
    cmd: &str,
) -> Result<(), String> {
    reader
        .get_mut()
        .write_all(cmd.as_bytes())
        .await
        .map_err(|e| format!("IMAP write failed: {e}"))?;
    reader
        .get_mut()
        .flush()
        .await
        .map_err(|e| format!("IMAP flush failed: {e}"))
}

async fn read_until_tag<S: AsyncRead + AsyncWrite + Unpin>(
    reader: &mut BufReader<S>,
    tag: &str,
) -> Result<(Vec<String>, String), String> {
    let mut lines = Vec::new();
    let tag_prefix = format!("{tag} ");
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("IMAP read failed: {e}"))?;
        if n == 0 {
            return Err(format!("IMAP connection closed before {tag} response"));
        }
        if line.starts_with(&tag_prefix) {
            return Ok((lines, line));
        }
        lines.push(line);
    }
}

async fn read_fetch_literal<S: AsyncRead + AsyncWrite + Unpin>(
    reader: &mut BufReader<S>,
    tag: &str,
) -> Result<Option<Vec<u8>>, String> {
    let tag_prefix = format!("{tag} ");
    let mut fetched: Option<Vec<u8>> = None;

    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("IMAP FETCH read failed: {e}"))?;
        if n == 0 {
            return Err(format!("IMAP connection closed during {tag} FETCH"));
        }
        if line.starts_with(&tag_prefix) {
            if !line.starts_with(&format!("{tag} OK")) {
                return Err(format!("IMAP FETCH failed: {}", line.trim()));
            }
            return Ok(fetched);
        }
        if let Some(len) = parse_literal_size(&line) {
            if len > 32 * 1024 * 1024 {
                return Err(format!("IMAP literal too large: {len} bytes"));
            }
            let mut buf = vec![0u8; len];
            reader
                .read_exact(&mut buf)
                .await
                .map_err(|e| format!("IMAP literal read failed: {e}"))?;
            fetched = Some(buf);
            // Consume trailing line remainder after literal (e.g. ")\r\n")
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer).await;
        }
    }
}

fn parse_literal_size(line: &str) -> Option<usize> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if !trimmed.ends_with('}') {
        return None;
    }
    let open = trimmed.rfind('{')?;
    trimmed[open + 1..trimmed.len() - 1].parse::<usize>().ok()
}

fn parse_uidvalidity(lines: &[String]) -> Option<u32> {
    for line in lines {
        let upper = line.to_ascii_uppercase();
        if let Some(idx) = upper.find("UIDVALIDITY ") {
            let rest = &line[idx + "UIDVALIDITY ".len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(v) = digits.parse::<u32>() {
                return Some(v);
            }
        }
    }
    None
}

fn parse_search_uids(lines: &[String]) -> Vec<u32> {
    let mut out = Vec::new();
    for line in lines {
        if let Some(rest) = line.strip_prefix("* SEARCH") {
            for tok in rest.split_whitespace() {
                if let Ok(uid) = tok.parse::<u32>() {
                    out.push(uid);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn excludes_spam_and_trash_mailboxes() {
        assert!(
            is_excluded_spam_mailbox("[Gmail]/Spam"),
            "[Gmail]/Spam must be excluded"
        );
        assert!(
            is_excluded_spam_mailbox("[Gmail]/迷惑メール"),
            "Japanese spam folder must be excluded"
        );
        assert!(
            !is_excluded_spam_mailbox("INBOX"),
            "INBOX must not be excluded"
        );
    }

    #[tokio::test]
    async fn imap_client_fetches_new_uids_and_resumes_cursor() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_task = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(socket);
            reader
                .get_mut()
                .write_all(b"* OK mock IMAP ready\r\n")
                .await
                .expect("greet");
            let msg_body = b"From: alert@vpass.ne.jp\r\nSubject: Test\r\nMessage-ID: <m1@vpass.ne.jp>\r\n\r\nhello";
            loop {
                let mut line = String::new();
                let n = reader.read_line(&mut line).await.expect("read");
                if n == 0 {
                    break;
                }
                let tag = line.split_whitespace().next().unwrap_or("A000");
                if line.contains(" LOGIN ") {
                    reader
                        .get_mut()
                        .write_all(format!("{tag} OK LOGIN completed\r\n").as_bytes())
                        .await
                        .expect("login ok");
                } else if line.contains(" EXAMINE ") {
                    reader
                        .get_mut()
                        .write_all(
                            format!(
                                "* OK [UIDVALIDITY 777]\r\n{tag} OK [READ-ONLY] EXAMINE completed\r\n"
                            )
                            .as_bytes(),
                        )
                        .await
                        .expect("examine ok");
                } else if line.contains(" UID SEARCH ") {
                    reader
                        .get_mut()
                        .write_all(
                            format!("* SEARCH 10 11\r\n{tag} OK SEARCH completed\r\n").as_bytes(),
                        )
                        .await
                        .expect("search ok");
                } else if line.contains(" UID FETCH 11 ") {
                    let hdr = format!("* 2 FETCH (UID 11 RFC822 {{{}}}\r\n", msg_body.len());
                    reader
                        .get_mut()
                        .write_all(hdr.as_bytes())
                        .await
                        .expect("hdr");
                    reader.get_mut().write_all(msg_body).await.expect("body");
                    reader
                        .get_mut()
                        .write_all(format!(")\r\n{tag} OK FETCH completed\r\n").as_bytes())
                        .await
                        .expect("fetch ok");
                } else if line.contains(" LOGOUT") {
                    reader
                        .get_mut()
                        .write_all(format!("* BYE\r\n{tag} OK LOGOUT\r\n").as_bytes())
                        .await
                        .expect("logout");
                    break;
                }
            }
        });

        let fetcher = ImapGmailFetcher::new_plain(
            addr.to_string(),
            "user@gmail.com".to_owned(),
            "secret-app-pw".to_owned(),
        );
        let res = fetcher
            .fetch_since("INBOX", Some(777), 10)
            .await
            .expect("fetch_since");
        assert_eq!(res.uidvalidity, 777, "uidvalidity should match");
        assert_eq!(
            res.messages.len(),
            1,
            "UID 10 must be skipped, only UID 11 fetched"
        );
        assert_eq!(res.messages[0].uid, 11);
        server_task.await.expect("server join");
    }

    #[test]
    fn tls_client_config_builds_without_process_default_provider() {
        let cfg = build_tls_client_config();
        assert!(
            cfg.is_ok(),
            "TLS client config must build without panicking when multiple rustls crypto features are unified"
        );
    }

    fn spawn_sixty_uid_mock_imap(listener: TcpListener) -> tokio::task::JoinHandle<()> {
        let all_uids: String = (1..=60)
            .map(|u| u.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        tokio::spawn(async move {
            for _ in 0..2 {
                let (socket, _) = listener.accept().await.expect("accept");
                let mut reader = BufReader::new(socket);
                reader
                    .get_mut()
                    .write_all(b"* OK mock IMAP ready\r\n")
                    .await
                    .expect("greet");
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.expect("read") == 0 {
                        break;
                    }
                    let tag = line.split_whitespace().next().unwrap_or("A000");
                    if line.contains(" LOGIN ") {
                        write_cmd(&mut reader, &format!("{tag} OK LOGIN completed\r\n"))
                            .await
                            .expect("login ok");
                    } else if line.contains(" EXAMINE ") {
                        write_cmd(
                            &mut reader,
                            &format!(
                                "* OK [UIDVALIDITY 777]\r\n{tag} OK [READ-ONLY] EXAMINE completed\r\n"
                            ),
                        )
                        .await
                        .expect("examine ok");
                    } else if line.contains(" UID SEARCH ") {
                        write_cmd(
                            &mut reader,
                            &format!("* SEARCH {all_uids}\r\n{tag} OK SEARCH completed\r\n"),
                        )
                        .await
                        .expect("search ok");
                    } else if line.contains(" UID FETCH ") {
                        let uid: u32 = line
                            .split_whitespace()
                            .nth(3)
                            .and_then(|s| s.parse().ok())
                            .expect("uid token");
                        let body = format!(
                            "From: noreply@example.com\r\nSubject: Msg {uid}\r\nMessage-ID: <m{uid}@example.com>\r\n\r\nbody"
                        );
                        let resp = format!(
                            "* 1 FETCH (UID {uid} RFC822 {{{}}}\r\n{body})\r\n{tag} OK FETCH completed\r\n",
                            body.len()
                        );
                        write_cmd(&mut reader, &resp).await.expect("fetch ok");
                    } else if line.contains(" LOGOUT") {
                        write_cmd(&mut reader, &format!("* BYE\r\n{tag} OK LOGOUT\r\n"))
                            .await
                            .expect("logout");
                        break;
                    }
                }
            }
        })
    }

    #[tokio::test]
    async fn initial_sync_without_cursor_fetches_latest_tail_while_cursor_fetches_next_window() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server_task = spawn_sixty_uid_mock_imap(listener);

        let fetcher = ImapGmailFetcher::new_plain(
            addr.to_string(),
            "user@gmail.com".to_owned(),
            "secret-app-pw".to_owned(),
        );

        let initial = fetcher
            .fetch_since("INBOX", None, 0)
            .await
            .expect("initial fetch");
        let initial_uids: Vec<u32> = initial.messages.iter().map(|m| m.uid).collect();
        assert_eq!(
            initial_uids,
            (11..=60).collect::<Vec<u32>>(),
            "initial sync without cursor must cap to newest 50 UIDs"
        );

        let incremental = fetcher
            .fetch_since("INBOX", Some(777), 5)
            .await
            .expect("incremental fetch");
        let inc_uids: Vec<u32> = incremental.messages.iter().map(|m| m.uid).collect();
        assert_eq!(
            inc_uids,
            (6..=55).collect::<Vec<u32>>(),
            "incremental sync with valid cursor must take oldest unseen window so no UIDs are skipped"
        );

        server_task.await.expect("server join");
    }
}
