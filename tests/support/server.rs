//! Spawns the real `home-butler` binary wired to a lightweight in-process mock downstream
//! server for real-browser E2E tests.

use std::{
    fs::File,
    net::TcpListener,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, patch},
};
use home_butler::db::{GmailServiceCursorUpdate, NewGmailMessageRecord, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub const TRIES: usize = 5;

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn sample_runway_json() -> serde_json::Value {
    json!({
        "total_bank_cash_yen": 240_000,
        "scheduled_bills_yen": 115_000,
        "unbilled_card_spend_yen": 25_000,
        "total_unpaid_debt_yen": 140_000,
        "free_cash_yen": 100_000,
        "last_reconciled_at": "2026-05-08T10:00:00Z",
        "bank_runways": [
            {
                "account_id": 1,
                "account_name": "生活費口座",
                "institution": "サンプル銀行",
                "current_balance_yen": 50_000,
                "funding_cutoff_days_before": 1,
                "funding_cutoff_time": "15:00",
                "retry_cutoff_time": "19:00",
                "has_shortfall": true,
                "max_shortfall_yen": 35_000,
                "events": [
                    {
                        "bill_id": 7,
                        "title": "家賃引落",
                        "issuer": "管理会社",
                        "due_date": "2026-05-27",
                        "effective_date": "2026-05-27",
                        "amount_yen": 85_000,
                        "balance_before_yen": 50_000,
                        "balance_after_yen": -35_000,
                        "shortfall_yen": 35_000,
                        "funding_deadline_at": "2026-05-26 15:00",
                        "retry_deadline_at": "2026-05-27 19:00",
                        "shortfall_key": "shortfall:1:7",
                        "evidence_url": null
                    }
                ]
            }
        ],
        "manual_bills": []
    })
}

fn sample_todos_vec() -> Vec<Value> {
    vec![
        json!({
            "id": "todo-kyc",
            "title": "【SBI証券】本人確認手続きのお願い",
            "url": "https://www.sbisec.co.jp/kyc",
            "due": "2026-05-31",
            "source": "gmail",
            "external_key": "gmail:msg:kyc@sbisec.co.jp",
            "done_at": null,
            "body": "送信元: SBI証券 (info@sbisec.co.jp)\n2026/05/31 までに本人確認書類をご提出ください。"
        }),
        json!({
            "id": "todo-1",
            "title": "生活費口座 へ 2026-05-26 15:00 までに ¥35,000 入金する",
            "url": null,
            "due": "2026-05-26",
            "source": "home-butler",
            "external_key": "shortfall:1:7",
            "done_at": null,
            "body": "家賃引落の不足分"
        }),
        json!({
            "id": "todo-2",
            "title": "水道局 の支払い（¥4,500）",
            "url": "http://127.0.0.1:5001/documents/42",
            "due": "2026-05-31",
            "remind_at": "2026-05-30T12:00",
            "source": "home-butler",
            "external_key": "shoebox:doc:42",
            "done_at": null,
            "body": "5月分水道料金"
        }),
    ]
}

#[derive(Deserialize, Default)]
struct MockTodoQuery {
    done: Option<bool>,
}

fn sample_documents_json() -> serde_json::Value {
    json!([
        {
            "id": 42,
            "source_filename": "water.pdf",
            "display_name": "水道料金請求書.pdf",
            "doc_type": "utility",
            "doc_nature": "payment_request",
            "payment_status": "unpaid",
            "payment_method": "bank_transfer",
            "due_date": "2026-05-31",
            "amount": 4500,
            "issuer": "水道局",
            "summary": "5月分水道料金",
            "created_at": "2026-05-09T09:00:00Z",
            "updated_at": "2026-05-09T09:00:00Z"
        },
        {
            "id": 77,
            "source_filename": "bank_open.pdf",
            "display_name": "クラウド銀行_口座開設のご案内.pdf",
            "doc_type": "account_opening",
            "doc_nature": "information",
            "payment_status": "not_applicable",
            "payment_method": "unknown",
            "due_date": null,
            "amount": null,
            "issuer": "クラウド銀行",
            "summary": "口座開設完了のお知らせ",
            "created_at": "2026-05-10T02:00:00Z",
            "updated_at": "2026-05-10T02:00:00Z"
        },
        {
            "id": 99,
            "source_filename": "mynumber.pdf",
            "display_name": "マイナンバーカード有効期限通知.pdf",
            "doc_type": "other",
            "doc_nature": "procedure",
            "payment_status": "unknown",
            "payment_method": "unknown",
            "due_date": "2026-09-30",
            "amount": null,
            "issuer": "市区町村",
            "summary": "電子証明書の更新手続き",
            "created_at": "2026-05-10T03:00:00Z",
            "updated_at": "2026-05-10T03:00:00Z"
        }
    ])
}

type TodoStore = Arc<Mutex<Vec<Value>>>;

async fn mock_list_todos(
    State(st): State<TodoStore>,
    Query(q): Query<MockTodoQuery>,
) -> Json<Vec<Value>> {
    let list = st.lock().unwrap().clone();
    let filtered = list
        .into_iter()
        .filter(|t| {
            q.done.is_none_or(|done_filter| {
                let is_done = t.get("done_at").is_some_and(|v| !v.is_null());
                is_done == done_filter
            })
        })
        .collect();
    Json(filtered)
}

async fn mock_create_todo(State(st): State<TodoStore>) -> (StatusCode, Json<Value>) {
    let item = json!({
        "id": "todo-99",
        "title": "電力会社 の支払い（¥6,200）",
        "url": "http://127.0.0.1:5001/documents/43",
        "due": "2026-05-31",
        "source": "home-butler",
        "external_key": "shoebox:doc:43",
        "done_at": null,
        "body": "5月分電気料金"
    });
    let mut list = st.lock().unwrap();
    if !list.iter().any(|t| t["id"] == "todo-99") {
        list.push(item.clone());
    }
    (StatusCode::CREATED, Json(item))
}

async fn mock_patch_todo(
    State(st): State<TodoStore>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    let mut list = st.lock().unwrap();
    let Some(todo) = list
        .iter_mut()
        .find(|t| t.get("id").and_then(Value::as_str) == Some(id.as_str()))
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "not_found", "message": format!("todo {id} not found")})),
        )
            .into_response();
    };
    if body.get("done").and_then(Value::as_bool) == Some(true) {
        todo["done_at"] = json!("2026-05-10T09:30:00Z");
    }
    (StatusCode::OK, Json(todo.clone())).into_response()
}

async fn start_mock_downstream() -> String {
    let todos_state: TodoStore = Arc::new(Mutex::new(sample_todos_vec()));
    let router = Router::new()
        .route("/api/health", get(|| async { Json(json!({"status": "ok"})) }))
        .route("/api/runway", get(|| async { Json(sample_runway_json()) }))
        .route(
            "/api/services",
            axum::routing::post(|Json(body): Json<Value>| async move {
                let name = body.get("name").and_then(Value::as_str).unwrap_or("");
                if name == "東京電力" {
                    return (
                        StatusCode::CONFLICT,
                        Json(json!({"code": "duplicate", "existing_id": 10})),
                    );
                }
                (
                    StatusCode::CREATED,
                    Json(json!({"id": 55, "name": name, "source": "Gmail (2026-05)"})),
                )
            }),
        )
        .route(
            "/api/accounts",
            get(|| async {
                Json(json!([
                    {"id": 1, "name": "生活費口座", "kind": "bank", "institution": "auじぶん銀行"},
                    {"id": 2, "name": "三井住友カード", "kind": "credit_card", "institution": "三井住友カード"}
                ]))
            }),
        )
        .route(
            "/api/transactions",
            get(|| async { Json(json!([])) }).post(|| async { Json(json!({"id": 101})) }),
        )
        .route(
            "/api/reconciliation/reviews",
            get(|| async { Json(json!([{"id": 1}])) }),
        )
        .route(
            "/api/bills",
            get(|| async { Json(json!([])) })
                .post(|| async { (StatusCode::CREATED, Json(json!({"id": 10}))) }),
        )
        .route("/api/todos", get(mock_list_todos).post(mock_create_todo))
        .route("/api/todos/{id}", patch(mock_patch_todo))
        .route(
            "/api/documents",
            get(|| async { Json(sample_documents_json()) }).post(|| async {
                (
                    StatusCode::CREATED,
                    Json(json!({
                        "id": 43,
                        "source_filename": "photo-1.jpg",
                        "display_name": "電気料金請求書.pdf",
                        "doc_type": "utility",
                        "doc_nature": "payment_request",
                        "payment_status": "unpaid",
                        "payment_method": "bank_transfer",
                        "due_date": "2026-05-31",
                        "amount": 6200,
                        "issuer": "電力会社",
                        "summary": "5月分電気料金",
                        "created_at": "2026-05-10T09:00:00Z",
                        "updated_at": "2026-05-10T09:00:00Z"
                    })),
                )
            }),
        )
        .with_state(todos_state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

pub struct Server {
    child: Child,
    pub port: u16,
    _dir: tempfile::TempDir,
}

fn seed_test_db(db_path: &std::path::Path) {
    let store = Store::open(db_path).unwrap();
    let ev_id = store
        .create_event(
            "gmail_message",
            "gmail",
            Some("gmail:msg:e2e-card-1@vpass.ne.jp"),
            "クレカ速報登録: Visa加盟店（¥4,980）",
            &json!({
                "message_id": "e2e-card-1@vpass.ne.jp",
                "from": "info@vpass.ne.jp",
                "from_domain": "vpass.ne.jp",
                "subject": "【三井住友カード】ご利用のお知らせ",
                "classification_kind": "card_spend_alert",
                "classification_source": "deterministic"
            }),
            "succeeded",
        )
        .unwrap();
    let aid = store
        .upsert_action(
            ev_id,
            "tx:upsert:gmail:msg:e2e-card-1@vpass.ne.jp",
            "money_ledger",
            "tx_upsert",
            &json!({"amount_yen": 4980}),
        )
        .unwrap();
    store
        .mark_action_succeeded(aid, Some("101"), Some(&json!({"id": 101})))
        .unwrap();
    store
        .save_gmail_message(&NewGmailMessageRecord {
            message_id: "e2e-card-1@vpass.ne.jp",
            mailbox: "INBOX",
            uidvalidity: 1,
            uid: 1,
            from_address: "info@vpass.ne.jp",
            from_domain: "vpass.ne.jp",
            subject: "【三井住友カード】ご利用のお知らせ",
            received_at: "2026-05-10T01:00:00Z",
            body_text: "ご利用日: 2026/05/10\nご利用先: Visa加盟店\nご利用金額: 4,980円",
            attachments_json: &json!([]),
            classification_kind: "card_spend_alert",
            classification_source: "deterministic",
            classification_json: &json!({}),
            event_id: Some(ev_id),
        })
        .unwrap();
    store
        .flag_stale_account_with_kind(
            "auじぶん銀行",
            "stale_balance",
            "【auじぶん銀行】入金のお知らせ（金額伏せ字）",
        )
        .unwrap();
    seed_service_ledger_events(&store);
}

fn seed_service_ledger_events(store: &Store) {
    let reg_ev_id = store
        .create_event(
            "gmail_message",
            "gmail",
            Some("gmail:msg:e2e-reg-1@example-cloud.jp"),
            "サービス登録: Example Cloud",
            &json!({
                "message_id": "e2e-reg-1@example-cloud.jp",
                "from": "noreply@example-cloud.jp",
                "from_domain": "example-cloud.jp",
                "subject": "【Example Cloud】会員登録完了のお知らせ",
                "classification_kind": "service_registration",
                "classification_source": "deterministic"
            }),
            "succeeded",
        )
        .unwrap();
    let reg_aid = store
        .upsert_action(
            reg_ev_id,
            "service:upsert:gmail:msg:e2e-reg-1@example-cloud.jp",
            "service_ledger",
            "service_upsert",
            &json!({
                "name": "Example Cloud",
                "website_url": "https://app.example-cloud.jp",
                "source": "Gmail (2026-05)"
            }),
        )
        .unwrap();
    store
        .mark_action_succeeded(reg_aid, Some("55"), Some(&json!({"id": 55})))
        .unwrap();
    store
        .save_gmail_message(&NewGmailMessageRecord {
            message_id: "e2e-reg-1@example-cloud.jp",
            mailbox: "INBOX",
            uidvalidity: 1,
            uid: 2,
            from_address: "noreply@example-cloud.jp",
            from_domain: "example-cloud.jp",
            subject: "【Example Cloud】会員登録完了のお知らせ",
            received_at: "2026-05-10T02:00:00Z",
            body_text: "会員登録が完了しました。\nhttps://app.example-cloud.jp/welcome?token=secret",
            attachments_json: &json!([]),
            classification_kind: "service_registration",
            classification_source: "deterministic",
            classification_json: &json!({}),
            event_id: Some(reg_ev_id),
        })
        .unwrap();

    let poll_ev_id = store
        .create_event(
            "shoebox_poll",
            "shoebox",
            None,
            "書面同期完了（対象 1 件 / 成功 0 / 失敗 1）",
            &json!({"document_count": 1}),
            "partial_failure",
        )
        .unwrap();
    let poll_aid = store
        .upsert_action(
            poll_ev_id,
            "service:upsert:shoebox:doc:77",
            "service_ledger",
            "service_upsert",
            &json!({
                "name": "クラウド銀行",
                "source": "shoebox (書類 #77)"
            }),
        )
        .unwrap();
    store
        .mark_action_failed(poll_aid, "service-ledger HTTP 503 Service Unavailable")
        .unwrap();
    seed_gmail_service_audit(store);
}

fn seed_gmail_service_audit(store: &Store) {
    // Keep regular gmail_cursors ahead of mock IMAP UIDs so background sync_gmail is a no-op.
    store.set_gmail_cursor("INBOX", 7001, 200).unwrap();
    store
        .set_gmail_service_cursor(&GmailServiceCursorUpdate {
            mailbox: "INBOX",
            uidvalidity: 7001,
            last_uid: 120,
            completed: true,
            scanned_messages: 120,
            registered: 4,
            skipped_duplicate: 2,
            failed: 0,
        })
        .unwrap();

    let audit_ev_id = store
        .create_event(
            "gmail_service_audit",
            "gmail",
            None,
            "Gmail サービス棚卸し完了（走査 120 件 / 新規登録 4 件 / 重複スキップ 2 件）",
            &json!({
                "mailbox": "INBOX",
                "uidvalidity": 7001,
                "last_uid": 120,
                "completed": true,
                "scanned_messages": 120,
                "registered": 4,
                "skipped_duplicate": 2,
                "failed": 0
            }),
            "succeeded",
        )
        .unwrap();
    let audit_aid = store
        .upsert_action(
            audit_ev_id,
            "service:audit:jibunbank.co.jp",
            "service_ledger",
            "service_upsert",
            &json!({
                "name": "auじぶん銀行",
                "website_url": "https://jibunbank.co.jp",
                "source": "Gmail (2026-05)"
            }),
        )
        .unwrap();
    store
        .mark_action_succeeded(audit_aid, Some("56"), Some(&json!({"id": 56})))
        .unwrap();
}

async fn start_mock_imap() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let messages: Vec<(u32, &'static [u8])> = vec![
        (
            121,
            b"From: \"Acme Cloud\" <noreply@acme-cloud.jp>\r\nSubject: \xE4\xBC\x9A\xE5\x93\xA1\xE7\x99\xBB\xE9\x8C\xB2\xE5\xAE\x8C\xE4\xBA\x86\xE3\x81\xAE\xE3\x81\x8A\xE7\x9F\xA5\xE3\x82\x89\xE3\x81\x9B\r\nDate: Sun, 10 May 2026 09:00:00 +0900\r\nMessage-ID: <e2e-audit-121@acme-cloud.jp>\r\n\r\n",
        ),
        (
            122,
            b"From: \xE6\x9D\xB1\xE4\xBA\xAC\xE9\x9B\xBB\xE5\x8A\x9B <info@tepco.co.jp>\r\nSubject: \xE3\x81\x94\xE8\xAB\x8B\xE6\xB1\x82\xE9\x87\x91\xE9\xA1\x8D\xE7\xA2\xBA\xE5\xAE\x9A\xE3\x81\xAE\xE3\x81\x94\xE6\xA1\x88\xE5\x86\x85\r\nDate: Sun, 10 May 2026 09:05:00 +0900\r\nMessage-ID: <e2e-audit-122@tepco.co.jp>\r\n\r\n",
        ),
        (
            123,
            b"From: Friend <friend@gmail.com>\r\nSubject: \xE9\xA0\x98\xE5\x8F\x8E\xE6\x9B\xB8\xE9\x80\x81\xE3\x82\x8A\xE3\x81\xBE\xE3\x81\x99\r\nDate: Sun, 10 May 2026 09:10:00 +0900\r\nMessage-ID: <e2e-audit-123@gmail.com>\r\n\r\n",
        ),
    ];
    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let messages = messages.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(socket);
                if reader
                    .get_mut()
                    .write_all(b"* OK mock IMAP ready\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                loop {
                    let mut line = String::new();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let tag = line.split_whitespace().next().unwrap_or("A000");
                    if line.contains(" LOGIN ") {
                        let _ = reader
                            .get_mut()
                            .write_all(format!("{tag} OK LOGIN\r\n").as_bytes())
                            .await;
                    } else if line.contains(" EXAMINE ") {
                        let _ = reader
                            .get_mut()
                            .write_all(
                                format!("* OK [UIDVALIDITY 7001]\r\n{tag} OK EXAMINE\r\n")
                                    .as_bytes(),
                            )
                            .await;
                    } else if line.contains(" UID SEARCH ") {
                        let _ = reader
                            .get_mut()
                            .write_all(
                                format!("* SEARCH 121 122 123\r\n{tag} OK SEARCH\r\n").as_bytes(),
                            )
                            .await;
                    } else if line.contains(" UID FETCH ") {
                        for (uid, raw) in &messages {
                            let prefix = format!(
                                "* {uid} FETCH (UID {uid} BODY[HEADER.FIELDS (FROM SUBJECT DATE MESSAGE-ID LIST-UNSUBSCRIBE LIST-ID)] {{{}}}\r\n",
                                raw.len()
                            );
                            let _ = reader.get_mut().write_all(prefix.as_bytes()).await;
                            let _ = reader.get_mut().write_all(raw).await;
                            let _ = reader.get_mut().write_all(b")\r\n").await;
                        }
                        let _ = reader
                            .get_mut()
                            .write_all(format!("{tag} OK FETCH\r\n").as_bytes())
                            .await;
                    } else if line.contains(" LOGOUT") {
                        let _ = reader
                            .get_mut()
                            .write_all(format!("* BYE\r\n{tag} OK LOGOUT\r\n").as_bytes())
                            .await;
                        break;
                    }
                    let _ = reader.get_mut().flush().await;
                }
            });
        }
    });
    format!("plain://{addr}")
}

impl Server {
    pub async fn start() -> Self {
        let downstream = start_mock_downstream().await;
        let imap_host = start_mock_imap().await;
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("home-butler.db");
        seed_test_db(&db_path);
        let log = dir.path().join("server.log");
        for _ in 0..TRIES {
            let port = free_port();
            let mut child = Command::new(env!("CARGO_BIN_EXE_home-butler"))
                .current_dir(dir.path())
                .env("PORT", port.to_string())
                .env("DB_PATH", &db_path)
                .env("MONEY_LEDGER_URL", &downstream)
                .env("TODO_LIST_URL", &downstream)
                .env("SHOEBOX_URL", &downstream)
                .env("SERVICE_LEDGER_URL", &downstream)
                .env("GMAIL_IMAP_HOST", &imap_host)
                .env("GMAIL_USER", "e2e@gmail.com")
                .env("GMAIL_APP_PASSWORD", "e2e-app-pw")
                .env("GMAIL_POLL_INTERVAL_SECS", "3600")
                .env("LOG_LEVEL", "info")
                .stdout(File::create(&log).unwrap())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            let ended = loop {
                let said = std::fs::read_to_string(&log).unwrap_or_default();
                if said.contains("server listening") {
                    break false;
                }
                if child.try_wait().unwrap().is_some() {
                    break true;
                }
                assert!(Instant::now() < deadline, "the server did not come up");
                tokio::time::sleep(Duration::from_millis(20)).await;
            };
            if !ended {
                return Self {
                    child,
                    port,
                    _dir: dir,
                };
            }
        }
        panic!("the server did not start");
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
