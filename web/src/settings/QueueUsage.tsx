import { BarChartIcon, ChevronRightIcon, MagnifyingGlassIcon, ReaderIcon, ReloadIcon } from "@radix-ui/react-icons";
import { useLayoutEffect, useRef, useState } from "react";
import { errorText, rpc } from "../api";
import { QueueHistory } from "./QueueHistory";
import { QueueUsageDetails } from "./QueueUsageDetails";
import { matchesUsage, settled, type LatestBatch, type UsageReport } from "./usageReport";
import "./queue-usage.css";

type Props = {
  token: string; workspace: string; latest: LatestBatch | null;
  disabled?: boolean; tags?: Map<string, string>;
};

export function QueueUsage(props: Props) {
  const { token, workspace, latest } = props;
  return <UsagePanel key={JSON.stringify([token, workspace, latest?.id])} {...props} />;
}

function UsagePanel({ token, workspace, latest, disabled, tags }: Props) {
  const [mode, setMode] = useState<"current" | "history" | "manual">();
  const [input, setInput] = useState(latest?.resumed_from ?? "");
  const [report, setReport] = useState<UsageReport>();
  const [pending, setPending] = useState<"local" | "billing">();
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const history = mode === "history" || mode === "manual";
  const id = input.trim();
  const active = latest && !settled(latest);
  const queryBlocked = disabled || !id || (active && id === latest.id) || !!pending;
  useLayoutEffect(() => () => request.current?.abort(), []);

  function clear() {
    request.current?.abort();
    request.current = null;
    setPending(undefined);
    setError("");
    setReport(undefined);
  }

  async function read(batch: string, local?: UsageReport) {
    if (!batch || disabled || request.current || (active && batch === latest.id)) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setError("");
    if (!local) setReport(undefined);
    setPending(local ? "billing" : "local");
    try {
      const result = await rpc<UsageReport>(token, "teams/refreshQueueUsage", { id: batch, with_billing: !!local }, signal);
      if (signal.aborted) return;
      if (!matchesUsage(result, workspace, batch, latest, local)) {
        setReport(undefined);
        throw new Error("用量与所选项目、批次或本地回执不一致，请重新查询。");
      }
      setReport(result);
    } catch (failure) {
      if (!signal.aborted) setError(errorText(failure) || "读取批次用量失败，请重试。");
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }

  function toggle(next: "current" | "history") {
    clear();
    if (mode === next || (next === "history" && history)) return setMode(undefined);
    setMode(next);
    if (next === "current" && latest) void read(latest.id);
  }

  return <div className="qu-usage">
    <div className="rq-line">
      {latest && !active && <button type="button" className="rq-toggle" aria-expanded={mode === "current"}
        disabled={disabled} onClick={() => toggle("current")}>
        <BarChartIcon aria-hidden="true" />查看本批用量<ChevronRightIcon aria-hidden="true" />
      </button>}
      <button type="button" className="rq-toggle" disabled={disabled} aria-expanded={history} onClick={() => toggle("history")}>
        <MagnifyingGlassIcon aria-hidden="true" />历史批次<ChevronRightIcon aria-hidden="true" />
      </button>
    </div>
    {history && <>
      <QueueHistory token={token} workspace={workspace} disabled={disabled} activeId={active ? latest.id : undefined}
        open={mode === "history"} onToggle={() => { clear(); setMode(mode === "history" ? "manual" : "history"); }}
        selected={input.trim()} onPick={batch => { clear(); setInput(batch); setMode("manual"); void read(batch); }}>
        {active && latest.id === id && mode === "manual" ? "本批仍在执行，结束后可查询用量。" : "仅查询本项目已结束的批次，保留当前队列。"}
      </QueueHistory>
      {mode === "manual" && <div className="rq-options">
        <label>历史批次编号
          <input type="text" autoComplete="off" spellCheck={false} value={input} disabled={disabled}
            onChange={event => { clear(); setInput(event.target.value); }}
            onKeyDown={event => {
              if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
              event.preventDefault();
              if (!queryBlocked) void read(id);
            }} />
        </label>
        <button type="button" className="sc-button" disabled={queryBlocked} onClick={() => void read(id)}>查询用量</button>
      </div>}
    </>}
    {pending && <div role="status">{pending === "local" ? "正在读取本地回执…" : "正在核对 KEI 用量日志…"}</div>}
    {error && <div className="rq-line">
      <span className="rq-warning" role="alert">{error}</span>
      {!history && !report && latest && <button type="button" className="sc-button" disabled={disabled}
        onClick={() => void read(latest.id)}><ReloadIcon />重新读取</button>}
    </div>}
    {report && <>
      <QueueUsageDetails report={report} tags={tags} />
      {report.totals.billing_attempts > report.totals.matched_attempts ? <div className="qu-billing">
        <p>点击后仅查询相应 Key 的 KEI 近期用量日志，按本批请求编号核对。
          {!report.with_billing && "费用按额度折算，钱包扣款请查看 KEI 账单。"}</p>
        <button type="button" className="sc-button" disabled={disabled || !!pending} onClick={() => void read(report.id, report)}>
          <ReaderIcon aria-hidden="true" />用 KEI Key 核对本批费用
        </button>
      </div> : report.totals.billing_attempts === 0 && report.totals.actual.attempts > 0 &&
        <p>本批回执缺少可核对的 KEI 请求编号。</p>}
    </>}
  </div>;
}
