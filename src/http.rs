//! HTTP API routes for home-butler.

use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, FromRequest, Multipart, Path, Query, Request, State,
        multipart::MultipartRejection,
    },
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    domain::{MAX_UPLOAD_BYTES, MAX_UPLOAD_PHOTO_PAGES, NotificationInput, UploadedFilePart},
    error::Error,
    orchestrator::Orchestrator,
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
}

pub fn api_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(api_health))
        .route("/dashboard", get(get_dashboard))
        .route(
            "/ingest/file",
            post(ingest_file).layer(DefaultBodyLimit::max(MULTIPART_BODY_LIMIT_BYTES)),
        )
        .route("/ingest/notification", post(ingest_notification))
        .route("/reconcile/check", post(reconcile_check))
        .route("/sync/shoebox", post(sync_shoebox))
        .route("/sync/gmail", post(sync_gmail))
        .route("/sync/gmail-services", post(sync_gmail_services))
        .route("/sync/market-prices", post(sync_market_prices))
        .route("/events", get(list_events))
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

async fn list_events(
    State(orch): State<AppState>,
    Query(q): Query<EventsQuery>,
) -> Result<Json<Value>, Error> {
    let limit = q.limit.unwrap_or(50);
    let items = orch.store().list_events(limit, q.status.as_deref())?;
    Ok(Json(json!(items)))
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
