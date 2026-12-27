import { categories, qualitySnapshot } from "./ModelChoiceEvidence";
import { duration, efficiencySnapshot } from "./PartnerEfficiency";
import { upperPrice } from "./publicPrice";
import type { CoworkChoice, CoworkGroup, CoworkOrigin, TunnelMessage } from "./teamTypes";

function identifier(value: string) {
  return typeof value === "string" && !!value && !/\s|:\/\//.test(value);
}

function elapsed(ms: number | null | undefined) {
  return ms != null && Number.isSafeInteger(ms) && ms >= 0 ? ms : undefined;
}

export function validOrigin(source: CoworkOrigin) {
  return !!source && [source.tunnel_id, source.invite_id, source.message_id,
    source.requester_id, source.requester_model].every(identifier) && source.invite_id !== source.message_id;
}

export function CoworkReceipt({ source }: { source: CoworkOrigin }) {
  const started = elapsed(source.start_ms);
  const result = elapsed(source.result_ms);
  return <div>
    <div>协助邀请方 · {source.requester_model}</div>
    {started != null && (result == null || started <= result) && <div>邀请到开工 · {duration(started)}</div>}
    {result != null && <div>邀请到交付 · {duration(result)}</div>}
  </div>;
}

function interval(ms: number | null | undefined, count: number, total: number) {
  const value = elapsed(ms);
  if (Number.isSafeInteger(count) && count > 0 && count <= total && value != null)
    return { count, time: duration(value) };
}

export function coworkSnapshot(value: CoworkGroup | null | undefined) {
  if (!value || !identifier(value.requester_model) ||
      typeof value.category !== "string" || !Object.hasOwn(categories, value.category)) return;
  const stats = qualitySnapshot(value);
  if (!stats) return;
  return { ...stats, category: value.category, requester: value.requester_model,
    start: interval(value.median_start_ms, value.started, stats.total),
    result: interval(value.median_result_ms, value.timed, stats.total),
    efficiency: efficiencySnapshot(value.efficiency, stats.total) };
}

export type CoworkSnapshot = NonNullable<ReturnType<typeof coworkSnapshot>>;

export function CoworkTiming({ row }: { row: CoworkSnapshot }) {
  return <>
    {row.start && <div>邀请到开工中位数 · {row.start.time}（{row.start.count} 份）</div>}
    {row.result && <div>邀请到交付中位数 · {row.result.time}（{row.result.count} 份）</div>}
  </>;
}

const reasons: Record<CoworkChoice["reason"], string> = {
  quality: "同类协助的采纳率较高", idle: "当时更方便接单", time: "同类协助交付更快",
  cost: "独立协助轮次的估价较低", health: "原定协助者当时的线路异常",
};

export function CoworkDecision({ message, names }: { message: TunnelMessage; names: Map<string, string> }) {
  const selection = message.cowork_choice;
  if (message.kind !== "cowork_invite") return null;
  const preferred = message.idle_only === true && message.idle_requested;
  const alternative = preferred && identifier(preferred) && preferred !== message.to && preferred !== message.from &&
    names.has(preferred) && names.has(message.to) ? <div className="lp-source-ref">
      空闲队友改选 · {names.get(preferred)} → {names.get(message.to)}
    </div> : null;
  if (!selection || !identifier(selection.requested) || (preferred && preferred !== selection.requested) ||
      selection.requested === message.to || selection.requested === message.from ||
      typeof selection.reason !== "string" || !Object.hasOwn(reasons, selection.reason)) return alternative;
  const row = coworkSnapshot(selection.evidence);
  if (!row) return alternative;
  const cost = row.efficiency?.median_cost_microusd;
  return <details className="lp-source-ref">
    <summary><span>协助人改选 · {names.get(selection.requested) || selection.requested} → {names.get(message.to) || message.to}</span>
      {" · "}<span>{reasons[selection.reason]}</span></summary>
    <div>邀请时的记录 · {row.requester} 发起的{categories[row.category]}协助 · 已采纳 {row.adopted} 份 · 需返工 {row.revise} 份</div>
    <CoworkTiming row={row} />
    {cost != null && <div>当时的 KEI 独立协助估价中位数 · {upperPrice(cost / 1e6)}</div>}
  </details>;
}
