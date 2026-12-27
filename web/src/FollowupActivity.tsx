import { matched, priceRange, usd, type Summary } from "./ConversationBreakdown";
import { roundLabels } from "./followupActions";
import type { DispatchAction } from "./teamTypes";

type Expense = Pick<Summary, "attempts" | "priced_attempts" | "low_usd" | "high_usd" | "matched_attempts" | "billed_usd">;
type Route = Expense & {
  model: string | null; route: "primary" | "fallback" | "protocol_retry"; extra_attempts: number;
  failed: number; timeouts: number; truncated: number; cancelled: number; skipped: number;
};
export type Round = Required<DispatchAction> & { id: string; actual: Summary };
export type Activity = {
  previous: Summary | null; previous_models: string[]; turns: Round[]; routes: Route[]; extra?: Expense | null;
};
type Display = { billing: boolean; cached: boolean };
const routeLabels = { primary: "主线路", fallback: "备用线路", protocol_retry: "协议重试" };

function comparable(summary: Summary) {
  return !summary.incomplete && summary.attempts > 0 && summary.calls > 0 && summary.calls <= summary.attempts;
}

export function headline(activity: Activity | undefined, now: Summary) {
  if (!activity) return;
  const parts: string[] = [];
  const collaboration = activity.turns.filter(t => ["cowork", "peer", "consult"].includes(t.kind)).length;
  if (collaboration) parts.push(`含 ${collaboration} 轮协作`);
  else if (activity.turns.some(t => t.kind === "final_review")) parts.push("含终稿复核");
  const before = activity.previous;
  if (before && comparable(before) && comparable(now)) {
    const calls = now.calls - before.calls;
    const extra = now.attempts - before.attempts - calls;
    const byCalls = Math.abs(calls) >= Math.abs(extra);
    const delta = byCalls ? calls : extra;
    if (delta) parts.push(`比上次${delta > 0 ? "多" : "少"} ${Math.abs(delta)} 次${byCalls ? "调用" : "额外尝试"}`);
    else if (!parts.length && before.input_tokens != null && now.input_tokens != null && before.input_tokens !== now.input_tokens) {
      const input = now.input_tokens - before.input_tokens;
      parts.push(`输入比上次${input > 0 ? "多" : "少"} ${digits.format(Math.abs(input))} Token`);
    }
  }
  if (!parts.length && comparable(now)) {
    const fallback = activity.routes.filter(r => r.route === "fallback").reduce((sum, r) => sum + r.attempts, 0);
    if (fallback) parts.push(`备用线路处理 ${fallback} 次请求`);
    else if (activity.extra?.attempts) parts.push(`含 ${activity.extra.attempts} 次额外尝试`);
  }
  return parts.join(" · ");
}

// Extra attempts are a subset of routed requests, not an additional charge.
// A fallback can be the first request if the primary route is cooling down.
function expense(row: Expense, display: Display) {
  const reference = display.cached && row.priced_attempts === row.attempts
    ? priceRange(row.low_usd, row.high_usd) : "未完整计价";
  const labels = [reference === "未完整计价" ? reference : "参考 " + reference];
  if (display.billing) {
    const billed = row.billed_usd;
    labels.push(row.matched_attempts === row.attempts && billed != null && Number.isFinite(billed) && billed >= 0
      ? "折算 " + usd(billed) : `已匹配 ${row.matched_attempts}/${row.attempts}`);
  }
  return labels.join(" · ");
}

export function roundLabel(turn: Round, display: Display) {
  const value = turn.actual;
  const label = roundLabels[turn.kind] || roundLabels.unknown;
  if (!value.attempts) return label + (value.incomplete ? " · 回执不完整" : " · 暂无请求回执");
  const cost = value.incomplete ? "回执不完整" : expense(value, display);
  return `${label} · ${value.attempts} 次请求 · ${cost}`;
}

const digits = new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 1 });
function tokens(previous: Summary, now: Summary) {
  const parts: string[] = [];
  if (previous.input_tokens != null && now.input_tokens != null) {
    const a = previous.input_tokens, b = now.input_tokens;
    parts.push(`输入 ${digits.format(a)} → ${digits.format(b)}`,
      `每次请求平均 ${digits.format(a / previous.attempts)} → ${digits.format(b / now.attempts)}`);
  }
  if (previous.cache_read_tokens != null && now.cache_read_tokens != null)
    parts.push(`缓存读取 ${digits.format(previous.cache_read_tokens)} → ${digits.format(now.cache_read_tokens)}`);
  if (previous.output_tokens != null && now.output_tokens != null)
    parts.push(`输出 ${digits.format(previous.output_tokens)} → ${digits.format(now.output_tokens)}`);
  return parts.length ? <div>Token · {parts.join(" · ")}</div> : null;
}

function changes(previous: Summary, now: Summary, billing: boolean) {
  if (!billing || !matched(previous) || !matched(now)) return null;
  const oldAmount = previous.billed_usd!, newAmount = now.billed_usd!;
  const difference = newAmount - oldAmount;
  const change = difference ? (difference > 0 ? "增加 " : "减少 ") + usd(Math.abs(difference)) : "持平";
  return <div>KEI 额度折算 {usd(oldAmount)} → {usd(newAmount)}，{change}</div>;
}

function routeSummary(row: Route, complete: boolean, display: Display) {
  const parts = [];
  if (row.attempts) parts.push(row.attempts + " 次请求");
  if (row.extra_attempts) parts.push(`其中 ${row.extra_attempts} 次额外尝试`);
  if (row.failed) parts.push(`失败 ${row.failed} 次`);
  if (row.timeouts) parts.push(`超时 ${row.timeouts} 次`);
  if (row.truncated) parts.push(`截断 ${row.truncated} 次`);
  if (row.cancelled) parts.push(`取消 ${row.cancelled} 次`);
  if (row.skipped) parts.push(`请求前跳过 ${row.skipped} 条冷却线路`);
  if (row.attempts && complete) parts.push(expense(row, display));
  return parts.join(" · ");
}

export function FollowupActivity({ activity, now, ...display }: Display & { activity?: Activity; now: Summary }) {
  if (!activity) return null;
  const { routes, previous, previous_models: models, extra } = activity;
  const current = new Set(routes.filter(r => r.attempts > 0).map(r => r.model));
  const breakdown = routes.length > 1 || routes.some(r => r.route !== "primary" || r.skipped || r.extra_attempts
    || r.failed || r.timeouts || r.truncated || r.cancelled);
  const comparison = previous && comparable(previous) && comparable(now);
  return <>
    {comparison && <div className="cu-comparison">
      <div><strong>上次交付 → 本次续办</strong> · 调用 {previous.calls} → {now.calls} · 请求 {previous.attempts} → {now.attempts}</div>
      {tokens(previous, now)}
      {!!models.length && current.size > 0 && !current.has(null) &&
        (models.length !== current.size || models.some(model => !current.has(model))) &&
        <div>请求模型 {models.join("、")} → {[...current].join("、")}</div>}
      {changes(previous, now, display.billing)}
    </div>}
    {breakdown && <div className="cu-routes">
      {routes.map(row => <div key={JSON.stringify([row.route, row.model])} className="cu-line">
        <span>{routeLabels[row.route]} · {row.model || "模型未记录"}</span>
        <span>{routeSummary(row, !now.incomplete, display)}</span>
      </div>)}
    </div>}
    {extra && extra.attempts > 0 && <div className="cu-included">其中 {extra.attempts} 次额外尝试
      {!now.incomplete && " · " + expense(extra, display)}（已含在线路用量中）</div>}
  </>;
}
