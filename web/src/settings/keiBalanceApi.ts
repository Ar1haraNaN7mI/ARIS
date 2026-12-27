import { rpc } from "../api";

export const keyStates = {
  unchecked: "尚未查询", active: "有效", invalid: "Key 无效", disabled: "已停用",
  expired: "Key 已过期", exhausted: "Key 额度已用完", unavailable: "暂时查不到", rate_limited: "查询限流，稍后再试",
} as const;

export type KeyGroup = {
  profiles: string[]; models: string[]; status: keyof typeof keyStates;
  wallet_usd: number | null; key_remaining_usd: number | null; key_limit_usd: number | null;
  expires_at: string | null;
  subscription: { remaining_usd: number; limit_usd: number; expires_at: string | null } | null;
};
export type BalanceReport = {
  workspace: string; preflight: boolean; revision: string | null;
  checked_at: string | null; stale: boolean; groups: KeyGroup[];
};
type Action = { refresh: true } | { revision: string | null; preflight: boolean };

const amount = (v: number | null): v is number => v !== null && Number.isFinite(v) && v >= 0;
const stamp = (s: string | null) => s === null || (typeof s === "string" && Number.isFinite(Date.parse(s)));
const names = (list: string[]) => Array.isArray(list) && list.length > 0 && list.every(x => typeof x === "string" && x.trim())
  && new Set(list).size === list.length;

function validGroup(group: KeyGroup, checked: boolean) {
  if (!group || !names(group.profiles) || !names(group.models) || !stamp(group.expires_at) ||
      typeof group.status !== "string" || !Object.hasOwn(keyStates, group.status) ||
      (group.status === "unchecked") === checked) return false;
  const { wallet_usd: wallet, key_remaining_usd: left, key_limit_usd: limit, subscription: plan } = group;
  if (group.status !== "active" && group.status !== "exhausted")
    return wallet === null && left === null && limit === null && plan === null;
  if (!amount(wallet) || (group.status === "exhausted") !== (left === 0)) return false;
  if (limit === null ? left !== null : !amount(limit) || !amount(left) || left > limit) return false;
  return plan === null || (!!plan && amount(plan.limit_usd) && plan.limit_usd > 0 && amount(plan.remaining_usd) &&
    plan.remaining_usd <= plan.limit_usd && stamp(plan.expires_at));
}

function matches(report: BalanceReport, workspace: string, action?: Action) {
  if (!report || report.workspace !== workspace || typeof report.preflight !== "boolean" ||
      (report.revision === null ? report.preflight : typeof report.revision !== "string" || !report.revision.trim()) ||
      typeof report.stale !== "boolean" || !stamp(report.checked_at) || !Array.isArray(report.groups)) return false;
  if (action && "preflight" in action && (report.preflight !== action.preflight ||
      !report.revision || report.revision === action.revision)) return false;
  if (!report.groups.length) return report.checked_at === null && !report.stale;
  if (report.checked_at === null && (report.stale || (action && "refresh" in action))) return false;
  if (!report.groups.every(g => validGroup(g, report.checked_at !== null))) return false;
  // A profile can only resolve to one key. A model can be served by multiple keys.
  const profiles = report.groups.flatMap(g => g.profiles);
  return new Set(profiles).size === profiles.length;
}

export async function keiBalance(token: string, workspace: string, signal: AbortSignal, action?: Action) {
  signal.throwIfAborted();
  const report = await rpc<BalanceReport>(token, "usage/keiBalance", { workspace, ...action }, signal);
  signal.throwIfAborted();
  if (!matches(report, workspace, action)) throw new Error("KEI 余额回执与当前项目或设置不一致，请重新读取。");
  return report;
}
