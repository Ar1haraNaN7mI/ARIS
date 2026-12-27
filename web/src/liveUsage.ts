import { receiptGroups } from "./receiptSummary";
import { conversationAgents } from "./teamConversationModel";
import type { Team } from "./teamTypes";
import type { Envelope, ModelReceipt, SessionEvent, SessionResult } from "./types";

function projectPath(path: string) {
  // EventEnvelope uses the canonical, verbatim Windows path.
  return path.replace(/^\\\\\?\\UNC\\/i, "\\\\").replace(/^\\\\\?\\/, "");
}

export function chatReceipt(event: Envelope, workspace: string): SessionEvent | undefined {
  const { stage, transport, usage, workspace: source } = event.payload;
  if ((event.event_type !== "model.usage" && event.event_type !== "model.attempt") ||
    !event.event_id || !event.turn_id || stage !== "chat" || !transport || !usage ||
    (source != null && (typeof source !== "string" || projectPath(source) !== projectPath(workspace)))) return;
  return { id: event.event_id, type: "model_receipt", at: event.occurred_at, turn_id: event.turn_id,
    receipt: { ...transport, stage, usage } as ModelReceipt };
}

export type Meter = {
  attempts: number; tokens: number | null; revision: string;
  closedTurn?: string; followup?: { selected: number; total: number };
};
const none: Meter = { attempts: 0, tokens: 0, revision: "" };
const cache = new WeakMap<SessionEvent[], Meter>();

// SessionCache keeps the array identity between changes. The chat header,
// team summary and role headers can reuse this reading without extra RPCs.
export function meter(events?: SessionEvent[]): Meter {
  if (!events?.length) return none;
  const existing = cache.get(events);
  if (existing) return existing;
  const seen = new Set<string>();
  let tokens: number | null = 0;
  for (const [turn, rows] of receiptGroups(events)) {
    const attempts = new Map<string, number>();
    const before = seen.size;
    for (const { receipt } of rows) {
      if (!["chat", "admin", "worker"].includes(receipt.stage)) continue;
      const key = JSON.stringify([turn, receipt.call_id, receipt.attempt]);
      if (seen.has(key)) continue;
      seen.add(key);
      attempts.set(receipt.call_id, Math.max(receipt.attempt, attempts.get(receipt.call_id) ?? 0));
      for (const n of [receipt.usage.input_tokens, receipt.usage.output_tokens]) {
        tokens = tokens != null && n != null && Number.isSafeInteger(n) && n >= 0 ? tokens + n : null;
      }
    }
    // Attempt numbers begin at one. A backup receipt alone does not
    // establish how many tokens the earlier attempts used.
    let expected = 0;
    for (const last of attempts.values()) expected += last;
    if (seen.size - before !== expected) tokens = null;
  }
  const result: Meter = { attempts: seen.size, tokens, revision: [...seen].sort().join(",") };
  // A final receipt often precedes TurnEnd. Remember the boundary without
  // making text deltas or unrelated tool output invalidate an open report.
  for (let i = events.length - 1; i >= 0; --i) {
    if (events[i].type === "turn_end") { result.closedTurn = events[i].id; break; }
  }
  cache.set(events, result);
  return result;
}

export function roleMeter(snapshot: SessionResult | undefined, sessionId?: string, workspace?: string) {
  const session = snapshot?.session;
  if (!sessionId || session?.id !== sessionId || (workspace && session.cwd && session.cwd !== workspace)) return none;
  return meter(session.events);
}

export function teamMeter(team: Team, sessions: Record<string, SessionResult>, workspace: string): Meter {
  const readings = new Map<string, Meter>();
  for (const agent of conversationAgents(team)) {
    const id = agent.session_id;
    if (!id || readings.has(id)) continue;
    const reading = roleMeter(sessions[agent.id], id, workspace);
    if (reading.attempts) readings.set(id, reading);
  }
  let attempts = 0, tokens: number | null = 0;
  for (const reading of readings.values()) {
    attempts += reading.attempts;
    tokens = tokens != null && reading.tokens != null ? tokens + reading.tokens : null;
  }
  const revision = [...readings].map(([id, item]) => JSON.stringify([id, item.revision])).sort().join(",");
  const plan = team.followups?.at(-1);
  if (!plan?.roles.length) return { attempts, tokens, revision };
  const closed = [...readings].map(([id, item]) => [id, item.closedTurn]).sort();
  return {
    attempts, tokens,
    followup: { selected: plan.roles.filter(role => role.selected).length, total: plan.roles.length },
    revision: JSON.stringify([revision, plan.id, team.status, plan.roles.map(role => role.turns), closed]),
  };
}

const compact = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 });
export function readingText({ attempts, tokens }: Meter, short = false) {
  const count = attempts.toLocaleString("zh-CN") + (short ? " 次" : " 次请求");
  if (tokens == null) return count + (short ? "" : " · Token 记录不全");
  return count + " · " + compact.format(tokens) + " Token";
}
