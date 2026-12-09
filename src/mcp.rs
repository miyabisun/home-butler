//! Streamable HTTP MCP endpoint for home-butler.

use std::sync::Arc;

use axum::Router;
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    domain::NotificationInput,
    error::Error,
    orchestrator::{Orchestrator, OrganizeServicesRequest},
};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptyArgs {}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventListArgs {
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventIdArgs {
    pub id: i64,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BriefingArgs {
    #[serde(default)]
    pub since_seq: Option<i64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoIdArgs {
    pub id: String,
}

fn answer(result: Result<Value, Error>) -> CallToolResult {
    match result {
        Ok(value) => CallToolResult::structured(value),
        Err(error) => {
            let mut result = CallToolResult::structured(error.body());
            result.is_error = Some(true);
            result
        }
    }
}

fn to_value(value: impl serde::Serialize) -> Value {
    serde_json::to_value(value).expect("home-butler records serialize to JSON")
}

#[derive(Clone)]
pub struct HomeButlerMcp {
    orch: Orchestrator,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl HomeButlerMcp {
    #[must_use]
    pub fn new(orch: Orchestrator) -> Self {
        Self {
            orch,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Get the aggregated cross-service household dashboard (shortfalls, free cash, last reconciled date, open ToDos, recent documents, recent events)."
    )]
    async fn dashboard_get(&self, Parameters(_): Parameters<EmptyArgs>) -> CallToolResult {
        answer(self.orch.get_dashboard().await.map(to_value))
    }

    #[tool(
        description = "Run a reconciliation and cashflow runway check, issuing or updating the Moneytree sync reminder and shortfall deposit ToDos."
    )]
    async fn reconcile_check(&self, Parameters(_): Parameters<EmptyArgs>) -> CallToolResult {
        answer(self.orch.run_reconcile_check().await.map(to_value))
    }

    #[tool(
        description = "Poll shoebox for newly updated documents and route payment requests, procedures, or auto-debit notices to Google Calendar, todo-list, and money-ledger."
    )]
    async fn shoebox_sync(&self, Parameters(_): Parameters<EmptyArgs>) -> CallToolResult {
        answer(self.orch.sync_shoebox().await.map(to_value))
    }

    #[tool(
        description = "Scan Google Calendar events within the lead-day window, promote them to todo-list, and emit push notifications."
    )]
    async fn calendar_sync(&self, Parameters(_): Parameters<EmptyArgs>) -> CallToolResult {
        answer(self.orch.sync_calendar_reminders().await.map(to_value))
    }

    #[tool(
        description = "Check open todo-list items for due remind_at timestamps and emit one-time push notifications."
    )]
    async fn reminders_check(&self, Parameters(_): Parameters<EmptyArgs>) -> CallToolResult {
        answer(self.orch.check_todo_reminders().await.map(to_value))
    }

    #[tool(
        description = "Get the current briefing snapshot (latest seq, unread reminders, due-this-week ToDos, open ToDos)."
    )]
    async fn briefing_get(&self, Parameters(args): Parameters<BriefingArgs>) -> CallToolResult {
        answer(self.orch.get_briefing(args.since_seq).await.map(to_value))
    }

    #[tool(
        description = "Trigger the morning briefing push notification when open ToDos exist; returns status=empty when 0 open ToDos."
    )]
    async fn briefing_notify(&self, Parameters(_): Parameters<EmptyArgs>) -> CallToolResult {
        answer(self.orch.notify_morning_briefing().await.map(to_value))
    }

    #[tool(
        description = "Mark a ToDo item as completed via todo-list, refresh the briefing cache, and broadcast an SSE briefing update."
    )]
    async fn todo_complete(&self, Parameters(args): Parameters<TodoIdArgs>) -> CallToolResult {
        answer(self.orch.complete_todo(&args.id).await.map(to_value))
    }

    #[tool(
        description = "Poll Gmail via IMAP, classify new messages, and route to money-ledger, shoebox, and todo-list."
    )]
    async fn gmail_sync(&self, Parameters(_): Parameters<EmptyArgs>) -> CallToolResult {
        answer(self.orch.sync_gmail().await.map(to_value))
    }

    #[tool(
        description = "Scan Gmail headers in chunks without LLM calls and backfill discovered contracted services into service-ledger only."
    )]
    async fn gmail_services_sync(&self, Parameters(_): Parameters<EmptyArgs>) -> CallToolResult {
        answer(self.orch.sync_gmail_services().await.map(to_value))
    }

    #[tool(
        description = "Bulk-reclassify existing unclassified or prefix-misclassified services in service-ledger, confirm cross-domain Vaultwarden links for existing services, and backfill unlinked major household/financial services from Vaultwarden sync cache. Supports dry_run=true for preview."
    )]
    async fn services_organize(
        &self,
        Parameters(args): Parameters<OrganizeServicesRequest>,
    ) -> CallToolResult {
        answer(self.orch.organize_services(&args).await.map(to_value))
    }

    #[tool(
        description = "Compare bank, securities, and credit_card services in service-ledger against money-ledger accounts and return unregistered financial account candidates (read-only)."
    )]
    async fn financial_account_candidates(
        &self,
        Parameters(_): Parameters<EmptyArgs>,
    ) -> CallToolResult {
        answer(
            self.orch
                .list_financial_account_candidates()
                .await
                .map(to_value),
        )
    }

    #[tool(description = "Fetch public market prices for holdings and update money-ledger.")]
    async fn market_prices_sync(&self, Parameters(_): Parameters<EmptyArgs>) -> CallToolResult {
        answer(self.orch.sync_market_prices().await.map(to_value))
    }

    #[tool(description = "List recent orchestration audit events and their downstream actions.")]
    fn event_list(&self, Parameters(args): Parameters<EventListArgs>) -> CallToolResult {
        answer(
            self.orch
                .store()
                .list_events(args.limit.unwrap_or(20), args.status.as_deref())
                .map(|events| json!({"events": events})),
        )
    }

    #[tool(description = "Retry only incomplete downstream actions for an orchestration event.")]
    async fn event_retry(&self, Parameters(args): Parameters<EventIdArgs>) -> CallToolResult {
        answer(self.orch.retry_event(args.id).await.map(to_value))
    }

    #[tool(
        description = "Re-run classification and downstream routing for a previously ingested Gmail event."
    )]
    async fn event_rerun(&self, Parameters(args): Parameters<EventIdArgs>) -> CallToolResult {
        answer(self.orch.rerun_event(args.id).await.map(to_value))
    }

    #[tool(
        description = "Ingest an Android bank/app notification and flag stale_balance when an amount-unknown movement is detected."
    )]
    fn notification_ingest(
        &self,
        Parameters(input): Parameters<NotificationInput>,
    ) -> CallToolResult {
        answer(self.orch.ingest_notification(&input).map(to_value))
    }
}

#[allow(unknown_lints, clippy::unused_async_trait_impl)]
#[tool_handler(router = self.tool_router)]
impl ServerHandler for HomeButlerMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
        )
    }
}

pub fn endpoint<S: Clone + Send + Sync + 'static>(orch: &Orchestrator) -> Router<S> {
    let mcp = HomeButlerMcp::new(orch.clone());
    let service = StreamableHttpService::new(
        move || Ok(mcp.clone()),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().disable_allowed_hosts(),
    );
    Router::new().nest_service("/mcp", service)
}
