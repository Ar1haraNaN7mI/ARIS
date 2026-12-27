import { matched, type Summary } from "./ConversationBreakdown";
import type { ConversationReport } from "./ConversationUsage";
import type { RecoveryRun } from "./teamTypes";

export type Usage = Pick<ConversationReport, "workspace" | "team_id" | "with_billing" | "prices_at" | "lanes" | "totals"> &
  { run: RecoveryRun; retry_totals: Summary };

export function runStamp(run: RecoveryRun) {
  return JSON.stringify([run.id, run.status, run.started_at, run.ended_at, run.retained,
    run.lanes.map(lane => [lane.agent_id, lane.session_id, lane.previous_status, lane.cause,
      lane.from_profile, lane.to_profile, lane.status, lane.started_at, lane.ended_at, lane.turns])]);
}

function summary(s: Summary, billing: boolean) {
  const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
  if (!s || ![s.attempts,s.turns,s.calls,s.priced_attempts,s.matched_attempts].every(count) ||
      s.turns > s.calls || s.calls > s.attempts || s.priced_attempts > s.attempts || s.matched_attempts > s.attempts ||
      typeof s.incomplete !== "boolean" || ![s.input_tokens,s.output_tokens,s.cache_read_tokens].every(n => n == null || count(n)))
    return false;
  return billing ? (s.billing === "matched" ? matched(s) :
    ["partial","unmatched","unavailable"].includes(s.billing) && s.billed_usd == null) :
    s.billing === "off" && s.matched_attempts === 0 && s.billed_usd == null;
}

function addsUp(s: Summary, rows: Summary[]) {
  const fields = ["turns","calls","attempts","priced_attempts","matched_attempts"] as const;
  if (!fields.every(k => rows.reduce((sum, row) => sum + row[k], 0) === s[k]) ||
    s.incomplete !== rows.some(row => row.incomplete)) return false;
  if (!matched(s)) return true;
  return rows.every(row => !row.attempts || matched(row)) &&
    Math.abs(rows.reduce((sum, row) => sum + (row.billed_usd || 0), 0) - s.billed_usd!) < 1e-8;
}

export function matchesRecovery(r: Usage, workspace: string, id: string, run: RecoveryRun, billing: boolean) {
  if (r?.workspace !== workspace || r.team_id !== id || r.with_billing !== billing ||
      !Array.isArray(r.run?.lanes) || !Array.isArray(r.lanes) || r.lanes.length !== run.lanes.length ||
      !r.run.lanes.every(Boolean) || runStamp(r.run) !== runStamp(run) ||
      !summary(r.totals,billing) || !summary(r.retry_totals,billing)) return false;
  const retries: Summary[] = [];
  const sessions = new Set<string>();
  for (const [i, lane] of run.lanes.entries()) {
    const row = r.lanes[i];
    if (row?.session_id !== lane.session_id || sessions.has(lane.session_id) || row.agent_id !== lane.agent_id ||
        row.stage !== "worker" || !Array.isArray(row.models) || row.models.some(m => typeof m !== "string") ||
        !summary(row.totals,billing) || row.totals.turns > lane.turns.length) return false;
    sessions.add(lane.session_id);
    if (lane.previous_status === "failed" && lane.cause !== "dependency") retries.push(row.totals);
  }
  return addsUp(r.totals,r.lanes.map(row => row.totals)) && addsUp(r.retry_totals, retries);
}
