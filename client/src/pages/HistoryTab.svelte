<script lang="ts">
  import {
    formatDateShort,
    statusLabel,
    type EventWithActions,
  } from "../lib/api";

  interface Props {
    events: EventWithActions[];
    retryingId: number | null;
    focusedEventId: number | null;
    onRetry: (eventId: number) => void;
    onRefresh: () => void;
  }

  let { events, retryingId, focusedEventId, onRetry, onRefresh }: Props =
    $props();

  let statusFilter = $state<string>("all");

  let filteredEvents = $derived(
    statusFilter === "all"
      ? events
      : events.filter((ev) => ev.status === statusFilter),
  );
</script>

<section aria-labelledby="history-heading">
  <div class="section-header">
    <h2 id="history-heading" class="section-title">監査ログ・再試行</h2>
    <div class="toolbar">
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
      <button type="button" class="btn btn-primary" onclick={onRefresh}>
        再読込
      </button>
    </div>
  </div>

  {#if filteredEvents.length === 0}
    <div class="card">
      <p class="muted">該当するイベント履歴はありません。</p>
    </div>
  {:else}
    <div class="item-list">
      {#each filteredEvents as ev (ev.id)}
        <article
          class="event-card"
          class:focused={focusedEventId === ev.id}
          data-event-id={ev.id}
        >
          <div class="item-row-head">
            <span class="item-title">{ev.summary}</span>
            <div class="toolbar">
              <span
                class="badge"
                class:badge-danger={ev.status === "failed" ||
                  ev.status === "partial_failure"}
              >
                {statusLabel(ev.status)}
              </span>
              {#if ev.status !== "succeeded"}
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
            <span>{ev.event_type}</span>
            <span>{ev.source}</span>
            <span>{formatDateShort(ev.created_at)}</span>
          </div>

          {#if ev.actions.length > 0}
            <details class="event-details">
              <summary>
                下流アクション（{ev.actions.length} 件）
              </summary>
              <ul class="action-list">
                {#each ev.actions as act (act.id)}
                  <li class="action-row">
                    <div class="item-row-head">
                      <span>{act.target_service} / {act.action_type}</span>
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
            </details>
          {/if}
        </article>
      {/each}
    </div>
  {/if}
</section>
