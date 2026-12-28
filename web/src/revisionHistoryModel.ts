import { rpc } from "./api";
import { editionFor, readEditions, threadLocator } from "./editionModel";
import { nonempty, record } from "./resultDocument";
import { checkLink } from "./resultNavigation";
import { checkedThread, sameThread, threadTarget, type ResultThread } from "./resultThreadModel";
import { marker, type RevisionItem } from "./revisionPlan";
import { missing, revisionDocuments } from "./revisionVerify";
import type { Team } from "./teamTypes";

export type Dispatch = {
  id: string; at: string; instruction: string; items: RevisionItem[]; currentId: string; currentTurn: string;
  message: string; sentAt: string;
};
const stale = "原作者、项目或协商记录已变化，请刷新本稿协商。";
const id = (value: unknown): value is string => nonempty(value) && /^[\w.:-]+$/.test(value);
const timestamp = (value: unknown) => nonempty(value) && Number.isFinite(Date.parse(value));

function planOf(text: string): unknown {
  const [header, plan] = text.split(/\r?\n/, 2);
  if (header !== marker || !plan) return;
  try { return JSON.parse(plan); } catch { return; }
}

// Treat the dispatch as one atomic selection. A partial reconstruction could
// silently associate an instruction with a different numbered item.
function verifyPlan(plan: unknown, binding: ResultThread["binding"], accepted: Map<string, ResultThread>) {
  const { publisher, result_id, published_turn } = binding;
  if (!record(plan) || plan.result_id !== result_id || plan.published_turn !== published_turn ||
      plan.session_id !== publisher.session_id || typeof plan.instruction !== "string" ||
      !id(plan.current_id) || !plan.current_id.startsWith(publisher.team_id + ".") ||
      !id(plan.current_id.slice(publisher.team_id.length + 1)) || !id(plan.current_turn) ||
      (plan.current_id === result_id && plan.current_turn !== published_turn) ||
      !Array.isArray(plan.items) || !plan.items.length) return;
  const seen = new Set<string>();
  const items: RevisionItem[] = [];
  for (const row of plan.items) {
    if (!record(row) || !id(row.tunnel_id) || typeof row.note !== "string" || seen.has(row.tunnel_id)) return;
    const thread = accepted.get(row.tunnel_id);
    if (!thread || thread.binding.reader_turn !== row.reader_turn) return;
    // checkedThread already verifies message kinds, senders and reply_to on
    // the live chain. Only the answer directly preceding accept is eligible.
    const [question, answer, decision] = thread.messages.slice(-3);
    if (row.question_id !== question.id || row.reply_id !== answer.id || row.message_id !== decision.id) return;
    seen.add(thread.id);
    items.push({ thread, note: row.note });
  }
  return { items, instruction: plan.instruction, currentId: plan.current_id, currentTurn: plan.current_turn };
}

function collect(team: Team, binding: ResultThread["binding"], accepted: Map<string, ResultThread>) {
  const events = team.events.filter(e => e.kind === "edition_revision");
  const count = new Map<string, number>();
  for (const event of events) count.set(event.message, (count.get(event.message) ?? 0) + 1);
  const messages = new Map<string, NonNullable<Team["messages"]>[number] | undefined>();
  for (const message of team.messages ?? []) {
    if (count.has(message.id)) messages.set(message.id, messages.has(message.id) ? undefined : message);
  }
  const records: Dispatch[] = [];
  const covered = new Set<string>();
  let incomplete = false;
  for (const event of events) {
    if (event.agent_id !== binding.publisher.agent_id) continue;
    const message = messages.get(event.message);
    if (!message || !id(event.message) || count.get(event.message) !== 1 || !timestamp(event.at) ||
        !timestamp(message.at) || message.agent_id !== event.agent_id || message.queued !== false ||
        message.source !== "user" || message.cascade !== false || typeof message.text !== "string") {
      incomplete = true;
      continue;
    }
    const plan = planOf(message.text);
    if (record(plan) && id(plan.result_id) && plan.result_id !== binding.result_id) continue;
    const request = verifyPlan(plan, binding, accepted);
    if (!request) { incomplete = true; continue; }
    records.push({ ...request, id: message.id, at: event.at, message: message.text, sentAt: message.at });
    request.items.forEach(item => covered.add(item.thread.id));
  }
  return { records: records.reverse(), covered: covered.size, total: accepted.size, incomplete };
}

export async function revisionHistory(token: string, workspace: string, threads: ResultThread[], signal: AbortSignal) {
  const first = threads[0];
  const query = editionFor(workspace, threadLocator(first));
  const accepted = new Map<string, ResultThread>();
  for (const source of threads) {
    const row = checkedThread(source, query);
    if (!row || row.side !== "publisher" || source.side !== "publisher" ||
        row.binding.result_id !== query.result_id || row.binding.published_turn !== query.published_turn ||
        row.messages.at(-1)!.kind !== "accept" || accepted.has(row.id)) throw new Error(stale);
    accepted.set(row.id, row);
  }

  // Unlike teams/get, inspect enforces the workspace and never reconciles
  // running jobs. resultEditions checks both participants are still active.
  const response = await rpc<{ team: Team }>(token, "teams/inspect", { workspace, id: query.team_id }, signal);
  signal.throwIfAborted();
  const team = response?.team;
  if (!team || team.id !== query.team_id || team.archived || !Array.isArray(team.events) ||
      !Array.isArray(team.agents) || (team.messages !== undefined && !Array.isArray(team.messages))) throw new Error(stale);
  const target = threadTarget(workspace, team, team.agents.find(role => role.id === query.agent_id));
  if (!target || target.session_id !== query.session_id) throw new Error(stale);
  const live = await readEditions(token, query, signal);
  if (live.mode !== "view") throw new Error(stale);
  const rows = live.threads.filter(thread => thread.messages.at(-1)!.kind === "accept");
  if (rows.length !== accepted.size || rows.some(row => {
    const original = accepted.get(row.id);
    return !original || !sameThread(original, row);
  })) throw new Error(stale);
  const result = collect(team, first.binding, accepted);
  return { ...result, incomplete: result.incomplete || live.incomplete };
}

// All dispatches refer to the same original edition. Compare it to today's
// delivery once, even if several revisions cited the same accepted answer.
export async function compareRevision(token: string, workspace: string, threads: ResultThread[], signal: AbortSignal) {
  for (const { binding } of threads) {
    const anchor = { session_id: binding.reader.session_id, turn_id: binding.reader_turn, result_id: binding.result_id };
    signal.throwIfAborted();
    let response: unknown;
    try { response = await rpc<unknown>(token, "teams/compareResult", anchor, signal); }
    catch (reason) {
      signal.throwIfAborted();
      if (reason instanceof Error && reason.message === missing) continue;
      throw reason;
    }
    signal.throwIfAborted();
    const docs = revisionDocuments(response, binding);
    if (!docs) continue;
    const link = await checkLink(token, workspace, anchor, docs.current.result, signal);
    if (link.current !== (docs.current.result.turn_id === binding.published_turn)) throw new Error(stale);
    return docs;
  }
  throw new Error("协商原稿的读取回执缺失，暂时无法对比交付。");
}
