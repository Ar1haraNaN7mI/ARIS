import { BarChartIcon, ChevronRightIcon, ReaderIcon, ReloadIcon } from "@radix-ui/react-icons";
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { errorText, rpc } from "./api";
import { readingText, type Meter } from "./liveUsage";
import { format, upperPrice } from "./publicPrice";
import "./conversation-usage.css";

type Target = { session_id: string; turn_id?: string } | { team_id: string };
type Props = {
  token: string; workspace: string; target: Target; reading: Meter; disabled?: boolean;
  selected?: string; toolbar?: ReactNode;
};
type Summary = {
  turns: number; calls: number; attempts: number; input_tokens: number | null; output_tokens: number | null;
  cache_read_tokens: number | null; incomplete: boolean; priced_attempts: number;
  low_usd: number | null; high_usd: number | null;
  billing: "off" | "matched" | "partial" | "unavailable" | "unmatched";
  matched_attempts: number; billed_usd: number | null;
};
export type ConversationReport = {
  workspace: string; team_id: string | null; session_id: string | null; turn_id: string | null;
  with_billing: boolean; prices_at: string | null; price_refresh_failed: boolean; totals: Summary;
  lanes: { agent_id: string | null; session_id: string; name: string; stage: "chat" | "admin" | "worker";
    models: string[]; totals: Summary }[];
};
type Action = "local" | "prices" | "billing";
const busyLabels = { local: "正在读取本地用量…", prices: "正在刷新公开价…", billing: "正在核对 KEI 用量日志…" };
const count = (n: number | null) => n == null ? "未记录" : n.toLocaleString("zh-CN");
const usd = (n: number) => n > 0 && n < 1e-8 ? "<$0.00000001" : format.format(n);
const matched = (s: Summary) => !s.incomplete && s.billing === "matched" && s.attempts > 0 &&
  s.matched_attempts === s.attempts && s.billed_usd != null;

function belongs(report: ConversationReport, workspace: string, target: Target, action: Action) {
  if (report?.workspace !== workspace || report.with_billing !== (action === "billing") ||
    !report.totals || !Array.isArray(report.lanes)) return false;
  if ("team_id" in target) return report.team_id === target.team_id && report.session_id === null && report.turn_id === null;
  return report.team_id === null && report.session_id === target.session_id && report.turn_id === (target.turn_id ?? null) &&
    report.lanes.every(lane => lane.session_id === target.session_id);
}

function price(s: Summary) {
  const { low_usd: low, high_usd: high } = s;
  if (s.incomplete || s.priced_attempts !== s.attempts || low == null || high == null) return "未完整计价";
  return low === high ? upperPrice(high) : usd(low) + " – " + upperPrice(high);
}

function Breakdown({ value: s, billing }: { value: Summary; billing: boolean }) {
  return <div className="cu-breakdown">
    {s.incomplete && <div className="cu-warning">回执不完整，仅展示可确认的记录。</div>}
    {!s.attempts ? <div>暂无可查请求</div> : <>
      <div>{s.turns} 轮 · {s.calls} 次调用 · {s.attempts} 次请求{!s.incomplete && " · " + (s.attempts - s.calls) + " 次重试"}</div>
      <div>Token · 输入 {count(s.input_tokens)} · 输出 {count(s.output_tokens)} · 缓存读取 {count(s.cache_read_tokens)}</div>
      <div className="cu-line">
        <strong>公开参考价 {price(s)}</strong><span>已计价 {s.priced_attempts}/{s.attempts} 次请求</span>
      </div>
      {billing && <div className="cu-line">
        <strong>{matched(s) ? "KEI 额度折算 " + usd(s.billed_usd!) :
          s.billing === "unavailable" ? "用量日志暂不可用" : "费用未完整核对"}</strong>
        <span>已匹配 {s.matched_attempts}/{s.attempts} 次请求</span>
      </div>}
    </>}
  </div>;
}

function UsageDetails({ report, selected }: { report: ConversationReport; selected?: string }) {
  const { with_billing: billing, totals, prices_at: at } = report;
  return <>
    <Breakdown value={totals} billing={billing} />
    {report.team_id ? report.lanes.map(lane =>
      <details key={JSON.stringify([lane.stage, lane.agent_id, lane.session_id])}
        data-selected={!!selected && selected === lane.session_id}>
        <summary><ChevronRightIcon aria-hidden="true" />
          <strong>{lane.name || (lane.stage === "admin" ? "ARIS" : lane.agent_id)}
            {lane.stage === "admin" && " · 管理员"}</strong>
          <span>{lane.totals.attempts ? lane.totals.attempts + " 次请求 · " +
            (billing && matched(lane.totals) ? "折算 " + usd(lane.totals.billed_usd!) : "参考 " + price(lane.totals)) : "暂无请求"}</span>
        </summary>
        {!!lane.models.length && <div>请求模型 · {lane.models.join("、")}</div>}
        <Breakdown value={lane.totals} billing={billing} />
      </details>) : report.lanes.map(lane => lane.models.length > 0 &&
        <div key={lane.session_id}>请求模型 · {lane.models.join("、")}</div>)}
    {report.price_refresh_failed && <p role="alert" className="cu-warning">公开价刷新失败。{at && "当前仍使用有效缓存。"}</p>}
    <p>{report.turn_id ? "统计该轮全部请求。" : report.team_id ? "统计本团队管理员和各角色的全部已保存轮次。" : "统计本会话全部已保存轮次。"}
      不含独立复盘和后台任务。{at ? "公开价缓存于 " + new Date(at).toLocaleString("zh-CN") + "，有效期 24 小时。" : "暂无有效的 KEI 公开价缓存。"}</p>
  </>;
}

export function ConversationUsage(props: Props) {
  const { token, workspace, target } = props;
  if (!token || !workspace || !Object.values(target).every(value => value?.trim())) return null;
  return <Panel key={JSON.stringify([token, workspace, target])} {...props} />;
}

function Panel({ token, workspace, target, reading, disabled, selected, toolbar }: Props) {
  const [open, setOpen] = useState(false);
  const [report, setReport] = useState<ConversationReport>();
  const [pending, setPending] = useState<Action>();
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const name = "team_id" in target ? "团队用量" : target.turn_id ? "本轮用量" : "会话用量";

  async function load(action: Action) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setError("");
    setPending(action);
    try {
      const result = await rpc<ConversationReport>(token, "usage/conversation", {
        workspace, ...target, ...(action === "prices" && { refresh_prices: true }),
        ...(action === "billing" && { with_billing: true }),
      }, signal);
      if (signal.aborted) return;
      if (!belongs(result, workspace, target, action)) {
        setReport(undefined);
        throw new Error("用量与当前项目或会话不一致，请重新读取。");
      }
      setReport(result);
    } catch (failure) {
      if (!signal.aborted) setError(errorText(failure) || "用量读取失败，请重试。");
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }

  useLayoutEffect(() => {
    if (!open) return;
    // Only a new receipt set invalidates this scope. Never replay a price
    // refresh or authenticated reconciliation on a streaming update.
    setReport(undefined);
    void load("local");
    return () => { request.current?.abort(); request.current = null; };
  }, [open, reading.revision]);

  return <div className="cu-usage">
    <div className="cu-toolbar">
    <button type="button" className="cu-toggle" aria-label={name} aria-expanded={open} disabled={disabled}
      onClick={() => setOpen(value => !value)}>
      <BarChartIcon aria-hidden="true" />{name}
      {!!reading.attempts && <span title="按已加载回执汇总输入和输出">{readingText(reading)}</span>}
      <ChevronRightIcon aria-hidden="true" />
    </button>
    {toolbar}
    </div>
    {open && <section className="cu-panel" aria-label={name + "明细"}>
      {pending && <div role="status">{busyLabels[pending]}</div>}
      {error && <div className="cu-line">
        <span className="cu-warning" role="alert">{error}</span>
        {!report && <button type="button" disabled={disabled} onClick={() => void load("local")}>重新读取</button>}
      </div>}
      {report && <>
        <UsageDetails report={report} selected={selected} />
        {report.totals.attempts > 0 && <>
          <div className="cu-actions">
            <button type="button" disabled={disabled || !!pending} onClick={() => void load("prices")}>
              <ReloadIcon aria-hidden="true" />刷新 KEI 公开价
            </button>
            {!matched(report.totals) && <button type="button" disabled={disabled || !!pending} onClick={() => void load("billing")}>
              <ReaderIcon aria-hidden="true" />用 KEI Key 核对费用
            </button>}
          </div>
          <p>点核对后才查询相应 Key 的近期用量日志，按请求编号匹配。额度折算可能含订阅，钱包扣款请看 KEI 账单。</p>
        </>}
      </>}
    </section>}
  </div>;
}
