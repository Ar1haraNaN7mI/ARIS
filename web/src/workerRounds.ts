import { nonempty, record } from "./resultDocument";
import type { SessionEvent } from "./types";

type Instruction = { id: string; message: string; sentAt: string };
type Pair = [SessionEvent, SessionEvent];
function json(text?: string): unknown {
  if (!text) return;
  try { return JSON.parse(text); } catch { return; }
}

// The caller has verified the dispatch against the team ledger and the
// session's id/cwd. SessionEvent itself carries no session id. Retain the
// actual instruction and its timestamp instead of matching any user quote.
function brief(event: SessionEvent, dispatch: Instruction, agent: string, single: boolean) {
  if (event.type !== "user_message" || !nonempty(event.id) || !nonempty(event.text)) return false;
  // Both worker_prompt and synthesis::prepare serialize one JSON object on
  // the last line, after optional retained-delivery or pagination guidance.
  const packet = json(event.text.trimEnd().split(/\r?\n/).at(-1));
  if (!record(packet) || packet.type !== "aris.brief" || packet.agent_id !== agent ||
      !Array.isArray(packet.instructions)) return false;
  const rows = packet.instructions.filter(row => record(row) && row.id === dispatch.id);
  const row = rows[0];
  if (!rows.length) return false;
  if (rows.length !== 1 || (single && packet.instructions.at(-1) !== row)) return "stale";
  // synthesis::index_record keeps only the instruction id beside the index.
  // The server reconstructs the original row, including its author and date.
  // Never follow a path supplied by a transcript or accept a mixed inline row.
  if (row.encoding !== undefined || row.content_path !== undefined) {
    if (row.encoding !== "jsonl-utf8-parts" || !nonempty(row.content_path) ||
        ["text", "text_ref", "source", "to", "at", "agent_id"].some(field => field in row)) return "stale";
    return "indexed";
  }
  if (row.source !== "user" || row.to !== agent || row.at !== dispatch.sentAt) return "stale";
  const matches = row.text_ref === undefined ? row.text === dispatch.message :
    row.text === undefined && (row.text_ref === "assignment" || row.text_ref === "goal") &&
      packet[row.text_ref] === dispatch.message;
  return matches ? "inline" : "stale";
}

// Provider call IDs can restart every step. Quarantine *both* pairs if
// a step reuses an ID, even if a duplicate appears after a valid result.
function inspectStep(events: SessionEvent[]) {
  const pending = new Map<string, SessionEvent>();
  const seen = new Set<string>(), invalid = new Set<string>();
  const pairs = new Map<string, Pair>();
  let worker = false, success = false;
  for (const event of events) {
    if (event.type === "model_receipt") {
      const receipt = event.receipt;
      if (!receipt || receipt.stage !== "worker" || !nonempty(receipt.call_id) ||
          !nonempty(receipt.usage?.model) || !Number.isSafeInteger(receipt.attempt) || receipt.attempt < 1 ||
          !Number.isFinite(receipt.elapsed_ms) || receipt.elapsed_ms < 0 || seen.size) return;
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
  if (!worker) return;
  for (const id of invalid) pairs.delete(id);
  return [...pairs.values()];
}

// A tool step may also have assistant prose and its own memory references.
// Never carry either into a later answer, a failed retry, or a different turn.
function stepAnswer(step: SessionEvent[]) {
  if (step.some(e => e.type === "tool_call" || e.type === "tool_result")) return;
  const replies = step.filter(e => e.type === "assistant_message");
  const reply = replies[0];
  if (replies.length !== 1 || !nonempty(reply.id) || !nonempty(reply.text)) return;
  const request = step.filter(e => e.type === "model_receipt").at(-1);
  if (!request || request.receipt?.status !== "success" || step.indexOf(request) > step.indexOf(reply)) return;
  return { step, event: reply, text: reply.text };
}

function inspectTurn(turn: string, events: SessionEvent[], ended: boolean) {
  const ids = new Set<string>(), stepIds = new Set<string>();
  const steps: Pair[][] = [];
  let start = -1;
  let lastStep: SessionEvent[] | undefined;
  for (const [i, event] of events.entries()) {
    if ((i && event.type === "user_message") || (event.turn_id !== undefined && event.turn_id !== turn)) return;
    if (event.type === "step_start") {
      if (start !== -1 || event.turn_id !== turn || !nonempty(event.id) || stepIds.has(event.id)) return;
      stepIds.add(event.id);
      start = i;
    } else if (event.type === "step_end") {
      if (start === -1 || event.turn_id !== turn || events[start].id !== event.id) return;
      const step = events.slice(start + 1, i);
      const pairs = inspectStep(step);
      lastStep = pairs ? step : undefined;
      if (pairs) steps.push(pairs);
      start = -1;
    } else if (event.type === "model_receipt" || event.type === "tool_call" || event.type === "tool_result") {
      if (start === -1 || !nonempty(event.id) || ids.has(event.id) ||
          (event.type === "model_receipt" && event.turn_id !== turn)) return;
      ids.add(event.id);
    }
  }
  if (start !== -1 && !ended) {
    const pairs = inspectStep(events.slice(start + 1));
    if (pairs) steps.push(pairs);
  }
  if (!steps.length) return;
  const answer = ended && start === -1 && lastStep ? stepAnswer(lastStep) : undefined;
  return { turn, ended, steps, answer };
}

// Cancellation may leave the last step or even the whole turn open. Use
// this weaker evidence only to withhold a retry, never to attribute a reply.
export function hasSavedWorkerReply(dispatch: Instruction, agent: string, events: SessionEvent[]) {
  const index = events.findIndex(e => record(e) && brief(e, dispatch, agent, true));
  if (index < 0) return false;
  if (brief(events[index], dispatch, agent, true) !== "inline" || events[index - 1]?.type !== "turn_start") return true;
  let answer = false, tool = false;
  for (let i = index + 1; i < events.length; i++) {
    const e = events[i];
    if (e.type === "turn_start" || e.type === "turn_end") break;
    if (e.type === "step_start") { answer = false; tool = false; }
    else if (e.type === "tool_call" || e.type === "tool_result") tool = true;
    else if (e.type === "assistant_message" && nonempty(e.text)) answer = true;
  }
  return answer && !tool;
}

// An ordinary targeted request remains in later briefs. For a single dispatch,
// consume its first occurrence even if unfinished, superseded or unverifiable.
// Edition revision callers can separately verify repeated and indexed rounds.
export function* workerRounds(dispatch: Instruction, agent: string, events: SessionEvent[], mode: "single" | "history") {
  if (!Array.isArray(events) || events.some(event => !record(event))) return;
  const first = mode === "single" ? events.findIndex(event => brief(event, dispatch, agent, true)) : -1;
  const starts = new Map<string, number>(), ends = new Map<string, number>();
  for (const event of events) {
    const counts = event.type === "turn_start" ? starts : event.type === "turn_end" ? ends : undefined;
    if (counts) counts.set(event.id, (counts.get(event.id) ?? 0) + 1);
  }
  for (let i = 0; i < events.length; i++) {
    const { type, id } = events[i];
    if (type !== "turn_start" || !nonempty(id) || starts.get(id) !== 1) continue;
    let end = i + 1;
    while (end < events.length && !["turn_start", "turn_end"].includes(events[end].type)) end++;
    const ended = events[end]?.type === "turn_end";
    if ((ended && events[end].id !== id) || (ends.get(id) ?? 0) !== Number(ended)) continue;
    if (end === i + 1 || (mode === "single" && first !== i + 1)) continue;
    const kind = brief(events[i + 1], dispatch, agent, mode === "single");
    if (!kind || kind === "stale") continue;
    const round = inspectTurn(id, events.slice(i + 1, end), ended);
    if (round) yield { ...round, kind };
  }
}
