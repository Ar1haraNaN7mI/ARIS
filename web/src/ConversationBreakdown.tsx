import { format, upperPrice } from "./publicPrice";

export type Summary = {
  turns: number; calls: number; attempts: number; input_tokens: number | null; output_tokens: number | null;
  cache_read_tokens: number | null; incomplete: boolean; priced_attempts: number;
  low_usd: number | null; high_usd: number | null;
  billing: "off" | "matched" | "partial" | "unavailable" | "unmatched";
  matched_attempts: number; billed_usd: number | null;
};

const count = (n: number | null) => n == null ? "未记录" : n.toLocaleString("zh-CN");
export const usd = (n: number) => n > 0 && n < 1e-8 ? "<$0.00000001" : format.format(n);
export const matched = (s: Summary) => !s.incomplete && s.billing === "matched" && s.attempts > 0 &&
  s.matched_attempts === s.attempts && s.billed_usd != null && Number.isFinite(s.billed_usd) && s.billed_usd >= 0;

export function priceRange(low: number | null, high: number | null) {
  if (low == null || high == null || !Number.isFinite(low) || !Number.isFinite(high) || low < 0 || high < low) return "未完整计价";
  return low === high ? upperPrice(high) : usd(low) + " – " + upperPrice(high);
}

export function price(s: Summary, cached: boolean) {
  if (!cached || s.incomplete || !s.attempts || s.priced_attempts !== s.attempts) return "未完整计价";
  return priceRange(s.low_usd, s.high_usd);
}

export function Breakdown({ value: s, billing, cached }: { value: Summary; billing: boolean; cached: boolean }) {
  return <div className="cu-breakdown">
    {s.incomplete && <div className="cu-warning">回执不完整，仅展示可确认的记录。</div>}
    {!s.attempts ? <div>暂无可查请求</div> : <>
      <div>{s.turns} 轮 · {s.calls} 次调用 · {s.attempts} 次请求{!s.incomplete && " · " + (s.attempts - s.calls) + " 次重试"}</div>
      <div>Token · 输入 {count(s.input_tokens)} · 输出 {count(s.output_tokens)} · 缓存读取 {count(s.cache_read_tokens)}</div>
      <div className="cu-line">
        <strong>公开参考价 {price(s, cached)}</strong><span>已计价 {s.priced_attempts}/{s.attempts} 次请求</span>
      </div>
      {billing && <div className="cu-line">
        <strong>{matched(s) ? "KEI 额度折算 " + usd(s.billed_usd!) :
          s.billing === "unavailable" ? "用量日志暂不可用" : "费用未完整核对"}</strong>
        <span>已匹配 {s.matched_attempts}/{s.attempts} 次请求</span>
      </div>}
    </>}
  </div>;
}
