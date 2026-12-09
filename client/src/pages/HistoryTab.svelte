<script lang="ts">
  import {
    actionTypeLabel,
    classificationLabel,
    eventTypeLabel,
    formatDateShort,
    statusLabel,
    targetServiceLabel,
    type EventWithActions,
    type GmailServiceAuditResponse,
  } from "../lib/api";

  interface Props {
    events: EventWithActions[];
    gmailEnabled: boolean;
    syncingGmail: boolean;
    syncingGmailServices: boolean;
    lastServiceAudit: GmailServiceAuditResponse | null;
    serviceAuditError: string | null;
    retryingId: number | null;
    focusedEventId: number | null;
    onRetry: (eventId: number) => void;
    onRerun: (eventId: number) => void;
    onGmailSync: () => void;
    onGmailServicesSync: () => void;
    onRefresh: () => void;
  }

  let {
    events,
    gmailEnabled,
    syncingGmail,
    syncingGmailServices,
    lastServiceAudit,
    serviceAuditError,
    retryingId,
    focusedEventId,
    onRetry,
    onRerun,
    onGmailSync,
    onGmailServicesSync,
    onRefresh,
  }: Props = $props();

  let typeFilter = $state<string>("all");
  let statusFilter = $state<string>("all");

  let filteredEvents = $derived(
    events.filter((ev) => {
      if (typeFilter === "gmail" && ev.event_type !== "gmail_message") {
        return false;
      }
      if (
        typeFilter === "service_audit" &&
        ev.event_type !== "gmail_service_audit"
      ) {
        return false;
      }
      if (
        typeFilter === "other" &&
        (ev.event_type === "gmail_message" ||
          ev.event_type === "gmail_service_audit")
      ) {
        return false;
      }
      if (statusFilter !== "all" && ev.status !== statusFilter) {
        return false;
      }
      return true;
    }),
  );

  function auditMetric(ev: EventWithActions, key: string): number | null {
    const raw = ev.payload_json?.[key];
    return typeof raw === "number" ? raw : null;
  }

  function gmailClassification(ev: EventWithActions): string | null {
    const raw = ev.payload_json?.classification_kind;
    return typeof raw === "string" && raw.length > 0 ? raw : null;
  }

  function gmailSender(ev: EventWithActions): string | null {
    const raw = ev.payload_json?.from;
    return typeof raw === "string" && raw.length > 0 ? raw : null;
  }

  function gmailSubject(ev: EventWithActions): string | null {
    const raw = ev.payload_json?.subject;
    return typeof raw === "string" && raw.length > 0 ? raw : null;
  }
</script>

<section aria-labelledby="history-heading">
  <div class="section-header">
    <h2 id="history-heading" class="section-title">監査ログ・メール振り分け</h2>
    <div class="toolbar">
      <span class="filter-field">
        <label for="event-type-filter" class="muted">種別</label>
        <select
          id="event-type-filter"
          class="select-input"
          bind:value={typeFilter}
        >
          <option value="all">すべて</option>
          <option value="gmail">メール振り分け</option>
          <option value="service_audit">サービス棚卸し</option>
          <option value="other">その他</option>
        </select>
      </span>
      <span class="filter-field">
        <label for="event-status-filter" class="muted">状態</label>
        <select
          id="event-status-filter"
          class="select-input"
          bind:value={statusFilter}
        >
          <option value="all">すべて</option>
          <option value="succeeded">成功</option>
          <option value="partial_failure">一部失敗</option>
          <option value="failed">失敗</option>
        </select>
      </span>
      {#if gmailEnabled}
        <button
          type="button"
          class="btn"
          disabled={syncingGmail || syncingGmailServices}
          onclick={onGmailSync}
        >
          {syncingGmail ? "同期中…" : "Gmail 同期"}
        </button>
        <button
          type="button"
          class="btn"
          disabled={syncingGmail || syncingGmailServices}
          onclick={onGmailServicesSync}
        >
          {syncingGmailServices ? "棚卸し中…" : "サービス棚卸し"}
        </button>
      {/if}
      <button type="button" class="btn btn-primary" onclick={onRefresh}>
        再読込
      </button>
    </div>
  </div>

  {#if serviceAuditError}
    <div class="alert-banner" role="alert" style="margin-bottom: var(--sp-3)">
      <span>Gmail サービス棚卸しエラー: {serviceAuditError}</span>
    </div>
  {/if}

  {#if lastServiceAudit}
    <div class="status-banner" role="status" style="margin-bottom: var(--sp-3)">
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
  {/if}

  {#if filteredEvents.length === 0}
    <div class="card">
      <p class="muted">該当するイベント履歴はありません。</p>
    </div>
  {:else}
    <div class="item-list">
      {#each filteredEvents as ev (ev.id)}
        {@const clsKind = gmailClassification(ev)}
        {@const sender = gmailSender(ev)}
        {@const subject = gmailSubject(ev)}
        <article
          class="event-card"
          class:focused={focusedEventId === ev.id}
          data-event-id={ev.id}
        >
          <div class="item-row-head">
            <span class="item-title">{ev.summary}</span>
            <div class="toolbar">
              {#if clsKind}
                <span class="badge badge-primary"
                  >{classificationLabel(clsKind)}</span
                >
              {/if}
              <span
                class="badge"
                class:badge-danger={ev.status === "failed"}
                class:badge-warning={ev.status === "partial_failure"}
              >
                {statusLabel(ev.status)}
              </span>
              {#if ev.event_type === "gmail_message"}
                <button
                  type="button"
                  class="btn"
                  disabled={retryingId !== null}
                  onclick={() => onRerun(ev.id)}
                >
                  {retryingId === ev.id ? "再実行中…" : "再実行"}
                </button>
              {:else if ev.status !== "succeeded"}
                <button
                  type="button"
                  class="btn"
                  disabled={retryingId !== null}
                  onclick={() => onRetry(ev.id)}
                >
                  {retryingId === ev.id ? "再試行中…" : "再試行"}
                </button>
              {/if}
            </div>
          </div>

          <div class="item-meta tabular-nums">
            <span>#{ev.id}</span>
            <span>{eventTypeLabel(ev.event_type)}</span>
            <span>{ev.source}</span>
            <span>{formatDateShort(ev.created_at)}</span>
            {#if ev.event_type === "gmail_service_audit"}
              {@const scanned = auditMetric(ev, "scanned_messages")}
              {@const registered = auditMetric(ev, "registered")}
              {@const skipped = auditMetric(ev, "skipped_duplicate")}
              {#if scanned !== null}
                <span>走査 {scanned} 件</span>
              {/if}
              {#if registered !== null}
                <span>新規登録 {registered} 件</span>
              {/if}
              {#if skipped !== null}
                <span>重複スキップ {skipped} 件</span>
              {/if}
            {/if}
          </div>

          {#if ev.actions.length > 0 || sender || subject}
            <details class="event-details">
              <summary>
                詳細・下流アクション（{ev.actions.length} 件）
              </summary>
              {#if sender || subject}
                <div class="item-meta" style="margin-top: var(--sp-2)">
                  {#if sender}
                    <span>差出人: {sender}</span>
                  {/if}
                  {#if subject}
                    <span>件名: {subject}</span>
                  {/if}
                </div>
              {/if}
              {#if ev.actions.length > 0}
                <ul class="action-list">
                  {#each ev.actions as act (act.id)}
                    <li class="action-row">
                      <div class="item-row-head">
                        <span
                          >{targetServiceLabel(act.target_service)} / {actionTypeLabel(
                            act.action_type,
                          )}</span
                        >
                        <span
                          class="badge"
                          class:badge-danger={act.status === "failed"}
                        >
                          {statusLabel(act.status)}
                        </span>
                      </div>
                      <div class="item-meta tabular-nums">
                        <span>試行: {act.attempts} 回</span>
                        {#if act.remote_id}
                          <span>ID: {act.remote_id}</span>
                        {/if}
                        {#if act.error_message}
                          <span>原因: {act.error_message}</span>
                        {/if}
                      </div>
                    </li>
                  {/each}
                </ul>
              {/if}
            </details>
          {/if}
        </article>
      {/each}
    </div>
  {/if}
</section>
