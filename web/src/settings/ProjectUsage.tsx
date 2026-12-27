import { useContext, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ReaderIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText } from "../api";
import { KeiBalance } from "./KeiBalance";
import { MemoryNavigation } from "./MemoryNavigation";
import { ProjectBudget } from "./ProjectBudget";
import { readProjectUsage, usageDestination, type Period, type ProjectReport } from "./projectUsageApi";
import {
  charge, coverage, duration, estimate, MetricDetail, number, percent, ProjectUsageDetails, sample, TaskLine, tokens,
  type OpenSource,
} from "./ProjectUsageDetails";
import "./project-usage.css";

const periods = new Map<Period, string>([[1, "今天"], [7, "近 7 天"], [30, "近 30 天"], [0, "全部时间"]]);
const utc = (stamp: string) => new Date(stamp).toISOString().slice(0, 16).replace("T", " ");
type Props = { token: string; workspace: string };

function Trend({ report }: { report: ProjectReport }) {
  const { daily, days } = report;
  const [selected, setSelected] = useState<string>();
  const track = useRef<HTMLDivElement>(null);
  const today = utc(report.as_of).slice(0, 10);
  const series = useMemo(() => {
    if (!days) return daily;
    const lookup = new Map(daily.map(d => [d.date, d.totals]));
    return Array.from({ length: days }, (_, i) => {
      const date = new Date(Date.parse(today) - (days - i - 1) * 86400000).toISOString().slice(0, 10);
      return { date, totals: lookup.get(date) };
    });
  }, [days, today, daily]);
  useLayoutEffect(() => {
    if (track.current) track.current.scrollLeft = track.current.scrollWidth;
  }, []);
  if (!daily.length || days === 1) return null;
  const peak = series.reduce((n, d) => Math.max(n, d.totals?.attempts ?? 0), 1);
  const focus = series.find(d => d.date === (selected || daily.at(-1)?.date));
  const m = focus?.totals;
  return <section className="pu-trend" aria-label="每日请求趋势">
    <div className="pu-line"><b>{days ? "每日请求" : "有请求记录的日期"}</b>
      {focus && <span aria-live="polite">{focus.date} · {m
        ? number(m.attempts) + " 次请求 · 成功 " + number(m.successful) + " 次" : "无回执"}</span>}</div>
    <div className="pu-bars" ref={track} role="group" aria-label="选择日期">
      {series.map(({ date, totals }) => {
        const label = date + (totals ? " · " + number(totals.attempts) + " 次请求" : " · 无回执");
        return <button type="button" key={date} title={label} aria-label={label}
          aria-pressed={date === focus?.date} onClick={() => setSelected(date)}>
          <span><i style={{ height: (totals?.attempts ?? 0) * 100 / peak + "%" }} /></span>
          <small aria-hidden="true">{!days ? date.slice(5) : days <= 7 ? date.slice(5).replace("-", "/") : date.slice(8)}</small>
        </button>;
      })}
    </div>
    {m && <details><summary>查看 {focus?.date} 明细</summary>
      <MetricDetail m={m} billing={report.with_billing} /></details>}
  </section>;
}

function Overview({ report, disabled, bill }: { report: ProjectReport; disabled: boolean; bill: () => void }) {
  const { totals: m, with_billing: billing } = report;
  return <>
    <p className="pu-caption">按 UTC 自然日统计 · 截至 {utc(report.as_of)} UTC</p>
    {report.incomplete && <p className="pu-warning" role="status">部分记录无法核对，以下只统计可查的回执。</p>}
    {report.legacy_records > 0 && <p className="pu-caption">{number(report.legacy_records)} 条旧记录缺少请求明细，已从用量中排除。</p>}
    {m.attempts === 0 ? <p className="pu-empty">这段时间没有模型请求回执。</p> : <>
      <dl className="pu-stats">
        <div><dt>模型请求</dt><dd>{number(m.attempts)}</dd><small>{number(m.calls)} 次调用 · {number(m.retries)} 次重试</small></div>
        <div><dt>请求成功率</dt><dd>{percent(m.successful, m.attempts)}</dd>
          <small>超时 {number(m.timeouts)} 次 · 备用请求 {number(m.fallbacks)} 次</small></div>
        <div><dt>输入与输出 Token</dt><dd>{tokens(m)}</dd><small>已记录 {sample(m.token_samples, m.attempts)}</small></div>
        <div><dt>平均请求耗时</dt><dd>{duration(Math.round(m.elapsed_ms / m.attempts))}</dd>
          <small>累计 {duration(m.elapsed_ms)}</small></div>
      </dl>
      <details className="pu-total"><summary>查看请求、缓存与用量明细</summary>
        <MetricDetail m={m} billing={billing} /></details>
      <Trend report={report} />
      <section aria-label="KEI 费用" className="pu-prices">
        <div className="pu-line"><span>公开参考价 <b>{estimate(m)}</b></span>
          <span className="pu-caption">{report.prices_at && "价格快照 " + utc(report.prices_at) + " UTC · "}已计价 {sample(m.priced_attempts, m.attempts)}</span></div>
        {billing && <div className="pu-line"><span>KEI 额度折算 <b>{charge(m)}</b></span>
          <span>已匹配 {sample(m.matched_attempts, m.attempts)}请求</span></div>}
        {m.billing_attempts ? <>
          <p className="pu-caption">{coverage(m, billing)}</p>
          <div className="pu-line"><span className="pu-caption">
            {!billing && "点击后检查本机档案和 Key，再查询 KEI 近期日志。"}
            {!!m.unconfigured_attempts && "在「模型服务」核对原模型档案与 Key。"}
            {!!m.unavailable_attempts && "服务恢复后可重新核对。"}
            折算只含已匹配的请求，可能包含订阅额度。
          </span>
          {(!billing || m.matched_attempts < m.billing_attempts || m.billed_usd === null) &&
            <button className="sc-button" type="button" disabled={disabled} onClick={bill}>
              <ReaderIcon aria-hidden="true" />{billing ? "重新核对 KEI 费用" : "核对 KEI 费用"}
            </button>}
          </div>
        </> : <p className="pu-caption">本期没有同时记录唯一请求编号和原模型档案的 KEI 回执。</p>}
      </section>
    </>}
    <TaskLine tasks={report.tasks} project />
  </>;
}

function Panel({ token, workspace, days, change }: Props & { days: Period; change: (days: Period) => void }) {
  const navigation = useContext(MemoryNavigation);
  const request = useRef<AbortController | null>(null);
  const [pending, setPending] = useState<"local" | "billing" | "open">();
  const [report, setReport] = useState<ProjectReport>();
  const [error, setError] = useState("");
  const disabled = !!pending || !!navigation?.busy;

  async function run(action: NonNullable<typeof pending>, work: (signal: AbortSignal) => Promise<void>) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setPending(action);
    setError("");
    try {
      await work(controller.signal);
    } catch (cause) {
      if (!controller.signal.aborted) {
        if (action !== "open") setReport(undefined);
        setError(errorText(cause) || "项目用量读取失败，请刷新重试。");
      }
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }
  function load(local?: ProjectReport) {
    return run(local ? "billing" : "local", async signal => {
      const data = await readProjectUsage(token, workspace, days, signal, local);
      if (!signal.aborted) setReport(data);
    });
  }
  // Period and project changes remount this panel. Defer the first read to
  // skip a StrictMode preflight. Only the billing button passes a snapshot.
  useLayoutEffect(() => {
    let active = true;
    queueMicrotask(() => { if (active) void load(); });
    return () => { active = false; request.current?.abort(); request.current = null; };
  }, []);

  const openSource: OpenSource = (conversation, lane) => {
    if (!navigation || disabled) return;
    void run("open", async signal => {
      const target = await usageDestination(token, workspace, conversation, lane, signal);
      signal.throwIfAborted();
      await navigation.open(token, workspace, target, undefined, signal);
    });
  };
  return <>
    <div className="pu-line">
      <b>请求统计</b>
      <div className="pu-tools">
        <select className="sc-select" aria-label="用量时间范围" value={days} disabled={pending === "open" || navigation?.busy}
          onChange={event => change(Number(event.currentTarget.value) as Period)}>
          {[...periods].map(([value, text]) => <option key={value} value={value}>{text}</option>)}
        </select>
        <button className="sc-button" type="button" aria-label="刷新项目用量" disabled={disabled}
          onClick={() => void load()}><ReloadIcon aria-hidden="true" />刷新</button>
      </div>
    </div>
    {pending && <p className="pu-caption" role="status">{pending === "local" ? "正在读取本地用量…"
      : pending === "billing" ? "正在核对 KEI 用量日志…" : "正在核对来源会话…"}</p>}
    {error && <p className="pu-warning" role="alert">{error}</p>}
    {report && <>
      <Overview report={report} disabled={disabled} bill={() => void load(report)} />
      <ProjectUsageDetails report={report} disabled={disabled} openSource={navigation && openSource} />
    </>}
  </>;
}

function Project(props: Props) {
  const [days, setDays] = useState<Period>(7);
  return <section className="pu-panel" aria-label="项目用量">
    <div className="pu-tools pu-heading">
      <div className="pu-project"><h3>项目用量</h3><span title={props.workspace}>{props.workspace}</span></div>
      <ProjectBudget {...props} />
      <KeiBalance {...props} />
    </div>
    <Panel key={days} {...props} days={days} change={setDays} />
  </section>;
}

export default function ProjectUsage(props: Props) {
  return <Project key={JSON.stringify([props.workspace, props.token])} {...props} />;
}
