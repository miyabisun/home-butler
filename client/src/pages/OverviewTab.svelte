<script lang="ts">
  import {
    docNatureLabel,
    formatDateShort,
    formatYen,
    type DashboardResponse,
    type FileIngestResponse,
    type GmailServiceAuditResponse,
  } from "../lib/api";

  interface Props {
    dashboard: DashboardResponse;
    busyAction: string | null;
    completingTodoId: string | null;
    todoNotice: string | null;
    todoError: string | null;
    failedTodoId: string | null;
    lastIngest: FileIngestResponse | null;
    ingestError: string | null;
    lastServiceAudit: GmailServiceAuditResponse | null;
    serviceAuditError: string | null;
    onUpload: (files: File[]) => void;
    onCompleteTodo: (todoId: string) => void;
    onDismissTodoError: () => void;
    onReconcileCheck: () => void;
    onShoeboxSync: () => void;
    onGmailServicesSync: () => void;
    onRefresh: () => void;
  }

  let {
    dashboard,
    busyAction,
    completingTodoId,
    todoNotice,
    todoError,
    failedTodoId,
    lastIngest,
    ingestError,
    lastServiceAudit,
    serviceAuditError,
    onUpload,
    onCompleteTodo,
    onDismissTodoError,
    onReconcileCheck,
    onShoeboxSync,
    onGmailServicesSync,
    onRefresh,
  }: Props = $props();

  let selectedFiles = $state<File[]>([]);
  let dragging = $state(false);
  let fileInputEl = $state<HTMLInputElement | null>(null);

  let shortfalls = $derived(dashboard.runway?.shortfalls ?? []);
  let totalShortfall = $derived(
    shortfalls.reduce((sum, item) => sum + item.shortfall_yen, 0),
  );
  let earliestDeadline = $derived(
    shortfalls.length > 0 ? shortfalls[0].funding_deadline_at : null,
  );
  let auditSummary = $derived(dashboard.gmail_service_audit ?? null);
  let showServiceAuditCard = $derived(
    Boolean(dashboard.gmail_enabled) ||
      auditSummary !== null ||
      lastServiceAudit !== null,
  );

  function handleFileChange(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    selectedFiles = Array.from(input.files ?? []);
  }

  function handleDragOver(event: DragEvent) {
    event.preventDefault();
    dragging = true;
  }

  function handleDragLeave() {
    dragging = false;
  }

  function handleDrop(event: DragEvent) {
    event.preventDefault();
    dragging = false;
    const files = Array.from(event.dataTransfer?.files ?? []);
    if (files.length > 0) {
      selectedFiles = [];
      if (fileInputEl) {
        fileInputEl.value = "";
      }
      onUpload(files);
    }
  }

  function handleSubmit(event: SubmitEvent) {
    event.preventDefault();
    if (selectedFiles.length === 0) {
      return;
    }
    const files = [...selectedFiles];
    selectedFiles = [];
    if (fileInputEl) {
      fileInputEl.value = "";
    }
    onUpload(files);
  }
</script>

<section aria-label="家計・書類サマリー" class="kpi-grid">
  <article class="card">
    <p class="kpi-label">入金不足・期限</p>
    <p class="kpi-value tabular-nums">
      {#if shortfalls.length > 0}
        <span class="badge badge-danger">不足</span>
        {formatYen(totalShortfall)}
      {:else if dashboard.runway}
        不足なし
      {:else}
        未接続
      {/if}
    </p>
    <p class="kpi-sub tabular-nums">
      {#if earliestDeadline}
        最速期限: {earliestDeadline}
      {:else if dashboard.service_health.money_ledger === "error"}
        money-ledger 取得失敗
      {:else}
        口座残高は引落予定を満たしています
      {/if}
    </p>
  </article>

  <article class="card">
    <p class="kpi-label">実質自由資金</p>
    <p class="kpi-value tabular-nums">
      {#if dashboard.runway}
        {formatYen(dashboard.runway.free_cash_yen)}
      {:else}
        —
      {/if}
    </p>
    <p class="kpi-sub tabular-nums">
      {#if dashboard.runway}
        銀行残高 {formatYen(dashboard.runway.total_bank_cash_yen)}
      {:else}
        money-ledger 未取得
      {/if}
    </p>
  </article>

  <article class="card">
    <p class="kpi-label">最終 Moneytree 突合日・要確認</p>
    <p class="kpi-value tabular-nums">
      {formatDateShort(dashboard.runway?.last_reconciled_at)}
    </p>
    <p class="kpi-sub tabular-nums">
      要確認 {dashboard.review_count ?? 0} 件
      {#if dashboard.moneytree_sync_pending}
        ・<span class="badge badge-warning">突合催促あり</span>
      {/if}
      {#if dashboard.stale_accounts.length > 0}
        ・<span class="badge badge-danger"
          >要残高確認 {dashboard.stale_accounts.length} 件</span
        >
      {/if}
    </p>
  </article>

  <article class="card">
    <p class="kpi-label">未完 ToDo・新着書類</p>
    <p class="kpi-value tabular-nums">
      ToDo {dashboard.open_todos.length} 件 / 書類 {dashboard.recent_documents
        .length} 件
    </p>
    <p class="kpi-sub">
      {#if dashboard.service_health.todo_list === "error" || dashboard.service_health.shoebox === "error" || dashboard.service_health.service_ledger === "error"}
        一部サービスへ接続できません
      {:else}
        連携サービス稼働中
      {/if}
    </p>
  </article>
</section>

<section class="card" aria-labelledby="intake-heading">
  <div class="section-header">
    <h2 id="intake-heading" class="section-title">明細・書類の取り込み</h2>
    <div class="toolbar">
      <button
        type="button"
        class="btn"
        disabled={busyAction !== null}
        onclick={onReconcileCheck}
      >
        {busyAction === "reconcile" ? "確認中…" : "突合チェック"}
      </button>
      <button
        type="button"
        class="btn"
        disabled={busyAction !== null}
        onclick={onShoeboxSync}
      >
        {busyAction === "shoebox" ? "同期中…" : "書面同期"}
      </button>
      <button
        type="button"
        class="btn"
        disabled={busyAction !== null}
        onclick={onRefresh}
      >
        再読込
      </button>
    </div>
  </div>

  <form
    class="drop-zone"
    class:dragging
    ondragover={handleDragOver}
    ondragleave={handleDragLeave}
    ondrop={handleDrop}
    onsubmit={handleSubmit}
  >
    <label for="intake-file" class="muted">
      Moneytree CSV / XLSX・MoneyForward CSV・請求書 PDF /
      画像（JPEG・PNG・WebP、最大 20 枚）をドロップまたは選択
    </label>
    <div class="drop-controls">
      <input
        id="intake-file"
        bind:this={fileInputEl}
        class="file-input"
        type="file"
        multiple
        accept=".csv,.xlsx,.pdf,.jpg,.jpeg,.png,.webp,application/pdf,text/csv,image/jpeg,image/png,image/webp"
        onchange={handleFileChange}
      />
      <button
        type="submit"
        class="btn btn-primary"
        disabled={selectedFiles.length === 0 || busyAction !== null}
      >
        {busyAction === "upload" ? "取り込み中…" : "取り込む"}
      </button>
    </div>
    {#if selectedFiles.length > 1}
      <p class="muted tabular-nums" style="margin: 0">
        選択中: {selectedFiles.length} 件（{selectedFiles[0].name} ほか {selectedFiles.length -
          1} 件）
      </p>
    {/if}
  </form>

  {#if ingestError}
    <div class="alert-banner" role="alert" style="margin-top: var(--sp-3)">
      <span>取り込みエラー: {ingestError}</span>
    </div>
  {/if}

  {#if lastIngest}
    <div class="status-banner" role="status" style="margin-top: var(--sp-3)">
      <strong>{lastIngest.event.summary}</strong>
      {#if lastIngest.import_report}
        <span class="tabular-nums">
          （突合 {lastIngest.import_report.reconciled_tentative} 件・要確認
          {lastIngest.import_report.needs_review} 件
          {#if lastIngest.moneytree_sync_todo_closed}・催促 ToDo 自動完了{/if}）
        </span>
      {/if}
    </div>
  {/if}
</section>

{#if showServiceAuditCard}
  <section class="card" aria-labelledby="service-audit-heading">
    <div class="section-header">
      <div class="toolbar">
        <h2 id="service-audit-heading" class="section-title">
          Gmail サービス棚卸し
        </h2>
        {#if auditSummary}
          <span class="badge" class:badge-warning={!auditSummary.completed}>
            {auditSummary.completed ? "走査完了" : "途中まで走査済"}
          </span>
        {:else}
          <span class="badge">未実行</span>
        {/if}
      </div>
      {#if dashboard.gmail_enabled}
        <button
          type="button"
          class="btn"
          disabled={busyAction !== null}
          onclick={onGmailServicesSync}
        >
          {busyAction === "gmail_services" ? "棚卸し中…" : "サービス棚卸し"}
        </button>
      {/if}
    </div>

    {#if lastServiceAudit}
      <div class="status-banner" role="status">
        <strong>
          {lastServiceAudit.completed
            ? "Gmail サービス棚卸し完了"
            : "Gmail サービス棚卸し実行結果"}
        </strong>
        <span class="tabular-nums">
          （走査 {lastServiceAudit.scanned_messages} 件 / 新規登録 {lastServiceAudit.registered}
          件 / 重複スキップ {lastServiceAudit.skipped_duplicate} 件{#if lastServiceAudit.failed > 0}
            / 失敗 {lastServiceAudit.failed} 件{/if}）
        </span>
      </div>
    {:else if auditSummary}
      <div class="item-meta tabular-nums">
        <span>走査 {auditSummary.scanned_messages} 件</span>
        <span>新規登録 {auditSummary.registered} 件</span>
        <span>重複スキップ {auditSummary.skipped_duplicate} 件</span>
        {#if auditSummary.failed > 0}
          <span class="badge badge-danger">失敗 {auditSummary.failed} 件</span>
        {/if}
        <span>最終更新: {formatDateShort(auditSummary.updated_at)}</span>
      </div>
    {:else}
      <p class="muted" style="margin: 0">
        受信箱のヘッダから利用サービスを静的抽出し、service-ledger
        へ補完します。
      </p>
    {/if}

    {#if serviceAuditError}
      <div class="alert-banner" role="alert" style="margin-top: var(--sp-3)">
        <span>Gmail サービス棚卸しエラー: {serviceAuditError}</span>
      </div>
    {/if}
  </section>
{/if}

<div class="panel-grid">
  <section class="card" aria-labelledby="shortfall-heading">
    <div class="section-header">
      <h2 id="shortfall-heading" class="section-title">入金不足と期限</h2>
      <span class="badge tabular-nums">{shortfalls.length} 件</span>
    </div>
    {#if shortfalls.length === 0}
      <p class="muted">現在、入金不足の口座はありません。</p>
    {:else}
      <ul class="item-list">
        {#each shortfalls as item (item.shortfall_key)}
          <li class="item-row">
            <div class="item-row-head">
              <span class="item-title">{item.account_name}</span>
              <span class="badge badge-danger tabular-nums">
                不足 {formatYen(item.shortfall_yen)}
              </span>
            </div>
            <div class="item-meta tabular-nums">
              <span>期限: {item.funding_deadline_at}</span>
              <span>{item.title}</span>
            </div>
          </li>
        {/each}
      </ul>
    {/if}
    {#if dashboard.stale_accounts.length > 0}
      <div style="margin-top: var(--sp-3)">
        <p class="kpi-label">残高要確認・未確定請求</p>
        <ul class="item-list">
          {#each dashboard.stale_accounts as stale (stale.account_key)}
            <li class="item-row">
              <div class="item-row-head">
                <span class="item-title">{stale.account_key}</span>
                <span class="badge badge-warning">
                  {stale.flag_kind === "unconfirmed_bill"
                    ? "未確定請求"
                    : "残高要確認"}
                </span>
              </div>
              <div class="item-meta tabular-nums">
                <span>{stale.reason}</span>
                <span>{formatDateShort(stale.flagged_at)}</span>
              </div>
            </li>
          {/each}
        </ul>
      </div>
    {/if}
  </section>

  <section class="card" aria-labelledby="todos-heading">
    <div class="section-header">
      <h2 id="todos-heading" class="section-title">未完 ToDo</h2>
      <span class="badge tabular-nums">{dashboard.open_todos.length} 件</span>
    </div>
    {#if todoError}
      <div class="alert-banner" role="alert" style="margin-bottom: var(--sp-3)">
        <span>ToDo 完了エラー: {todoError}</span>
        <div class="toolbar">
          {#if failedTodoId}
            <button
              type="button"
              class="btn btn-sm"
              disabled={completingTodoId !== null}
              onclick={() => failedTodoId && onCompleteTodo(failedTodoId)}
            >
              再試行
            </button>
          {/if}
          <button
            type="button"
            class="btn btn-quiet btn-sm"
            onclick={onDismissTodoError}
          >
            閉じる
          </button>
        </div>
      </div>
    {/if}
    {#if todoNotice}
      <div
        class="success-banner"
        role="status"
        style="margin-bottom: var(--sp-3)"
      >
        {todoNotice}
      </div>
    {/if}
    {#if dashboard.service_health.todo_list === "error"}
      <p class="muted">todo-list から取得できませんでした。</p>
    {:else if dashboard.open_todos.length === 0}
      <p class="muted">未完了の ToDo はありません。</p>
    {:else}
      <ul class="item-list">
        {#each dashboard.open_todos as todo (todo.id)}
          <li class="todo-row" data-todo-id={todo.id}>
            <div class="todo-main">
              {#if todo.url}
                <a
                  class="item-title"
                  href={todo.url}
                  target="_blank"
                  rel="noreferrer"
                >
                  {todo.title}
                </a>
              {:else}
                <span class="item-title">{todo.title}</span>
              {/if}
              <div class="item-meta tabular-nums">
                {#if todo.due}
                  <span>期限: {todo.due}</span>
                {/if}
                {#if todo.remind_at}
                  <span>通知: {todo.remind_at.replace("T", " ")}</span>
                {/if}
                {#if todo.source}
                  <span>{todo.source}</span>
                {/if}
              </div>
            </div>
            <div class="todo-action">
              <button
                type="button"
                class="btn btn-sm"
                disabled={completingTodoId !== null}
                aria-label={`「${todo.title}」を完了にする`}
                onclick={() => onCompleteTodo(todo.id)}
              >
                {completingTodoId === todo.id ? "完了中…" : "完了"}
              </button>
            </div>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <section class="card" aria-labelledby="docs-heading">
    <div class="section-header">
      <h2 id="docs-heading" class="section-title">新着書類</h2>
      <span class="badge tabular-nums"
        >{dashboard.recent_documents.length} 件</span
      >
    </div>
    {#if dashboard.service_health.shoebox === "error"}
      <p class="muted">shoebox から取得できませんでした。</p>
    {:else if dashboard.recent_documents.length === 0}
      <p class="muted">新着書類はありません。</p>
    {:else}
      <ul class="item-list">
        {#each dashboard.recent_documents.slice(0, 8) as doc (doc.id)}
          <li class="item-row">
            <div class="item-row-head">
              <span class="item-title">
                {doc.issuer || doc.display_name || doc.source_filename}
              </span>
              <span class="badge"
                >{doc.doc_type === "account_opening"
                  ? "アカウント開設"
                  : docNatureLabel(doc.doc_nature)}</span
              >
            </div>
            <div class="item-meta tabular-nums">
              {#if doc.amount !== null}
                <span>{formatYen(doc.amount)}</span>
              {/if}
              {#if doc.due_date}
                <span>期日: {doc.due_date}</span>
              {/if}
            </div>
          </li>
        {/each}
      </ul>
    {/if}
  </section>
</div>
