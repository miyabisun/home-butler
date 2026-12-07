import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "./App.svelte";
import type { DashboardResponse } from "./lib/api";

const sampleDashboard: DashboardResponse = {
  service_health: {
    money_ledger: "ok",
    todo_list: "ok",
    shoebox: "ok",
  },
  runway: {
    total_bank_cash_yen: 250_000,
    scheduled_bills_yen: 95_000,
    unbilled_card_spend_yen: 20_000,
    free_cash_yen: 135_000,
    last_reconciled_at: "2026-05-08T10:00:00Z",
    has_shortfall: true,
    shortfalls: [
      {
        account_id: 1,
        account_name: "生活費口座",
        bill_id: 7,
        title: "家賃引落",
        amount_yen: 85_000,
        shortfall_yen: 35_000,
        funding_deadline_at: "2026-05-26 15:00",
        retry_deadline_at: null,
        shortfall_key: "shortfall:1:7",
        evidence_url: null,
      },
    ],
  },
  review_count: 2,
  open_todos: [
    {
      id: "todo-1",
      title: "生活費口座 へ 2026-05-26 15:00 までに ¥35,000 入金する",
      url: null,
      due: "2026-05-26",
      source: "home-butler",
      external_key: "shortfall:1:7",
      done_at: null,
      body: "",
    },
  ],
  moneytree_sync_pending: true,
  recent_documents: [
    {
      id: 42,
      source_filename: "water.pdf",
      display_name: "水道料金.pdf",
      doc_type: "utility",
      doc_nature: "payment_request",
      payment_status: "unpaid",
      payment_method: "bank_transfer",
      due_date: "2026-05-31",
      amount: 4500,
      issuer: "水道局",
      summary: null,
      created_at: "2026-05-09T00:00:00Z",
      updated_at: "2026-05-09T00:00:00Z",
    },
  ],
  recent_events: [
    {
      id: 1,
      event_type: "file_pdf",
      source: "web",
      dedup_key: "home-butler:sha256:abc",
      summary: "書類登録完了: 水道局（連携 2 件中 1 件失敗）",
      status: "partial_failure",
      created_at: "2026-05-09T00:00:00Z",
      updated_at: "2026-05-09T00:00:00Z",
      actions: [
        {
          id: 10,
          event_id: 1,
          action_key: "todo:1",
          target_service: "todo_list",
          action_type: "todo_upsert",
          status: "succeeded",
          remote_id: "todo-1",
          error_message: null,
          attempts: 1,
          created_at: "2026-05-09T00:00:00Z",
          updated_at: "2026-05-09T00:00:00Z",
        },
        {
          id: 11,
          event_id: 1,
          action_key: "bill:1",
          target_service: "money_ledger",
          action_type: "bill_upsert",
          status: "failed",
          remote_id: null,
          error_message: "503 Service Unavailable",
          attempts: 1,
          created_at: "2026-05-09T00:00:00Z",
          updated_at: "2026-05-09T00:00:00Z",
        },
      ],
    },
  ],
  stale_accounts: [],
};

describe("App dashboard and history flows", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("renders cross-service summary, shortfalls, todos, documents, and switches to history retry", async () => {
    const fetchMock = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if (url === "/api/dashboard") {
          return new Response(JSON.stringify(sampleDashboard), {
            status: 200,
            headers: { "content-type": "application/json" },
          });
        }
        if (url === "/api/events/1/retry" && init?.method === "POST") {
          return new Response(
            JSON.stringify({
              ...sampleDashboard.recent_events[0],
              status: "succeeded",
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response("not found", { status: 404 });
      },
    );
    vi.stubGlobal("fetch", fetchMock);

    render(App);

    await waitFor(() => {
      expect(screen.getByText("¥135,000")).toBeTruthy();
    });

    expect(screen.getByText("生活費口座")).toBeTruthy();
    expect(screen.getByText("水道局")).toBeTruthy();
    expect(screen.getByText(/要確認 2 件/)).toBeTruthy();

    // Switch to History tab and click retry
    const historyTab = screen.getByRole("tab", { name: /履歴/ });
    await fireEvent.click(historyTab);

    const retryBtn = await screen.findByRole("button", { name: "再試行" });
    await fireEvent.click(retryBtn);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith("/api/events/1/retry", {
        method: "POST",
      });
    });
  });

  it("displays error banner with reload button when dashboard fetch fails", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response(JSON.stringify({ message: "backend down" }), {
            status: 500,
          }),
      ),
    );

    render(App);

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain("backend down");
    });
    expect(screen.getByRole("button", { name: "再読込" })).toBeTruthy();
  });
});
