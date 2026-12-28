import { comparable, nonempty, record } from "./resultDocument";
import { answerReferences } from "./memoryTrace";
import { checkedThread, marker, sameThread, type ResultThread } from "./resultThreadModel";
import type { Dispatch } from "./revisionHistoryModel";
import { revisionTurns } from "./revisionLookup";
import type { MemoryReference, SessionEvent } from "./types";

type Answer = { text: string; references: MemoryReference[] };
type Round = { turn: string; ended: boolean; read: string[]; answer?: Answer };
type Selection = Map<string, ResultThread>;
function json(text?: string): unknown {
  if (!text) return;
  try { return JSON.parse(text); } catch { return; }
}

// The caller has verified the dispatch against the team ledger and the
// session's id/cwd. SessionEvent itself carries no session id. Retain the
// actual instruction and its timestamp instead of matching any user quote.
function brief(event: SessionEvent, dispatch: Dispatch, agent: string): "inline" | "indexed" | false {
  if (event.type !== "user_message" || !nonempty(event.id) || !nonempty(event.text)) return false;
  // Both worker_prompt and synthesis::prepare serialize one JSON object on
  // the last line, after optional retained-delivery or pagination guidance.
  const packet = json(event.text.trimEnd().split(/\r?\n/).at(-1));
  if (!record(packet) || packet.type !== "aris.brief" || packet.agent_id !== agent ||
      !Array.isArray(packet.instructions)) return false;
  const rows = packet.instructions.filter(row => record(row) && row.id === dispatch.id);
  const row = rows[0];
  if (rows.length !== 1) return false;
  // synthesis::index_record keeps only the instruction id beside the index.
  // The server reconstructs the original row, including its author and date.
  // Never follow a path supplied by a transcript or accept a mixed inline row.
  if (row.encoding !== undefined || row.content_path !== undefined) {
    if (row.encoding !== "jsonl-utf8-parts" || !nonempty(row.content_path) ||
        ["text", "text_ref", "source", "to", "at", "agent_id"].some(field => field in row)) return false;
    return "indexed";
  }
  if (row.source !== "user" || row.to !== agent || row.at !== dispatch.sentAt) return false;
  const matches = row.text_ref === undefined ? row.text === dispatch.message :
    row.text === undefined && (row.text_ref === "assignment" || row.text_ref === "goal") &&
      packet[row.text_ref] === dispatch.message;
  return matches ? "inline" : false;
}

function readThread(call: SessionEvent, result: SessionEvent, selection: Selection) {
  if (call.name !== "agent_tunnel" || result.name !== call.name || result.ok !== true) return;
  const args = call.arguments;
  if (!record(args) || !nonempty(args.action) || args.action.trim() !== "read_thread" || !nonempty(args.tunnel_id)) return;
  const wanted = selection.get(args.tunnel_id.trim());
  if (!wanted) return;
  const data = json(result.content);
  if (!record(data) || data.type !== "aris.result_thread" || data.role !== "publisher" ||
      data.error || data.ok === false || data.truncated || !record(data.thread) || data.thread.truncated) return;
  const { publisher, published_turn, result_id } = wanted.binding;
  const thread = checkedThread(data.thread, { workspace: "", ...publisher });
  if (!thread || thread.messages.at(-1)?.kind !== "accept" || !sameThread(wanted, thread)) return;
  if (args.include_original === true) {
    const doc = comparable(data.original);
    if (!doc || doc.result.result_id !== result_id || doc.result.turn_id !== published_turn ||
        doc.result.team_id !== publisher.team_id || doc.result.agent_id !== publisher.agent_id ||
        doc.result.session_id !== publisher.session_id) return;
  } else if (data.original !== undefined) return;
  return thread.id;
}

// Provider call IDs can restart every step. Quarantine *both* pairs if
// a step reuses an ID, even if a duplicate appears after a valid result.
function inspectStep(events: SessionEvent[], selection: Selection, read: Set<string>) {
  const pending = new Map<string, SessionEvent>();
  const seen = new Set<string>(), invalid = new Set<string>();
  const pairs = new Map<string, [SessionEvent, SessionEvent]>();
  let worker = false, success = false;
  for (const event of events) {
    if (event.type === "model_receipt") {
      const receipt = event.receipt;
      if (!receipt || receipt.stage !== "worker" || !nonempty(receipt.call_id) ||
          !nonempty(receipt.usage?.model) || !Number.isSafeInteger(receipt.attempt) || receipt.attempt < 1 ||
          !Number.isFinite(receipt.elapsed_ms) || receipt.elapsed_ms < 0 || seen.size) return false;
      worker = true;
      success = receipt.status === "success";
      continue;
    }
    if (event.type !== "tool_call" && event.type !== "tool_result") continue;
    const id = event.call_id;
    if (!nonempty(id)) continue;
    if (event.type === "tool_call") {
      if (seen.has(id) || !success) invalid.add(id);
      pending.set(id, event);
    } else {
      const call = pending.get(id);
      if (!call) invalid.add(id);
      else pairs.set(id, [call, event]);
      pending.delete(id);
    }
    seen.add(id);
  }
  for (const [id, [call, result]] of pairs) {
    if (invalid.has(id)) continue;
    const thread = readThread(call, result, selection);
    if (thread) read.add(thread);
  }
  return worker;
}

function usableReference(ref: MemoryReference) {
  if (!nonempty(ref?.id) || !nonempty(ref.updated_at) || !Number.isFinite(Date.parse(ref.updated_at)) ||
      ![ref.provided, ref.searched, ref.cited].every(flag => typeof flag === "boolean")) return false;
  const via = ref.via_results;
  return via === undefined || (Array.isArray(via) && via.every(v =>
    v && Array.isArray(v.files) && v.files.every(f => typeof f === "string") &&
    [v.result_id, v.team_id, v.team_name, v.agent_id, v.agent_name, v.session_id, v.turn_id, v.saved_at]
      .every(field => typeof field === "string") && ["searched", "cited", "result"].includes(v.relation)));
}

// A tool step may also have assistant prose and its own memory references.
// Never carry either into a later answer, a failed retry, or a different turn.
function stepAnswer(step: SessionEvent[]): Answer | undefined {
  if (step.some(e => e.type === "tool_call" || e.type === "tool_result")) return;
  const replies = step.filter(e => e.type === "assistant_message");
  const reply = replies[0];
  if (replies.length !== 1 || !nonempty(reply.id) || !nonempty(reply.text)) return;
  const request = step.filter(e => e.type === "model_receipt").at(-1);
  if (!request || request.receipt?.status !== "success" || step.indexOf(request) > step.indexOf(reply)) return;
  const refs = answerReferences(step).get(reply);
  const references = Array.isArray(refs) ? refs.filter(usableReference) : [];
  return { text: reply.text, references };
}

function inspectTurn(selection: Selection, turn: string, events: SessionEvent[], ended: boolean) {
  const ids = new Set<string>(), steps = new Set<string>(), read = new Set<string>();
  let start = -1, worker = false;
  let lastStep: SessionEvent[] | undefined;
  for (const [i, event] of events.entries()) {
    if ((i && event.type === "user_message") || (event.turn_id !== undefined && event.turn_id !== turn)) return;
    if (event.type === "step_start") {
      if (start !== -1 || event.turn_id !== turn || !nonempty(event.id) || steps.has(event.id)) return;
      steps.add(event.id);
      start = i;
    } else if (event.type === "step_end") {
      if (start === -1 || event.turn_id !== turn || events[start].id !== event.id) return;
      const step = events.slice(start + 1, i);
      lastStep = inspectStep(step, selection, read) ? step : undefined;
      worker = !!lastStep || worker;
      start = -1;
    } else if (event.type === "model_receipt" || event.type === "tool_call" || event.type === "tool_result") {
      if (start === -1 || !nonempty(event.id) || ids.has(event.id) ||
          (event.type === "model_receipt" && event.turn_id !== turn)) return;
      ids.add(event.id);
    }
  }
  if (start !== -1 && !ended) worker = inspectStep(events.slice(start + 1), selection, read) || worker;
  // "read" means a complete tool receipt. A saved tool result alone does
  // not establish which subsequent model call saw its content or acted.
  if (!worker) return;
  const answer = ended && start === -1 && lastStep ? stepAnswer(lastStep) : undefined;
  return { turn, ended, read: [...read], ...(answer && { answer }) };
}

function collectRounds(dispatch: Dispatch, events: SessionEvent[], indexed?: Set<string>): Round[] {
  const binding = dispatch.items[0]?.thread.binding;
  if (!binding || !nonempty(dispatch.message) || !nonempty(dispatch.id) || !nonempty(dispatch.sentAt) ||
      !Array.isArray(events) || events.some(event => !record(event))) return [];
  const [header, body] = dispatch.message.split(/\r?\n/, 2);
  const plan = json(body);
  if (header !== marker || !record(plan) || plan.session_id !== binding.publisher.session_id ||
      plan.result_id !== binding.result_id || plan.published_turn !== binding.published_turn ||
      plan.current_id !== dispatch.currentId || plan.current_turn !== dispatch.currentTurn) return [];
  const selection: Selection = new Map();
  for (const item of dispatch.items) {
    const thread = checkedThread(item.thread, { workspace: "", ...binding.publisher });
    if (!thread || thread.side !== "publisher" || item.thread.side !== "publisher" ||
        thread.binding.result_id !== binding.result_id || thread.binding.published_turn !== binding.published_turn ||
        thread.messages.at(-1)?.kind !== "accept" || selection.has(thread.id)) return [];
    selection.set(thread.id, thread);
  }
  const starts = new Map<string, number>(), ends = new Map<string, number>();
  for (const event of events) {
    const counts = event.type === "turn_start" ? starts : event.type === "turn_end" ? ends : undefined;
    if (counts) counts.set(event.id, (counts.get(event.id) ?? 0) + 1);
  }
  const rounds: Round[] = [];
  for (let i = 0; i < events.length; i++) {
    const { type, id } = events[i];
    if (type !== "turn_start" || !nonempty(id) || starts.get(id) !== 1) continue;
    let end = i + 1;
    while (end < events.length && !["turn_start", "turn_end"].includes(events[end].type)) end++;
    const ended = events[end]?.type === "turn_end";
    if ((ended && events[end].id !== id) || (ends.get(id) ?? 0) !== Number(ended)) continue;
    if (end === i + 1) continue;
    const kind = brief(events[i + 1], dispatch, binding.publisher.agent_id);
    if (!kind || (kind === "indexed" && (!indexed || !ended || id === dispatch.currentTurn))) continue;
    const round = inspectTurn(selection, id, events.slice(i + 1, end), ended);
    if (!round) continue;
    if (kind === "indexed") indexed!.add(id);
    rounds.push(round);
  }
  return rounds;
}

export function revisionRounds(dispatch: Dispatch, events: SessionEvent[]): Round[] {
  return collectRounds(dispatch, events);
}

export async function confirmedRounds(token: string, workspace: string, dispatch: Dispatch, events: SessionEvent[],
  signal: AbortSignal): Promise<Round[]> {
  signal.throwIfAborted();
  const indexed = new Set<string>();
  const rounds = collectRounds(dispatch, events, indexed);
  if (!indexed.size) return rounds;
  const verified = new Set(await revisionTurns(token, workspace, dispatch, signal));
  signal.throwIfAborted();
  return rounds.filter(({ turn }) => !indexed.has(turn) || verified.has(turn));
}
