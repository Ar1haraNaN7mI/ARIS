import { hasText, parseObject } from "./peerSources";
import { comparable, sameDocument } from "./resultDocument";
import type { ResultDocument } from "./ResultChanges";
import type { SessionEvent } from "./types";

// Provider call IDs are scoped to a turn. Only an actual successful read can
// anchor either the historical preview or a reply from the receiving agent.
export function readReceipt(events: SessionEvent[], turn: string, resultId: string, before?: number) {
  const start = events.findIndex(e => e.type === "turn_start" && e.id === turn);
  if (start < 0 || events.findIndex((e, i) => i > start && e.type === "turn_start" && e.id === turn) !== -1) return;
  const pending = new Map<string, SessionEvent>();
  const duplicates = new Set<string>();
  let read: { args: unknown; payload: unknown; index: number; at: string; content: string } | undefined;
  let end = start + 1;
  for (; end < events.length; end++) {
    const event = events[end];
    if (event.type === "turn_start" || event.type === "turn_end") break;
    if (before !== undefined && end >= before) continue;
    if (event.type === "step_start" || event.type === "step_end") {
      pending.clear();
      duplicates.clear();
      continue;
    }
    if (!hasText(event.call_id)) continue;
    if (event.type === "tool_call") {
      if (pending.has(event.call_id)) duplicates.add(event.call_id);
      pending.set(event.call_id, event);
      continue;
    }
    if (event.type !== "tool_result") continue;
    const call = pending.get(event.call_id);
    pending.delete(event.call_id);
    if (!call || !hasText(call.id) || !hasText(event.id) || event.ok !== true || !hasText(event.content) ||
        call.name !== "project_results" || event.name !== call.name || duplicates.has(event.call_id) ||
        (call.turn_id != null && call.turn_id !== turn) || (event.turn_id != null && event.turn_id !== turn)) continue;
    const args = parseObject(call.arguments);
    if (args?.action !== "read" || args.result_id !== resultId) continue;
    if (read && read.content !== event.content) return;
    read = { args, payload: parseObject(event.content), index: end, at: event.at, content: event.content };
  }
  if (!read || (before !== undefined && (before <= start || before >= end))) return;
  return { start, end, ...read };
}

export function readerTurn(events: SessionEvent[], turn: string, doc: ResultDocument, at?: string) {
  const read = readReceipt(events, turn, doc.result.result_id);
  if (!read || (at && read.at !== at)) throw new Error("这轮的成果回执已变化，请重新核对。");
  const saved = comparable(read.payload);
  if (!saved || !sameDocument(saved, doc)) throw new Error("读取内容与交付不一致，请重新核对。");
  if (events[read.end]?.type !== "turn_end" || events[read.end].id !== turn)
    throw new Error("读取轮次尚未结束或缺少结束记录，请在本轮完成后刷新。");
  // Ignore pre-read text, hidden reasoning, and a partial response while a tool
  // is still executing. A reply is a record of what was said, not adoption.
  for (let i = read.end - 1; i > read.index; i--) {
    const event = events[i];
    if (event.type === "tool_call" || event.type === "tool_result") break;
    if (event.type !== "assistant_message") continue;
    if (!event.id || !hasText(event.text) || (event.turn_id && event.turn_id !== turn)) break;
    return { start: read.start, text: event.text };
  }
  return { start: read.start, text: undefined };
}
