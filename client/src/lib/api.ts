export interface ServiceHealth {
  money_ledger: string;
  todo_list: string;
  shoebox: string;
  service_ledger?: string;
  google_calendar?: string;
}

export interface ShortfallItem {
  account_id: number;
  account_name: string;
  bill_id: number;
  title: string;
  amount_yen: number;
  shortfall_yen: number;
  funding_deadline_at: string;
  retry_deadline_at: string | null;
  shortfall_key: string;
  evidence_url: string | null;
}

export interface DashboardRunway {
  total_bank_cash_yen: number;
  scheduled_bills_yen: number;
  unbilled_card_spend_yen: number;
  free_cash_yen: number;
  last_reconciled_at: string | null;
  has_shortfall: boolean;
  shortfalls: ShortfallItem[];
}

export interface TodoItem {
  id: string;
  title: string;
  url: string | null;
  due: string | null;
  remind_at?: string | null;
  source: string | null;
  external_key: string | null;
  done_at: string | null;
  body: string;
}

export interface ShoeboxDocument {
  id: number;
  source_filename: string;
  display_name: string | null;
  doc_type: string;
  doc_nature: string;
  payment_status: string;
  payment_method: string;
  due_date: string | null;
  amount: number | null;
  issuer: string | null;
  summary: string | null;
  created_at: string;
  updated_at: string | null;
}

export interface EventAction {
  id: number;
  event_id: number;
  action_key: string;
  target_service: string;
  action_type: string;
  status: string;
  remote_id: string | null;
  error_message: string | null;
  attempts: number;
  created_at: string;
  updated_at: string;
}

export interface EventWithActions {
  id: number;
  event_type: string;
  source: string;
  dedup_key: string | null;
  summary: string;
  payload_json?: Record<string, unknown>;
  status: string;
  created_at: string;
  updated_at: string;
  actions: EventAction[];
}

export interface StaleAccount {
  account_key: string;
  flag_kind?: string;
  reason: string;
  flagged_at: string;
}

export interface GmailServiceAuditCursor {
  mailbox: string;
  uidvalidity: number;
  last_uid: number;
  completed: boolean;
  scanned_messages: number;
  registered: number;
  skipped_duplicate: number;
  failed: number;
  updated_at: string;
}

export interface GmailServiceAuditResponse {
  enabled: boolean;
  service_ledger_enabled: boolean;
  event_id: number | null;
  mailbox: string;
  uidvalidity: number | null;
  last_uid: number | null;
  completed: boolean;
  scanned_messages: number;
  chunks_fetched: number;
  candidate_services: number;
  registered: number;
  skipped_duplicate: number;
  failed: number;
}

export interface DashboardResponse {
  service_health: ServiceHealth;
  gmail_enabled?: boolean;
  calendar_enabled?: boolean;
  gmail_service_audit?: GmailServiceAuditCursor | null;
  runway: DashboardRunway | null;
  review_count: number | null;
  open_todos: TodoItem[];
  moneytree_sync_pending: boolean;
  recent_documents: ShoeboxDocument[];
  recent_events: EventWithActions[];
  stale_accounts: StaleAccount[];
}

export interface BriefingResponse {
  date: string;
  latest_seq: number;
  count: number;
  open_todos: TodoItem[];
  due_this_week: TodoItem[];
  unread_reminders: unknown[];
  notifications: unknown[];
}

export interface TodoCompleteResponse {
  todo: TodoItem;
  briefing: BriefingResponse;
  seq?: number | null;
}

export interface FileIngestResponse {
  event_id: number;
  detected_kind: string;
  status: string;
  import_report: {
    imported: number;
    deduplicated: number;
    reconciled_tentative: number;
    needs_review: number;
    settled_bills: number;
  } | null;
  moneytree_sync_todo_closed: boolean;
  runway_summary: {
    has_shortfall: boolean;
    shortfall_count: number;
    free_cash_yen: number;
  } | null;
  document: ShoeboxDocument | null;
  event: EventWithActions;
}

async function parseJson<T>(resp: Response): Promise<T> {
  const text = await resp.text();
  if (!resp.ok) {
    let message = `HTTP ${resp.status}`;
    try {
      const parsed = JSON.parse(text) as { message?: string; error?: string };
      if (parsed.message) {
        message = parsed.message;
      } else if (parsed.error) {
        message = parsed.error;
      }
    } catch {
      if (text.trim()) {
        message = text.trim();
      }
    }
    throw new Error(message);
  }
  return JSON.parse(text) as T;
}

export async function fetchDashboard(): Promise<DashboardResponse> {
  const resp = await fetch("/api/dashboard");
  return parseJson<DashboardResponse>(resp);
}

export async function uploadFiles(files: File[]): Promise<FileIngestResponse> {
  const form = new FormData();
  for (const file of files) {
    form.append("file", file, file.name);
  }
  form.append("source", "web");
  const resp = await fetch("/api/ingest/file", {
    method: "POST",
    body: form,
  });
  return parseJson<FileIngestResponse>(resp);
}

export async function triggerReconcileCheck(): Promise<unknown> {
  const resp = await fetch("/api/reconcile/check", { method: "POST" });
  return parseJson<unknown>(resp);
}

export async function triggerShoeboxSync(): Promise<unknown> {
  const resp = await fetch("/api/sync/shoebox", { method: "POST" });
  return parseJson<unknown>(resp);
}

export async function triggerGmailSync(): Promise<unknown> {
  const resp = await fetch("/api/sync/gmail", { method: "POST" });
  return parseJson<unknown>(resp);
}

export async function triggerGmailServicesSync(): Promise<GmailServiceAuditResponse> {
  const resp = await fetch("/api/sync/gmail-services", { method: "POST" });
  return parseJson<GmailServiceAuditResponse>(resp);
}

export async function retryEvent(eventId: number): Promise<EventWithActions> {
  const resp = await fetch(`/api/events/${eventId}/retry`, { method: "POST" });
  return parseJson<EventWithActions>(resp);
}

export async function rerunEvent(eventId: number): Promise<EventWithActions> {
  const resp = await fetch(`/api/events/${eventId}/rerun`, { method: "POST" });
  return parseJson<EventWithActions>(resp);
}

export async function completeTodo(
  todoId: string,
): Promise<TodoCompleteResponse> {
  const resp = await fetch(
    `/api/todos/${encodeURIComponent(todoId)}/complete`,
    {
      method: "POST",
    },
  );
  return parseJson<TodoCompleteResponse>(resp);
}

export function formatYen(amount: number): string {
  const sign = amount < 0 ? "-" : "";
  return `${sign}¥${Math.abs(Math.trunc(amount)).toLocaleString("ja-JP")}`;
}

export function formatDateShort(raw: string | null | undefined): string {
  if (!raw) {
    return "未実施";
  }
  return raw.slice(0, 10);
}

export function statusLabel(status: string): string {
  switch (status) {
    case "succeeded":
      return "成功";
    case "partial_failure":
      return "一部失敗";
    case "failed":
      return "失敗";
    case "pending":
      return "処理中";
    default:
      return status;
  }
}

export function docNatureLabel(nature: string): string {
  switch (nature) {
    case "payment_request":
      return "支払依頼";
    case "procedure":
      return "手続き";
    case "billing_notice":
      return "請求通知";
    case "receipt":
      return "領収書";
    case "account_opening":
      return "アカウント開設";
    case "information":
      return "案内";
    default:
      return nature || "書類";
  }
}

export function eventTypeLabel(eventType: string): string {
  switch (eventType) {
    case "gmail_message":
      return "Gmail振り分け";
    case "gmail_service_audit":
      return "Gmailサービス棚卸し";
    case "file_moneytree":
      return "Moneytree取込";
    case "file_moneyforward":
      return "MoneyForward取込";
    case "file_pdf":
      return "PDF取込";
    case "file_image":
      return "画像取込";
    case "reconcile_check":
      return "突合チェック";
    case "shoebox_poll":
      return "書面同期";
    case "calendar_sync":
      return "カレンダー同期";
    case "todo_reminder":
      return "リマインド通知";
    case "morning_briefing":
      return "朝ブリーフィング";
    case "todo_complete":
      return "ToDo完了";
    case "market_prices":
      return "時価更新";
    case "notification":
      return "通知受信";
    default:
      return eventType;
  }
}

export function classificationLabel(kind: string): string {
  switch (kind) {
    case "card_spend_alert":
      return "クレカ速報";
    case "ec_order_receipt":
      return "EC領収書";
    case "bill_confirmed":
      return "請求確定";
    case "bank_movement":
      return "銀行通知";
    case "securities_trade":
      return "証券約定";
    case "important_notice":
      return "重要連絡";
    case "service_registration":
      return "サービス登録";
    case "ignore":
      return "対象外";
    default:
      return kind;
  }
}

export function targetServiceLabel(service: string): string {
  switch (service) {
    case "service_ledger":
      return "service-ledger";
    case "money_ledger":
      return "money-ledger";
    case "todo_list":
      return "todo-list";
    case "shoebox":
      return "shoebox";
    case "google_calendar":
      return "Google カレンダー";
    case "market_data":
      return "market-data";
    case "llm":
      return "LLM";
    case "gmail":
      return "Gmail";
    default:
      return service;
  }
}

export function actionTypeLabel(actionType: string): string {
  switch (actionType) {
    case "service_upsert":
      return "サービス登録";
    case "imap_header_scan":
      return "ヘッダ走査";
    case "bill_upsert":
      return "請求登録";
    case "todo_upsert":
      return "ToDo登録";
    case "todo_complete_by_key":
      return "ToDo完了";
    case "calendar_upsert":
      return "カレンダー登録";
    case "tx_upsert":
      return "明細登録";
    case "tx_enrich":
      return "明細補完";
    case "holding_trade":
      return "証券約定";
    case "shoebox_upload":
      return "書類アップロード";
    case "import_moneytree":
      return "Moneytree取込";
    case "import_moneyforward":
      return "MoneyForward取込";
    case "market_price_upsert":
      return "時価更新";
    case "runway_sync":
      return "資金繰り同期";
    case "llm_classify":
      return "メール分類";
    default:
      return actionType;
  }
}
