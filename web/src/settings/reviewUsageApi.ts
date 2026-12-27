import { rpc } from "../api";
import { phases, states } from "./queuePlan";
import type { DecisionLog } from "./reviewDecision";
import { count, validSummary } from "./reviewUsageValidation";
import { settled, type UsageSummary } from "./usageReport";

export type ReviewScope = Pick<DecisionLog, "id" | "version" | "updated_at"> & { workspace: string };
type Team = {
  team_id: string; name: string; status: keyof typeof states; checks: string[]; published: string[];
  shared: boolean; totals: UsageSummary | null;
};
type Batch = {
  id: string; status: keyof typeof phases; resumed_from: string | null;
  created_at: string; updated_at: string; teams: Team[];
};
export type ReviewUsageReport = ReviewScope & {
  snapshot: string; with_billing: boolean; incomplete: boolean;
  accepted: string[]; completed_teams: number; total_teams: number;
  duration_ms: number | null; timed_batches: number; totals: UsageSummary | null; batches: Batch[];
};

const id = (s: unknown) => typeof s === "string" && !!s && !/\s/.test(s);
const stamp = (s: unknown) => typeof s === "string" && Number.isFinite(Date.parse(s));
const ids = (list: string[]) => Array.isArray(list) && list.every(id) && new Set(list).size === list.length;
const stale = "统计与本版派工记录不一致，请刷新协作统计。";

// Null propagates when one worker is missing a counter. A partial count with
// an unknown input must not be presented as an exact total for this revision.
function sameTotals(total: UsageSummary, rows: UsageSummary[]) {
  for (const field of ["roles", "started_roles", "verified_roles", "billed_roles",
    "billing_attempts", "matched_attempts"] as const) {
    if (total[field] !== rows.reduce((n, r) => n + r[field], 0)) return false;
  }
  for (const type of ["actual", "planned"] as const) {
    for (const key of ["calls", "attempts", "input_tokens", "output_tokens", "cache_read_tokens"] as const) {
      let value: number | null = 0;
      for (const row of rows) {
        const n = row[type][key];
        if (n === null) { value = null; break; }
        value += n;
      }
      if (total[type][key] !== value) return false;
    }
  }
  return true;
}

// A charge lookup may fill in costs, never change the local scope on display.
function localRecord(report: ReviewUsageReport) {
  const usage = (s: UsageSummary | null) => s && [s.roles, s.started_roles, s.verified_roles,
    s.billing_attempts, s.high_usd, s.planned, s.actual];
  return JSON.stringify([report.snapshot, report.incomplete, report.accepted, report.completed_teams,
    report.total_teams, report.duration_ms, report.timed_batches, usage(report.totals),
    report.batches.map(b => [b.id, b.status, b.resumed_from, b.created_at, b.updated_at,
      b.teams.map(t => [t.team_id, t.name, t.status, t.checks, t.published, t.shared, usage(t.totals)])])]);
}

function matches(data: ReviewUsageReport, scope: ReviewScope, visible: string[], local?: ReviewUsageReport) {
  if (data?.workspace !== scope.workspace || data.id !== scope.id || data.version !== scope.version ||
      data.updated_at !== scope.updated_at || typeof data.snapshot !== "string" || !/^[a-f0-9]{64}$/.test(data.snapshot) ||
      data.with_billing !== !!local || typeof data.incomplete !== "boolean" || !ids(data.accepted) ||
      !visible.every(check => data.accepted.includes(check)) || !Array.isArray(data.batches) ||
      !count(data.total_teams) || !count(data.completed_teams) || data.completed_teams > data.total_teams ||
      !count(data.timed_batches) || (data.timed_batches ? data.duration_ms === null || !count(data.duration_ms)
        : data.duration_ms !== null)) return false;

  const batches = new Set<string>();
  const teams = new Map<string, string>();
  const owners = new Map<string, string>();
  const settledTeams: UsageSummary[] = [];
  let timed = 0;
  for (const batch of data.batches) {
    if (!id(batch?.id) || batches.has(batch.id) || !Object.hasOwn(phases, batch.status) ||
        (batch.resumed_from !== null && (!id(batch.resumed_from) || batch.resumed_from === batch.id)) ||
        !stamp(batch.created_at) || !stamp(batch.updated_at) || !Array.isArray(batch.teams) || !batch.teams.length) return false;
    batches.add(batch.id);
    const seen = new Set<string>();
    const done = settled(batch);
    if (done && batch.status !== "interrupted") timed++;
    for (const team of batch.teams) {
      if (!id(team?.team_id) || seen.has(team.team_id) || typeof team.name !== "string" ||
          !Object.hasOwn(states, team.status) || typeof team.shared !== "boolean" ||
          !ids(team.checks) || !team.checks.length || !ids(team.published) ||
          !team.published.every(check => team.checks.includes(check))) return false;
      seen.add(team.team_id);
      if (!teams.has(team.team_id)) teams.set(team.team_id, team.status);
      for (const check of team.checks) {
        const owner = owners.get(check);
        if (!data.accepted.includes(check) || (owner && owner !== team.team_id)) return false;
        owners.set(check, team.team_id);
      }
      if (done) {
        if (team.status === "pending" || team.status === "running" ||
            !team.totals || !validSummary(team.totals, data.with_billing)) return false;
        settledTeams.push(team.totals);
      } else if (team.totals !== null) return false;
    }
  }
  if (teams.size !== data.total_teams || data.timed_batches > timed ||
      [...teams.values()].filter(s => s === "completed").length !== data.completed_teams) return false;
  const totals = data.totals;
  if (settledTeams.length) {
    if (!totals || !validSummary(totals, data.with_billing) || !sameTotals(totals, settledTeams)) return false;
    if (data.with_billing) {
      const sum = settledTeams.reduce((n, s) => n + (s.billed_usd ?? 0), 0);
      if (!Number.isFinite(sum) || Math.abs((totals.billed_usd ?? 0) - sum) >
            Math.max(sum, totals.billed_usd ?? 0) * Number.EPSILON * Math.max(8, totals.roles * 2)) return false;
    }
  } else if (totals !== null) return false;
  return !local || localRecord(data) === localRecord(local);
}

export async function readReviewUsage(token: string, scope: ReviewScope, visible: string[], signal: AbortSignal,
  local?: ReviewUsageReport) {
  signal.throwIfAborted();
  const data = await rpc<ReviewUsageReport>(token, "teams/reviewUsage", {
    ...scope, with_billing: !!local, ...(local && { snapshot: local.snapshot }),
  }, signal);
  signal.throwIfAborted();
  if (!matches(data, scope, visible, local)) throw new Error(stale);
  return data;
}
