import type { ModelReceipt, SessionEvent } from "./types";

export type ReceiptEvent = SessionEvent & { turn_id: string; receipt: ModelReceipt };

function recorded(event: SessionEvent): event is ReceiptEvent {
  return event.type === "model_receipt" && !!event.id && !!event.turn_id &&
    !!event.receipt?.usage && !!event.receipt.call_id &&
    Number.isSafeInteger(event.receipt.attempt) && event.receipt.attempt > 0 &&
    Number.isFinite(event.receipt.elapsed_ms) && event.receipt.elapsed_ms >= 0;
}

// Always group a single session's merged log. A compacted turn can lack its
// start event. Use the receipt's own turn ID and keep the original instances
// for both the chat anchor and the lane animation.
export function receiptGroups(events: SessionEvent[]) {
  const groups = new Map<string, ReceiptEvent[]>();
  const seen = new Set<string>();
  for (const event of events) {
    if (!recorded(event) || seen.has(event.id)) continue;
    seen.add(event.id);
    const group = groups.get(event.turn_id);
    if (group) group.push(event);
    else groups.set(event.turn_id, [event]);
  }
  return groups;
}

export function receiptDifferences(receipt: ModelReceipt) {
  const assigned = receipt.assigned_model?.trim();
  const requested = receipt.usage.requested_model?.trim();
  const reported = receipt.usage.reported_model?.trim();
  return {
    request: !!assigned && !!requested && assigned !== requested,
    response: !!requested && !!reported && requested !== reported,
    unknown: !reported,
  };
}

export function receiptSummary(events: SessionEvent[]) {
  const counts = { total: 0, elapsedMs: 0, mismatched: 0, failed: 0, unknown: 0, truncated: 0, cancelled: 0, fallbacks: 0, skipped: 0 };
  for (const event of events) {
    if (!recorded(event)) continue;
    const { request, response, unknown } = receiptDifferences(event.receipt);
    const { status, elapsed_ms } = event.receipt;
    counts.total++;
    counts.elapsedMs += elapsed_ms;
    if (event.receipt.route === "fallback") counts.fallbacks++;
    counts.skipped += event.receipt.skipped_routes?.length ?? 0;
    if (request || response) counts.mismatched++;
    if (unknown) counts.unknown++;
    if (status === "failed" || status === "timeout") counts.failed++;
    if (status === "truncated" || status === "cancelled") counts[status]++;
  }
  return counts;
}

export function receiptDuration(ms: number) {
  return ms < 1000 ? ms + " ms" : Number((ms / 1000).toFixed(3)) + " s";
}
