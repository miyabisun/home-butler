<script lang="ts">
  import { onMount } from "svelte";
  import {
    completeTodo,
    fetchDashboard,
    rerunEvent,
    retryEvent,
    triggerGmailServicesSync,
    triggerGmailSync,
    triggerReconcileCheck,
    triggerShoeboxSync,
    uploadFiles,
    type DashboardResponse,
    type FileIngestResponse,
    type GmailServiceAuditResponse,
  } from "./lib/api";
  import { createThemeState } from "./lib/theme.svelte";
  import HistoryTab from "./pages/HistoryTab.svelte";
  import OverviewTab from "./pages/OverviewTab.svelte";

  type TabId = "overview" | "history";

  const theme = createThemeState();

  let activeTab = $state<TabId>("overview");
  let dashboard = $state<DashboardResponse | null>(null);
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  let busyAction = $state<string | null>(null);
  let retryingId = $state<number | null>(null);
  let completingTodoId = $state<string | null>(null);
  let todoNotice = $state<string | null>(null);
  let todoError = $state<string | null>(null);
  let failedTodoId = $state<string | null>(null);
  let lastIngest = $state<FileIngestResponse | null>(null);
  let ingestError = $state<string | null>(null);
  let lastServiceAudit = $state<GmailServiceAuditResponse | null>(null);
  let serviceAuditError = $state<string | null>(null);
  let focusedEventId = $state<number | null>(null);
  let helpDialogEl = $state<HTMLDialogElement | null>(null);

  let failedCount = $derived(
    (dashboard?.recent_events ?? []).filter((e) => e.status !== "succeeded")
      .length,
  );

  async function loadDashboard() {
    loadError = null;
    try {
      dashboard = await fetchDashboard();
    } catch (err) {
      loadError = err instanceof Error ? err.message : "読込に失敗しました";
    } finally {
      loading = false;
    }
  }

  async function handleUpload(files: File[]) {
    if (files.length === 0) {
      return;
    }
    busyAction = "upload";
    ingestError = null;
    try {
      lastIngest = await uploadFiles(files);
      await loadDashboard();
    } catch (err) {
      ingestError =
        err instanceof Error ? err.message : "取り込みに失敗しました";
    } finally {
      busyAction = null;
    }
  }

  async function handleReconcileCheck() {
    busyAction = "reconcile";
    ingestError = null;
    try {
      await triggerReconcileCheck();
      await loadDashboard();
    } catch (err) {
      ingestError =
        err instanceof Error ? err.message : "突合チェックに失敗しました";
    } finally {
      busyAction = null;
    }
  }

  async function handleShoeboxSync() {
    busyAction = "shoebox";
    ingestError = null;
    try {
      await triggerShoeboxSync();
      await loadDashboard();
    } catch (err) {
      ingestError =
        err instanceof Error ? err.message : "書面同期に失敗しました";
    } finally {
      busyAction = null;
    }
  }

  async function handleRetry(eventId: number) {
    retryingId = eventId;
    try {
      await retryEvent(eventId);
      await loadDashboard();
    } catch (err) {
      loadError = err instanceof Error ? err.message : "再試行に失敗しました";
    } finally {
      retryingId = null;
    }
  }

  async function handleRerun(eventId: number) {
    retryingId = eventId;
    try {
      await rerunEvent(eventId);
      await loadDashboard();
    } catch (err) {
      loadError = err instanceof Error ? err.message : "再実行に失敗しました";
    } finally {
      retryingId = null;
    }
  }

  async function handleGmailSync() {
    busyAction = "gmail";
    loadError = null;
    try {
      await triggerGmailSync();
      await loadDashboard();
    } catch (err) {
      loadError =
        err instanceof Error ? err.message : "Gmail 同期に失敗しました";
    } finally {
      busyAction = null;
    }
  }

  async function handleCompleteTodo(todoId: string) {
    completingTodoId = todoId;
    todoError = null;
    failedTodoId = null;
    todoNotice = null;
    try {
      const res = await completeTodo(todoId);
      if (dashboard) {
        dashboard = {
          ...dashboard,
          open_todos: res.briefing.open_todos,
          moneytree_sync_pending: res.briefing.open_todos.some(
            (t) => t.external_key === "home-butler:moneytree-sync",
          ),
        };
      }
      todoNotice = `「${res.todo.title}」を完了にしました（残り ${res.briefing.count} 件）`;
    } catch (err) {
      failedTodoId = todoId;
      todoError =
        err instanceof Error ? err.message : "ToDo の完了に失敗しました";
    } finally {
      completingTodoId = null;
    }
  }

  function dismissTodoError() {
    todoError = null;
    failedTodoId = null;
  }

  async function handleGmailServicesSync() {
    busyAction = "gmail_services";
    serviceAuditError = null;
    try {
      lastServiceAudit = await triggerGmailServicesSync();
      await loadDashboard();
    } catch (err) {
      serviceAuditError =
        err instanceof Error
          ? err.message
          : "Gmail サービス棚卸しに失敗しました";
    } finally {
      busyAction = null;
    }
  }

  function handleTabKeydown(event: KeyboardEvent) {
    if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
      event.preventDefault();
      activeTab = activeTab === "overview" ? "history" : "overview";
    }
  }

  function openHelp() {
    if (helpDialogEl && !helpDialogEl.open) {
      helpDialogEl.showModal();
    }
  }

  function closeHelp() {
    if (helpDialogEl?.open) {
      helpDialogEl.close();
    }
  }

  function handleGlobalKeydown(event: KeyboardEvent) {
    if (event.ctrlKey || event.metaKey || event.altKey || event.isComposing) {
      return;
    }
    const target = event.target as HTMLElement | null;
    const tag = target?.tagName?.toLowerCase();
    if (tag === "input" || tag === "textarea" || tag === "select") {
      return;
    }
    if (event.key === "?") {
      event.preventDefault();
      if (helpDialogEl?.open) {
        closeHelp();
      } else {
        openHelp();
      }
      return;
    }
    if (helpDialogEl?.open) {
      return;
    }
    if (activeTab === "history" && dashboard) {
      const list = dashboard.recent_events;
      if (list.length === 0) {
        return;
      }
      if (event.key === "j" || event.key === "k") {
        event.preventDefault();
        const idx = list.findIndex((e) => e.id === focusedEventId);
        const nextIdx =
          event.key === "j"
            ? idx < 0
              ? 0
              : Math.min(list.length - 1, idx + 1)
            : idx <= 0
              ? 0
              : idx - 1;
        focusedEventId = list[nextIdx].id;
      }
    }
  }

  onMount(() => {
    void loadDashboard();
    if (typeof EventSource === "undefined") {
      return;
    }
    let source: EventSource | null = null;
    try {
      source = new EventSource("/api/events?stream=true");
      source.addEventListener("briefing_updated", () => {
        void loadDashboard();
      });
    } catch {
      source = null;
    }
    return () => {
      source?.close();
    };
  });
</script>

<svelte:window onkeydown={handleGlobalKeydown} />

<header class="app-header">
  <h1 class="app-title">home-butler</h1>
  <div class="header-actions">
    <button
      type="button"
      class="icon-btn"
      aria-label="キーボードショートカット"
      onclick={openHelp}
    >
      ?
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label={theme.current === "dark"
        ? "明色テーマに切替"
        : "暗色テーマに切替"}
      onclick={() => theme.toggle()}
    >
      {#if theme.current === "dark"}
        <svg
          width="18"
          height="18"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          aria-hidden="true"
        >
          <circle cx="12" cy="12" r="5" />
          <path
            d="M12 1v2M12 21v2M4.22 4.22l1.42 1.42M18.36 18.36l1.42 1.42M1 12h2M21 12h2M4.22 19.78l1.42-1.42M18.36 5.64l1.42-1.42"
          />
        </svg>
      {:else}
        <svg
          width="18"
          height="18"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          aria-hidden="true"
        >
          <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
        </svg>
      {/if}
    </button>
  </div>
</header>

<nav class="sub-header" aria-label="画面切替">
  <div class="tabs" role="tablist" tabindex="0" onkeydown={handleTabKeydown}>
    <button
      id="tab-overview"
      type="button"
      class="tab"
      role="tab"
      aria-selected={activeTab === "overview"}
      aria-controls="panel-overview"
      onclick={() => (activeTab = "overview")}
    >
      概要
    </button>
    <button
      id="tab-history"
      type="button"
      class="tab"
      role="tab"
      aria-selected={activeTab === "history"}
      aria-controls="panel-history"
      onclick={() => (activeTab = "history")}
    >
      履歴
      {#if failedCount > 0}
        <span class="badge badge-danger tabular-nums">{failedCount}</span>
      {/if}
    </button>
  </div>
</nav>

<main class="content">
  {#if loading}
    <div class="card" role="status">
      <p class="muted">読み込み中…</p>
    </div>
  {:else if loadError && !dashboard}
    <div class="alert-banner" role="alert">
      <span>ダッシュボードの読み込みに失敗しました: {loadError}</span>
      <button
        type="button"
        class="btn btn-primary"
        onclick={() => void loadDashboard()}
      >
        再読込
      </button>
    </div>
  {:else if dashboard}
    {#if loadError}
      <div class="alert-banner" role="alert">
        <span>{loadError}</span>
        <button type="button" class="btn" onclick={() => void loadDashboard()}>
          再読込
        </button>
      </div>
    {/if}

    {#if activeTab === "overview"}
      <div
        id="panel-overview"
        role="tabpanel"
        aria-labelledby="tab-overview"
        style="display: flex; flex-direction: column; gap: var(--sp-5);"
      >
        <OverviewTab
          {dashboard}
          {busyAction}
          {completingTodoId}
          {todoNotice}
          {todoError}
          {failedTodoId}
          {lastIngest}
          {ingestError}
          {lastServiceAudit}
          {serviceAuditError}
          onUpload={(files) => void handleUpload(files)}
          onCompleteTodo={(id) => void handleCompleteTodo(id)}
          onDismissTodoError={dismissTodoError}
          onReconcileCheck={() => void handleReconcileCheck()}
          onShoeboxSync={() => void handleShoeboxSync()}
          onGmailServicesSync={() => void handleGmailServicesSync()}
          onRefresh={() => void loadDashboard()}
        />
      </div>
    {:else}
      <div id="panel-history" role="tabpanel" aria-labelledby="tab-history">
        <HistoryTab
          events={dashboard.recent_events}
          gmailEnabled={Boolean(dashboard.gmail_enabled)}
          syncingGmail={busyAction === "gmail"}
          syncingGmailServices={busyAction === "gmail_services"}
          {lastServiceAudit}
          {serviceAuditError}
          {retryingId}
          {focusedEventId}
          onRetry={(id) => void handleRetry(id)}
          onRerun={(id) => void handleRerun(id)}
          onGmailSync={() => void handleGmailSync()}
          onGmailServicesSync={() => void handleGmailServicesSync()}
          onRefresh={() => void loadDashboard()}
        />
      </div>
    {/if}
  {/if}
</main>

<dialog
  bind:this={helpDialogEl}
  class="help-dialog"
  aria-labelledby="help-dialog-title"
>
  <h2 id="help-dialog-title" class="section-title">キーボードショートカット</h2>
  <ul class="shortcut-list">
    <li>
      <span>履歴の次 / 前のイベントへ移動</span><span
        ><kbd>j</kbd> / <kbd>k</kbd></span
      >
    </li>
    <li>
      <span>タブ切替（タブ欄フォーカス時）</span><span
        ><kbd>←</kbd> / <kbd>→</kbd></span
      >
    </li>
    <li><span>このヘルプを開閉</span><span><kbd>?</kbd></span></li>
    <li><span>ダイアログを閉じる</span><span><kbd>Esc</kbd></span></li>
  </ul>
  <button type="button" class="btn" onclick={closeHelp}>閉じる</button>
</dialog>
