//! home-butler: upstream household orchestrator tying together shoebox, todo-list, and money-ledger.

pub mod clients;
pub mod config;
pub mod db;
pub mod domain;
pub mod email_classifier;
pub mod email_parse;
pub mod error;
pub mod gmail;
pub mod gmail_router;
pub mod gmail_service_audit;
pub mod google_calendar;
pub mod http;
pub mod mcp;
pub mod orchestrator;
pub mod service_catalog;

use axum::{
    Router,
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use include_dir::{Dir, include_dir};
use tower_http::trace::TraceLayer;
use tracing::warn;

use crate::orchestrator::Orchestrator;

static UI: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/client/dist");

/// Builds the full axum router: `/healthz`, `/api/*`, `/mcp`, and embedded Svelte SPA.
pub fn app(orch: &Orchestrator) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
        .route("/api", any(http::api_not_found))
        .route("/api/", any(http::api_not_found))
        .nest("/api", http::api_router(orch.clone()))
        .merge(mcp::endpoint(orch))
        .fallback_service(get(ui))
        .layer(TraceLayer::new_for_http())
}

/// Spawns periodic background tasks for reconciliation checks, shoebox polling, and daily market prices.
pub fn spawn_background_workers(orch: Orchestrator) {
    let poll_orch = orch.clone();
    let poll_interval = orch.config().poll_interval;
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(poll_interval);
        loop {
            ticker.tick().await;
            if poll_orch.config().money_ledger_url.is_some()
                && let Err(err) = poll_orch.run_reconcile_check().await
            {
                warn!(error = %err, "scheduled reconcile check failed");
            }
            if poll_orch.config().shoebox_url.is_some()
                && let Err(err) = poll_orch.sync_shoebox().await
            {
                warn!(error = %err, "scheduled shoebox sync failed");
            }
            if poll_orch.config().google_calendar_enabled()
                && let Err(err) = poll_orch.sync_calendar_reminders().await
            {
                warn!(error = %err, "scheduled google calendar sync failed");
            }
        }
    });

    if orch.config().todo_list_url.is_some() {
        let remind_orch = orch.clone();
        let remind_interval = remind_orch.config().remind_poll_interval;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(remind_interval);
            loop {
                ticker.tick().await;
                if let Err(err) = remind_orch.check_todo_reminders().await {
                    warn!(error = %err, "scheduled todo remind_at check failed");
                }
            }
        });
    }

    let market_orch = orch.clone();
    let market_interval = market_orch.config().market_sync_interval;
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(market_interval);
        // Skip immediate tick on startup so startup stays fast and light; run on schedule.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if market_orch.config().money_ledger_url.is_some()
                && let Err(err) = market_orch.sync_market_prices().await
            {
                warn!(error = %err, "scheduled market price sync failed");
            }
        }
    });

    if orch.config().gmail_enabled() {
        let gmail_orch = orch;
        let gmail_interval = gmail_orch.config().gmail_poll_interval;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(gmail_interval);
            loop {
                ticker.tick().await;
                if let Err(err) = gmail_orch.sync_gmail().await {
                    warn!(error = %err, "scheduled gmail sync failed");
                }
            }
        });
    } else {
        tracing::info!("gmail worker disabled (GMAIL_USER or GMAIL_APP_PASSWORD not set)");
    }
}

async fn ui(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let file = UI.get_file(path).or_else(|| UI.get_file("index.html"));
    match file {
        Some(f) => {
            let content_type = mime_guess::from_path(f.path()).first_or_octet_stream();
            (
                [(header::CONTENT_TYPE, content_type.as_ref())],
                f.contents(),
            )
                .into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            "Frontend not built. Run: cd client && npm run build\n",
        )
            .into_response(),
    }
}
