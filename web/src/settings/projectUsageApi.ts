import { rpc } from "../api";
import type { Team } from "../teamTypes";
import { conversationAgents } from "../teamConversationModel";
import type { Destination } from "../ProjectSidebar";
import { checkMemorySource } from "./memoryOrigins";

export type Period = 0 | 1 | 7 | 30;
const taskFields = ["completed", "failed", "cancelled", "active"] as const;
export type Tasks = Record<typeof taskFields[number], number>;
const fields = ["attempts", "successful", "retries", "fallbacks", "timeouts", "elapsed_ms",
  "token_samples", "input_tokens", "output_tokens", "cache_samples", "cache_read_tokens",
  "priced_attempts", "billing_attempts", "matched_attempts", "unconfigured_attempts", "unavailable_attempts"] as const;
export type Metrics = Record<typeof fields[number], number> & {
  calls: number; low_usd: number | null; high_usd: number | null; billed_usd: number | null;
};
export type UsageLane = {
  session_id: string | null; agent_id: string | null; name: string; stage: string;
  models: string[]; tasks: Tasks; totals: Metrics;
};
export type UsageConversation = {
  id: string | null; kind: "team" | "chat" | "background" | "unassigned"; name: string;
  archived: boolean; tasks: Tasks; totals: Metrics; lanes: UsageLane[];
};
export type ProjectReport = {
  workspace: string; days: Period; as_of: string; snapshot: string; with_billing: boolean;
  prices_at: string | null; incomplete: boolean; legacy_records: number; tasks: Tasks; totals: Metrics;
  conversations: UsageConversation[];
  models: { name: string; reported: string[]; totals: Metrics }[];
  daily: { date: string; totals: Metrics }[];
};

const uint = (v: number) => Number.isSafeInteger(v) && v >= 0;
const stamp = (v: string) => typeof v === "string" && Number.isFinite(Date.parse(v));
const strings = (xs: string[]) => Array.isArray(xs) && xs.every(x => typeof x === "string");
const id = (v: string | null) => v === null || typeof v === "string" && !!v.trim();
const amount = (v: number | null) => v === null || Number.isFinite(v) && v >= 0;
const tasks = (t: Tasks) => t && taskFields.every(key => uint(t[key]));

function valid(row: Metrics, billing: boolean) {
  return !!row && uint(row.calls) && fields.every(key => uint(row[key])) &&
    [row.calls, row.successful + row.timeouts, row.retries, row.fallbacks, row.token_samples,
      row.cache_samples, row.priced_attempts, row.billing_attempts].every(n => n <= row.attempts) &&
    row.matched_attempts + row.unconfigured_attempts + row.unavailable_attempts <= (billing ? row.billing_attempts : 0) &&
    amount(row.low_usd) && amount(row.high_usd) && amount(row.billed_usd) &&
    (row.low_usd === null ? row.high_usd === null : row.high_usd !== null && row.low_usd <= row.high_usd) &&
    (row.billed_usd !== null) === (row.matched_attempts > 0);
}

// One request belongs to exactly one source, one requested model and one
// UTC day. A logical call can span different models and even two days.
function partitions(total: Metrics, rows: { totals: Metrics }[], billing: boolean) {
  if (!rows.every(row => valid(row?.totals, billing)) ||
      !fields.every(key => rows.reduce((n, row) => n + row.totals[key], 0) === total[key])) return false;
  const sum = rows.reduce((n, row) => n + (row.totals.billed_usd ?? 0), 0);
  const billed = total.billed_usd ?? 0;
  return Number.isFinite(sum) && (total.billed_usd !== null) === rows.some(row => row.totals.billed_usd !== null) &&
    Math.abs(sum - billed) <= Math.max(sum, billed) * Number.EPSILON * Math.max(8, total.attempts * 2);
}

// A billing response can add charges and a newer read timestamp. It cannot
// replace the conversations, prices, day range or role assignments on screen.
function localView(report: ProjectReport) {
  const billingFields = new Set(["as_of", "with_billing", "matched_attempts", "billed_usd",
    "unconfigured_attempts", "unavailable_attempts"]);
  return JSON.stringify(report, (key, value) => billingFields.has(key) ? undefined : value);
}

function matches(r: ProjectReport, workspace: string, days: Period, local?: ProjectReport) {
  if (!r || r.workspace !== workspace || r.days !== days || r.with_billing !== !!local || !stamp(r.as_of) ||
      typeof r.snapshot !== "string" || !/^[a-f0-9]{64}$/.test(r.snapshot) ||
      (r.prices_at !== null && !stamp(r.prices_at)) || !uint(r.legacy_records) || typeof r.incomplete !== "boolean" ||
      !valid(r.totals, !!local) || !tasks(r.tasks) || ![r.conversations, r.models, r.daily].every(Array.isArray)) return false;
  if (!partitions(r.totals, r.conversations, !!local) || !partitions(r.totals, r.models, !!local) ||
      !partitions(r.totals, r.daily, !!local)) return false;
  const seen = new Set<string>();
  for (const c of r.conversations) {
    if (!["team", "chat", "background", "unassigned"].includes(c.kind) || !id(c.id) ||
        typeof c.name !== "string" || typeof c.archived !== "boolean" || !tasks(c.tasks) ||
        !Array.isArray(c.lanes) || !partitions(c.totals, c.lanes, !!local)) return false;
    if (c.kind === "team" || c.kind === "chat") {
      const key = c.kind + "/" + c.id;
      if (!c.id || seen.has(key)) return false;
      seen.add(key);
    }
    for (const lane of c.lanes) {
      if (!id(lane.session_id) || !id(lane.agent_id) || typeof lane.name !== "string" ||
          typeof lane.stage !== "string" || !strings(lane.models) || !tasks(lane.tasks)) return false;
    }
  }
  if (!taskFields.every(key => r.conversations.reduce((n, c) => n + c.tasks[key], 0) === r.tasks[key]) ||
      !r.models.every(m => typeof m.name === "string" && strings(m.reported)) ||
      new Set(r.models.map(m => m.name)).size !== r.models.length) return false;
  const today = Date.parse(new Date(r.as_of).toISOString().slice(0, 10));
  let last = -Infinity;
  for (const entry of r.daily) {
    const date = Date.parse(entry.date);
    if (!/^\d{4}-\d{2}-\d{2}$/.test(entry.date) || !Number.isFinite(date) ||
        new Date(date).toISOString().slice(0, 10) !== entry.date || date <= last ||
        date > today || (days && date <= today - days * 86400000)) return false;
    last = date;
  }
  return !local || localView(r) === localView(local);
}

export async function readProjectUsage(token: string, workspace: string, days: Period, signal: AbortSignal, local?: ProjectReport) {
  signal.throwIfAborted();
  const report = await rpc<ProjectReport>(token, "usage/project", {
    workspace, days, with_billing: !!local, ...(local && { snapshot: local.snapshot }),
  }, signal);
  signal.throwIfAborted();
  if (!matches(report, workspace, days, local)) throw new Error("用量记录与当前项目或查询范围不一致，请刷新项目用量。");
  return report;
}

export async function usageDestination(token: string, workspace: string, source: UsageConversation,
  lane: UsageLane | undefined, signal: AbortSignal): Promise<Destination> {
  const { id, kind } = source;
  if (source.archived || !id || (kind !== "team" && kind !== "chat"))
    throw new Error("请先在项目侧栏恢复来源会话。");
  const target: Destination = { id, kind, origin: kind === "chat" ? { session: id } : {} };
  await checkMemorySource(token, workspace, target, signal);
  signal.throwIfAborted();
  if (lane && kind === "team") {
    const { team } = await rpc<{ team: Team }>(token, "teams/get", { id }, signal);
    signal.throwIfAborted();
    const members = team?.id === id && !team.archived && Array.isArray(team.agents) ? conversationAgents(team) : [];
    const owners = members.filter(a => a.session_id === lane.session_id);
    if (!lane.session_id || owners.length !== 1 || (lane.agent_id && owners[0].id !== lane.agent_id) ||
        (lane.stage === "admin") !== (team.admin?.session_id === lane.session_id))
      throw new Error("该智能体的会话已变化，请刷新项目用量。");
    target.origin = { session: lane.session_id, agent: owners[0].id };
  }
  return target;
}
