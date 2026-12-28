import type { MemoryUpdateEvent } from "./memoryTrace";
import { receiptGroups, type ReceiptEvent } from "./receiptSummary";
import type { SessionEvent } from "./types";

export type MemoryDelivery = { requests: ReceiptEvent[]; confirmed?: ReceiptEvent };

// A memory update carries ARIS's transport ID, not the provider's request
// number or a tool call ID. Never infer a recipient from timing or proximity.
export function withDelivery(events: SessionEvent[], updates: Map<number, MemoryUpdateEvent>,
  groups: ReadonlyMap<string, ReceiptEvent[]> = receiptGroups(events)) {
  const calls = new Map<string, number[]>();
  const ids = new Set<string>();
  const duplicates = new Set<string>();
  const linked = new Set<string>();
  const ambiguous = new Set<string>();
  events.forEach((event, index) => {
    if (ids.has(event.id)) duplicates.add(event.id);
    ids.add(event.id);
    if (event.type === "model_receipt" && event.receipt?.call_id) {
      const id = event.receipt.call_id;
      const batch = calls.get(id);
      if (batch) batch.push(index);
      else calls.set(id, [index]);
    }
    if (event.type === "memory_update" && event.model_call_id) {
      if (linked.has(event.model_call_id)) ambiguous.add(event.model_call_id);
      linked.add(event.model_call_id);
    }
  });
  const recorded = new Set<SessionEvent>();
  for (const rows of groups.values()) for (const row of rows) recorded.add(row);
  function confirm(update: MemoryUpdateEvent, index: number): ReceiptEvent | undefined {
    const id = update.model_call_id;
    if (update.stage !== "refreshed" || typeof id !== "string" || !id.trim() ||
        ambiguous.has(id) || duplicates.has(update.id)) return;
    const positions = calls.get(id);
    if (!positions?.length) return;
    const last = events[positions[positions.length - 1]] as ReceiptEvent;
    const stage = last.receipt.stage;
    if (!["admin", "chat", "worker"].includes(stage) || last.receipt.status !== "success") return;
    for (const [i, position] of positions.entries()) {
      const attempt = events[position] as ReceiptEvent;
      if (position >= index || duplicates.has(attempt.id) || !recorded.has(attempt) ||
          attempt.turn_id !== update.turn_id || attempt.receipt.stage !== stage ||
          attempt.receipt.attempt !== i + 1 ||
          (attempt !== last && !["timeout", "failed", "truncated"].includes(attempt.receipt.status))) return;
    }
    return last;
  }
  for (const [index, event] of updates) {
    const requests = groups.get(event.turn_id);
    const delivery = requests?.length ? { requests, confirmed: confirm(event, index) } : undefined;
    updates.set(index, { ...event, delivery });
  }
  return updates;
}
