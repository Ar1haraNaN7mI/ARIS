import { matched, type Summary } from "./ConversationBreakdown";
import { matchesUsage, type ConversationReport } from "./ConversationUsage";
import type { ResultThread } from "./resultThreadModel";

const verbs = { question: "提问", followup: "追问", reply: "答复", accept: "采纳", close: "结束" };
export type Turn = {
  session_id: string; turn_id: string; key: string; who: string; actions: Set<string>; messages: number;
};
export type Reading = { totals: Summary; models: string[]; cached: boolean; billing: boolean };

export const validTurnId = (id?: string): id is string => typeof id === "string" && !!id.trim() &&
  !id.includes("..") && !/[\/\\:\p{Cc}]/u.test(id);

// Match the per-session identifiers accepted by the local usage reader. A
// writer can answer several readers in one turn, including different teams.
export function editionTurns(threads: ResultThread[]): Turn[] | undefined {
  const turns = new Map<string, Turn>();
  const owners = new Map<string, string>();
  const original = threads[0]?.binding;
  for (const { binding, messages } of threads) {
    const { publisher, published_turn, result_id } = binding;
    if (!result_id || !published_turn || result_id !== original.result_id || published_turn !== original.published_turn ||
        publisher.session_id !== original.publisher.session_id || binding.reader.session_id === publisher.session_id) return;
    for (const endpoint of [publisher, binding.reader]) {
      const { session_id, team_id, agent_id } = endpoint;
      const identity = JSON.stringify([team_id, agent_id]);
      if (!validTurnId(session_id) || (owners.has(session_id) && owners.get(session_id) !== identity)) return;
      owners.set(session_id, identity);
    }
    for (const { from, kind, turn_id } of messages) {
      if (!validTurnId(turn_id)) return;
      const { team_name, team_id, agent_name, agent_id, session_id } = binding[from];
      if (session_id === publisher.session_id && turn_id === published_turn) continue;
      const key = JSON.stringify([session_id, turn_id]);
      let turn = turns.get(key);
      if (!turn) {
        const who = (from === "publisher" ? "作者" : "读者") + " · " + (team_name || team_id) + " · " + (agent_name || agent_id);
        turn = { key, who, session_id, turn_id, actions: new Set(), messages: 0 };
        turns.set(key, turn);
      }
      turn.actions.add(verbs[kind]);
      turn.messages++;
    }
  }
  return [...turns.values()];
}

const counts = ["turns", "calls", "attempts", "priced_attempts", "matched_attempts"] as const;
const tokens = ["input_tokens", "output_tokens", "cache_read_tokens"] as const;
const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
const money = (n: number | null) => n === null || (Number.isFinite(n) && n >= 0);

export function validTurnSet(turns: Turn[]) {
  const identities = new Set<string>(), keys = new Set<string>();
  for (const turn of turns) {
    const identity = JSON.stringify([turn.session_id, turn.turn_id]);
    if (!validTurnId(turn.session_id) || !validTurnId(turn.turn_id) || keys.has(turn.key) || identities.has(identity)) return false;
    keys.add(turn.key);
    identities.add(identity);
  }
  return true;
}

// Cached public prices and account matches can change on a later read.
// The underlying local request counters, token counts and models must not.
export function sameRequests(a: Reading, b: Reading) {
  const models = [...b.models].sort();
  return a.totals.incomplete === b.totals.incomplete && a.totals.turns === b.totals.turns &&
    a.totals.calls === b.totals.calls && a.totals.attempts === b.totals.attempts &&
    tokens.every(key => a.totals[key] === b.totals[key]) && a.models.length === b.models.length &&
    [...a.models].sort().every((model, index) => model === models[index]);
}

function validSummary(s: Summary, billing: boolean) {
  if (!s || typeof s.incomplete !== "boolean" || !counts.every(k => count(s[k])) ||
      s.turns !== Number(s.attempts > 0) || s.turns > s.calls || s.calls > s.attempts ||
      s.matched_attempts > s.attempts || s.priced_attempts > s.attempts ||
      !tokens.every(k => s[k] === null || count(s[k])) ||
      (s.input_tokens !== null && s.cache_read_tokens !== null && s.cache_read_tokens > s.input_tokens) ||
      ![s.low_usd, s.high_usd, s.billed_usd].every(money) || (s.low_usd === null) !== (s.high_usd === null) ||
      (s.low_usd !== null && s.low_usd > s.high_usd!)) return false;
  if (!billing) return s.billing === "off" && s.matched_attempts === 0 && s.billed_usd === null;
  return s.billing === "matched" ? matched(s) :
    ["partial", "unmatched", "unavailable"].includes(s.billing) && s.billed_usd === null;
}

// A turn query always returns exactly one lane with the same counters as
// the report. Reject a foreign or inconsistent receipt before using any labels.
export function checkedUsage(value: ConversationReport, workspace: string, turn: Turn, billing: boolean): Reading | undefined {
  const { session_id, turn_id } = turn;
  if (!matchesUsage(value, workspace, { session_id, turn_id }, billing ? "billing" : "local") ||
      value.lanes.length !== 1 || !validSummary(value.totals, billing)) return;
  const lane = value.lanes[0];
  // A standalone scan starts as chat and adopts the stage observed on
  // receipts. The session lookup does not attach a team agent identifier.
  if (!["chat", "worker", "admin"].includes(lane.stage) || lane.agent_id !== null || !Array.isArray(lane.models) ||
      !lane.models.every(name => typeof name === "string" && !!name.trim()) || !lane.totals ||
      !Object.keys(value.totals).every(k => lane.totals[k as keyof Summary] === value.totals[k as keyof Summary])) return;
  return { totals: value.totals, models: lane.models, billing,
    cached: typeof value.prices_at === "string" && Number.isFinite(Date.parse(value.prices_at)) };
}

export function needsRead(row?: Reading) {
  return !row?.totals.attempts || row.totals.incomplete;
}

export function combinedUsage(rows: Reading[], incomplete: boolean) {
  const sum: Summary = { turns: 0, calls: 0, attempts: 0, priced_attempts: 0, matched_attempts: 0,
    input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, low_usd: 0, high_usd: 0,
    incomplete, billing: "off", billed_usd: null };
  const models = new Set<string>();
  let billed = 0, priced = true, complete = true;
  for (const row of rows) {
    const { totals } = row;
    for (const model of row.models) models.add(model);
    sum.incomplete ||= needsRead(row);
    for (const k of counts) {
      sum[k] += totals[k];
      if (!count(sum[k])) return;
    }
    for (const k of tokens) {
      const a = sum[k], b = totals[k];
      sum[k] = a === null || b === null || !count(a + b) ? null : a + b;
    }
    priced &&= row.cached && totals.low_usd !== null && totals.high_usd !== null;
    sum.low_usd! += totals.low_usd ?? 0;
    sum.high_usd! += totals.high_usd ?? 0;
    complete &&= matched(totals);
    billed += totals.billed_usd ?? 0;
  }
  if (complete && !sum.incomplete && sum.attempts && Number.isFinite(billed)) {
    sum.billing = "matched";
    sum.billed_usd = billed;
  } else if (rows.some(row => row.billing)) sum.billing = "partial";
  if (!priced || sum.incomplete) sum.low_usd = sum.high_usd = null;
  return { totals: sum, models: [...models], cached: priced };
}
