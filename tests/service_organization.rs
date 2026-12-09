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
    gmail::{
        GmailFetchResult, GmailFetcher, GmailHeaderChunk, GmailHeaderScanSummary, RawImapHeader,
        RawImapMessage,
    },
    orchestrator::{
        FinancialAccountCandidatesResponse, Orchestrator, OrganizeServicesRequest,
        OrganizeServicesResponse,
    },
    service_catalog::{ServiceLedgerRecord, ServiceLedgerVaultItem, ServiceLedgerVaultLink},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc};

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
    shoebox_documents: Vec<Value>,
    patch_calls: usize,
    post_service_calls: usize,
    posted_service_payloads: Vec<Value>,
    confirm_link_calls: Vec<(i64, String)>,
    money_account_post_calls: usize,
    fail_patch_503: Arc<AtomicBool>,
    fail_link_503: Arc<AtomicBool>,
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
    if g.fail_link_503.load(Ordering::SeqCst) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "temporary 503"})),
        );
    }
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
            "/api/documents",
            get(|State(st): State<SharedState>| async move {
                Json(json!(lock_state(&st).shoebox_documents.clone()))
            }),
        )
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

#[tokio::test]
async fn organize_services_retry_recovers_failed_vault_link_action() {
    let fail_link = Arc::new(AtomicBool::new(true));
    let state = Arc::new(Mutex::new(MockLedgerState {
        services: vec![mk_service(
            32,
            "三菱UFJ eスマート証券",
            Some("https://kabu.com"),
            "securities",
            "Gmail (2026-05)",
        )],
        vault_items: vec![mk_vault_item(
            "c-kabu-cojp",
            "s20.kabu.co.jp",
            "https://s20.kabu.co.jp/members/",
        )],
        fail_link_503: Arc::clone(&fail_link),
        ..MockLedgerState::default()
    }));
    let sl_url = start_mock_downstream(Arc::clone(&state)).await;
    let orch = build_orchestrator(Some(sl_url), None);

    let failed_run = orch
        .organize_services(&OrganizeServicesRequest::default())
        .await
        .expect("organize returns structured result on per-item link failure");
    assert_eq!(
        (failed_run.failed, failed_run.vault_linked),
        (1, 0),
        "1 failed vault link expected"
    );
    let ev_id = failed_run.event_id.expect("audit event id");

    fail_link.store(false, Ordering::SeqCst);
    let retried = orch.retry_event(ev_id).await.expect("retry event");
    assert_eq!(
        retried.event.status, "succeeded",
        "retried vault link event must succeed"
    );
    assert_eq!(
        lock_state(&state).services[0].vault_links.len(),
        1,
        "retried vault link must confirm link on existing service"
    );
}

fn seed_production_regression_fixture() -> MockLedgerState {
    MockLedgerState {
        services: vec![
            mk_service(
                32,
                "三菱UFJ eスマート証券",
                Some("https://kabu.com"),
                "securities",
                "Gmail (2026-05)",
            ),
            mk_service(
                35,
                "三菱UFJニコス",
                Some("https://cr.mufg.jp"),
                "credit_card",
                "Gmail (2026-05)",
            ),
            mk_service(
                23,
                "セゾンカード",
                Some("https://saisoncard.co.jp"),
                "credit_card",
                "Gmail (2026-05)",
            ),
            mk_service(
                177,
                "シン・エナジー",
                Some("https://symenergy.co.jp"),
                "utility",
                "Gmail (2026-05)",
            ),
            mk_service(
                104,
                "au PAY マーケット (旧Wowma!)",
                Some("https://wowma.jp"),
                "payment",
                "Gmail (2026-05)",
            ),
            mk_service(
                127,
                "あみあみ",
                Some("https://amiami.com"),
                "other",
                "Gmail (2026-05)",
            ),
            mk_service(
                187,
                "Expedia.co.jp",
                Some("https://expedia.com"),
                "other",
                "Gmail (2026-05)",
            ),
            mk_service(
                226,
                "DEV Community",
                Some("https://dev.to"),
                "other",
                "Gmail (2026-05)",
            ),
        ],
        vault_items: vec![
            mk_vault_item(
                "c-kabu-cojp",
                "s20.kabu.co.jp",
                "https://s20.kabu.co.jp/members/",
            ),
            mk_vault_item(
                "c-dc-web",
                "bkweb.dccard.co.jp",
                "https://bkweb.dccard.co.jp/login",
            ),
            mk_vault_item("c-saison-id", "Saison ID", "https://www.saisonid.com/"),
            mk_vault_item("c-sym-net", "SymEnergy", "https://www.symenergy.net/mypage"),
            mk_vault_item("c-lan-router", "自宅ルーター", "http://192.168.1.1/admin"),
            mk_vault_item("c-lan-ten", "内部サーバ", "10.0.0.5:8080"),
            mk_vault_item("c-localhost", "Localhost App", "http://localhost:3000/"),
            ServiceLedgerVaultItem {
                cipher_id: "c-aws-key".to_owned(),
                name: "AWS_ACCESS_KEY_ID".to_owned(),
                uris: Vec::new(),
                url: String::new(),
            },
            ServiceLedgerVaultItem {
                cipher_id: "c-paypay-tok".to_owned(),
                name: "PAYPAY_API_TOKEN".to_owned(),
                uris: Vec::new(),
                url: String::new(),
            },
            ServiceLedgerVaultItem {
                cipher_id: "c-smbc-key".to_owned(),
                name: "SMBC_API_KEY".to_owned(),
                uris: vec!["https://smbc.co.jp".to_owned()],
                url: String::new(),
            },
        ],
        ..MockLedgerState::default()
    }
}

fn parse_mcp_json_response(raw: &str) -> Value {
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        return val;
    }
    for line in raw.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            let trimmed = data.trim();
            if !trimmed.is_empty()
                && let Ok(val) = serde_json::from_str::<Value>(trimmed)
            {
                return val;
            }
        }
    }
    panic!("failed to parse MCP response body: {raw}");
}

async fn call_mcp_services_organize(
    client: &reqwest::Client,
    mcp_url: &str,
    session_id: &str,
    req_id: u64,
    args: Value,
) -> OrganizeServicesResponse {
    let resp = client
        .post(mcp_url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-session-id", session_id)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "tools/call",
            "params": {
                "name": "services_organize",
                "arguments": args
            }
        }))
        .send()
        .await
        .expect("mcp tools/call services_organize");
    assert!(
        resp.status().is_success(),
        "MCP services_organize HTTP call must succeed: {}",
        resp.status()
    );
    let body_text = resp.text().await.expect("mcp response text");
    let rpc = parse_mcp_json_response(&body_text);
    let content_text = rpc["result"]["content"][0]["text"]
        .as_str()
        .expect("MCP tool text payload");
    serde_json::from_str(content_text).expect("parse OrganizeServicesResponse from MCP tool output")
}

async fn init_mcp_session(client: &reqwest::Client, mcp_url: &str) -> String {
    let init_resp = client
        .post(mcp_url)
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
        init_resp.status().is_success(),
        "MCP initialize must succeed"
    );
    let session_id = init_resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .expect("mcp-session-id header")
        .to_owned();

    let _ = client
        .post(mcp_url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-session-id", &session_id)
        .json(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }))
        .send()
        .await
        .expect("mcp initialized notification");
    session_id
}

fn assert_production_regression_state(state: &SharedState) {
    let g = lock_state(state);
    assert_eq!(
        g.post_service_calls, 0,
        "existing services, private IPs, and API tokens must produce 0 POST /api/services calls"
    );
    let mut links = g.confirm_link_calls.clone();
    links.sort();
    assert_eq!(
        links,
        vec![
            (23, "c-saison-id".to_owned()),
            (32, "c-kabu-cojp".to_owned()),
            (35, "c-dc-web".to_owned()),
            (177, "c-sym-net".to_owned()),
        ],
        "all 4 cross-domain vault items must confirm links on their existing service IDs"
    );
    let wowma = g
        .services
        .iter()
        .find(|s| s.id == 104)
        .expect("au PAY market record");
    assert_eq!(
        wowma.category, "shopping",
        "au PAY マーケット must be fixed from payment to shopping"
    );
}

#[tokio::test]
async fn organize_services_cross_domain_links_prefix_fix_and_filters_over_http_and_mcp() {
    let state = Arc::new(Mutex::new(seed_production_regression_fixture()));
    let base_url = start_mock_downstream(Arc::clone(&state)).await;
    let orch = build_orchestrator(Some(base_url), None);

    let api_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind api listener");
    let api_addr = api_listener.local_addr().expect("api addr");
    let app = home_butler::app(&orch);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(api_listener, app).await;
    });
    let client = reqwest::Client::new();
    let mcp_url = format!("http://{api_addr}/mcp");
    let session_id = init_mcp_session(&client, &mcp_url).await;

    let mcp_dry = call_mcp_services_organize(
        &client,
        &mcp_url,
        &session_id,
        2,
        json!({ "dry_run": true }),
    )
    .await;
    assert!(mcp_dry.dry_run, "MCP dry_run must be true");
    assert_eq!(
        (
            mcp_dry.planned_reclassifications.len(),
            mcp_dry.planned_vault_links.len(),
            mcp_dry.planned_backfills.len()
        ),
        (4, 4, 0),
        "expected 4 reclassifications, 4 cross-domain vault links, and 0 duplicate/private/token backfills"
    );
    assert_eq!(
        {
            let g = lock_state(&state);
            g.patch_calls + g.post_service_calls + g.confirm_link_calls.len()
        },
        0,
        "dry_run must perform zero mutations"
    );

    let run1: OrganizeServicesResponse = client
        .post(format!("http://{api_addr}/api/services/organize"))
        .send()
        .await
        .expect("organize run1")
        .json()
        .await
        .expect("organize run1 json");
    assert_eq!(
        (
            run1.reclassified,
            run1.vault_linked,
            run1.vault_registered,
            run1.failed
        ),
        (4, 4, 0, 0),
        "run1 must reclassify 4 records, confirm 4 cross-domain links, and create 0 duplicates"
    );
    assert_production_regression_state(&state);

    let mcp_run2 = call_mcp_services_organize(&client, &mcp_url, &session_id, 3, json!({})).await;
    assert_eq!(
        (
            mcp_run2.reclassified,
            mcp_run2.vault_linked,
            mcp_run2.vault_registered,
            mcp_run2.vault_skipped_duplicate
        ),
        (0, 0, 0, 0),
        "second run must be strictly idempotent"
    );
    {
        let g = lock_state(&state);
        assert_eq!(
            (
                g.patch_calls,
                g.post_service_calls,
                g.confirm_link_calls.len()
            ),
            (4, 0, 4),
            "no extra writes allowed on idempotent rerun"
        );
    }

    handle.abort();
}

struct StubGmailFetcher {
    messages: Vec<RawImapMessage>,
}

impl GmailFetcher for StubGmailFetcher {
    fn fetch_since<'a>(
        &'a self,
        mailbox: &'a str,
        _last_uidvalidity: Option<u32>,
        _last_uid: u32,
    ) -> BoxFuture<'a, Result<GmailFetchResult, String>> {
        let mailbox = mailbox.to_owned();
        let messages = self.messages.clone();
        Box::pin(async move {
            Ok(GmailFetchResult {
                mailbox,
                uidvalidity: 1,
                messages,
            })
        })
    }

    fn stream_headers_since<'a>(
        &'a self,
        mailbox: &'a str,
        _last_uidvalidity: Option<u32>,
        _last_uid: u32,
        _chunk_size: usize,
        tx: mpsc::Sender<GmailHeaderChunk>,
    ) -> BoxFuture<'a, Result<GmailHeaderScanSummary, String>> {
        let mailbox = mailbox.to_owned();
        let headers: Vec<RawImapHeader> = self
            .messages
            .iter()
            .map(|m| RawImapHeader {
                uid: m.uid,
                raw_headers: m.raw_rfc822.clone(),
            })
            .collect();
        Box::pin(async move {
            let max_uid = headers.iter().map(|m| m.uid).max().unwrap_or(0);
            let total_uids = headers.len();
            let _ = tx
                .send(GmailHeaderChunk {
                    mailbox: mailbox.clone(),
                    uidvalidity: 1,
                    headers,
                    max_uid,
                    is_last_chunk: true,
                })
                .await;
            Ok(GmailHeaderScanSummary {
                mailbox,
                uidvalidity: 1,
                total_uids,
                chunks_sent: 1,
            })
        })
    }
}

fn seed_gmail_and_shoebox_fixture() -> (MockLedgerState, Vec<RawImapMessage>) {
    let state = MockLedgerState {
        vault_items: vec![
            mk_vault_item(
                "c-kabu-cojp",
                "s20.kabu.co.jp",
                "https://s20.kabu.co.jp/members/",
            ),
            mk_vault_item(
                "c-dc-web",
                "bkweb.dccard.co.jp",
                "https://bkweb.dccard.co.jp/login",
            ),
            mk_vault_item("c-sym-net", "SymEnergy", "https://www.symenergy.net/mypage"),
        ],
        shoebox_documents: vec![
            json!({
                "id": 701,
                "display_name": "シン・エナジー口座開設のご案内.pdf",
                "issuer": "シン・エナジー",
                "doc_type": "account_opening",
                "payment_status": "paid",
                "created_at": "2026-05-10T09:00:00Z",
                "updated_at": "2026-05-10T09:00:00Z"
            }),
            json!({
                "id": 702,
                "display_name": "au PAY マーケット会員登録完了.pdf",
                "issuer": "au PAY マーケット (旧Wowma!)",
                "doc_type": "account_opening",
                "payment_status": "paid",
                "created_at": "2026-05-10T09:05:00Z",
                "updated_at": "2026-05-10T09:05:00Z"
            }),
        ],
        ..MockLedgerState::default()
    };

    let messages = vec![
        RawImapMessage {
            uid: 10,
            raw_rfc822: concat!(
                "From: =?UTF-8?B?5LiJ6I+xVUZKIGXjgrnjg57jg7zjg4jopLzliLg=?= <info@kabu.com>\r\n",
                "Subject: =?UTF-8?B?5Y+j5bqn6ZaL6Kit5a6M5LqG44Gu44GU5qGI5YaF?=\r\n",
                "Message-ID: <kabu-reg-1@kabu.com>\r\n",
                "Date: Sun, 10 May 2026 08:00:00 +0000\r\n",
                "Content-Type: text/plain; charset=UTF-8\r\n",
                "\r\n",
                "口座開設完了のお知らせ\r\n"
            )
            .as_bytes()
            .to_vec(),
        },
        RawImapMessage {
            uid: 11,
            raw_rfc822: concat!(
                "From: au PAY Market <info@wowma.jp>\r\n",
                "Subject: =?UTF-8?B?5Lya5ZOh55m76Yyy5a6M5LqG44Gu44GK55+l44KJ44Gb?=\r\n",
                "Message-ID: <wowma-reg-1@wowma.jp>\r\n",
                "Date: Sun, 10 May 2026 08:05:00 +0000\r\n",
                "Content-Type: text/plain; charset=UTF-8\r\n",
                "\r\n",
                "会員登録完了のお知らせ\r\n"
            )
            .as_bytes()
            .to_vec(),
        },
        RawImapMessage {
            uid: 12,
            raw_rfc822: concat!(
                "From: MUFG NICOS <info@cr.mufg.jp>\r\n",
                "Subject: =?UTF-8?B?5Lya5ZOh55m76Yyy5a6M5LqG44Gu44GK55+l44KJ44Gb?=\r\n",
                "Message-ID: <nicos-reg-1@cr.mufg.jp>\r\n",
                "Date: Sun, 10 May 2026 08:10:00 +0000\r\n",
                "Content-Type: text/plain; charset=UTF-8\r\n",
                "\r\n",
                "会員登録完了のお知らせ。ご利用開始ありがとうございます。\r\n"
            )
            .as_bytes()
            .to_vec(),
        },
    ];
    (state, messages)
}

#[tokio::test]
async fn gmail_and_shoebox_auto_registration_apply_catalog_and_cross_domain_vault_links() {
    let (fixture, messages) = seed_gmail_and_shoebox_fixture();
    let state = Arc::new(Mutex::new(fixture));
    let base_url = start_mock_downstream(Arc::clone(&state)).await;

    let store = Arc::new(Store::open_in_memory().expect("in-memory db"));
    let cfg = Config {
        service_ledger_url: Some(base_url.clone()),
        shoebox_url: Some(base_url),
        gmail_user: Some("test@example.com".to_owned()),
        gmail_app_password: Some("app-pass".to_owned()),
        ..Config::default()
    };
    let fixed_now = parse_timestamp_or_date("2026-05-10T10:00:00Z").expect("valid timestamp");
    let orch = Orchestrator::with_clock(
        store,
        cfg,
        Arc::new(NoopQuotes),
        Arc::new(move || fixed_now),
    )
    .expect("orchestrator")
    .with_gmail_fetcher(Arc::new(StubGmailFetcher { messages }));

    let gmail_audit_res = orch
        .sync_gmail_services()
        .await
        .expect("sync_gmail_services");
    assert_eq!(
        gmail_audit_res.registered, 3,
        "Gmail audit must register kabu.com, wowma.jp, and cr.mufg.jp"
    );

    let gmail_sync_res = orch.sync_gmail().await.expect("sync_gmail");
    assert_eq!(
        gmail_sync_res.failed, 0,
        "sync_gmail must succeed with 0 failures"
    );

    let shoebox_res = orch.sync_shoebox().await.expect("sync_shoebox");
    assert_eq!(
        (shoebox_res.actions_succeeded, shoebox_res.actions_failed),
        (2, 0),
        "Shoebox sync must succeed for both account_opening documents"
    );

    let g = lock_state(&state);
    let kabu = g
        .services
        .iter()
        .find(|s| s.website_url.as_deref() == Some("https://kabu.com"))
        .expect("kabu.com service registered from Gmail");
    assert_eq!(
        kabu.category, "securities",
        "kabu.com must classify as securities"
    );
    assert!(
        kabu.vault_links
            .iter()
            .any(|l| l.cipher_id == "c-kabu-cojp"),
        "Gmail auto-registration must auto-confirm cross-domain s20.kabu.co.jp vault link"
    );

    let nicos = g
        .services
        .iter()
        .find(|s| s.name == "三菱UFJニコス")
        .expect("三菱UFJニコス service registered from Gmail");
    assert_eq!(
        nicos.category, "credit_card",
        "三菱UFJニコス must classify as credit_card"
    );
    assert!(
        nicos.vault_links.iter().any(|l| l.cipher_id == "c-dc-web"),
        "Gmail auto-registration must auto-confirm cross-domain bkweb.dccard.co.jp vault link"
    );

    let sym = g
        .services
        .iter()
        .find(|s| s.name == "シン・エナジー")
        .expect("symenergy service registered from Shoebox");
    assert_eq!(
        sym.category, "utility",
        "シン・エナジー must classify as utility"
    );
    assert!(
        sym.vault_links.iter().any(|l| l.cipher_id == "c-sym-net"),
        "Shoebox auto-registration without website_url must auto-confirm cross-domain symenergy.net vault link"
    );

    let wowma_svcs: Vec<&ServiceLedgerRecord> = g
        .services
        .iter()
        .filter(|s| {
            s.name.contains("au PAY") || s.website_url.as_deref() == Some("https://wowma.jp")
        })
        .collect();
    assert!(
        !wowma_svcs.is_empty() && wowma_svcs.iter().all(|s| s.category == "shopping"),
        "Gmail and Shoebox au PAY マーケット registrations must classify as shopping, not payment: {wowma_svcs:?}"
    );
}
