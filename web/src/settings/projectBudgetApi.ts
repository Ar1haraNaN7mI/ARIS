import { rpc } from "../api";
import { fields, sameLimits } from "../budgetLimits";
import type { BudgetLimits, TeamBudget } from "../teamTypes";

export const cycles = { month: "每月", day: "每天", manual: "持续累计" } as const;
export type Cycle = keyof typeof cycles;

// The server retains a revision even after a budget is disabled. This avoids
// treating an old "never configured" tab as permission to overwrite a change.
type Inactive = Omit<TeamBudget, "limits" | "started_at" | "revision"> & {
  revision: string | null; limits: null; started_at: null;
};
export type ProjectBudgetView = (TeamBudget | Inactive) & {
  workspace: string; cycle: Cycle; resets_at: string | null; reserved_tokens: number; reserved_usd: number;
};
type Update = { revision: string | null; limits: BudgetLimits | null; cycle: Cycle };

const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
const amount = (n: number) => Number.isFinite(n) && n >= 0;
const stamp = (t: unknown) => typeof t === "string" && Number.isFinite(Date.parse(t));

function valid(view: ProjectBudgetView, workspace: string) {
  if (!view || view.workspace !== workspace || typeof view.cycle !== "string" || !Object.hasOwn(cycles, view.cycle) ||
      (view.blocked !== null && typeof view.blocked !== "string") ||
      (view.revision !== null && (typeof view.revision !== "string" || !view.revision.trim()))) return false;
  const counts = [view.requests, view.in_flight, view.tokens, view.reserved_tokens, view.unknown_tokens, view.unpriced];
  const settled = view.requests - view.in_flight;
  if (!counts.every(count) || !amount(view.usd_high) || !amount(view.reserved_usd) ||
      settled < 0 || view.unpriced > settled || view.unknown_tokens > settled ||
      (!view.in_flight && (view.reserved_tokens || view.reserved_usd))) return false;
  if (view.limits === null) return view.started_at === null && view.resets_at === null &&
    !view.blocked && !view.usd_high && !view.reserved_usd && !counts.some(n => n);
  const { limits } = view;
  if (!view.revision || !view.started_at || !stamp(view.started_at) || !limits) return false;
  if (view.cycle === "manual" ? view.resets_at !== null : !view.resets_at || !stamp(view.resets_at)
      || Date.parse(view.resets_at) <= Date.parse(view.started_at)) return false;
  return fields.some(({ key }) => limits[key] != null) && fields.every(({ key }) => {
    const n = limits[key];
    return n === null || (n !== undefined && n > 0 && (key === "max_usd" ? amount(n) : count(n)));
  });
}

export async function projectBudget(token: string, workspace: string, signal: AbortSignal, update?: Update) {
  signal.throwIfAborted();
  const params = update ? {
    workspace, revision: update.revision, cycle: update.cycle,
    limits: update.limits && {
      max_requests: update.limits.max_requests ?? null,
      max_tokens: update.limits.max_tokens ?? null,
      max_usd: update.limits.max_usd ?? null,
    },
  } : { workspace };
  const result = await rpc<ProjectBudgetView>(token, "usage/projectBudget", params, signal);
  signal.throwIfAborted();
  if (!valid(result, workspace) || (update && (!result.revision || result.revision === update.revision ||
      !sameLimits(update.limits, result.limits) || (update.limits && result.cycle !== update.cycle)))) {
    throw new Error("预算回执与当前项目或提交内容不一致，请刷新项目预算。");
  }
  return result;
}
