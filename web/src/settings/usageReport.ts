import { phases, states } from "./queuePlan";

type Phase = keyof typeof phases;
type Team = { team_id: string; status: keyof typeof states };
export type LatestBatch = {
  id: string; status: Phase; resumed_from?: string | null;
  items: (Team & { selected?: boolean })[];
};
export type Counts = {
  calls: number; attempts: number; input_tokens: number | null;
  output_tokens: number | null; cache_read_tokens: number | null;
};
type Usage = {
  planned: Counts; actual: Counts; high_usd: number | null;
  matched_attempts: number; billing_attempts: number; billed_usd: number | null;
};
export type UsageSummary = Usage & {
  roles: number; started_roles: number; verified_roles: number; billed_roles: number; delta_usd: number | null;
};
export type LaneUsage = Usage & {
  agent_id: string; name: string; model: string | null; models: string[]; turns: number;
  status: "recorded" | "not_started" | "missing" | "partial";
  billing: "not_requested" | "matched" | "unmatched" | "partial" | "unavailable" | "not_started";
};
export type UsageReport = {
  id: string; workspace: string; resumed_from: string | null; status: Phase;
  created_at: string; updated_at: string; with_billing: boolean; incomplete: boolean;
  budget_usd: number | null; totals: UsageSummary;
  teams: (Team & { name: string; totals: UsageSummary; lanes: LaneUsage[] })[];
};

export function settled(batch: { status: Phase }) {
  return Object.hasOwn(phases, batch.status) && batch.status !== "running" && batch.status !== "stopping";
}

// A billing lookup may only add billing data to the local record on screen.
// Compare the batch, role attribution and local counts, including failed calls.
function localRecord(report: UsageReport) {
  const counts = (c: Counts) => [c.calls, c.attempts, c.input_tokens, c.output_tokens, c.cache_read_tokens];
  const usage = (row: Usage) => [counts(row.planned), counts(row.actual), row.billing_attempts, row.high_usd];
  const summary = (s: UsageSummary) => [s.roles, s.started_roles, s.verified_roles, usage(s)];
  return JSON.stringify([report.status, report.resumed_from, report.created_at, report.updated_at,
    report.incomplete, report.budget_usd, summary(report.totals), report.teams.map(team => [
      team.team_id, team.status, summary(team.totals), team.lanes.map(lane => [
        lane.agent_id, lane.model, lane.models, lane.turns, lane.status, usage(lane),
      ]),
    ])]);
}

export function matchesUsage(report: UsageReport, workspace: string, id: string,
  latest: LatestBatch | null, local?: UsageReport) {
  if (report?.workspace !== workspace || report.id !== id || !settled(report) || report.with_billing !== !!local ||
    !Array.isArray(report.teams) || !report.teams.length) return false;
  const teams = new Map(report.teams.map(team => [team.team_id, team.status]));
  if (teams.size !== report.teams.length || report.teams.some(team => !team.team_id || !Array.isArray(team.lanes))) return false;
  if (latest?.id === id) {
    // A resumed queue still lists teams from the previous attempt.
    const selected = latest.items.filter(item => item.selected !== false);
    if (latest.status !== report.status || (latest.resumed_from ?? null) !== report.resumed_from ||
      selected.length !== teams.size || selected.some(item => teams.get(item.team_id) !== item.status)) return false;
  }
  return !local || localRecord(report) === localRecord(local);
}
