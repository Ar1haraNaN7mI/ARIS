import { BarChartIcon, ChevronRightIcon, ReaderIcon, ReloadIcon } from "@radix-ui/react-icons";
import { useId, useLayoutEffect, useRef, useState } from "react";
import { errorText } from "../api";
import { format } from "../publicPrice";
import { Timestamp } from "./MergedProposalSources";
import { phases, states } from "./queuePlan";
import type { DecisionLog } from "./reviewDecision";
import { syncRunningBatch } from "./reviewReceiptApi";
import { ReviewDraft } from "./ReviewReceipts";
import { readReviewUsage, type ReviewScope, type ReviewUsageReport } from "./reviewUsageApi";
import { duplicateTags, labelTeams } from "./teamLabels";
import { settled, type UsageSummary } from "./usageReport";
import "./review-usage.css";

type Props = { token: string; workspace: string; logs: DecisionLog[]; disabled: boolean };
type Scope = Pick<Props, "token" | "disabled" | "logs"> & { scope: ReviewScope };

function duration(ms: number | null) {
  if (ms === null) return "暂无记录";
  if (ms < 1000) return ms + " 毫秒";
  const seconds = Math.floor(ms / 1000);
  return [Math.floor(seconds / 3600) || "", Math.floor(seconds / 60) % 60 || "", seconds % 60 || ""]
    .map((n, i) => n ? n + [" 小时", " 分", " 秒"][i] : "").filter(Boolean).join(" ");
}

function amount(s: UsageSummary) {
  const usd = s.billed_usd;
  if (usd === null) return "尚未核实";
  return (s.billed_roles < s.roles ? "小计 " : "") + (usd > 0 && usd < 1e-8 ? "<$0.00000001" : format.format(usd));
}

const number = (n: number | null) => n === null ? "未记录" : n.toLocaleString("zh-CN");

function Counts({ usage }: { usage: UsageSummary }) {
  const actual = usage.actual;
  const partial = usage.verified_roles < usage.roles;
  if (!actual.attempts) return <p>{partial ? "用量回执不完整" : "未记录模型请求"}</p>;
  return <>
    <p>{partial && "已记录 "}{number(actual.calls)} 次调用 · {number(actual.attempts)} 次请求</p>
    <p className="ru-hint">输入 {number(actual.input_tokens)} · 输出 {number(actual.output_tokens)} · 缓存读取 {number(actual.cache_read_tokens)} Token</p>
  </>;
}

function Breakdown({ report, token, logs, disabled }: { report: ReviewUsageReport } & Omit<Props, "workspace">) {
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const byId = new Map(logs.map(log => [log.check.id, log]));
  const rows = report.batches.flatMap(batch => batch.teams);
  const tags = duplicateTags([...new Map(rows.map(t => [t.team_id, t])).values()]);
  return <div className="ru-breakdown">
    {report.batches.map((batch, index) => <details key={batch.id} onToggle={event => {
      const open = event.currentTarget.open;
      setExpanded(prev => {
        const next = new Set(prev);
        if (open) next.add(batch.id); else next.delete(batch.id);
        return next;
      });
    }}>
      <summary>
        <b>{batch.resumed_from ? "续办" : "派工"} · {phases[batch.status]}</b>
        <Timestamp value={batch.created_at} /> · {batch.teams.length} 队
      </summary>
      <div className="ru-hint">批次 <code>{batch.id}</code>{index === 0 && " · 最近"}</div>
      {batch.resumed_from && <div className="ru-hint">续办自 <code>{batch.resumed_from}</code></div>}
      {labelTeams(batch.teams, tags).map((team, i) => <div key={team.team_id} className="ru-team">
        <div className="ru-line">
          <strong title={team.team_id}>{team.name || team.team_id}</strong>
          <span>{states[team.status]}</span>
        </div>
        <p>关联 {team.checks.join("、")}{team.published.length > 0 && " · 已交稿 " + team.published.join("、")}</p>
        {team.totals && <>
          <Counts usage={team.totals} />
          {report.with_billing && <p>KEI 额度折算 {amount(team.totals)}</p>}
        </>}
        {team.shared && <p className="ru-hint">该队同时更新了多条记忆，用量按整队计。</p>}
        {settled(batch) && expanded.has(batch.id) && team.published.map(check => {
          const log = byId.get(check);
          return log && <ReviewDraft key={check} token={token} workspace={report.workspace} log={log}
            disabled={disabled} batch={{
              published: true, id: batch.id, team_id: team.team_id, team_name: batch.teams[i].name,
              created_at: batch.created_at, updated_at: batch.updated_at, resumed_from: batch.resumed_from,
              status: batch.status, team_status: team.status,
            }} />;
        })}
      </div>)}
    </details>)}
  </div>;
}

function Stats({ report, onBill, disabled, token, logs }: { report: ReviewUsageReport; onBill: () => void } & Omit<Props, "workspace">) {
  const { accepted, batches, totals, with_billing } = report;
  const rows = batches.flatMap(b => b.teams);
  const assigned = new Set(rows.flatMap(t => t.checks));
  const published = new Set(rows.flatMap(t => t.published));
  const pending = accepted.filter(check => !assigned.has(check));
  const retries = batches.filter(b => b.resumed_from).length;
  const active = batches.some(b => !settled(b));
  return <section aria-label="本版协作统计">
    {report.incomplete && <p className="ru-warning" role="status">部分记录无法核对，以下仅统计可查部分。</p>}
    <p>本版曾采纳 {accepted.length} 条交付建议 · 已派工 {assigned.size} 条 · 有交稿记录 {published.size} 条</p>
    {pending.length > 0 && <p className="ru-hint">未查到派工记录的建议 {pending.join("、")}</p>}
    {batches.length > 0 && <>
      <dl className="ru-metrics">
        <div><dt>团队完成率</dt><dd>{report.completed_teams}/{report.total_teams} 队</dd></div>
        <div><dt>相关批次</dt><dd>{batches.length} 批 · 续办 {retries} 批</dd></div>
        <div><dt>累计批次耗时</dt><dd>{duration(report.duration_ms)}</dd></div>
      </dl>
      <p className="ru-hint">完成情况按各队最近一次派工统计。耗时覆盖 {report.timed_batches}/{batches.length} 批，包含同批其他团队，重叠时间只计一次。</p>
      {active && <p role="status">仍有批次在处理，结束后刷新可查看用量与耗时。</p>}
      {totals && <div className="ru-usage">
        <strong>已结束批次用量</strong>
        <Counts usage={totals} />
        <p className="ru-hint">每批按关联团队计一次，包含重试和协助。跨记忆合并更新时，多条记忆共享这次用量。</p>
        {with_billing && <p><b>KEI 额度折算 {amount(totals)}</b>已匹配 {totals.matched_attempts}/{totals.actual.attempts} 次请求</p>}
        {totals.billing_attempts > 0 ? <>
          <p className="ru-hint">可核对 {totals.billing_attempts}/{totals.actual.attempts} 次请求。查询 KEI 近期用量日志，只计完整匹配的角色，金额可能包含订阅额度。</p>
          {totals.billing_attempts > totals.matched_attempts && <button type="button" className="sc-button" disabled={disabled}
            onClick={onBill}><ReaderIcon aria-hidden="true" />用 KEI Key 核对跨批次费用</button>}
        </> : totals.actual.attempts > 0 && <p className="ru-hint">没有可核对的 KEI 请求编号。</p>}
      </div>}
      <Breakdown report={report} token={token} logs={logs} disabled={disabled} />
    </>}
  </section>;
}

export function ReviewUsage({ token, workspace, logs, disabled }: Props) {
  const accepted = logs.filter(log => log.check.kind === "delivery" && log.events.some(e => e.status === "accepted"));
  if (!accepted.length || !token || !workspace) return null;
  const { id, version, updated_at } = accepted[0];
  if (accepted.some(log => log.id !== id || log.version !== version || log.updated_at !== updated_at)) return null;
  const scope = { id, version, updated_at, workspace };
  const revision = accepted.map(log => [log.check.id, log.reviewed_at, log.events.length]);
  return <Panel key={JSON.stringify([token, scope, revision])} token={token} scope={scope}
    logs={accepted} disabled={disabled} />;
}

function Panel({ token, scope, logs, disabled }: Scope) {
  const [report, setReport] = useState<ReviewUsageReport>();
  const [error, setError] = useState("");
  const [pending, setPending] = useState<"local" | "billing">();
  const id = useId();
  const request = useRef<AbortController | null>(null);
  const open = !!(pending || report || error);
  useLayoutEffect(() => () => request.current?.abort(), []);

  function close() {
    request.current?.abort();
    request.current = null;
    setError("");
    setPending(undefined);
    setReport(undefined);
  }
  async function read(bill = false) {
    if (disabled || request.current || (bill && !report)) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setError("");
    setPending(bill ? "billing" : "local");
    if (!bill) setReport(undefined);
    try {
      if (!bill && report?.batches.some(b => !settled(b))) await syncRunningBatch(token, scope.workspace, signal);
      const data = await readReviewUsage(token, scope, logs.map(log => log.check.id), signal, bill ? report : undefined);
      if (!signal.aborted) setReport(data);
    } catch (cause) {
      if (!signal.aborted) {
        setReport(undefined);
        setError(errorText(cause) || "无法读取本版协作统计，请刷新后重试。");
      }
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }
  return <div className="ru-panel">
    <div className="ru-line">
      <button className="sc-button" type="button" disabled={disabled} aria-expanded={open} aria-controls={id}
        onClick={() => open ? close() : void read()}>
        <BarChartIcon aria-hidden="true" />协作统计<ChevronRightIcon aria-hidden="true" />
      </button>
      {open && <button className="sc-button" type="button" disabled={disabled || !!pending} onClick={() => void read()}>
        <ReloadIcon aria-hidden="true" />刷新协作统计
      </button>}
    </div>
    <div id={id} hidden={!open}>
      {pending && <p role="status">{pending === "local" ? "正在读取本版派工回执…" : "正在核对跨批次 KEI 用量…"}</p>}
      {error && <p className="ru-warning" role="alert">{error}</p>}
      {report && <Stats report={report} disabled={disabled || !!pending} onBill={() => void read(true)}
        token={token} logs={logs} />}
    </div>
  </div>;
}
