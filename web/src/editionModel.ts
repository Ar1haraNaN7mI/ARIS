import { rpc } from "./api";
import { nonempty, record } from "./resultDocument";
import type { InboxItem, ThreadLocator } from "./resultInboxModel";
import { checkedThreads, type ResultThread, type ThreadTarget } from "./resultThreadModel";

export type EditionRef = { result_id: string; published_turn: string };
type Counts = { teams: number; threads: number; messages: number; pending_replies: number;
  pending_confirmations: number; accepted: number; closed: number };
export type EditionEntry = EditionRef & { counts: Counts; last_at: string };
type List = ThreadTarget & { mode: "list" };
export type EditionView = ThreadTarget & EditionRef & { mode: "view"; anchor?: ThreadLocator };
export type EditionQuery = List | EditionView;
export type Editions = { mode: "list"; editions: EditionEntry[]; incomplete: boolean } |
  { mode: "view"; threads: ResultThread[]; incomplete: boolean };

// Never use display names or a shortened digest as an edition identifier.
// A rename can change the digest even if the delivery turn is unchanged.
export function editionGroups(items: InboxItem[]) {
  const groups = new Map<string, InboxItem[]>();
  for (const item of items) {
    const { team_id, agent_id, session_id } = item.publisher;
    const key = JSON.stringify([team_id, agent_id, session_id, item.result_id, item.published_turn]);
    const group = groups.get(key);
    if (group) group.push(item);
    else groups.set(key, [item]);
  }
  return [...groups.values()];
}

// Only the original locators may enter navigation. No text goes into a
// role's context, and the receiving role rechecks the head before opening.
export function threadLocator(thread: ResultThread): ThreadLocator {
  const last = thread.messages.at(-1)!;
  const { reader, publisher, reader_turn, result_id, published_turn } = thread.binding;
  return { tunnel_id: thread.id, message_id: last.id, kind: last.kind, at: last.at,
    reader, publisher, reader_turn, result_id, published_turn };
}

export function editionFor(workspace: string, anchor: ThreadLocator): EditionView {
  const { team_id, agent_id, session_id } = anchor.publisher;
  return { mode: "view", workspace, team_id, agent_id, session_id, result_id: anchor.result_id,
    published_turn: anchor.published_turn, anchor };
}

export function editionAuthor({ workspace, team_id, agent_id, session_id }: ThreadTarget): List {
  return { mode: "list", workspace, team_id, agent_id, session_id };
}

export function sameLocator(x: ThreadLocator, y: ThreadLocator) {
  return x.tunnel_id === y.tunnel_id && x.message_id === y.message_id && x.kind === y.kind &&
    x.at === y.at && x.reader_turn === y.reader_turn && x.result_id === y.result_id &&
    x.published_turn === y.published_turn && (["reader", "publisher"] as const).every(key =>
      x[key].team_id === y[key].team_id && x[key].agent_id === y[key].agent_id && x[key].session_id === y[key].session_id);
}

const mismatch = "作者、稿次或协商记录已变化，请重新核对。";
const keys = ["teams", "threads", "messages", "pending_replies", "pending_confirmations", "accepted", "closed"] as const;
function counts(value: unknown): Counts {
  if (!record(value) || !keys.every(k => Number.isSafeInteger(value[k]) && Number(value[k]) >= 0))
    throw new Error(mismatch);
  const c = Object.fromEntries(keys.map(k => [k, value[k]])) as Counts;
  if (c.teams < 1 || c.teams > c.threads || c.messages < c.threads ||
      c.threads !== c.pending_replies + c.pending_confirmations + c.accepted + c.closed) throw new Error(mismatch);
  return c;
}

function summary(value: unknown, team: string): EditionEntry {
  if (!record(value) || !nonempty(value.result_id) || !value.result_id.startsWith(team + ".") ||
      !/^[\w.:-]+$/.test(value.result_id.slice(team.length + 1)) || !nonempty(value.published_turn) ||
      !nonempty(value.last_at) || !Number.isFinite(Date.parse(value.last_at))) throw new Error(mismatch);
  return { result_id: value.result_id, published_turn: value.published_turn,
    last_at: value.last_at, counts: counts(value.counts) };
}

export function checkedEdition(value: unknown, query: EditionView) {
  const report = checkedThreads(value, query);
  if (!record(value) || value.result_id !== query.result_id || value.published_turn !== query.published_turn ||
      !Array.isArray(value.threads) || report.threads.length !== value.threads.length) throw new Error(mismatch);
  const { counts: totals, last_at } = summary(value, query.team_id);
  const readers = new Set<string>(), bindings = new Set<string>(), messages = new Set<string>(), pending = new Set<string>();
  const owners = new Map<string, string>();
  const outcomes = { pending_replies: 0, pending_confirmations: 0, accepted: 0, closed: 0 };
  for (const thread of report.threads) {
    const { reader, result_id, published_turn, reader_turn } = thread.binding;
    if (thread.side !== "publisher" || result_id !== query.result_id || published_turn !== query.published_turn)
      throw new Error(mismatch);
    const key = JSON.stringify([reader.team_id, reader.agent_id, reader.session_id]);
    if (owners.has(reader.session_id) && owners.get(reader.session_id) !== key) throw new Error(mismatch);
    owners.set(reader.session_id, key);
    const binding = JSON.stringify([key, reader_turn]);
    if (bindings.has(binding)) throw new Error(mismatch);
    bindings.add(binding);
    readers.add(reader.team_id);
    for (const message of thread.messages) {
      if (messages.has(message.id)) throw new Error(mismatch);
      messages.add(message.id);
    }
    const last = thread.messages.at(-1)!;
    if (last.kind === "accept") outcomes.accepted++;
    else if (last.kind === "close") outcomes.closed++;
    else {
      if (pending.has(key)) throw new Error(mismatch);
      pending.add(key);
      if (last.kind === "reply") outcomes.pending_confirmations++;
      else outcomes.pending_replies++;
    }
  }
  const actual = { ...outcomes, teams: readers.size, threads: report.threads.length, messages: messages.size };
  const anchor = query.anchor;
  if (!keys.every(k => totals[k] === actual[k]) ||
    report.threads[0]?.messages.at(-1)!.at !== last_at ||
    report.threads.some(t => Date.parse(t.messages.at(-1)!.at) > Date.parse(last_at)) ||
    (anchor && !report.threads.some(thread => sameLocator(threadLocator(thread), anchor))))
    throw new Error(mismatch);
  return report;
}

export function checkedList(value: unknown, query: List) {
  if (!record(value) || value.workspace !== query.workspace || value.team_id !== query.team_id ||
      value.agent_id !== query.agent_id || value.session_id !== query.session_id ||
      typeof value.incomplete !== "boolean" || !Array.isArray(value.editions)) throw new Error(mismatch);
  const editions = value.editions.map(entry => summary(entry, query.team_id));
  if (new Set(editions.map(row => row.result_id)).size !== editions.length) throw new Error(mismatch);
  return { editions, incomplete: value.incomplete };
}

export async function readEditions(token: string, query: EditionQuery, signal: AbortSignal): Promise<Editions> {
  const params = editionAuthor(query);
  const view = query.mode === "view" && query;
  const raw = await rpc<unknown>(token, "teams/resultEditions", view ? {
    ...params, mode: "view", result_id: view.result_id, published_turn: view.published_turn,
    ...(view.anchor && { tunnel_id: view.anchor.tunnel_id, message_id: view.anchor.message_id }),
  } : params, signal);
  signal.throwIfAborted();
  if (query.mode === "list") return { mode: "list", ...checkedList(raw, query) };
  return { mode: "view", ...checkedEdition(raw, query) };
}
