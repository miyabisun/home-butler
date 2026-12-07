export interface ServiceHealth {
  money_ledger: string;
  todo_list: string;
  shoebox: string;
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
  status: string;
  created_at: string;
  updated_at: string;
  actions: EventAction[];
}

export interface StaleAccount {
  account_key: string;
  reason: string;
  flagged_at: string;
}

export interface DashboardResponse {
  service_health: ServiceHealth;
  runway: DashboardRunway | null;
  review_count: number | null;
  open_todos: TodoItem[];
  moneytree_sync_pending: boolean;
  recent_documents: ShoeboxDocument[];
  recent_events: EventWithActions[];
  stale_accounts: StaleAccount[];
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

export async function uploadFile(file: File): Promise<FileIngestResponse> {
  const form = new FormData();
  form.append("file", file, file.name);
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

export async function retryEvent(eventId: number): Promise<EventWithActions> {
  const resp = await fetch(`/api/events/${eventId}/retry`, { method: "POST" });
  return parseJson<EventWithActions>(resp);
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
    case "billing_notice":
      return "請求通知";
    case "receipt":
      return "領収書";
    default:
      return nature || "書類";
  }
}
