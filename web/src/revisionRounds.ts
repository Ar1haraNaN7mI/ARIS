import { comparable, nonempty, record } from "./resultDocument";
import { answerReferences } from "./memoryTrace";
import { checkedThread, marker, sameThread, type ResultThread } from "./resultThreadModel";
import type { Dispatch } from "./revisionHistoryModel";
import { revisionTurns } from "./revisionLookup";
import { workerRounds } from "./workerRounds";
import type { MemoryReference, SessionEvent } from "./types";

type Answer = { text: string; references: MemoryReference[] };
type Round = { turn: string; ended: boolean; read: string[]; answer?: Answer };
type Selection = Map<string, ResultThread>;
function json(text?: string): unknown {
  if (!text) return;
  try { return JSON.parse(text); } catch { return; }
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

function usableReference(ref: MemoryReference) {
  if (!nonempty(ref?.id) || !nonempty(ref.updated_at) || !Number.isFinite(Date.parse(ref.updated_at)) ||
      ![ref.provided, ref.searched, ref.cited].every(flag => typeof flag === "boolean")) return false;
  const via = ref.via_results;
  return via === undefined || (Array.isArray(via) && via.every(v =>
    v && Array.isArray(v.files) && v.files.every(f => typeof f === "string") &&
    [v.result_id, v.team_id, v.team_name, v.agent_id, v.agent_name, v.session_id, v.turn_id, v.saved_at]
      .every(field => typeof field === "string") && ["searched", "cited", "result"].includes(v.relation)));
}

function collectRounds(dispatch: Dispatch, events: SessionEvent[], indexed?: Set<string>): Round[] {
  const binding = dispatch.items[0]?.thread.binding;
  if (!binding || !nonempty(dispatch.message) || !nonempty(dispatch.id) || !nonempty(dispatch.sentAt)) return [];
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
  const rounds: Round[] = [];
  for (const { turn, ended, steps, answer, kind } of workerRounds(dispatch, binding.publisher.agent_id, events, "history")) {
    if (kind === "indexed") {
      if (!indexed || !ended || turn === dispatch.currentTurn) continue;
      indexed.add(turn);
    }
    // These are complete receipts. A saved result alone does not establish
    // which subsequent model call saw its content or acted.
    const read = new Set<string>();
    for (const step of steps) for (const [call, result] of step) {
      const thread = readThread(call, result, selection);
      if (thread) read.add(thread);
    }
    const round: Round = { turn, ended, read: [...read] };
    if (answer) {
      const refs = answerReferences(answer.step).get(answer.event);
      const references = Array.isArray(refs) ? refs.filter(usableReference) : [];
      round.answer = { text: answer.text, references };
    }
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
