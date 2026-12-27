import { findWritingResult, type WriteFocus } from "../memoryWriteFocus";
import { hasText, objectValue, parseObject, sameSource, sourceMeta, type PeerMeta } from "../peerSources";
import type { SessionEvent } from "../types";

type Pair = { call: number; result: number };
type Receipt = Record<string, unknown>;
type Review = { tunnel: string; message: string };
type PeerRead = { source: PeerMeta; reviewed: boolean; review?: Review };

// Event order is authoritative even when all concurrent tools share a timestamp.
// A result can be attributed only when a single call with its ID is outstanding.
function pairsBeforeWrite(events: SessionEvent[], write: WriteFocus): Pair[] {
  const target = findWritingResult(events, write);
  if (!target || !hasText(target.call_id)) return [];
  const pending = new Map<string, number | null>();
  const pairs: Pair[] = [];
  let active = false;
  for (const [index, event] of events.entries()) {
    if (event.type === "turn_start" || event.type === "turn_end") {
      active = event.type === "turn_start" && event.id === write.turn;
      pending.clear();
      pairs.length = 0;
      continue;
    }
    if (!active || !hasText(event.call_id)) continue;
    const id = event.call_id;
    if (event.type === "tool_call") {
      pending.set(id, pending.has(id) ? null : index);
      continue;
    }
    if (event.type !== "tool_result") continue;
    const start = pending.get(id);
    if (start == null) continue;
    pending.delete(id);
    const call = events[start];
    if (call.name !== event.name || !hasText(call.id) || !hasText(event.id) || event.ok !== true ||
      (call.turn_id !== undefined && call.turn_id !== write.turn) ||
      (event.turn_id !== undefined && event.turn_id !== write.turn)) continue;
    if (event === target) return pairs.filter(pair => pair.result < start);
    if (call.name === "agent_tunnel") pairs.push({ call: start, result: index });
  }
  return [];
}

function complete(row: Receipt | undefined): row is Receipt {
  return !!row && (row.truncated === undefined || row.truncated === false) && !row.error && row.ok !== false;
}

function fullText(value: unknown): value is string {
  return typeof value === "string" && !/\0|\[(?:compact result )?truncated\]/.test(value);
}

function readSource(receipt: Receipt, id: string): PeerMeta | undefined {
  const meta = objectValue(receipt.source), body = objectValue(receipt.content);
  if (receipt.type !== "aris.source" || !complete(meta) || !complete(body) || !fullText(body.text)) return;
  const source = sourceMeta(meta);
  if (!source || source.source_id !== id) return;
  if (source.kind === "web") {
    const status = body.status;
    if (!source.tool || !source.url || source.files?.length || body.url !== source.url || !hasText(body.text) ||
      typeof status !== "number" || !Number.isInteger(status) || status < 200 || status >= 300 || (status >= 204 && status <= 206)) return;
    return source;
  }
  const files = source.files ?? [];
  const artifacts = body.artifacts ?? [];
  if (source.url || source.tool || !Array.isArray(artifacts) || artifacts.length !== files.length) return;
  let material = !!body.text.trim();
  for (const [i, value] of artifacts.entries()) {
    const item = objectValue(value);
    if (!complete(item) || item.path !== files[i] || !hasText(item.sha256) || !fullText(item.text)) return;
    if (item.text.trim()) material = true;
  }
  return material ? source : undefined;
}

function sentReview(receipt: Receipt, id: string): Review | undefined {
  const tunnel = objectValue(receipt.tunnel);
  if (receipt.type !== "aris.cross_review" || receipt.source_id !== id || receipt.duplicate !== false ||
    receipt.blocking !== false || !hasText(receipt.message_id) || !hasText(receipt.tunnel_id) ||
    !complete(tunnel) || tunnel.id !== receipt.tunnel_id || !Array.isArray(tunnel.messages) || tunnel.messages.length !== 1) return;
  const question = objectValue(tunnel.messages[0]);
  if (complete(question) && question.id === receipt.message_id && question.kind === "question") {
    return { tunnel: receipt.tunnel_id, message: receipt.message_id };
  }
}

export function peerReadsBeforeWrite(events: SessionEvent[], write: WriteFocus): PeerRead[] {
  const reads = new Map<string, { source: PeerMeta; review?: Review; at: number }>();
  const conflicts = new Set<string>();
  for (const { call, result } of pairsBeforeWrite(events, write)) {
    const args = parseObject(events[call].arguments);
    const id = args?.source_id;
    if (!args || !hasText(id) || conflicts.has(id) || (args.action !== "read_source" && args.action !== "review_source")) continue;
    const content = events[result].content;
    const receipt = typeof content === "string" ? parseObject(content) : undefined;
    if (!complete(receipt)) continue;
    const prior = reads.get(id);
    if (args.action === "read_source") {
      const source = readSource(receipt, id);
      if (!source) continue;
      if (!prior) reads.set(id, { source, at: result });
      else if (!sameSource(prior.source, source)) {
        // One immutable identifier cannot establish two different versions.
        conflicts.add(id);
        reads.delete(id);
      }
    } else if (prior && !prior.review && prior.at < call && hasText(args.text)) {
      prior.review = sentReview(receipt, id);
    }
  }
  return [...reads.values()].map(({ source, review }) => review ? { source, reviewed: true, review } : { source, reviewed: false });
}
