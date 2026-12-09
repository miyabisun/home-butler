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
    service_ledger: "ok",
  },
  gmail_enabled: true,
  gmail_service_audit: {
    mailbox: "INBOX",
    uidvalidity: 7001,
    last_uid: 120,
    completed: true,
    scanned_messages: 120,
    registered: 4,
    skipped_duplicate: 2,
    failed: 0,
    updated_at: "2026-05-10T04:00:00Z",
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
    {
      id: 2,
      event_type: "gmail_message",
      source: "gmail",
      dedup_key: "gmail:msg:card-1@vpass.ne.jp",
      summary: "クレカ速報登録: Visa加盟店（¥4,980）",
      payload_json: {
        from: "info@vpass.ne.jp",
        subject: "【三井住友カード】ご利用のお知らせ",
        classification_kind: "card_spend_alert",
      },
      status: "succeeded",
      created_at: "2026-05-10T01:00:00Z",
      updated_at: "2026-05-10T01:00:00Z",
      actions: [
        {
          id: 20,
          event_id: 2,
          action_key: "tx:upsert:gmail:msg:card-1@vpass.ne.jp",
          target_service: "money_ledger",
          action_type: "tx_upsert",
          status: "succeeded",
          remote_id: "100",
          error_message: null,
          attempts: 1,
          created_at: "2026-05-10T01:00:00Z",
          updated_at: "2026-05-10T01:00:00Z",
        },
      ],
    },
    {
      id: 3,
      event_type: "gmail_message",
      source: "gmail",
      dedup_key: "gmail:msg:reg-1@example-cloud.jp",
      summary: "サービス登録: Example Cloud",
      payload_json: {
        from: "noreply@example-cloud.jp",
        subject: "【Example Cloud】会員登録完了のお知らせ",
        classification_kind: "service_registration",
      },
      status: "succeeded",
      created_at: "2026-05-10T02:00:00Z",
      updated_at: "2026-05-10T02:00:00Z",
      actions: [
        {
          id: 30,
          event_id: 3,
          action_key: "service:upsert:gmail:msg:reg-1@example-cloud.jp",
          target_service: "service_ledger",
          action_type: "service_upsert",
          status: "succeeded",
          remote_id: "55",
          error_message: null,
          attempts: 1,
          created_at: "2026-05-10T02:00:00Z",
          updated_at: "2026-05-10T02:00:00Z",
        },
      ],
    },
    {
      id: 4,
      event_type: "shoebox_poll",
      source: "shoebox",
      dedup_key: null,
      summary: "書面同期完了（対象 1 件 / 成功 0 / 失敗 1）",
      status: "partial_failure",
      created_at: "2026-05-10T03:00:00Z",
      updated_at: "2026-05-10T03:00:00Z",
      actions: [
        {
          id: 40,
          event_id: 4,
          action_key: "service:upsert:shoebox:doc:77",
          target_service: "service_ledger",
          action_type: "service_upsert",
          status: "failed",
          remote_id: null,
          error_message: "service-ledger HTTP 503 Service Unavailable",
          attempts: 1,
          created_at: "2026-05-10T03:00:00Z",
          updated_at: "2026-05-10T03:00:00Z",
        },
      ],
    },
  ],
  stale_accounts: [
    {
      account_key: "auじぶん銀行",
      flag_kind: "stale_balance",
      reason: "【auじぶん銀行】入金のお知らせ",
      flagged_at: "2026-05-10T01:00:00Z",
    },
  ],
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
        if (url === "/api/events/2/rerun" && init?.method === "POST") {
          return new Response(
            JSON.stringify(sampleDashboard.recent_events[1]),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        if (url === "/api/events/3/rerun" && init?.method === "POST") {
          return new Response(
            JSON.stringify(sampleDashboard.recent_events[2]),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        if (url === "/api/events/4/retry" && init?.method === "POST") {
          return new Response(
            JSON.stringify({
              ...sampleDashboard.recent_events[3],
              status: "succeeded",
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        if (url === "/api/sync/gmail" && init?.method === "POST") {
          return new Response(JSON.stringify({ enabled: true, processed: 0 }), {
            status: 200,
            headers: { "content-type": "application/json" },
          });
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
    expect(screen.getByText("auじぶん銀行")).toBeTruthy();

    // Switch to History tab and click retry + rerun + Gmail sync
    const historyTab = screen.getByRole("tab", { name: /履歴/ });
    await fireEvent.click(historyTab);

    expect(await screen.findByText("クレカ速報")).toBeTruthy();
    expect(await screen.findByText("サービス登録")).toBeTruthy();
    expect(
      screen.getAllByText("service-ledger / サービス登録").length,
    ).toBeGreaterThanOrEqual(2);

    const retryBtns = await screen.findAllByRole("button", { name: "再試行" });
    await fireEvent.click(retryBtns[0]);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith("/api/events/1/retry", {
        method: "POST",
      });
    });

    await waitFor(() => {
      expect((retryBtns[1] as HTMLButtonElement).disabled).toBe(false);
    });
    await fireEvent.click(retryBtns[1]);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith("/api/events/4/retry", {
        method: "POST",
      });
    });

    const rerunBtns = (await screen.findAllByRole("button", {
      name: "再実行",
    })) as HTMLButtonElement[];
    await waitFor(() => {
      expect(rerunBtns[0].disabled).toBe(false);
    });
    await fireEvent.click(rerunBtns[0]);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith("/api/events/2/rerun", {
        method: "POST",
      });
    });

    await waitFor(() => {
      expect(rerunBtns[1].disabled).toBe(false);
    });
    await fireEvent.click(rerunBtns[1]);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith("/api/events/3/rerun", {
        method: "POST",
      });
    });

    const gmailSyncBtn = await screen.findByRole("button", {
      name: "Gmail 同期",
    });
    await fireEvent.click(gmailSyncBtn);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith("/api/sync/gmail", {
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

  it("uploads single and multiple images in one multipart request and shows API errors", async () => {
    const uploadedBatches: File[][] = [];
    let failNextUpload = false;

    const fetchMock = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if (url === "/api/dashboard") {
          return new Response(JSON.stringify(sampleDashboard), {
            status: 200,
            headers: { "content-type": "application/json" },
          });
        }
        if (url === "/api/ingest/file" && init?.method === "POST") {
          const form = init.body as FormData;
          const files = form
            .getAll("file")
            .filter((entry): entry is File => entry instanceof File);
          uploadedBatches.push(files);
          if (failNextUpload) {
            return new Response(
              JSON.stringify({
                error: "invalid",
                message: "too many files in one upload (max 20)",
              }),
              {
                status: 400,
                headers: { "content-type": "application/json" },
              },
            );
          }
          return new Response(
            JSON.stringify({
              event_id: 99,
              detected_kind: "image_document",
              status: "succeeded",
              import_report: null,
              moneytree_sync_todo_closed: false,
              runway_summary: null,
              document: sampleDashboard.recent_documents[0],
              event: {
                ...sampleDashboard.recent_events[0],
                id: 99,
                event_type: "file_image",
                summary: "書類登録完了: 水道局（連携 2 件中 0 件失敗）",
                status: "succeeded",
              },
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response("not found", { status: 404 });
      },
    );
    vi.stubGlobal("fetch", fetchMock);

    const { container } = render(App);

    await waitFor(() => {
      expect(screen.getByText("¥135,000")).toBeTruthy();
    });

    const input = container.querySelector(
      "#intake-file",
    ) as HTMLInputElement | null;
    expect(input).toBeTruthy();
    expect(input?.multiple).toBe(true);
    expect(input?.accept).toContain(".jpg");
    expect(input?.accept).toContain(".webp");

    // 1. Multi-image selection via input + submit button
    const img1 = new File([new Uint8Array([0xff, 0xd8, 0xff])], "page1.jpg", {
      type: "image/jpeg",
    });
    const img2 = new File(
      [new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])],
      "page2.png",
      { type: "image/png" },
    );
    Object.defineProperty(input, "files", {
      value: [img1, img2],
      configurable: true,
    });
    await fireEvent.change(input!);
    expect(screen.getByText(/選択中: 2 件/)).toBeTruthy();

    const submitBtn = screen.getByRole("button", { name: "取り込む" });
    await fireEvent.click(submitBtn);

    await waitFor(() => {
      expect(uploadedBatches.length).toBe(1);
    });
    expect(uploadedBatches[0].map((f) => f.name)).toEqual([
      "page1.jpg",
      "page2.png",
    ]);
    await waitFor(() => {
      expect(screen.getByRole("status").textContent).toContain(
        "書類登録完了: 水道局",
      );
    });

    // 2. Multi-image drop sends one bundled request
    const formEl = container.querySelector("form.drop-zone")!;
    const img3 = new File([new Uint8Array([0xff, 0xd8, 0xff])], "drop1.jpg", {
      type: "image/jpeg",
    });
    const img4 = new File([new Uint8Array([0xff, 0xd8, 0xff])], "drop2.webp", {
      type: "image/webp",
    });
    await fireEvent.drop(formEl, {
      dataTransfer: { files: [img3, img4] },
    });

    await waitFor(() => {
      expect(uploadedBatches.length).toBe(2);
    });
    expect(uploadedBatches[1].map((f) => f.name)).toEqual([
      "drop1.jpg",
      "drop2.webp",
    ]);

    // 3. Server 400 error displays alert banner
    failNextUpload = true;
    await fireEvent.drop(formEl, {
      dataTransfer: { files: [img1] },
    });
    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain(
        "too many files in one upload (max 20)",
      );
    });
  });

  it("runs Gmail service audit from overview and history tabs and shows counts and errors", async () => {
    let failAudit = false;
    const dashboardWithAuditEvent: DashboardResponse = {
      ...sampleDashboard,
      recent_events: [
        {
          id: 5,
          event_type: "gmail_service_audit",
          source: "gmail",
          dedup_key: null,
          summary:
            "Gmail サービス棚卸し完了（走査 120 件 / 新規登録 4 件 / 重複スキップ 2 件）",
          payload_json: {
            scanned_messages: 120,
            registered: 4,
            skipped_duplicate: 2,
            completed: true,
          },
          status: "succeeded",
          created_at: "2026-05-10T04:00:00Z",
          updated_at: "2026-05-10T04:00:00Z",
          actions: [
            {
              id: 50,
              event_id: 5,
              action_key: "service:audit:example-cloud.jp",
              target_service: "service_ledger",
              action_type: "service_upsert",
              status: "succeeded",
              remote_id: "56",
              error_message: null,
              attempts: 1,
              created_at: "2026-05-10T04:00:00Z",
              updated_at: "2026-05-10T04:00:00Z",
            },
          ],
        },
        ...sampleDashboard.recent_events,
      ],
    };

    const fetchMock = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if (url === "/api/dashboard") {
          return new Response(JSON.stringify(dashboardWithAuditEvent), {
            status: 200,
            headers: { "content-type": "application/json" },
          });
        }
        if (url === "/api/sync/gmail-services" && init?.method === "POST") {
          if (failAudit) {
            return new Response(
              JSON.stringify({ message: "IMAP connection dropped" }),
              {
                status: 502,
                headers: { "content-type": "application/json" },
              },
            );
          }
          return new Response(
            JSON.stringify({
              enabled: true,
              service_ledger_enabled: true,
              event_id: 5,
              mailbox: "INBOX",
              uidvalidity: 7001,
              last_uid: 120,
              completed: true,
              scanned_messages: 120,
              chunks_fetched: 2,
              candidate_services: 6,
              registered: 4,
              skipped_duplicate: 2,
              failed: 0,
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
      expect(screen.getByText("Gmail サービス棚卸し")).toBeTruthy();
    });
    expect(screen.getByText("走査 120 件")).toBeTruthy();
    expect(screen.getByText("新規登録 4 件")).toBeTruthy();
    expect(screen.getByText("重複スキップ 2 件")).toBeTruthy();

    const auditBtn = screen.getByRole("button", { name: "サービス棚卸し" });
    await fireEvent.click(auditBtn);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith("/api/sync/gmail-services", {
        method: "POST",
      });
    });
    await waitFor(() => {
      expect(screen.getByRole("status").textContent).toContain(
        "Gmail サービス棚卸し完了",
      );
    });

    // Switch to History tab, verify audit event & filter, and verify error banner
    await fireEvent.click(screen.getByRole("tab", { name: /履歴/ }));
    expect(await screen.findByText("Gmailサービス棚卸し")).toBeTruthy();

    const typeSelect = screen.getByLabelText("種別") as HTMLSelectElement;
    await fireEvent.change(typeSelect, { target: { value: "service_audit" } });
    expect(
      screen.getByText(
        /Gmail サービス棚卸し完了（走査 120 件 \/ 新規登録 4 件 \/ 重複スキップ 2 件）/,
      ),
    ).toBeTruthy();

    failAudit = true;
    const historyAuditBtn = screen.getByRole("button", {
      name: "サービス棚卸し",
    });
    await fireEvent.click(historyAuditBtn);
    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain(
        "IMAP connection dropped",
      );
    });
  });

  it("renders procedure docs, remind_at timestamps, and calendar/reminder history events", async () => {
    const dashboardWithCalendar: DashboardResponse = {
      ...sampleDashboard,
      service_health: {
        ...sampleDashboard.service_health,
        google_calendar: "ok",
      },
      calendar_enabled: true,
      open_todos: [
        {
          id: "todo-remind",
          title: "市役所へ電話する",
          url: "http://homeserver:5001/documents/99",
          due: "2026-12-09",
          remind_at: "2026-12-09T12:00",
          source: "home-butler",
          external_key: "shoebox:doc:99",
          done_at: null,
          body: "",
        },
      ],
      recent_documents: [
        {
          id: 99,
          source_filename: "mynumber.pdf",
          display_name: "マイナンバーカード有効期限通知.pdf",
          doc_type: "other",
          doc_nature: "procedure",
          payment_status: "unknown",
          payment_method: "unknown",
          due_date: "2026-09-30",
          amount: null,
          issuer: "市区町村",
          summary: "電子証明書の更新手続き",
          created_at: "2026-06-01T00:00:00Z",
          updated_at: "2026-06-01T00:00:00Z",
        },
      ],
      recent_events: [
        {
          id: 101,
          event_type: "calendar_sync",
          source: "home-butler",
          dedup_key: null,
          summary:
            "カレンダー期限巡回完了（対象 1 件 / ToDo投入 1 件 / 通知 1 件 / 失敗 0 件）",
          status: "succeeded",
          created_at: "2026-09-23T00:00:00Z",
          updated_at: "2026-09-23T00:00:00Z",
          actions: [
            {
              id: 201,
              event_id: 101,
              action_key: "calendar:upsert:shoebox:doc:99",
              target_service: "google_calendar",
              action_type: "calendar_upsert",
              status: "succeeded",
              remote_id: "gcal-evt-1",
              error_message: null,
              attempts: 1,
              created_at: "2026-09-23T00:00:00Z",
              updated_at: "2026-09-23T00:00:00Z",
            },
          ],
        },
        {
          id: 102,
          event_type: "todo_reminder",
          source: "home-butler",
          dedup_key: null,
          summary: "ToDo 時刻リマインド送信（1 件）",
          status: "succeeded",
          created_at: "2026-12-09T03:00:00Z",
          updated_at: "2026-12-09T03:00:00Z",
          actions: [],
        },
        {
          id: 103,
          event_type: "morning_briefing",
          source: "home-butler",
          dedup_key: null,
          summary: "おはようブリーフィング（未完了 ToDo 1 件）",
          status: "succeeded",
          created_at: "2026-12-09T22:00:00Z",
          updated_at: "2026-12-09T22:00:00Z",
          actions: [],
        },
      ],
    };

    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response(JSON.stringify(dashboardWithCalendar), {
            status: 200,
            headers: { "content-type": "application/json" },
          }),
      ),
    );

    render(App);

    expect(await screen.findByText("市役所へ電話する")).toBeTruthy();
    expect(screen.getByText("通知: 2026-12-09 12:00")).toBeTruthy();
    expect(screen.getByText("手続き")).toBeTruthy();

    await fireEvent.click(screen.getByRole("tab", { name: /履歴/ }));
    expect(await screen.findByText("カレンダー同期")).toBeTruthy();
    expect(screen.getByText("リマインド通知")).toBeTruthy();
    expect(screen.getByText("朝ブリーフィング")).toBeTruthy();
    expect(screen.getByText("Google カレンダー / カレンダー登録")).toBeTruthy();
  });

  it("completes briefing ToDo with in-progress feedback, error recovery retry, and empty state", async () => {
    let failFirstComplete = true;
    let resolvePending: (() => void) | null = null;

    const twoTodosDashboard: DashboardResponse = {
      ...sampleDashboard,
      open_todos: [
        {
          id: "todo-kyc",
          title: "【SBI証券】本人確認手続きのお願い",
          url: "https://www.sbisec.co.jp/kyc",
          due: "2026-05-31",
          source: "gmail",
          external_key: "gmail:msg:kyc@sbisec.co.jp",
          done_at: null,
          body: "送信元: SBI証券 (info@sbisec.co.jp)",
        },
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
    };

    const fetchMock = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if (url === "/api/dashboard") {
          return new Response(JSON.stringify(twoTodosDashboard), {
            status: 200,
            headers: { "content-type": "application/json" },
          });
        }
        if (url === "/api/todos/todo-kyc/complete" && init?.method === "POST") {
          if (failFirstComplete) {
            failFirstComplete = false;
            return new Response(
              JSON.stringify({
                error: "downstream_error",
                message: "todo-list temporarily unavailable",
              }),
              {
                status: 502,
                headers: { "content-type": "application/json" },
              },
            );
          }
          await new Promise<void>((resolve) => {
            resolvePending = resolve;
          });
          return new Response(
            JSON.stringify({
              todo: {
                ...twoTodosDashboard.open_todos[0],
                done_at: "2026-05-10T05:00:00Z",
              },
              briefing: {
                date: "2026-05-10",
                latest_seq: 1,
                count: 1,
                open_todos: [twoTodosDashboard.open_todos[1]],
                due_this_week: [],
                unread_reminders: [],
                notifications: [],
              },
              seq: 1,
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        if (url === "/api/todos/todo-1/complete" && init?.method === "POST") {
          return new Response(
            JSON.stringify({
              todo: {
                ...twoTodosDashboard.open_todos[1],
                done_at: "2026-05-10T05:05:00Z",
              },
              briefing: {
                date: "2026-05-10",
                latest_seq: 2,
                count: 0,
                open_todos: [],
                due_this_week: [],
                unread_reminders: [],
                notifications: [],
              },
              seq: 2,
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response("not found", { status: 404 });
      },
    );
    vi.stubGlobal("fetch", fetchMock);

    render(App);

    const firstCompleteBtn = await screen.findByRole("button", {
      name: "「【SBI証券】本人確認手続きのお願い」を完了にする",
    });
    await fireEvent.click(firstCompleteBtn);

    // 1. Upstream 502 error renders inline alert with retry and dismiss controls.
    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain(
        "todo-list temporarily unavailable",
      );
    });

    // 2. Retry shows in-progress state ("完了中…") and disables buttons until resolved.
    const retryBtn = screen.getByRole("button", { name: "再試行" });
    await fireEvent.click(retryBtn);

    await waitFor(() => {
      expect(screen.getByText("完了中…")).toBeTruthy();
    });
    expect((firstCompleteBtn as HTMLButtonElement).disabled).toBe(true);

    resolvePending!();

    await waitFor(() => {
      expect(screen.getByRole("status").textContent).toContain(
        "「【SBI証券】本人確認手続きのお願い」を完了にしました（残り 1 件）",
      );
    });
    expect(
      screen.queryByRole("button", {
        name: "「【SBI証券】本人確認手続きのお願い」を完了にする",
      }),
    ).toBeNull();

    // 3. Completing the last ToDo transitions cleanly to the empty state.
    const lastBtn = screen.getByRole("button", {
      name: "「生活費口座 へ 2026-05-26 15:00 までに ¥35,000 入金する」を完了にする",
    });
    await fireEvent.click(lastBtn);

    await waitFor(() => {
      expect(screen.getByText("未完了の ToDo はありません。")).toBeTruthy();
    });
  });
});
