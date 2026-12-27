import { upperPrice } from "./publicPrice";
import type { PartnerEfficiency } from "./teamTypes";

function counter(value?: number | null) {
  if (value != null && Number.isSafeInteger(value) && value >= 0) return value;
}

// A missing counter cannot stand in for a zero. Keep the remaining
// measurements even when price or token coverage is incomplete.
export function efficiencySnapshot(value: PartnerEfficiency | null | undefined, total: number) {
  if (!value) return;
  const { samples, median_ms, median_requests } = value;
  if (!counter(samples) || samples > total || !counter(median_ms) || !counter(median_requests)) return;
  return { samples, median_ms, median_requests, median_tokens: counter(value.median_tokens),
    median_cost_microusd: counter(value.median_cost_microusd) };
}

export function duration(ms: number) {
  if (ms < 1000) return ms + " 毫秒";
  const minutes = Math.floor(ms / 60000);
  const seconds = (ms % 60000) / 1000;
  return [minutes && minutes + " 分", seconds && seconds + " 秒"].filter(Boolean).join(" ");
}

export function PartnerMetrics({ data, total, context }: {
  data: PartnerEfficiency; total: number; context: "routing" | "assignment" | "memory" | "history" | "cowork";
}) {
  const { samples, median_ms, median_requests, median_tokens, median_cost_microusd } = data;
  const quoted = context !== "memory" && median_cost_microusd != null;
  return <div className="mc-effort">
    <span className="mc-note">{context === "history" ? "本轮交付 · 含工具耗时" :
      <>{context === "cowork" ? "独立协助轮次" : "下游整轮"}中位数 · {samples}/{total} 份交付有记录{samples < 3 && " · 样本未满 3 份"}</>}</span>
    <div className="mc-evidence">
      <span>耗时 {duration(median_ms)}</span>
      <span>{median_requests.toLocaleString("zh-CN")} 次请求</span>
      {median_tokens != null ? <span>{median_tokens.toLocaleString("zh-CN")} Token</span>
        : <span className="mc-note">Token 记录不全</span>}
      {quoted ? <span className="mc-price">整轮估价 {upperPrice(median_cost_microusd / 1e6)}</span>
        : <span className="mc-note">{context === "memory" ? "项目记忆不保存金额" : "整轮估价暂缺"}</span>}
    </div>
    {(context === "memory" || context === "assignment") && <span className="mc-note">整轮耗时含工具执行时间。{quoted &&
      "按派工时的 KEI 公开价和历史请求用量折算，实际费用以账单为准。"}</span>}
  </div>;
}
