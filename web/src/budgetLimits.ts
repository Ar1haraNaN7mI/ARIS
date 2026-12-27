import { format, upperPrice } from "./publicPrice";
import type { BudgetLimits, TeamBudget } from "./teamTypes";

export const fields = [
  { key: "max_requests", label: "请求次数上限", unit: "次" },
  { key: "max_tokens", label: "Token 上限", unit: "Token" },
  { key: "max_usd", label: "预估费用上限 USD", unit: "USD" },
] as const;
export type BudgetDraft = Record<keyof BudgetLimits, string>;

export function sameLimits(a?: BudgetLimits | null, b?: BudgetLimits | null) {
  return fields.every(({ key }) => (a?.[key] ?? null) === (b?.[key] ?? null));
}

export function draftFor(limits?: BudgetLimits | null): BudgetDraft {
  return {
    max_requests: String(limits?.max_requests ?? ""),
    max_tokens: String(limits?.max_tokens ?? ""),
    max_usd: String(limits?.max_usd ?? ""),
  };
}

export function parseBudget(draft: BudgetDraft) {
  const limits: BudgetLimits = {};
  for (const { key, label } of fields) {
    const raw = draft[key].trim();
    if (!raw) continue;
    const value = Number(raw);
    if (key === "max_usd") {
      if (!/^(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(raw) || !Number.isFinite(value) || value <= 0)
        return { error: "预估费用上限须为正数。" };
    } else if (!/^\d+$/.test(raw) || !Number.isSafeInteger(value) || value <= 0) {
      return { error: label + "须为可精确表示的正整数。" };
    }
    limits[key] = value;
  }
  return { limits: Object.keys(limits).length ? limits : undefined };
}

function currency(n: number) {
  return n > 0 && n < 1e-8 ? "<$0.00000001" : format.format(n);
}

export function budgetProgress(limits: BudgetLimits, period?: TeamBudget | null) {
  return fields.flatMap(({ key, unit }) => {
    const max = limits[key];
    if (max == null) return [];
    const usd = key === "max_usd";
    const n = (value: number) => usd ? currency(value) : value.toLocaleString("zh-CN");
    const used = period ? (usd ? period.usd_high : key === "max_requests" ? period.requests : period.tokens) : 0;
    const unknown = !period ? 0 : usd ? period.unpriced : key === "max_tokens" ? period.unknown_tokens : 0;
    const cap = n(max) + (usd ? "" : " " + unit);
    const diff = Math.abs(used - max) <= max * Number.EPSILON * 8 ? 0 : max - used;
    const value = unknown ? "已记录 " + (usd ? upperPrice(used) : n(used)) : usd ? upperPrice(used) : n(used);
    return [{ key, unit, cap, value, used, max, unknown, ratio: Math.min(1, used / max),
      left: unknown ? "剩余待核对" : diff < 0 ? "超出 " + n(-diff) : "剩余 " + n(diff) }];
  });
}
