//! HTTP API routes for home-butler.

use std::{convert::Infallible, time::Duration};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{
        DefaultBodyLimit, FromRequest, Multipart, Path, Query, Request, State,
        multipart::MultipartRejection,
    },
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
    routing::{get, post},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio_stream::{StreamExt as _, wrappers::BroadcastStream};

use crate::{
    db::PushNotification,
    domain::{MAX_UPLOAD_BYTES, MAX_UPLOAD_PHOTO_PAGES, NotificationInput, UploadedFilePart},
    error::Error,
    orchestrator::{Orchestrator, OrganizeServicesRequest},
};

/// Allow small multipart framing overhead above [`MAX_UPLOAD_BYTES`] so the handler can return
/// an explicit HTTP 400 error when uploaded payload bytes exceed 50 MiB.
const MULTIPART_BODY_LIMIT_BYTES: usize = MAX_UPLOAD_BYTES + 2 * 1024 * 1024;

pub type AppState = Orchestrator;

/// JSON extractor that converts malformed JSON rejections into `400 invalid`.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = Error;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(val)) => Ok(Self(val)),
            Err(rejection) => Err(Error::Invalid(rejection.body_text())),
        }
    }
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
}

#[derive(Deserialize, Default)]
struct EventsQuery {
    limit: Option<i64>,
    status: Option<String>,
    since_seq: Option<i64>,
    stream: Option<bool>,
}

#[derive(Deserialize, Default)]
struct BriefingQuery {
    since_seq: Option<i64>,
}

pub fn api_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(api_health))
        .route("/dashboard", get(get_dashboard))
        .route("/briefing", get(get_briefing))
        .route("/briefing/notify", post(notify_briefing))
        .route("/todos/{id}/complete", post(complete_todo))
        .route(
            "/ingest/file",
            post(ingest_file).layer(DefaultBodyLimit::max(MULTIPART_BODY_LIMIT_BYTES)),
        )
        .route("/ingest/notification", post(ingest_notification))
        .route("/reconcile/check", post(reconcile_check))
        .route("/reminders/check", post(check_reminders))
        .route("/sync/shoebox", post(sync_shoebox))
        .route("/sync/calendar", post(sync_calendar))
        .route("/sync/gmail", post(sync_gmail))
        .route("/sync/gmail-services", post(sync_gmail_services))
        .route("/sync/market-prices", post(sync_market_prices))
        .route("/services/organize", post(organize_services))
        .route(
            "/services/financial-account-candidates",
            get(financial_account_candidates),
        )
        .route("/events", get(events_or_sse))
        .route("/events/{id}", get(get_event))
        .route("/events/{id}/retry", post(retry_event))
        .route("/events/{id}/rerun", post(rerun_event))
        .fallback(api_not_found)
        .with_state(state)
}

async fn api_health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok" })
}

pub async fn api_not_found() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": "not_found", "message": "API route not found"})),
    )
}

async fn get_dashboard(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let dash = orch.get_dashboard().await?;
    Ok(Json(json!(dash)))
}

async fn ingest_file(
    State(orch): State<AppState>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Json<Value>, Error> {
    let mut multipart = multipart
        .map_err(|e| Error::Invalid(format!("invalid multipart upload: {}", e.body_text())))?;
    let mut files: Vec<UploadedFilePart> = Vec::new();
    let mut total_bytes = 0usize;
    let mut explicit_filename: Option<String> = None;
    let mut source: Option<String> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| Error::Invalid(format!("invalid multipart upload: {e}")))?
    {
        match field.name() {
            Some("file") => {
                if files.len() >= MAX_UPLOAD_PHOTO_PAGES {
                    return Err(Error::Invalid(format!(
                        "too many files in one upload (max {MAX_UPLOAD_PHOTO_PAGES})"
                    )));
                }
                let part_filename = field.file_name().map(str::to_owned);
                let data = field
                    .bytes()
                    .await
                    .map_err(|e| Error::Invalid(format!("failed reading file bytes: {e}")))?;
                if data.is_empty() {
                    return Err(Error::Invalid("uploaded file is empty".to_owned()));
                }
                total_bytes = total_bytes.saturating_add(data.len());
                if total_bytes > MAX_UPLOAD_BYTES {
                    return Err(Error::Invalid(
                        "uploaded files exceed 50 MiB limit".to_owned(),
                    ));
                }
                files.push(UploadedFilePart {
                    bytes: data.to_vec(),
                    filename: part_filename,
                });
            }
            Some("filename") => {
                explicit_filename = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| Error::Invalid(format!("invalid filename field: {e}")))?,
                );
            }
            Some("source") => {
                source = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| Error::Invalid(format!("invalid source field: {e}")))?,
                );
            }
            _ => {}
        }
    }

    if files.is_empty() {
        return Err(Error::Invalid(
            "missing 'file' field in multipart upload".to_owned(),
        ));
    }
    let src = source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("upload");

    let res = orch
        .ingest_files(files, explicit_filename.as_deref(), src)
        .await?;
    Ok(Json(json!(res)))
}

async fn ingest_notification(
    State(orch): State<AppState>,
    ApiJson(input): ApiJson<NotificationInput>,
) -> Result<(StatusCode, Json<Value>), Error> {
    let res = orch.ingest_notification(&input)?;
    Ok((StatusCode::CREATED, Json(json!(res))))
}

async fn reconcile_check(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let res = orch.run_reconcile_check().await?;
    Ok(Json(json!(res)))
}

async fn sync_shoebox(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let res = orch.sync_shoebox().await?;
    Ok(Json(json!(res)))
}

async fn sync_calendar(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let res = orch.sync_calendar_reminders().await?;
    Ok(Json(json!(res)))
}

async fn check_reminders(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let res = orch.check_todo_reminders().await?;
    Ok(Json(json!(res)))
}

async fn get_briefing(
    State(orch): State<AppState>,
    Query(q): Query<BriefingQuery>,
) -> Result<Json<Value>, Error> {
    let res = orch.get_briefing(q.since_seq).await?;
    Ok(Json(json!(res)))
}

async fn notify_briefing(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let res = orch.notify_morning_briefing().await?;
    Ok(Json(json!(res)))
}

async fn complete_todo(
    State(orch): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Error> {
    let res = orch.complete_todo(&id).await?;
    Ok(Json(json!(res)))
}

async fn sync_gmail(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let res = orch.sync_gmail().await?;
    Ok(Json(json!(res)))
}

async fn sync_gmail_services(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let res = orch.sync_gmail_services().await?;
    Ok(Json(json!(res)))
}

async fn sync_market_prices(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let res = orch.sync_market_prices().await?;
    Ok(Json(json!(res)))
}

async fn organize_services(
    State(orch): State<AppState>,
    body: Bytes,
) -> Result<Json<Value>, Error> {
    let req = if body.iter().all(u8::is_ascii_whitespace) {
        OrganizeServicesRequest::default()
    } else {
        serde_json::from_slice::<OrganizeServicesRequest>(&body)
            .map_err(|e| Error::Invalid(format!("invalid JSON body: {e}")))?
    };
    let res = orch.organize_services(&req).await?;
    Ok(Json(json!(res)))
}

async fn financial_account_candidates(State(orch): State<AppState>) -> Result<Json<Value>, Error> {
    let res = orch.list_financial_account_candidates().await?;
    Ok(Json(json!(res)))
}

fn wants_sse(headers: &HeaderMap, query: &EventsQuery) -> bool {
    if query.stream == Some(true) {
        return true;
    }
    if headers.contains_key("last-event-id") {
        return true;
    }
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.to_ascii_lowercase().contains("text/event-stream"))
}

fn notification_to_sse(notif: &PushNotification) -> SseEvent {
    let data = serde_json::to_string(notif).unwrap_or_else(|_| "{}".to_owned());
    SseEvent::default()
        .id(notif.seq.to_string())
        .event(notif.kind.clone())
        .data(data)
}

async fn events_or_sse(
    State(orch): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<EventsQuery>,
) -> Result<Response, Error> {
    if !wants_sse(&headers, &q) {
        let limit = q.limit.unwrap_or(50);
        let items = orch.store().list_events(limit, q.status.as_deref())?;
        return Ok(Json(json!(items)).into_response());
    }

    let since_seq = q
        .since_seq
        .or_else(|| {
            headers
                .get("last-event-id")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<i64>().ok())
        })
        .unwrap_or(0);

    // Subscribe before loading backlog so no notification emitted in between is lost.
    let rx = orch.subscribe_notifications();
    let backlog = orch.store().list_push_notifications_since(since_seq, 200)?;
    let max_backlog_seq = backlog.last().map_or(since_seq, |n| n.seq);

    let backlog_stream = tokio_stream::iter(
        backlog
            .into_iter()
            .map(|n| Ok::<SseEvent, Infallible>(notification_to_sse(&n))),
    );
    let live_stream = BroadcastStream::new(rx).filter_map(move |item| match item {
        Ok(n) if n.seq > max_backlog_seq => {
            Some(Ok::<SseEvent, Infallible>(notification_to_sse(&n)))
        }
        _ => None,
    });
    let combined = backlog_stream.chain(live_stream);

    Ok(Sse::new(combined)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response())
}

async fn get_event(
    State(orch): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, Error> {
    let item = orch.store().get_event(id)?;
    Ok(Json(json!(item)))
}

async fn retry_event(
    State(orch): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, Error> {
    let item = orch.retry_event(id).await?;
    Ok(Json(json!(item)))
}

async fn rerun_event(
    State(orch): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, Error> {
    let item = orch.rerun_event(id).await?;
    Ok(Json(json!(item)))
}
