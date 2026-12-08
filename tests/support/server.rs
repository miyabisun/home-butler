//! Spawns the real `home-butler` binary wired to a lightweight in-process mock downstream
//! server for real-browser E2E tests.

use std::{
    fs::File,
    net::TcpListener,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::get};
use home_butler::db::{NewGmailMessageRecord, Store};
use serde_json::json;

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

fn sample_todos_json() -> serde_json::Value {
    json!([
        {
            "id": "todo-1",
            "title": "生活費口座 へ 2026-05-26 15:00 までに ¥35,000 入金する",
            "url": null,
            "due": "2026-05-26",
            "source": "home-butler",
            "external_key": "shortfall:1:7",
            "done_at": null,
            "body": "家賃引落の不足分"
        },
        {
            "id": "todo-2",
            "title": "水道局 の支払い（¥4,500）",
            "url": "http://127.0.0.1:5001/?doc=42",
            "due": "2026-05-31",
            "source": "home-butler",
            "external_key": "shoebox:doc:42",
            "done_at": null,
            "body": "5月分水道料金"
        }
    ])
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
        }
    ])
}

async fn start_mock_downstream() -> String {
    let router = Router::new()
        .route("/api/health", get(|| async { Json(json!({"status": "ok"})) }))
        .route("/api/runway", get(|| async { Json(sample_runway_json()) }))
        .route(
            "/api/services",
            axum::routing::post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"id": 55, "name": "Example Cloud", "source": "Gmail (2026-05)"})),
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
            get(|| async { Json(json!([])) }).post(|| async {
                (axum::http::StatusCode::CREATED, Json(json!({"id": 10})))
            }),
        )
        .route(
            "/api/todos",
            get(|| async { Json(sample_todos_json()) }).post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({
                        "id": "todo-99",
                        "title": "電力会社 の支払い（¥6,200）",
                        "url": "http://127.0.0.1:5001/?doc=43",
                        "due": "2026-05-31",
                        "source": "home-butler",
                        "external_key": "shoebox:doc:43",
                        "done_at": null,
                        "body": "5月分電気料金"
                    })),
                )
            }),
        )
        .route(
            "/api/documents",
            get(|| async { Json(sample_documents_json()) }).post(|| async {
                (
                    axum::http::StatusCode::CREATED,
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
        );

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
}

impl Server {
    pub async fn start() -> Self {
        let downstream = start_mock_downstream().await;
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
