//! Integration tests for Google Calendar API v3 integration, 1-week-ahead `ToDo` promotion,
//! `todo-list` `remind_at` one-time notifications, morning briefing, SSE `GET /api/events`,
//! and transient failure retry recovery.
#![allow(clippy::unwrap_used)]

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use aws_lc_rs::{
    encoding::{AsDer as _, Pkcs8V1Der},
    rsa::{KeySize, PrivateDecryptingKey},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, patch, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use home_butler::{
    clients::{BoxFuture, MarketQuote, MarketQuoteProvider},
    config::Config,
    db::Store,
    orchestrator::Orchestrator,
};
use serde::Deserialize;
use serde_json::{Value, json};
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};
use tokio::net::TcpListener;

struct DummyQuotes;
impl MarketQuoteProvider for DummyQuotes {
    fn fetch_quote<'a>(
        &'a self,
        symbol: &'a str,
        _asset_kind: &'a str,
        currency: &'a str,
    ) -> BoxFuture<'a, Result<MarketQuote, String>> {
        Box::pin(async move {
            Ok(MarketQuote {
                symbol: symbol.to_owned(),
                price: 100.0,
                currency: currency.to_owned(),
                fx_rate_jpy: 1.0,
                as_of: "2026-06-01T00:00:00Z".to_owned(),
            })
        })
    }
}

fn generate_test_service_account_json(token_uri: &str) -> String {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048).expect("generate rsa key");
    let der: Pkcs8V1Der<'_> = key.as_der().expect("export pkcs8");
    let b64 = BASE64_STANDARD.encode(der.as_ref());
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n");
    json!({
        "client_email": "home-butler-test@example.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": token_uri,
    })
    .to_string()
}

#[derive(Default)]
struct MockGoogleState {
    token_requests: AtomicUsize,
    fail_calendar: AtomicBool,
    events: Mutex<Vec<Value>>,
    next_id: AtomicUsize,
}

#[derive(Deserialize, Default)]
struct CalListQuery {
    #[serde(rename = "privateExtendedProperty")]
    private_extended_property: Option<String>,
    #[serde(rename = "timeMin")]
    time_min: Option<String>,
    #[serde(rename = "timeMax")]
    time_max: Option<String>,
}

async fn mock_google_token(State(st): State<Arc<MockGoogleState>>, body: String) -> Json<Value> {
    assert!(
        body.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer"),
        "OAuth token request must use jwt-bearer grant_type: {body}"
    );
    assert!(
        body.contains("assertion="),
        "OAuth token request must include JWT assertion"
    );
    st.token_requests.fetch_add(1, Ordering::SeqCst);
    Json(json!({
        "access_token": "mock-google-access-token",
        "expires_in": 3600,
        "token_type": "Bearer",
    }))
}

async fn mock_google_list_events(
    State(st): State<Arc<MockGoogleState>>,
    Query(q): Query<CalListQuery>,
) -> axum::response::Response {
    if st.fail_calendar.load(Ordering::SeqCst) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "calendar temporarily down"})),
        )
            .into_response();
    }
    let events = st.events.lock().unwrap().clone();
    let filtered: Vec<Value> = events
        .into_iter()
        .filter(|ev| {
            if let Some(ref prop) = q.private_extended_property
                && let Some((k, v)) = prop.split_once('=')
            {
                return ev
                    .pointer(&format!("/extendedProperties/private/{k}"))
                    .and_then(Value::as_str)
                    == Some(v);
            }
            if let (Some(tmin), Some(tmax)) = (&q.time_min, &q.time_max)
                && let Some(date) = ev.pointer("/start/date").and_then(Value::as_str)
            {
                let min_d = &tmin[..10.min(tmin.len())];
                let max_d = &tmax[..10.min(tmax.len())];
                return date >= min_d && date < max_d;
            }
            true
        })
        .collect();
    (StatusCode::OK, Json(json!({ "items": filtered }))).into_response()
}

async fn mock_google_create_event(
    State(st): State<Arc<MockGoogleState>>,
    Json(mut body): Json<Value>,
) -> axum::response::Response {
    if st.fail_calendar.load(Ordering::SeqCst) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "calendar temporarily down"})),
        )
            .into_response();
    }
    let id = format!("gcal-evt-{}", st.next_id.fetch_add(1, Ordering::SeqCst) + 1);
    body["id"] = json!(id);
    body["status"] = json!("confirmed");
    body["htmlLink"] = json!(format!("https://calendar.google.com/event?eid={id}"));
    st.events.lock().unwrap().push(body.clone());
    (StatusCode::OK, Json(body)).into_response()
}

async fn mock_google_patch_event(
    State(st): State<Arc<MockGoogleState>>,
    Path((_cal_id, event_id)): Path<(String, String)>,
    Json(mut body): Json<Value>,
) -> axum::response::Response {
    if st.fail_calendar.load(Ordering::SeqCst) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "calendar temporarily down"})),
        )
            .into_response();
    }
    let mut list = st.events.lock().unwrap();
    body["id"] = json!(event_id);
    body["status"] = json!("confirmed");
    if let Some(slot) = list
        .iter_mut()
        .find(|e| e["id"].as_str() == Some(event_id.as_str()))
    {
        *slot = body.clone();
    }
    (StatusCode::OK, Json(body)).into_response()
}

async fn spawn_mock_google(state: Arc<MockGoogleState>) -> String {
    let app = Router::new()
        .route("/token", post(mock_google_token))
        .route(
            "/calendar/v3/calendars/{cal_id}/events",
            get(mock_google_list_events).post(mock_google_create_event),
        )
        .route(
            "/calendar/v3/calendars/{cal_id}/events/{event_id}",
            patch(mock_google_patch_event),
        )
        .with_state(state);
    spawn_router(app).await
}

#[derive(Default)]
struct MockTodoState {
    todos: Mutex<Vec<Value>>,
    next_id: AtomicUsize,
}

#[derive(Deserialize, Default)]
struct TodoQuery {
    done: Option<bool>,
    external_key: Option<String>,
}

async fn mock_todo_list_get(
    State(st): State<Arc<MockTodoState>>,
    Query(q): Query<TodoQuery>,
) -> Json<Vec<Value>> {
    let list = st.todos.lock().unwrap().clone();
    let filtered = list
        .into_iter()
        .filter(|t| {
            if let Some(done_filter) = q.done {
                let is_done = t.get("done_at").is_some_and(|v| !v.is_null());
                if is_done != done_filter {
                    return false;
                }
            }
            if let Some(ref key) = q.external_key
                && t.get("external_key").and_then(Value::as_str) != Some(key.as_str())
            {
                return false;
            }
            true
        })
        .collect();
    Json(filtered)
}

async fn mock_todo_list_post(
    State(st): State<Arc<MockTodoState>>,
    Json(mut body): Json<Value>,
) -> Json<Value> {
    let mut list = st.todos.lock().unwrap();
    if let Some(ext) = body.get("external_key").and_then(Value::as_str)
        && let Some(existing) = list
            .iter_mut()
            .find(|t| t.get("external_key").and_then(Value::as_str) == Some(ext))
    {
        for field in ["title", "due", "url", "body"] {
            if let Some(val) = body.get(field) {
                existing[field] = val.clone();
            }
        }
        return Json(existing.clone());
    }
    let id = format!("todo-{}", st.next_id.fetch_add(1, Ordering::SeqCst) + 1);
    body["id"] = json!(id);
    if body.get("done_at").is_none() {
        body["done_at"] = Value::Null;
    }
    if body.get("body").is_none() {
        body["body"] = json!("");
    }
    list.push(body.clone());
    Json(body)
}

async fn spawn_mock_todo_list(state: Arc<MockTodoState>) -> String {
    let app = Router::new()
        .route(
            "/api/todos",
            get(mock_todo_list_get).post(mock_todo_list_post),
        )
        .with_state(state);
    spawn_router(app).await
}

async fn spawn_mock_shoebox(docs: Arc<Mutex<Vec<Value>>>) -> String {
    let app = Router::new()
        .route(
            "/api/documents",
            get(|State(st): State<Arc<Mutex<Vec<Value>>>>| async move {
                Json(st.lock().unwrap().clone())
            }),
        )
        .with_state(docs);
    spawn_router(app).await
}

async fn spawn_router(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

async fn spawn_app_with_clock(cfg: Config, clock_now: Arc<Mutex<OffsetDateTime>>) -> String {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let orch = Orchestrator::with_clock(
        store,
        cfg,
        Arc::new(DummyQuotes),
        Arc::new(move || *clock_now.lock().unwrap()),
    )
    .unwrap();
    spawn_router(home_butler::app(&orch)).await
}

fn calendar_config(
    google_base: &str,
    shoebox_base: Option<String>,
    todo_base: Option<String>,
) -> Config {
    let token_url = format!("{google_base}/token");
    Config {
        shoebox_url: shoebox_base,
        shoebox_public_url: Some("http://homeserver:5001".to_owned()),
        todo_list_url: todo_base,
        google_calendar_id: Some("family@group.calendar.google.com".to_owned()),
        google_calendar_credentials_json: Some(generate_test_service_account_json(&token_url)),
        google_calendar_api_base: format!("{google_base}/calendar/v3"),
        google_oauth_token_url: Some(token_url),
        calendar_remind_lead_days: 7,
        tz: "Asia/Tokyo".to_owned(),
        tz_offset: UtcOffset::from_hms(9, 0, 0).unwrap(),
        ..Config::default()
    }
}

async fn read_sse_until(mut resp: reqwest::Response, needle: &str) -> String {
    let mut collected = String::new();
    let deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => {
                panic!("timed out waiting for SSE chunk containing '{needle}'; got:\n{collected}");
            }
            chunk = resp.chunk() => {
                let bytes = chunk.expect("SSE chunk ok").expect("SSE stream ended unexpectedly");
                collected.push_str(&String::from_utf8_lossy(&bytes));
                if collected.contains(needle) {
                    return collected;
                }
            }
        }
    }
}

#[tokio::test]
async fn future_procedure_registers_calendar_only_then_promotes_within_7_days_and_streams_sse() {
    let google_state = Arc::new(MockGoogleState::default());
    let google_base = spawn_mock_google(google_state.clone()).await;
    let todo_state = Arc::new(MockTodoState::default());
    let todo_base = spawn_mock_todo_list(todo_state.clone()).await;
    let shoebox_base = spawn_mock_shoebox(Arc::new(Mutex::new(vec![json!({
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
        "created_at": "2026-06-01T00:00:00Z",
        "updated_at": "2026-06-01T00:00:00Z"
    })])))
    .await;

    let clock_now = Arc::new(Mutex::new(
        OffsetDateTime::parse("2026-06-01T01:00:00Z", &Rfc3339).unwrap(),
    ));
    let app_url = spawn_app_with_clock(
        calendar_config(&google_base, Some(shoebox_base), Some(todo_base)),
        clock_now.clone(),
    )
    .await;
    let client = reqwest::Client::new();

    // 1. > 7 days ahead -> Google Calendar ONLY, 0 todos created.
    let sync_resp: Value = client
        .post(format!("{app_url}/api/sync/shoebox"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sync_resp["actions_failed"], 0, "shoebox sync must succeed");
    assert_eq!(
        todo_state.todos.lock().unwrap().len(),
        0,
        "future (>7d) procedure must NOT pollute todo-list yet"
    );
    let cal_events = google_state.events.lock().unwrap().clone();
    assert_eq!(cal_events.len(), 1, "one all-day calendar event registered");
    assert_eq!(cal_events[0]["start"]["date"], "2026-09-30");
    assert_eq!(cal_events[0]["end"]["date"], "2026-10-01");
    assert_eq!(
        cal_events[0]["extendedProperties"]["private"]["home_butler_url"],
        "http://homeserver:5001/documents/99"
    );

    // 2. Advance to 7 days before due date -> promotes to todo-list + SSE push.
    *clock_now.lock().unwrap() = OffsetDateTime::parse("2026-09-23T01:00:00Z", &Rfc3339).unwrap();
    let sse_resp = client
        .get(format!("{app_url}/api/events"))
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    let sse_task = tokio::spawn(async move {
        read_sse_until(sse_resp, "今週やったほうがよくないですか？").await
    });

    let cal_sync: Value = client
        .post(format!("{app_url}/api/sync/calendar"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cal_sync["promoted_todos"], 1, "should promote 1 todo");
    assert_eq!(
        cal_sync["notifications_sent"], 1,
        "should emit 1 notification"
    );
    let sse_text = sse_task.await.unwrap();
    assert!(sse_text.contains("event: calendar_lead"), "SSE event type");
    assert_eq!(todo_state.todos.lock().unwrap().len(), 1, "todo created");

    // 3. Idempotent re-sync does not double-notify.
    let cal_sync_2: Value = client
        .post(format!("{app_url}/api/sync/calendar"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cal_sync_2["notifications_sent"], 0, "no duplicate notify");
    assert_eq!(
        cal_sync_2["already_notified"], 1,
        "counted as already notified"
    );
}

#[tokio::test]
async fn todo_remind_at_fires_once_via_sse_and_ignores_future_or_done() {
    let todo_state = Arc::new(MockTodoState {
        todos: Mutex::new(vec![
            json!({
                "id": "todo-due",
                "title": "市役所へ電話する",
                "due": "2026-12-09",
                "remind_at": "2026-12-09T12:00",
                "done_at": null,
                "body": "マイナンバー窓口"
            }),
            json!({
                "id": "todo-future",
                "title": "夕方買い物",
                "due": "2026-12-09",
                "remind_at": "2026-12-09T18:00",
                "done_at": null,
                "body": ""
            }),
            json!({
                "id": "todo-done",
                "title": "すでに完了した予定",
                "due": "2026-12-09",
                "remind_at": "2026-12-09T10:00",
                "done_at": "2026-12-09T00:30:00Z",
                "body": ""
            }),
        ]),
        next_id: AtomicUsize::new(3),
    });
    let todo_base = spawn_mock_todo_list(todo_state).await;
    let clock_now = Arc::new(Mutex::new(
        OffsetDateTime::parse("2026-12-09T03:00:00Z", &Rfc3339).unwrap(),
    ));
    let cfg = Config {
        todo_list_url: Some(todo_base),
        ..Config::default()
    };
    let app_url = spawn_app_with_clock(cfg, clock_now.clone()).await;
    let client = reqwest::Client::new();

    let sse_resp = client
        .get(format!("{app_url}/api/events"))
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    let sse_task =
        tokio::spawn(async move { read_sse_until(sse_resp, "市役所へ電話する").await });

    let check1: Value = client
        .post(format!("{app_url}/api/reminders/check"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(check1["notified_count"], 1, "only due open todo fires");
    let sse_text = sse_task.await.unwrap();
    assert!(sse_text.contains("event: todo_remind"), "SSE todo_remind");
    assert!(
        !sse_text.contains("夕方買い物") && !sse_text.contains("すでに完了した予定"),
        "future and done todos must not fire"
    );

    *clock_now.lock().unwrap() = OffsetDateTime::parse("2026-12-09T03:01:00Z", &Rfc3339).unwrap();
    let check2: Value = client
        .post(format!("{app_url}/api/reminders/check"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(check2["notified_count"], 0, "fires only once per remind_at");

    let briefing: Value = client
        .get(format!("{app_url}/api/briefing"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(briefing["latest_seq"], 1, "briefing latest_seq");
    assert_eq!(briefing["unread_reminders"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn morning_briefing_empty_does_not_notify_and_nonempty_emits_sse() {
    let todo_state = Arc::new(MockTodoState::default());
    let todo_base = spawn_mock_todo_list(todo_state.clone()).await;
    let clock_now = Arc::new(Mutex::new(
        OffsetDateTime::parse("2026-12-09T22:00:00Z", &Rfc3339).unwrap(),
    ));
    let cfg = Config {
        todo_list_url: Some(todo_base),
        ..Config::default()
    };
    let app_url = spawn_app_with_clock(cfg, clock_now).await;
    let client = reqwest::Client::new();

    let empty_resp: Value = client
        .post(format!("{app_url}/api/briefing/notify"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty_resp["status"], "empty");
    assert_eq!(empty_resp["count"], 0);

    let briefing_empty: Value = client
        .get(format!("{app_url}/api/briefing"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        briefing_empty["latest_seq"], 0,
        "0-todo morning stays seq 0"
    );

    todo_state.todos.lock().unwrap().push(json!({
        "id": "todo-1",
        "title": "ゴミ出し",
        "due": "2026-12-10",
        "done_at": null,
        "body": ""
    }));
    let sse_resp = client
        .get(format!("{app_url}/api/events"))
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    let sse_task =
        tokio::spawn(async move { read_sse_until(sse_resp, "おはようブリーフィング").await });

    let notify_resp: Value = client
        .post(format!("{app_url}/api/briefing/notify"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(notify_resp["status"], "notified");
    assert_eq!(notify_resp["count"], 1);
    assert_eq!(notify_resp["seq"], 1);
    assert!(sse_task.await.unwrap().contains("event: morning_briefing"));
}

#[tokio::test]
async fn calendar_upsert_transient_failure_recovers_on_retry() {
    let google_state = Arc::new(MockGoogleState::default());
    google_state.fail_calendar.store(true, Ordering::SeqCst);
    let google_base = spawn_mock_google(google_state.clone()).await;
    let shoebox_base = spawn_mock_shoebox(Arc::new(Mutex::new(vec![json!({
        "id": 77,
        "source_filename": "insurance.pdf",
        "display_name": "火災保険満期案内.pdf",
        "doc_type": "other",
        "doc_nature": "procedure",
        "payment_status": "unknown",
        "payment_method": "unknown",
        "due_date": "2026-11-30",
        "amount": null,
        "issuer": "損害保険会社",
        "summary": "満期更新手続き",
        "created_at": "2026-06-01T00:00:00Z",
        "updated_at": "2026-06-01T00:00:00Z"
    })])))
    .await;
    let clock_now = Arc::new(Mutex::new(
        OffsetDateTime::parse("2026-06-01T01:00:00Z", &Rfc3339).unwrap(),
    ));
    let app_url = spawn_app_with_clock(
        calendar_config(&google_base, Some(shoebox_base), None),
        clock_now,
    )
    .await;
    let client = reqwest::Client::new();

    let sync_resp: Value = client
        .post(format!("{app_url}/api/sync/shoebox"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sync_resp["actions_failed"], 1, "503 must fail action");
    let event_id = sync_resp["event_id"].as_i64().unwrap();

    google_state.fail_calendar.store(false, Ordering::SeqCst);
    let retried: Value = client
        .post(format!("{app_url}/api/events/{event_id}/retry"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(retried["status"], "succeeded", "retry must recover");
    assert_eq!(
        google_state.events.lock().unwrap().len(),
        1,
        "event created"
    );
}
