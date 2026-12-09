use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, patch, put},
};
use home_butler::{
    clients::{BoxFuture, MarketQuote, MarketQuoteProvider},
    config::Config,
    db::Store,
    domain::parse_timestamp_or_date,
    orchestrator::{
        FinancialAccountCandidatesResponse, Orchestrator, OrganizeServicesRequest,
        OrganizeServicesResponse,
    },
    service_catalog::{ServiceLedgerRecord, ServiceLedgerVaultItem, ServiceLedgerVaultLink},
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

struct NoopQuotes;
impl MarketQuoteProvider for NoopQuotes {
    fn fetch_quote<'a>(
        &'a self,
        symbol: &'a str,
        _asset_kind: &'a str,
        currency: &'a str,
    ) -> BoxFuture<'a, Result<MarketQuote, String>> {
        let sym = symbol.to_owned();
        let cur = currency.to_owned();
        Box::pin(async move {
            Ok(MarketQuote {
                symbol: sym,
                price: 100.0,
                currency: cur,
                fx_rate_jpy: 1.0,
                as_of: "2026-05-10T00:00:00Z".to_owned(),
            })
        })
    }
}

#[derive(Default)]
struct MockLedgerState {
    services: Vec<ServiceLedgerRecord>,
    vault_items: Vec<ServiceLedgerVaultItem>,
    money_accounts: Vec<Value>,
    patch_calls: usize,
    post_service_calls: usize,
    posted_service_payloads: Vec<Value>,
    confirm_link_calls: Vec<(i64, String)>,
    money_account_post_calls: usize,
    fail_patch_503: Arc<AtomicBool>,
}

type SharedState = Arc<Mutex<MockLedgerState>>;

fn lock_state(state: &SharedState) -> std::sync::MutexGuard<'_, MockLedgerState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn mk_service(
    id: i64,
    name: &str,
    website_url: Option<&str>,
    category: &str,
    source: &str,
) -> ServiceLedgerRecord {
    ServiceLedgerRecord {
        id,
        name: name.to_owned(),
        website_url: website_url.map(str::to_owned),
        address_change_url: None,
        change_method: "unknown".to_owned(),
        address_status: "unknown".to_owned(),
        category: category.to_owned(),
        source: source.to_owned(),
        note: String::new(),
        vault_links: Vec::new(),
    }
}

fn mk_vault_item(cipher_id: &str, name: &str, uri: &str) -> ServiceLedgerVaultItem {
    ServiceLedgerVaultItem {
        cipher_id: cipher_id.to_owned(),
        name: name.to_owned(),
        uris: vec![uri.to_owned()],
        url: String::new(),
    }
}

async fn handle_list_services(State(st): State<SharedState>) -> Json<Value> {
    let services = lock_state(&st).services.clone();
    Json(json!({
        "services": services,
        "counts": {},
        "category_counts": {},
    }))
}

async fn handle_create_service(
    State(st): State<SharedState>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut g = lock_state(&st);
    g.post_service_calls += 1;
    g.posted_service_payloads.push(body.clone());
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let website_url = body
        .get("website_url")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let category = body
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("other")
        .to_owned();
    let source = body
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("test")
        .to_owned();

    if let Some(existing) = g
        .services
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(&name))
    {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "duplicate",
                "code": "duplicate",
                "existing_id": existing.id,
            })),
        );
    }

    let next_id = g.services.iter().map(|s| s.id).max().unwrap_or(0) + 1;
    let created = ServiceLedgerRecord {
        id: next_id,
        name,
        website_url,
        address_change_url: None,
        change_method: "unknown".to_owned(),
        address_status: "unknown".to_owned(),
        category,
        source,
        note: String::new(),
        vault_links: Vec::new(),
    };
    g.services.push(created.clone());
    (StatusCode::CREATED, Json(json!(created)))
}

async fn handle_patch_service(
    State(st): State<SharedState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut g = lock_state(&st);
    g.patch_calls += 1;
    if g.fail_patch_503.load(Ordering::SeqCst) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "temporary 503"})),
        );
    }
    let Some(svc) = g.services.iter_mut().find(|s| s.id == id) else {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "not found"})));
    };
    if let Some(cat) = body.get("category").and_then(Value::as_str) {
        cat.clone_into(&mut svc.category);
    }
    (StatusCode::OK, Json(json!(svc.clone())))
}

async fn handle_list_vault_items(State(st): State<SharedState>) -> Json<Value> {
    let items = lock_state(&st).vault_items.clone();
    Json(json!({ "items": items }))
}

async fn handle_confirm_vault_link(
    State(st): State<SharedState>,
    Path((service_id, cipher_id)): Path<(i64, String)>,
) -> (StatusCode, Json<Value>) {
    let mut g = lock_state(&st);
    g.confirm_link_calls.push((service_id, cipher_id.clone()));
    let vault_item = g
        .vault_items
        .iter()
        .find(|v| v.cipher_id == cipher_id)
        .cloned();
    let Some(svc) = g.services.iter_mut().find(|s| s.id == service_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "not found"})));
    };
    if !svc.vault_links.iter().any(|l| l.cipher_id == cipher_id) {
        svc.vault_links.push(ServiceLedgerVaultLink {
            cipher_id,
            name: vault_item
                .as_ref()
                .map_or_else(String::new, |v| v.name.clone()),
            uris: vault_item
                .as_ref()
                .map_or_else(Vec::new, |v| v.uris.clone()),
            status: "confirmed".to_owned(),
            source: "manual".to_owned(),
            url: String::new(),
        });
    }
    (StatusCode::OK, Json(json!(svc.clone())))
}

async fn start_mock_downstream(state: SharedState) -> String {
    let router = Router::new()
        .route(
            "/api/health",
            get(|| async { Json(json!({"status": "ok"})) }),
        )
        .route(
            "/api/services",
            get(handle_list_services).post(handle_create_service),
        )
        .route("/api/services/{id}", patch(handle_patch_service))
        .route(
            "/api/services/{id}/vault-links/{cipher_id}",
            put(handle_confirm_vault_link),
        )
        .route("/api/vaultwarden/items", get(handle_list_vault_items))
        .route(
            "/api/accounts",
            get(|State(st): State<SharedState>| async move {
                Json(json!(lock_state(&st).money_accounts.clone()))
            })
            .post(|State(st): State<SharedState>| async move {
                lock_state(&st).money_account_post_calls += 1;
                (StatusCode::CREATED, Json(json!({"id": 999})))
            }),
        )
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock downstream");
    let addr = listener.local_addr().expect("mock downstream addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

fn build_orchestrator(
    service_ledger_url: Option<String>,
    money_ledger_url: Option<String>,
) -> Orchestrator {
    let store = Arc::new(Store::open_in_memory().expect("in-memory db"));
    let cfg = Config {
        service_ledger_url,
        money_ledger_url,
        ..Config::default()
    };
    let fixed_now = parse_timestamp_or_date("2026-05-10T10:00:00Z").expect("valid timestamp");
    Orchestrator::with_clock(
        store,
        cfg,
        Arc::new(NoopQuotes),
        Arc::new(move || fixed_now),
    )
    .expect("orchestrator")
}

fn seed_organize_fixture() -> MockLedgerState {
    let mut sbi = mk_service(
        6,
        "SBI証券",
        Some("https://sbisec.co.jp"),
        "securities",
        "Gmail (2026-05)",
    );
    sbi.vault_links.push(ServiceLedgerVaultLink {
        cipher_id: "c-sbi".to_owned(),
        name: "SBI証券".to_owned(),
        uris: vec!["https://sbisec.co.jp".to_owned()],
        status: "confirmed".to_owned(),
        source: "auto".to_owned(),
        url: String::new(),
    });

    MockLedgerState {
        services: vec![
            mk_service(
                1,
                "auじぶん銀行",
                Some("https://jibunbank.co.jp"),
                "other",
                "Gmail (2026-05)",
            ),
            mk_service(
                2,
                "東京電力",
                Some("https://tepco.co.jp"),
                "other",
                "Gmail (2026-05)",
            ),
            mk_service(
                3,
                "GitHub",
                Some("https://github.com"),
                "other",
                "Gmail (2026-05)",
            ),
            mk_service(
                4,
                "地元ベーカリー",
                Some("https://local-bakery.example"),
                "other",
                "Gmail (2026-05)",
            ),
            mk_service(
                5,
                "三井住友カード",
                Some("https://vpass.ne.jp"),
                "credit_card",
                "Gmail (2026-05)",
            ),
            sbi,
        ],
        vault_items: vec![
            mk_vault_item("c-sbi", "SBI証券", "https://sbisec.co.jp/login"),
            mk_vault_item(
                "c-aeon",
                "イオン銀行",
                "https://www.aeonbank.co.jp/login?pw=SECRET_LEAK",
            ),
            mk_vault_item("c-kabu", "auカブコム証券", "https://kabu.com/default.aspx"),
            mk_vault_item("c-marusan", "丸三証券", "https://www.03trade.com/"),
            mk_vault_item("c-dc", "DCカード", "https://www.dccard.co.jp/"),
            mk_vault_item("c-sym", "シン・エナジー", "https://mypage.symenergy.co.jp/"),
            mk_vault_item("c-etc", "ETCマイレージ", "https://www.smile-etc.jp/"),
            mk_vault_item("c-router", "自宅ルーター", "http://192.168.1.1/"),
            mk_vault_item("c-misc", "雑多フォーラム", "https://random-forum.example/"),
        ],
        money_accounts: vec![
            json!({"id": 10, "name": "生活費口座", "kind": "bank", "institution": "auじぶん銀行"}),
            json!({"id": 11, "name": "SBI証券口座", "kind": "securities", "institution": "SBI証券"}),
            json!({"id": 12, "name": "三井住友カード (NL)", "kind": "credit_card", "institution": "三井住友カード"}),
        ],
        ..MockLedgerState::default()
    }
}

fn assert_organized_state(state: &SharedState) {
    let g = lock_state(state);
    assert_eq!(g.patch_calls, 3, "3 PATCH requests issued");
    assert_eq!(g.post_service_calls, 6, "6 POST service requests issued");
    assert_eq!(
        g.confirm_link_calls.len(),
        6,
        "all 6 newly backfilled services must confirm vault links"
    );
    let serialized =
        serde_json::to_string(&g.posted_service_payloads).expect("serialize posted payloads");
    assert!(
        !serialized.contains("SECRET_LEAK"),
        "query string secrets must never leak into service-ledger POST payloads"
    );
    let aeon = g
        .services
        .iter()
        .find(|s| s.name == "イオン銀行")
        .expect("aeon bank registered");
    assert_eq!(aeon.category, "bank", "aeon bank category must be bank");
    assert_eq!(
        aeon.website_url.as_deref(),
        Some("https://www.aeonbank.co.jp"),
        "aeon bank URL must be stripped to origin"
    );
    assert_eq!(
        aeon.vault_links.len(),
        1,
        "aeon bank vault link must be confirmed"
    );
}

fn assert_financial_candidates_response(
    cand_resp: &FinancialAccountCandidatesResponse,
    state: &SharedState,
) {
    assert!(
        cand_resp.service_ledger_enabled && cand_resp.money_ledger_enabled,
        "both ledgers enabled"
    );
    assert_eq!(
        (
            cand_resp.total_financial_services,
            cand_resp.matched_accounts,
            cand_resp.unregistered_count
        ),
        (7, 3, 4),
        "candidate summary counts"
    );
    let cand_names: Vec<(&str, &str)> = cand_resp
        .candidates
        .iter()
        .map(|c| (c.service_name.as_str(), c.suggested_account_kind.as_str()))
        .collect();
    assert_eq!(
        cand_names,
        vec![
            ("イオン銀行", "bank"),
            ("auカブコム証券", "securities"),
            ("丸三証券", "securities"),
            ("DCカード", "credit_card"),
        ],
        "expected unregistered candidates sorted by kind then name"
    );
    assert_eq!(
        lock_state(state).money_account_post_calls,
        0,
        "financial account candidates endpoint must be strictly read-only"
    );
}

#[tokio::test]
async fn organize_services_dry_run_execute_idempotent_and_financial_candidates_over_http() {
    let state = Arc::new(Mutex::new(seed_organize_fixture()));
    let base_url = start_mock_downstream(Arc::clone(&state)).await;
    let orch = build_orchestrator(Some(base_url.clone()), Some(base_url));

    let api_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind api listener");
    let api_addr = api_listener.local_addr().expect("api addr");
    let app = home_butler::app(&orch);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(api_listener, app).await;
    });
    let client = reqwest::Client::new();

    let dry_resp: OrganizeServicesResponse = client
        .post(format!("http://{api_addr}/api/services/organize"))
        .json(&json!({"dry_run": true}))
        .send()
        .await
        .expect("dry_run post")
        .json()
        .await
        .expect("dry_run json");
    assert!(
        dry_resp.service_ledger_enabled && dry_resp.dry_run,
        "dry_run must be enabled"
    );
    assert_eq!(
        (
            dry_resp.planned_reclassifications.len(),
            dry_resp.planned_backfills.len()
        ),
        (3, 6),
        "expected 3 reclassifications and 6 vault backfills"
    );
    {
        let g = lock_state(&state);
        assert_eq!(
            g.patch_calls + g.post_service_calls,
            0,
            "dry_run must not mutate service-ledger"
        );
    }

    let run1: OrganizeServicesResponse = client
        .post(format!("http://{api_addr}/api/services/organize"))
        .send()
        .await
        .expect("organize run1")
        .json()
        .await
        .expect("organize run1 json");
    assert!(
        run1.service_ledger_enabled && !run1.dry_run && run1.event_id.is_some(),
        "real run succeeds with audit event"
    );
    assert_eq!(
        (run1.reclassified, run1.vault_registered, run1.failed),
        (3, 6, 0),
        "run1 counts"
    );
    assert_organized_state(&state);

    let run2: OrganizeServicesResponse = client
        .post(format!("http://{api_addr}/api/services/organize"))
        .send()
        .await
        .expect("organize run2")
        .json()
        .await
        .expect("organize run2 json");
    assert_eq!(
        (
            run2.reclassified,
            run2.vault_registered,
            run2.vault_skipped_duplicate
        ),
        (0, 0, 0),
        "second run must be idempotent"
    );
    {
        let g = lock_state(&state);
        assert_eq!(
            (g.patch_calls, g.post_service_calls),
            (3, 6),
            "no extra writes on rerun"
        );
    }

    let cand_resp: FinancialAccountCandidatesResponse = client
        .get(format!(
            "http://{api_addr}/api/services/financial-account-candidates"
        ))
        .send()
        .await
        .expect("get financial candidates")
        .json()
        .await
        .expect("financial candidates json");
    assert_financial_candidates_response(&cand_resp, &state);

    handle.abort();
}

#[tokio::test]
async fn organize_and_financial_candidates_degrade_gracefully_when_unconfigured() {
    let orch_none = build_orchestrator(None, None);
    let org = orch_none
        .organize_services(&OrganizeServicesRequest::default())
        .await
        .expect("must not fail when service-ledger is unconfigured");
    assert!(
        !org.service_ledger_enabled,
        "service_ledger_enabled must be false"
    );
    assert_eq!(
        (org.reclassified, org.vault_registered),
        (0, 0),
        "0 writes when disabled"
    );

    let cands = orch_none
        .list_financial_account_candidates()
        .await
        .expect("must not fail when both ledgers are unconfigured");
    assert!(
        !cands.service_ledger_enabled && !cands.money_ledger_enabled,
        "both disabled flags false"
    );
    assert!(
        cands.candidates.is_empty(),
        "candidates must be empty when service-ledger is disabled"
    );

    let state = Arc::new(Mutex::new(MockLedgerState {
        services: vec![
            mk_service(
                1,
                "イオン銀行",
                Some("https://aeonbank.co.jp"),
                "bank",
                "Vaultwarden",
            ),
            mk_service(
                2,
                "東京電力",
                Some("https://tepco.co.jp"),
                "utility",
                "Gmail (2026-05)",
            ),
        ],
        ..MockLedgerState::default()
    }));
    let sl_url = start_mock_downstream(state).await;
    let orch_sl_only = build_orchestrator(Some(sl_url), None);
    let cands_sl = orch_sl_only
        .list_financial_account_candidates()
        .await
        .expect("must not fail when money-ledger is unconfigured");
    assert!(
        cands_sl.service_ledger_enabled && !cands_sl.money_ledger_enabled,
        "service_ledger enabled, money_ledger disabled"
    );
    assert_eq!(
        (
            cands_sl.total_financial_services,
            cands_sl.unregistered_count
        ),
        (1, 1),
        "1 unregistered financial candidate expected"
    );
    assert_eq!(
        cands_sl.candidates[0].service_name, "イオン銀行",
        "aeon bank should appear as candidate"
    );
}

#[tokio::test]
async fn organize_services_retry_recovers_failed_reclassify_action() {
    let fail_patch = Arc::new(AtomicBool::new(true));
    let state = Arc::new(Mutex::new(MockLedgerState {
        services: vec![mk_service(
            1,
            "auじぶん銀行",
            Some("https://jibunbank.co.jp"),
            "other",
            "Gmail (2026-05)",
        )],
        fail_patch_503: Arc::clone(&fail_patch),
        ..MockLedgerState::default()
    }));
    let sl_url = start_mock_downstream(Arc::clone(&state)).await;
    let orch = build_orchestrator(Some(sl_url), None);

    let failed_run = orch
        .organize_services(&OrganizeServicesRequest::default())
        .await
        .expect("organize returns structured result on per-item failure");
    assert_eq!(
        (failed_run.failed, failed_run.reclassified),
        (1, 0),
        "1 failed reclassify expected"
    );
    let ev_id = failed_run.event_id.expect("audit event id");

    fail_patch.store(false, Ordering::SeqCst);
    let retried = orch.retry_event(ev_id).await.expect("retry event");
    assert_eq!(
        retried.event.status, "succeeded",
        "retried event must succeed"
    );
    assert_eq!(
        lock_state(&state).services[0].category,
        "bank",
        "retried reclassify must update category to bank"
    );
}
