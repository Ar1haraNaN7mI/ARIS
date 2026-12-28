import { validTurnSet, type Reading, type Turn } from "./editionUsageModel";
import { receiptGroups, type ReceiptEvent } from "./receiptSummary";
import { nonempty, record } from "./resultDocument";
import type { ModelReceipt } from "./types";

const counters = ["input_tokens", "output_tokens", "cache_read_tokens"] as const;
const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
const text = (s: unknown) => s == null || typeof s === "string";
const stages = ["admin", "chat", "worker"];

// Project the same fields the receipt viewer consumes. Neither the session,
// adjacent messages nor extra fields supplied by the transport survive here.
function project(event: Record<string, unknown>, turn: Turn): ReceiptEvent | undefined {
  if (!nonempty(event.id) || !nonempty(event.at) || !Number.isFinite(Date.parse(event.at)) ||
      !record(event.receipt) || !record(event.receipt.usage)) return;
  const r = event.receipt as unknown as ModelReceipt;
  const u = r.usage;
  if (!stages.includes(r.stage) || !nonempty(r.call_id) || !count(r.attempt) || !r.attempt || !count(r.elapsed_ms) ||
      !["primary", "fallback", "protocol_retry"].includes(r.route) ||
      !["success", "truncated", "failed", "timeout", "cancelled"].includes(r.status) ||
      !["responses", "chat_completions"].includes(u.protocol) ||
      ![r.assigned_model, r.kei_request_id, u.model, u.requested_model, u.reported_model, u.request_id,
        u.gateway_request_id, u.upstream_request_id, u.response_id].every(text) ||
      ![r.metered, r.kei_gateway].every(v => v === undefined || typeof v === "boolean") ||
      ![r.http_status, u.input_tokens, u.output_tokens, u.cache_read_tokens, u.cache_write_tokens]
        .every(n => n == null || count(n)) ||
      (r.kei_request_id != null && (r.kei_gateway !== true || !nonempty(r.kei_request_id) ||
        r.kei_request_id !== u.request_id))) return;
  const skipped: NonNullable<ModelReceipt["skipped_routes"]> = [];
  if (r.skipped_routes !== undefined) {
    if (!Array.isArray(r.skipped_routes)) return;
    for (const row of r.skipped_routes) {
      if (!row || !nonempty(row.model) || !["cooldown", "probe_ready", "probing"].includes(row.state) ||
          !["rate_limit", "timeout", "connection", "server_error"].includes(row.reason) ||
          !count(row.retry_after_secs) || !count(row.failures) || !Number.isSafeInteger(row.last_failure_at_ms) ||
          (row.http_status != null && !count(row.http_status))) return;
      const { model, state, reason, retry_after_secs, failures, last_failure_at_ms, http_status } = row;
      skipped.push({ model, state, reason, retry_after_secs, failures, last_failure_at_ms, http_status });
    }
  }
  const { stage, call_id, attempt, assigned_model, route, status, elapsed_ms, http_status,
    metered, kei_gateway, kei_request_id } = r;
  const { requested_model, reported_model, protocol, request_id, gateway_request_id, upstream_request_id,
    response_id, input_tokens, output_tokens, cache_write_tokens } = u;
  // Counter::add treats overreported cache reads as unknown, never as zero.
  const cache_read_tokens = input_tokens != null && u.cache_read_tokens != null && u.cache_read_tokens > input_tokens
    ? null : u.cache_read_tokens;
  return { id: event.id, type: "model_receipt", turn_id: turn.turn_id, at: event.at,
    receipt: { stage, call_id, attempt, assigned_model, route, status, elapsed_ms, http_status, metered,
      kei_gateway, kei_request_id, ...(skipped.length ? { skipped_routes: skipped } : {}),
      usage: { model: u.model ?? "", requested_model, reported_model, protocol, request_id, gateway_request_id,
        upstream_request_id, response_id, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens } } };
}

// usage/conversation may have recovered attempts from a compacted journal.
// Only show request identifiers if all local evidence matches that exact turn.
export function verifiedReceipts(value: unknown, workspace: string, turn: Turn, reading: Reading): ReceiptEvent[] | undefined {
  if (!record(value) || value.error || value.ok === false || value.truncated || !record(value.session) ||
      !nonempty(workspace) || !validTurnSet([turn]) || (value.workspace !== undefined && value.workspace !== workspace)) return;
  const session = value.session;
  if (session.id !== turn.session_id || session.cwd !== workspace ||
      (session.archived !== undefined && session.archived !== false) || !Array.isArray(session.events)) return;
  if (value.sync !== undefined && (!record(value.sync) || value.sync.reset !== true ||
      value.sync.event_count !== session.events.length)) return;
  const removed = session.compacted_attempts;
  if (removed != null && (!record(removed) || (Object.hasOwn(removed, turn.turn_id) && removed[turn.turn_id] !== 0))) return;
  const { totals, models } = reading;
  if (totals.incomplete || totals.turns !== 1 || !totals.attempts || models.length !== new Set(models).size) return;

  const byId = new Map<string, ReceiptEvent>();
  const calls = new Map<string, Map<number, ReceiptEvent>>();
  const requests = new Set<string>();
  const events: ReceiptEvent[] = [];
  for (const event of session.events) {
    if (!record(event) || event.type !== "model_receipt" || event.turn_id !== turn.turn_id) continue;
    if (record(event.receipt) && nonempty(event.receipt.stage) && !stages.includes(event.receipt.stage)) continue;
    if (event.session_id !== undefined && event.session_id !== session.id) return;
    const row = project(event, turn);
    if (!row) return;
    const prior = byId.get(row.id);
    if (prior && JSON.stringify(prior) !== JSON.stringify(row)) return;
    byId.set(row.id, row);
    const { call_id, attempt, kei_request_id } = row.receipt;
    const call = calls.get(call_id) ?? new Map<number, ReceiptEvent>();
    const copy = call.get(attempt);
    if (copy) {
      if (JSON.stringify(copy.receipt) !== JSON.stringify(row.receipt)) return;
      continue;
    }
    if (kei_request_id) {
      if (requests.has(kei_request_id)) return;
      requests.add(kei_request_id);
    }
    call.set(attempt, row);
    calls.set(call_id, call);
    events.push(row);
  }
  const rows = receiptGroups(events).get(turn.turn_id);
  if (!rows || rows.length !== totals.attempts || calls.size !== totals.calls) return;
  // Attempts are one-based and contiguous per call. Different calls can interleave.
  for (const call of calls.values()) for (const n of call.keys()) if (n > call.size) return;
  for (const event of session.events) {
    if (!record(event) || event.type !== "model_receipt" || event.turn_id === turn.turn_id) continue;
    if ((nonempty(event.id) && byId.has(event.id)) || (record(event.receipt) &&
        nonempty(event.receipt.kei_request_id) && requests.has(event.receipt.kei_request_id))) return;
  }

  const observed = new Set<string>();
  const sums: Record<typeof counters[number], number | null> = { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0 };
  for (const { receipt } of rows) {
    const { usage, assigned_model } = receipt;
    const model = usage.requested_model || assigned_model;
    if (model) observed.add(model);
    for (const key of counters) {
      const n = usage[key], sum = sums[key];
      if (sum == null || n == null) sums[key] = null;
      else if (!count(sum + n)) return;
      else sums[key] = sum + n;
    }
  }
  if (models.length !== observed.size || !models.every(model => observed.has(model)) ||
      !counters.every(key => sums[key] === totals[key])) return;
  return rows;
}
