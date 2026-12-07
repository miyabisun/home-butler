//! Spawns the real `home-butler` binary wired to a lightweight in-process mock downstream
//! server for real-browser E2E tests.

use std::{
    fs::File,
    net::TcpListener,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::get};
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

async fn start_mock_downstream() -> String {
    let router = Router::new()
        .route("/api/runway", get(|| async { Json(sample_runway_json()) }))
        .route(
            "/api/reconciliation/reviews",
            get(|| async { Json(json!([{"id": 1}])) }),
        )
        .route("/api/bills", get(|| async { Json(json!([])) }))
        .route(
            "/api/todos",
            get(|| async {
                Json(json!([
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
                ]))
            }),
        )
        .route(
            "/api/documents",
            get(|| async {
                Json(json!([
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
                    }
                ]))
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

impl Server {
    pub async fn start() -> Self {
        let downstream = start_mock_downstream().await;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("server.log");
        for _ in 0..TRIES {
            let port = free_port();
            let mut child = Command::new(env!("CARGO_BIN_EXE_home-butler"))
                .current_dir(dir.path())
                .env("PORT", port.to_string())
                .env("DB_PATH", dir.path().join("home-butler.db"))
                .env("MONEY_LEDGER_URL", &downstream)
                .env("TODO_LIST_URL", &downstream)
                .env("SHOEBOX_URL", &downstream)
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
