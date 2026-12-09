use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::StatusCode,
    routing::{get, patch, post},
};
use home_butler::{
    clients::{BoxFuture, MarketQuote, MarketQuoteProvider, SHOEBOX_UPLOAD_TIMEOUT},
    config::Config,
    db::Store,
    domain::{
        BankRunway, MAX_UPLOAD_BYTES, MAX_UPLOAD_PHOTO_PAGES, MONEYTREE_SYNC_EXTERNAL_KEY,
        MoneyLedgerBill, MoneyLedgerHolding, MoneyLedgerImportReport, RunwayEvent, RunwayReport,
        ShoeboxDocument, TodoItem, UploadedFilePart, ordered_parts_sha256_hex,
        parse_timestamp_or_date,
    },
    orchestrator::Orchestrator,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct RecordedShoeboxPart {
    bytes: Vec<u8>,
    filename: Option<String>,
    content_type: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct RecordedShoeboxUpload {
    parts: Vec<RecordedShoeboxPart>,
    filename: Option<String>,
    source: Option<String>,
    external_key: Option<String>,
}

#[derive(Default)]
struct MockState {
    // Money-ledger state
    moneytree_imports: AtomicUsize,
    moneyforward_imports: AtomicUsize,
    bills_post_calls: AtomicUsize,
    bills_fail_503: AtomicBool,
    bills: Mutex<HashMap<String, Value>>,
    scheduled_bills: Mutex<Vec<MoneyLedgerBill>>,
    runway: Mutex<Option<RunwayReport>>,
    holdings: Mutex<Vec<MoneyLedgerHolding>>,
    market_prices: Mutex<HashMap<String, Value>>,

    // Todo-list state
    todo_post_calls: AtomicUsize,
    todo_patch_calls: AtomicUsize,
    todos: Mutex<Vec<TodoItem>>,

    // Shoebox state
    shoebox_upload_calls: AtomicUsize,
    shoebox_next_upload_doc: Mutex<Option<ShoeboxDocument>>,
    shoebox_docs: Mutex<Vec<ShoeboxDocument>>,
    shoebox_last_updated_since: Mutex<Option<String>>,
    shoebox_uploads: Mutex<Vec<RecordedShoeboxUpload>>,

    // Service-ledger state
    service_post_calls: AtomicUsize,
    service_fail_503: AtomicBool,
    services: Mutex<Vec<(i64, Value)>>,
}

async fn spawn_mock_services(state: Arc<MockState>) -> (String, String, String) {
    let ml_url = serve_router(money_ledger_mock_router(Arc::clone(&state))).await;
    let todo_url = serve_router(todo_list_mock_router(Arc::clone(&state))).await;
    let shoebox_url = serve_router(shoebox_mock_router(state)).await;
    (ml_url, todo_url, shoebox_url)
}

fn money_ledger_mock_router(state: Arc<MockState>) -> Router {
    Router::new()
        .route(
            "/api/import/moneytree",
            post(|State(s): State<Arc<MockState>>| async move {
                s.moneytree_imports.fetch_add(1, Ordering::SeqCst);
                if let Some(ref mut r) = *s
                    .runway
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                {
                    r.last_reconciled_at = Some("2026-05-10T10:00:00Z".to_owned());
                }
                Json(MoneyLedgerImportReport {
                    provider: "moneytree".to_owned(),
                    dry_run: false,
                    total_rows: 5,
                    imported: 3,
                    deduplicated: 1,
                    reconciled_tentative: 1,
                    needs_review: 0,
                    settled_bills: 1,
                    last_reconciled_at: Some("2026-05-10T10:00:00Z".to_owned()),
                })
            }),
        )
        .route(
            "/api/import/moneyforward",
            post(|State(s): State<Arc<MockState>>| async move {
                s.moneyforward_imports.fetch_add(1, Ordering::SeqCst);
                Json(MoneyLedgerImportReport {
                    provider: "moneyforward".to_owned(),
                    dry_run: false,
                    total_rows: 2,
                    imported: 2,
                    deduplicated: 0,
                    reconciled_tentative: 0,
                    needs_review: 0,
                    settled_bills: 0,
                    last_reconciled_at: None,
                })
            }),
        )
        .route(
            "/api/runway",
            get(|State(s): State<Arc<MockState>>| async move {
                let r = s
                    .runway
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                    .unwrap_or(RunwayReport {
                        total_bank_cash_yen: 100_000,
                        scheduled_bills_yen: 0,
                        unbilled_card_spend_yen: 0,
                        total_unpaid_debt_yen: 0,
                        free_cash_yen: 100_000,
                        last_reconciled_at: None,
                        bank_runways: vec![],
                        manual_bills: vec![],
                    });
                Json(r)
            }),
        )
        .route("/api/bills", get(mock_list_bills).post(mock_post_bill))
        .route(
            "/api/reconciliation/reviews",
            get(|| async { Json(json!([])) }),
        )
        .route(
            "/api/holdings",
            get(|State(s): State<Arc<MockState>>| async move {
                let h = s
                    .holdings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                Json(h)
            }),
        )
        .route(
            "/api/market-prices",
            post(
                |State(s): State<Arc<MockState>>, Json(body): Json<Value>| async move {
                    let sym = body
                        .get("symbol")
                        .and_then(Value::as_str)
                        .unwrap_or("UNKNOWN")
                        .to_owned();
                    s.market_prices
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(sym, body.clone());
                    Json(body)
                },
            ),
        )
        .with_state(state)
}

fn todo_list_mock_router(state: Arc<MockState>) -> Router {
    Router::new()
        .route(
            "/api/todos",
            get(
                |State(s): State<Arc<MockState>>, Query(q): Query<HashMap<String, String>>| async move {
                    let todos = s.todos.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let done_filter = q.get("done").and_then(|v| match v.as_str() {
                        "true" => Some(true),
                        "false" => Some(false),
                        _ => None,
                    });
                    let key_filter = q.get("external_key").cloned();
                    let src_filter = q.get("source").cloned();
                    let out: Vec<TodoItem> = todos
                        .iter()
                        .filter(|t| {
                            if let Some(d) = done_filter
                                && t.done_at.is_some() != d
                            {
                                return false;
                            }
                            if let Some(ref k) = key_filter
                                && t.external_key.as_deref() != Some(k.as_str())
                            {
                                return false;
                            }
                            if let Some(ref src) = src_filter
                                && t.source.as_deref() != Some(src.as_str())
                            {
                                return false;
                            }
                            true
                        })
                        .cloned()
                        .collect();
                    Json(out)
                },
            )
            .post(mock_post_todo),
        )
        .route(
            "/api/todos/{id}",
            patch(
                |State(s): State<Arc<MockState>>, Path(id): Path<String>, Json(body): Json<Value>| async move {
                    s.todo_patch_calls.fetch_add(1, Ordering::SeqCst);
                    let mut todos = s.todos.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(item) = todos.iter_mut().find(|t| t.id == id) {
                        if let Some(done) = body.get("done").and_then(Value::as_bool) {
                            item.done_at = if done {
                                Some("2026-05-10T10:05:00Z".to_owned())
                            } else {
                                None
                            };
                        }
                        return (StatusCode::OK, Json(json!(item)));
                    }
                    (StatusCode::NOT_FOUND, Json(json!({"error": "not_found"})))
                },
            ),
        )
        .with_state(state)
}

fn shoebox_mock_router(state: Arc<MockState>) -> Router {
    Router::new()
        .route(
            "/api/documents",
            get(
                |State(s): State<Arc<MockState>>, Query(q): Query<HashMap<String, String>>| async move {
                    let since = q.get("updated_since").cloned();
                    s.shoebox_last_updated_since
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone_from(&since);
                    let docs = s.shoebox_docs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let filtered: Vec<ShoeboxDocument> = docs
                        .iter()
                        .filter(|d| match since.as_deref() {
                            Some(cur) => d.cursor_timestamp() > cur,
                            None => true,
                        })
                        .cloned()
                        .collect();
                    Json(filtered)
                },
            )
            .post(|State(s): State<Arc<MockState>>, mut mp: Multipart| async move {
                let mut rec = RecordedShoeboxUpload::default();
                while let Ok(Some(field)) = mp.next_field().await {
                    match field.name() {
                        Some("file") => {
                            let filename = field.file_name().map(str::to_owned);
                            let content_type = field.content_type().map(str::to_owned);
                            let bytes = field.bytes().await.unwrap_or_default().to_vec();
                            rec.parts.push(RecordedShoeboxPart {
                                bytes,
                                filename,
                                content_type,
                            });
                        }
                        Some("filename") => {
                            rec.filename = field.text().await.ok();
                        }
                        Some("source") => {
                            rec.source = field.text().await.ok();
                        }
                        Some("external_key") => {
                            rec.external_key = field.text().await.ok();
                        }
                        _ => {}
                    }
                }
                s.shoebox_uploads
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(rec);
                s.shoebox_upload_calls.fetch_add(1, Ordering::SeqCst);
                let doc = s
                    .shoebox_next_upload_doc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                    .unwrap_or(ShoeboxDocument {
                        id: 101,
                        source_filename: "invoice.pdf".to_owned(),
                        display_name: Some("水道料金請求書.pdf".to_owned()),
                        doc_type: "utility".to_owned(),
                        doc_nature: "payment_request".to_owned(),
                        payment_status: "unpaid".to_owned(),
                        payment_method: "bank_transfer".to_owned(),
                        due_date: Some("2026-05-25".to_owned()),
                        document_date: Some("2026-05-10".to_owned()),
                        target_period: None,
                        amount: Some(4500),
                        issuer: Some("水道局".to_owned()),
                        summary: Some("5月分水道料金".to_owned()),
                        created_at: "2026-05-10T09:00:00Z".to_owned(),
                        updated_at: Some("2026-05-10T09:00:00Z".to_owned()),
                    });
                (StatusCode::CREATED, Json(doc))
            })
            .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES + 2 * 1024 * 1024)),
        )
        .with_state(state)
}

async fn mock_list_bills(State(s): State<Arc<MockState>>) -> Json<Vec<MoneyLedgerBill>> {
    Json(
        s.scheduled_bills
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
    )
}

async fn mock_post_bill(
    State(s): State<Arc<MockState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    s.bills_post_calls.fetch_add(1, Ordering::SeqCst);
    if s.bills_fail_503.load(Ordering::SeqCst) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "unavailable"})),
        );
    }
    let key = body
        .get("external_key")
        .and_then(Value::as_str)
        .unwrap_or("anon")
        .to_owned();
    let mut map = s
        .bills
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let id = i64::try_from(map.len() + 1).unwrap_or(1);
    let mut stored = body;
    stored["id"] = json!(id);
    map.insert(key, stored.clone());
    (StatusCode::CREATED, Json(stored))
}

async fn mock_post_todo(
    State(s): State<Arc<MockState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<TodoItem>) {
    s.todo_post_calls.fetch_add(1, Ordering::SeqCst);
    let mut todos = s
        .todos
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let ext_key = body
        .get("external_key")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let done_opt = body.get("done").and_then(Value::as_bool);

    if let Some(ref key) = ext_key
        && let Some(existing) = todos
            .iter_mut()
            .find(|t| t.external_key.as_deref() == Some(key.as_str()))
    {
        existing.title = title;
        if let Some(u) = body.get("url").and_then(Value::as_str) {
            existing.url = Some(u.to_owned());
        }
        if let Some(d) = body.get("due").and_then(Value::as_str) {
            existing.due = Some(d.to_owned());
        }
        if let Some(b) = body.get("body").and_then(Value::as_str) {
            b.clone_into(&mut existing.body);
        }
        if let Some(done) = done_opt {
            existing.done_at = if done {
                Some("2026-05-10T10:00:00Z".to_owned())
            } else {
                None
            };
        }
        return (StatusCode::OK, Json(existing.clone()));
    }

    let item = TodoItem {
        id: format!("todo-{}", todos.len() + 1),
        title,
        url: body.get("url").and_then(Value::as_str).map(str::to_owned),
        due: body.get("due").and_then(Value::as_str).map(str::to_owned),
        remind_at: body
            .get("remind_at")
            .and_then(Value::as_str)
            .map(str::to_owned),
        source: body
            .get("source")
            .and_then(Value::as_str)
            .map(str::to_owned),
        external_key: ext_key,
        done_at: if done_opt == Some(true) {
            Some("2026-05-10T10:00:00Z".to_owned())
        } else {
            None
        },
        body: body
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    };
    todos.push(item.clone());
    (StatusCode::CREATED, Json(item))
}

async fn serve_router(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock listener");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

struct StubQuotes;

impl MarketQuoteProvider for StubQuotes {
    fn fetch_quote<'a>(
        &'a self,
        symbol: &'a str,
        _asset_kind: &'a str,
        currency: &'a str,
    ) -> BoxFuture<'a, Result<MarketQuote, String>> {
        Box::pin(async move {
            Ok(MarketQuote {
                symbol: symbol.to_owned(),
                price: if currency == "USD" { 150.5 } else { 2500.0 },
                currency: currency.to_owned(),
                fx_rate_jpy: if currency == "USD" { 155.0 } else { 1.0 },
                as_of: "2026-05-10T06:00:00Z".to_owned(),
            })
        })
    }
}

fn build_orchestrator(ml_url: String, todo_url: String, shoebox_url: String) -> Orchestrator {
    let store = Arc::new(Store::open_in_memory().expect("in-memory store"));
    let cfg = Config {
        shoebox_url: Some(shoebox_url),
        todo_list_url: Some(todo_url),
        money_ledger_url: Some(ml_url),
        moneytree_sync_interval_days: 14,
        pre_debit_sync_days: 5,
        ..Config::default()
    };
    let fixed_now = parse_timestamp_or_date("2026-05-10T10:00:00Z").expect("valid fixed now");
    Orchestrator::with_clock(
        store,
        cfg,
        Arc::new(StubQuotes),
        Arc::new(move || fixed_now),
    )
    .expect("build orchestrator")
}

fn sample_shortfall_runway(shortfall_yen: i64) -> RunwayReport {
    RunwayReport {
        total_bank_cash_yen: 15_000,
        scheduled_bills_yen: 50_000,
        unbilled_card_spend_yen: 0,
        total_unpaid_debt_yen: 50_000,
        free_cash_yen: -shortfall_yen,
        last_reconciled_at: Some("2026-04-01T00:00:00Z".to_owned()),
        bank_runways: vec![BankRunway {
            account_id: 1,
            account_name: "生活費口座".to_owned(),
            institution: None,
            current_balance_yen: 15_000,
            funding_cutoff_days_before: 1,
            funding_cutoff_time: "15:00".to_owned(),
            retry_cutoff_time: None,
            has_shortfall: shortfall_yen > 0,
            max_shortfall_yen: shortfall_yen,
            events: vec![RunwayEvent {
                bill_id: 7,
                title: "カード引落".to_owned(),
                issuer: "カード会社".to_owned(),
                due_date: "2026-05-27".to_owned(),
                effective_date: "2026-05-27".to_owned(),
                amount_yen: 50_000,
                balance_before_yen: 15_000,
                balance_after_yen: -shortfall_yen,
                shortfall_yen,
                funding_deadline_at: "2026-05-26 15:00".to_owned(),
                retry_deadline_at: None,
                shortfall_key: "shortfall:1:7".to_owned(),
                evidence_url: None,
            }],
        }],
        manual_bills: vec![],
    }
}

#[tokio::test]
async fn moneytree_ingest_closes_reminder_and_syncs_shortfall_lifecycle() {
    let mock = Arc::new(MockState::default());
    *mock
        .runway
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sample_shortfall_runway(35_000));

    let (ml, todo, sb) = spawn_mock_services(Arc::clone(&mock)).await;
    let orch = build_orchestrator(ml, todo, sb);

    // 1. Reconcile check creates both moneytree-sync reminder and shortfall ToDo.
    let check1 = orch.run_reconcile_check().await.expect("reconcile check 1");
    assert!(
        check1.reminder_triggered,
        "stale reconciliation must trigger reminder"
    );
    assert_eq!(
        check1.runway_summary.shortfall_count, 1,
        "one shortfall expected"
    );
    {
        let todos = mock
            .todos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(todos.len(), 2, "expected reminder + shortfall todos");
        assert!(
            todos.iter().any(
                |t| t.external_key.as_deref() == Some(MONEYTREE_SYNC_EXTERNAL_KEY)
                    && t.done_at.is_none()
            ),
            "moneytree-sync reminder should be open"
        );
        assert!(
            todos
                .iter()
                .any(|t| t.external_key.as_deref() == Some("shortfall:1:7")
                    && t.title.contains("¥35,000")),
            "shortfall todo should show ¥35,000"
        );
    }

    // 2. Partial deposit reduces shortfall to 12,000 -> updates existing ToDo without duplicating.
    *mock
        .runway
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sample_shortfall_runway(12_000));
    let _ = orch.run_reconcile_check().await.expect("reconcile check 2");
    {
        let todos = mock
            .todos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(todos.len(), 2, "re-running must not duplicate todos");
        let sf = todos
            .iter()
            .find(|t| t.external_key.as_deref() == Some("shortfall:1:7"))
            .expect("shortfall todo");
        assert!(
            sf.title.contains("¥12,000"),
            "shortfall amount must update to ¥12,000"
        );
    }

    // 3. Deposit clears shortfall (0) and user shares Moneytree CSV -> closes BOTH reminder and shortfall ToDo!
    *mock
        .runway
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sample_shortfall_runway(0));
    let csv = b"\xef\xbb\xbf\xe6\x97\xa5\xe4\xbb\x98,\xe9\x87\x91\xe9\xa1\x8d,\xe5\x86\x85\xe5\xae\xb9\n2026-05-10,50000,\xe5\x85\xa5\xe9\x87\x91\n";
    let ingest = orch
        .ingest_file(csv.to_vec(), Some("moneytree.csv"), "android")
        .await
        .expect("moneytree ingest");
    assert_eq!(
        ingest.status, "succeeded",
        "moneytree ingest should succeed"
    );
    assert!(
        ingest.moneytree_sync_todo_closed,
        "moneytree-sync reminder must be closed on CSV import"
    );
    assert_eq!(
        ingest
            .runway_summary
            .as_ref()
            .map(|s| s.resolved_shortfalls),
        Some(1),
        "cleared shortfall must be auto-completed"
    );
    {
        let todos = mock
            .todos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            todos.iter().all(|t| t.done_at.is_some()),
            "both reminder and shortfall todos must now be done"
        );
    }
}

#[tokio::test]
async fn pdf_ingest_handles_partial_503_and_retries_only_incomplete_actions() {
    let mock = Arc::new(MockState::default());
    mock.bills_fail_503.store(true, Ordering::SeqCst);

    let (ml, todo, sb) = spawn_mock_services(Arc::clone(&mock)).await;
    let orch = build_orchestrator(ml, todo, sb);

    let pdf = b"%PDF-1.7\n1 0 obj <<>> endobj\n%%EOF";
    let res = orch
        .ingest_file(pdf.to_vec(), Some("water.pdf"), "web")
        .await
        .expect("pdf ingest returns partial_failure event");

    assert_eq!(
        res.status, "partial_failure",
        "503 on money-ledger must record partial_failure"
    );
    assert_eq!(
        mock.todo_post_calls.load(Ordering::SeqCst),
        1,
        "todo-list should be called once"
    );
    assert_eq!(
        mock.bills_post_calls.load(Ordering::SeqCst),
        1,
        "money-ledger should be called once"
    );
    assert_eq!(
        res.event
            .actions
            .iter()
            .filter(|a| a.status == "failed")
            .count(),
        1,
        "exactly one action should be failed"
    );

    // Recover money-ledger and retry the event.
    mock.bills_fail_503.store(false, Ordering::SeqCst);
    let retried = orch.retry_event(res.event_id).await.expect("retry event");
    assert_eq!(
        retried.event.status, "succeeded",
        "retried event must succeed"
    );
    assert_eq!(
        mock.todo_post_calls.load(Ordering::SeqCst),
        1,
        "already-succeeded todo action must NOT be re-executed on retry"
    );
    assert_eq!(
        mock.bills_post_calls.load(Ordering::SeqCst),
        2,
        "only failed bill action should be retried"
    );
    assert_eq!(
        mock.bills
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        1,
        "bill must be created in money-ledger"
    );
}

#[tokio::test]
async fn shoebox_polling_persists_cursor_and_avoids_duplicates() {
    let mock = Arc::new(MockState::default());
    mock.shoebox_docs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(ShoeboxDocument {
            id: 201,
            source_filename: "electric.pdf".to_owned(),
            display_name: Some("電気検針票.pdf".to_owned()),
            doc_type: "utility".to_owned(),
            doc_nature: "billing_notice".to_owned(),
            payment_status: "unpaid".to_owned(),
            payment_method: "auto_debit".to_owned(),
            due_date: Some("2026-05-28".to_owned()),
            document_date: Some("2026-05-10".to_owned()),
            target_period: None,
            amount: Some(9800),
            issuer: Some("電力会社".to_owned()),
            summary: None,
            created_at: "2026-05-10T08:00:00Z".to_owned(),
            updated_at: Some("2026-05-10T08:00:00Z".to_owned()),
        });

    let (ml, todo, sb) = spawn_mock_services(Arc::clone(&mock)).await;
    let orch = build_orchestrator(ml, todo, sb);

    let first = orch.sync_shoebox().await.expect("first poll");
    assert_eq!(first.processed_documents, 1, "first poll processes 1 doc");
    assert_eq!(first.actions_succeeded, 1, "auto_debit registers 1 bill");
    assert_eq!(
        first.cursor.as_deref(),
        Some("2026-05-10T08:00:00Z"),
        "cursor should advance to doc updated_at"
    );

    let second = orch.sync_shoebox().await.expect("second poll");
    assert_eq!(
        second.processed_documents, 0,
        "second poll with cursor processes 0 docs"
    );
    assert_eq!(
        mock.shoebox_last_updated_since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_deref(),
        Some("2026-05-10T08:00:00Z"),
        "second poll must pass persisted updated_since cursor"
    );
}

fn make_shoebox_poll_doc(
    id: i64,
    doc_type: &str,
    doc_nature: &str,
    due_date: Option<&str>,
    document_date: Option<&str>,
    target_period: Option<&str>,
    issuer: &str,
) -> ShoeboxDocument {
    ShoeboxDocument {
        id,
        source_filename: format!("doc_{id}.pdf"),
        display_name: Some(format!("{issuer}_doc_{id}.pdf")),
        doc_type: doc_type.to_owned(),
        doc_nature: doc_nature.to_owned(),
        payment_status: "unpaid".to_owned(),
        payment_method: "bank_transfer".to_owned(),
        due_date: due_date.map(str::to_owned),
        document_date: document_date.map(str::to_owned),
        target_period: target_period.map(str::to_owned),
        amount: Some(12_000),
        issuer: Some(issuer.to_owned()),
        summary: Some(format!("doc {id}")),
        created_at: format!("2026-05-10T08:0{}:00Z", id % 10),
        updated_at: Some(format!("2026-05-10T08:0{}:00Z", id % 10)),
    }
}

#[tokio::test]
async fn shoebox_polling_skips_todos_for_past_documents_and_preserves_recent_and_service_ledger() {
    let mock = Arc::new(MockState::default());
    mock.shoebox_docs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .extend([
            make_shoebox_poll_doc(
                301,
                "tax",
                "payment_request",
                Some("2026-03-31"),
                Some("2026-03-01"),
                None,
                "市区町村",
            ),
            make_shoebox_poll_doc(
                302,
                "utility",
                "payment_request",
                None,
                Some("2026-02-15"),
                Some("2026-01"),
                "水道局",
            ),
            make_shoebox_poll_doc(
                303,
                "account_opening",
                "procedure",
                None,
                Some("2025-10-01"),
                None,
                "サンプル証券",
            ),
            make_shoebox_poll_doc(
                304,
                "tax",
                "payment_request",
                Some("2026-05-31"),
                Some("2026-04-01"),
                None,
                "市区町村",
            ),
        ]);

    let orch = setup_service_ledger_orchestrator(&mock).await;
    let rep = orch.sync_shoebox().await.expect("shoebox sync");
    assert_eq!(rep.processed_documents, 4, "all 4 documents processed");
    assert_eq!(rep.actions_failed, 0, "no action failures expected");

    let todo_keys: Vec<String> = mock
        .todos
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter_map(|t| t.external_key.clone())
        .collect();
    assert_eq!(
        todo_keys,
        vec!["shoebox:doc:304".to_owned()],
        "only the upcoming payment_request must create a ToDo"
    );

    let service_names: Vec<String> = mock
        .services
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter_map(|(_, v)| v.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(
        service_names,
        vec!["サンプル証券".to_owned()],
        "old account_opening must still be registered in service-ledger"
    );
}

#[tokio::test]
async fn market_price_sync_and_moneyforward_and_notification_work_end_to_end() {
    let mock = Arc::new(MockState::default());
    mock.holdings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(MoneyLedgerHolding {
            id: 1,
            account_id: 3,
            asset_kind: "foreign_stock".to_owned(),
            symbol: "VTI".to_owned(),
            name: "Vanguard Total Stock".to_owned(),
            currency: "USD".to_owned(),
        });

    let (ml, todo, sb) = spawn_mock_services(Arc::clone(&mock)).await;
    let orch = build_orchestrator(ml, todo, sb);

    // Market prices
    let mp = orch.sync_market_prices().await.expect("market sync");
    assert_eq!(mp.updated, 1, "one holding price should be updated");
    assert!(
        mock.market_prices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key("VTI"),
        "VTI market price should be pushed to money-ledger"
    );

    // MoneyForward CSV
    let mf = "計算対象,日付,内容,金額（円）,保有金融機関,大項目,中項目,メモ,振替,ID\n1,2026/05/01,昼食,-900,財布,食費,外食,,0,mf-9\n";
    let mf_res = orch
        .ingest_file(mf.as_bytes().to_vec(), Some("mf.csv"), "web")
        .await
        .expect("mf ingest");
    assert_eq!(mf_res.status, "succeeded", "MoneyForward ingest succeeds");
    assert_eq!(
        mock.moneyforward_imports.load(Ordering::SeqCst),
        1,
        "MoneyForward endpoint called once"
    );

    // Notification flagging stale_balance
    let notif = orch
        .ingest_notification(&home_butler::domain::NotificationInput {
            package_name: Some("jp.bank.app".to_owned()),
            app_name: Some("メイン銀行".to_owned()),
            title: "口座から出金がありました".to_owned(),
            body: "アプリでご確認ください".to_owned(),
            received_at: None,
            account_hint: Some("メイン銀行".to_owned()),
            amount_unknown: None,
        })
        .expect("ingest notification");
    assert!(
        notif.stale_balance_flagged,
        "amount-unknown bank notification must flag stale_balance"
    );

    // Dashboard aggregation
    let dash = orch.get_dashboard().await.expect("dashboard");
    assert_eq!(
        dash.service_health.money_ledger, "ok",
        "money_ledger healthy"
    );
    assert_eq!(dash.service_health.todo_list, "ok", "todo_list healthy");
    assert_eq!(dash.service_health.shoebox, "ok", "shoebox healthy");
    assert!(!dash.recent_events.is_empty(), "recent events populated");
}

#[tokio::test]
async fn http_multipart_ingest_dashboard_and_mcp_endpoints_work() {
    let mock = Arc::new(MockState::default());
    let (ml, todo, sb) = spawn_mock_services(Arc::clone(&mock)).await;
    let orch = build_orchestrator(ml, todo, sb);
    let app_url = serve_router(home_butler::app(&orch)).await;

    let client = reqwest::Client::new();

    // Healthz
    let health = client
        .get(format!("{app_url}/healthz"))
        .send()
        .await
        .expect("healthz");
    assert_eq!(health.status(), StatusCode::OK, "healthz should return 200");

    // Multipart upload of Moneytree CSV via POST /api/ingest/file
    let csv = "日付,金額,内容,金融機関,アカウント,カテゴリー\n2026-05-10,-1200,スーパー,メイン銀行,普通,食費\n";
    let form = reqwest::multipart::Form::new()
        .part(
            "file",
            reqwest::multipart::Part::bytes(csv.as_bytes().to_vec()).file_name("mt.csv"),
        )
        .text("source", "web");
    let resp = client
        .post(format!("{app_url}/api/ingest/file"))
        .multipart(form)
        .send()
        .await
        .expect("ingest file");
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "multipart ingest should return 200"
    );
    let body: Value = resp.json().await.expect("ingest json");
    assert_eq!(
        body["detected_kind"],
        json!("moneytree_csv"),
        "should detect moneytree_csv"
    );
    assert_eq!(body["status"], json!("succeeded"), "should succeed");

    // Dashboard GET /api/dashboard
    let dash: Value = client
        .get(format!("{app_url}/api/dashboard"))
        .send()
        .await
        .expect("dashboard")
        .json()
        .await
        .expect("dashboard json");
    assert_eq!(
        dash["service_health"]["money_ledger"],
        json!("ok"),
        "money_ledger ok"
    );
    assert!(
        dash["recent_events"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty()),
        "dashboard should include recorded ingest event"
    );

    // MCP initialize on /mcp
    let mcp_resp = client
        .post(format!("{app_url}/mcp"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0.1.0" }
            }
        }))
        .send()
        .await
        .expect("mcp initialize");
    assert!(
        mcp_resp.status().is_success(),
        "MCP initialize should succeed: {}",
        mcp_resp.status()
    );
}

#[tokio::test]
async fn http_image_ingest_forwards_single_and_twenty_page_images() {
    assert!(
        SHOEBOX_UPLOAD_TIMEOUT >= std::time::Duration::from_secs(90),
        "shoebox upload timeout must be at least 90s for multi-page photo conversion + LLM"
    );

    let mock = Arc::new(MockState::default());
    let (ml, todo, sb) = spawn_mock_services(Arc::clone(&mock)).await;
    let orch = build_orchestrator(ml, todo, sb);
    let app_url = serve_router(home_butler::app(&orch)).await;
    let client = reqwest::Client::new();

    let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46];

    // 1. Single JPEG upload -> forwarded to shoebox, routed to todo-list + money-ledger.
    let single_form = reqwest::multipart::Form::new()
        .part(
            "file",
            reqwest::multipart::Part::bytes(jpeg.clone()).file_name("bill-p1.jpg"),
        )
        .text("source", "web");
    let single_resp = client
        .post(format!("{app_url}/api/ingest/file"))
        .multipart(single_form)
        .send()
        .await
        .expect("single image ingest");
    assert_eq!(single_resp.status(), StatusCode::OK);
    let single_body: Value = single_resp.json().await.expect("single image json");
    assert_eq!(single_body["detected_kind"], json!("image_document"));
    assert_eq!(single_body["status"], json!("succeeded"));
    assert_eq!(single_body["event"]["event_type"], json!("file_image"));
    assert_eq!(mock.shoebox_upload_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mock.todo_post_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mock.bills_post_calls.load(Ordering::SeqCst), 1);

    // 2. 20-page upload succeeds.
    let mut twenty_form = reqwest::multipart::Form::new().text("source", "web");
    for i in 0..MAX_UPLOAD_PHOTO_PAGES {
        twenty_form = twenty_form.part(
            "file",
            reqwest::multipart::Part::bytes(jpeg.clone()).file_name(format!("p{i}.jpg")),
        );
    }
    let twenty_resp = client
        .post(format!("{app_url}/api/ingest/file"))
        .multipart(twenty_form)
        .send()
        .await
        .expect("20-page upload");
    assert_eq!(twenty_resp.status(), StatusCode::OK);
    let uploads = mock
        .shoebox_uploads
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(uploads.last().map(|u| u.parts.len()), Some(20));
}

#[tokio::test]
async fn http_multi_image_ingest_preserves_order_and_retries_only_incomplete_actions() {
    let mock = Arc::new(MockState::default());
    mock.bills_fail_503.store(true, Ordering::SeqCst);
    let (ml, todo, sb) = spawn_mock_services(Arc::clone(&mock)).await;
    let orch = build_orchestrator(ml, todo, sb);
    let app_url = serve_router(home_butler::app(&orch)).await;
    let client = reqwest::Client::new();

    let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46];
    let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01];
    let webp = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();

    let multi_form = reqwest::multipart::Form::new()
        .part(
            "file",
            reqwest::multipart::Part::bytes(jpeg.clone()).file_name("scan-1.jpg"),
        )
        .part(
            "file",
            reqwest::multipart::Part::bytes(png.clone()).file_name("scan-2.png"),
        )
        .part(
            "file",
            reqwest::multipart::Part::bytes(webp.clone()).file_name("scan-3.webp"),
        )
        .text("source", "web");
    let multi_resp = client
        .post(format!("{app_url}/api/ingest/file"))
        .multipart(multi_form)
        .send()
        .await
        .expect("multi image ingest");
    assert_eq!(multi_resp.status(), StatusCode::OK);
    let multi_body: Value = multi_resp.json().await.expect("multi image json");
    assert_eq!(multi_body["detected_kind"], json!("image_document"));
    assert_eq!(multi_body["status"], json!("partial_failure"));

    let expected_digest = ordered_parts_sha256_hex(&[
        UploadedFilePart {
            bytes: jpeg.clone(),
            filename: Some("scan-1.jpg".to_owned()),
        },
        UploadedFilePart {
            bytes: png.clone(),
            filename: Some("scan-2.png".to_owned()),
        },
        UploadedFilePart {
            bytes: webp.clone(),
            filename: Some("scan-3.webp".to_owned()),
        },
    ]);
    let expected_key = format!("home-butler:sha256:{expected_digest}");

    {
        let uploads = mock
            .shoebox_uploads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(uploads.len(), 1);
        let multi = &uploads[0];
        assert_eq!(multi.parts.len(), 3, "all 3 image parts must be forwarded");
        assert_eq!(multi.parts[0].bytes, jpeg);
        assert_eq!(multi.parts[0].filename.as_deref(), Some("scan-1.jpg"));
        assert_eq!(multi.parts[0].content_type.as_deref(), Some("image/jpeg"));
        assert_eq!(multi.parts[1].bytes, png);
        assert_eq!(multi.parts[1].filename.as_deref(), Some("scan-2.png"));
        assert_eq!(multi.parts[1].content_type.as_deref(), Some("image/png"));
        assert_eq!(multi.parts[2].bytes, webp);
        assert_eq!(multi.parts[2].filename.as_deref(), Some("scan-3.webp"));
        assert_eq!(multi.parts[2].content_type.as_deref(), Some("image/webp"));
        assert_eq!(multi.filename.as_deref(), Some("scan-1.jpg"));
        assert_eq!(multi.source.as_deref(), Some("web"));
        assert_eq!(multi.external_key.as_deref(), Some(expected_key.as_str()));
    }

    let event_id = multi_body["event_id"].as_i64().expect("event_id");
    assert_eq!(mock.shoebox_upload_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mock.todo_post_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mock.bills_post_calls.load(Ordering::SeqCst), 1);

    // Recover money-ledger and retry via HTTP POST /api/events/{id}/retry.
    mock.bills_fail_503.store(false, Ordering::SeqCst);
    let retry_resp = client
        .post(format!("{app_url}/api/events/{event_id}/retry"))
        .send()
        .await
        .expect("retry event");
    assert_eq!(retry_resp.status(), StatusCode::OK);
    let retry_body: Value = retry_resp.json().await.expect("retry json");
    assert_eq!(retry_body["status"], json!("succeeded"));
    assert_eq!(
        mock.shoebox_upload_calls.load(Ordering::SeqCst),
        1,
        "shoebox upload must NOT be re-executed on retry"
    );
    assert_eq!(
        mock.todo_post_calls.load(Ordering::SeqCst),
        1,
        "already-succeeded todo upsert must NOT be re-executed on retry"
    );
    assert_eq!(
        mock.bills_post_calls.load(Ordering::SeqCst),
        2,
        "only failed bill upsert should be retried"
    );
}

#[tokio::test]
async fn http_ingest_rejects_empty_over_limit_mixed_and_oversized_uploads_with_400() {
    let mock = Arc::new(MockState::default());
    let (ml, todo, sb) = spawn_mock_services(Arc::clone(&mock)).await;
    let orch = build_orchestrator(ml, todo, sb);
    let app_url = serve_router(home_butler::app(&orch)).await;
    let client = reqwest::Client::new();

    let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];

    // 1. Empty file -> 400
    let empty_form = reqwest::multipart::Form::new().part(
        "file",
        reqwest::multipart::Part::bytes(Vec::new()).file_name("empty.jpg"),
    );
    let empty_resp = client
        .post(format!("{app_url}/api/ingest/file"))
        .multipart(empty_form)
        .send()
        .await
        .expect("empty upload");
    assert_eq!(empty_resp.status(), StatusCode::BAD_REQUEST);

    // 2. 21 images -> 400
    let mut too_many = reqwest::multipart::Form::new();
    for i in 0..=MAX_UPLOAD_PHOTO_PAGES {
        too_many = too_many.part(
            "file",
            reqwest::multipart::Part::bytes(jpeg.clone()).file_name(format!("p{i}.jpg")),
        );
    }
    let too_many_resp = client
        .post(format!("{app_url}/api/ingest/file"))
        .multipart(too_many)
        .send()
        .await
        .expect("21-page upload");
    assert_eq!(too_many_resp.status(), StatusCode::BAD_REQUEST);

    // 3. Mixed image + PDF -> 400
    let mixed_pdf = reqwest::multipart::Form::new()
        .part(
            "file",
            reqwest::multipart::Part::bytes(jpeg.clone()).file_name("p1.jpg"),
        )
        .part(
            "file",
            reqwest::multipart::Part::bytes(b"%PDF-1.7\nbody".to_vec()).file_name("doc.pdf"),
        );
    let mixed_pdf_resp = client
        .post(format!("{app_url}/api/ingest/file"))
        .multipart(mixed_pdf)
        .send()
        .await
        .expect("mixed pdf upload");
    assert_eq!(mixed_pdf_resp.status(), StatusCode::BAD_REQUEST);

    // 4. Mixed image + CSV -> 400
    let mixed_csv = reqwest::multipart::Form::new()
        .part(
            "file",
            reqwest::multipart::Part::bytes(jpeg.clone()).file_name("p1.jpg"),
        )
        .part(
            "file",
            reqwest::multipart::Part::bytes("日付,金額\n2026-05-01,-100\n".as_bytes().to_vec())
                .file_name("mt.csv"),
        );
    let mixed_csv_resp = client
        .post(format!("{app_url}/api/ingest/file"))
        .multipart(mixed_csv)
        .send()
        .await
        .expect("mixed csv upload");
    assert_eq!(mixed_csv_resp.status(), StatusCode::BAD_REQUEST);

    // 5. Total payload > 50 MiB -> 400
    let mut big_a = vec![0xFF, 0xD8, 0xFF, 0xE0];
    big_a.resize(26 * 1024 * 1024, 0xAA);
    let mut big_b = vec![0xFF, 0xD8, 0xFF, 0xE0];
    big_b.resize(25 * 1024 * 1024, 0xBB);
    let oversized_form = reqwest::multipart::Form::new()
        .part(
            "file",
            reqwest::multipart::Part::bytes(big_a).file_name("a.jpg"),
        )
        .part(
            "file",
            reqwest::multipart::Part::bytes(big_b).file_name("b.jpg"),
        );
    let oversized_resp = client
        .post(format!("{app_url}/api/ingest/file"))
        .multipart(oversized_form)
        .send()
        .await
        .expect("oversized upload");
    assert_eq!(
        oversized_resp.status(),
        StatusCode::BAD_REQUEST,
        "uploads exceeding 50 MiB total must return HTTP 400"
    );

    assert_eq!(
        mock.shoebox_upload_calls.load(Ordering::SeqCst),
        0,
        "rejected uploads must never reach shoebox"
    );
}

fn service_ledger_mock_router(state: Arc<MockState>) -> Router {
    Router::new()
        .route(
            "/api/health",
            get(|| async { Json(json!({"status": "ok"})) }),
        )
        .route(
            "/api/services",
            post(
                |State(s): State<Arc<MockState>>, Json(body): Json<Value>| async move {
                    s.service_post_calls.fetch_add(1, Ordering::SeqCst);
                    if s.service_fail_503.load(Ordering::SeqCst) {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({"error": "temporary outage", "code": "unavailable"})),
                        );
                    }
                    let name = body
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_lowercase();
                    let mut list = s
                        .services
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some((existing_id, _)) = list.iter().find(|(_, existing)| {
                        existing
                            .get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|n| n.trim().to_lowercase() == name)
                    }) {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({
                                "error": "同じ名前または同じ Web サイトのサービスが登録済みです",
                                "code": "duplicate",
                                "existing_id": existing_id,
                            })),
                        );
                    }
                    let next_id = i64::try_from(list.len() + 1).unwrap_or(1);
                    let mut stored = body;
                    stored["id"] = json!(next_id);
                    list.push((next_id, stored.clone()));
                    (StatusCode::CREATED, Json(stored))
                },
            ),
        )
        .with_state(state)
}

fn make_account_opening_doc(
    id: i64,
    issuer: Option<&str>,
    display_name: &str,
    summary: Option<&str>,
    updated_at: &str,
) -> ShoeboxDocument {
    ShoeboxDocument {
        id,
        source_filename: format!("doc_{id}.pdf"),
        display_name: Some(display_name.to_owned()),
        doc_type: "account_opening".to_owned(),
        doc_nature: "information".to_owned(),
        payment_status: "not_applicable".to_owned(),
        payment_method: "unknown".to_owned(),
        due_date: None,
        document_date: None,
        target_period: None,
        amount: None,
        issuer: issuer.map(str::to_owned),
        summary: summary.map(str::to_owned),
        created_at: "2026-05-10T01:00:00Z".to_owned(),
        updated_at: Some(updated_at.to_owned()),
    }
}

async fn setup_service_ledger_orchestrator(mock: &Arc<MockState>) -> Orchestrator {
    let (ml, todo, sb) = spawn_mock_services(Arc::clone(mock)).await;
    let sl = serve_router(service_ledger_mock_router(Arc::clone(mock))).await;
    let store = Arc::new(Store::open_in_memory().expect("in-memory db"));
    let cfg = Config {
        money_ledger_url: Some(ml),
        todo_list_url: Some(todo),
        shoebox_url: Some(sb),
        service_ledger_url: Some(sl),
        ..Config::default()
    };
    let fixed_now = parse_timestamp_or_date("2026-05-10T10:00:00Z").expect("valid timestamp");
    Orchestrator::with_clock(
        store,
        cfg,
        Arc::new(StubQuotes),
        Arc::new(move || fixed_now),
    )
    .expect("orchestrator")
}

#[tokio::test]
async fn shoebox_account_opening_ingest_sync_duplicate_409_and_retry_503() {
    let mock = Arc::new(MockState::default());
    let orch = setup_service_ledger_orchestrator(&mock).await;

    *mock
        .shoebox_next_upload_doc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(make_account_opening_doc(
        201,
        Some("サンプル銀行"),
        "サンプル銀行_口座開設のご案内.pdf",
        Some("初期パスワード: SecretPass999 口座番号: 1234567"),
        "2026-05-10T01:00:00Z",
    ));

    let res = orch
        .ingest_file(
            b"%PDF-1.7\naccount opening".to_vec(),
            Some("bank_open.pdf"),
            "web",
        )
        .await
        .expect("direct account_opening pdf ingest");
    assert_eq!(res.status, "succeeded");
    assert!(res.event.actions.iter().any(|a| {
        a.target_service == "service_ledger"
            && a.action_type == "service_upsert"
            && a.status == "succeeded"
            && a.remote_id.as_deref() == Some("1")
    }));

    {
        let services = mock
            .services
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].1["name"], json!("サンプル銀行"));
        assert_eq!(services[0].1["source"], json!("shoebox (書類 #201)"));
        assert_eq!(
            services[0].1["category"],
            json!("bank"),
            "shoebox account_opening registration must infer and send category"
        );
        let serialized = services[0].1.to_string();
        assert!(!serialized.contains("SecretPass999"));
        assert!(!serialized.contains("1234567"));
        assert!(services[0].1.get("note").is_none());
    }

    *mock
        .shoebox_docs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = vec![make_account_opening_doc(
        201,
        Some("サンプル銀行"),
        "サンプル銀行_口座開設のご案内.pdf",
        None,
        "2026-05-10T02:00:00Z",
    )];
    let sync_dup = orch.sync_shoebox().await.expect("sync duplicate");
    assert_eq!(sync_dup.actions_succeeded, 1);
    assert_eq!(sync_dup.actions_failed, 0);
    assert_eq!(
        mock.services
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        1
    );

    mock.shoebox_docs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(make_account_opening_doc(
            202,
            None,
            "クラウド証券_口座開設通知書.pdf",
            Some("PIN: 9876"),
            "2026-05-10T03:00:00Z",
        ));
    mock.service_fail_503.store(true, Ordering::SeqCst);
    let sync_fail = orch.sync_shoebox().await.expect("sync during 503");
    assert_eq!(sync_fail.actions_failed, 1);
    let fail_event_id = sync_fail.event_id.expect("event id");

    mock.service_fail_503.store(false, Ordering::SeqCst);
    let retried = orch
        .retry_event(fail_event_id)
        .await
        .expect("retry failed service_upsert");
    assert_eq!(retried.event.status, "succeeded");
    let services = mock
        .services
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(services.len(), 2);
    assert_eq!(services[1].1["name"], json!("クラウド証券"));
    assert_eq!(services[1].1["source"], json!("shoebox (書類 #202)"));
    assert!(!services[1].1.to_string().contains("9876"));
}
