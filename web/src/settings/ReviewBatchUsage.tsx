import { BarChartIcon, ChevronRightIcon, ReaderIcon } from "@radix-ui/react-icons";
import { useId, useLayoutEffect, useRef, useState } from "react";
import { errorText, rpc } from "../api";
import { format } from "../publicPrice";
import { states } from "./queuePlan";
import { QueueUsageDetails } from "./QueueUsageDetails";
import { duplicateTags, labelRoles, labelTeams } from "./teamLabels";
import { matchesUsage, type Counts, type LaneUsage, type UsageReport, type UsageSummary } from "./usageReport";
import "./refresh-queue.css";
import "./queue-usage.css";

type Props = {
  token: string; workspace: string; batchId: string; teamId: string;
  status: string; disabled: boolean;
};
type Team = UsageReport["teams"][number];
const terminal = (status: string) => Object.hasOwn(states, status) && status !== "running" && status !== "pending";
const count = (value: number) => Number.isSafeInteger(value) && value >= 0;
const counts = (c: Counts) => c && count(c.calls) && count(c.attempts) && c.attempts >= c.calls &&
  [c.input_tokens, c.output_tokens, c.cache_read_tokens].every(n => n === null || count(n));
const validCharge = (n: number | null) => n === null || (Number.isFinite(n) && n >= 0);
function validUsage(row: UsageSummary | LaneUsage, billing: boolean) {
  return row && counts(row.actual) && counts(row.planned) && validCharge(row.high_usd) && validCharge(row.billed_usd) &&
    count(row.billing_attempts) && count(row.matched_attempts) && row.matched_attempts <= row.billing_attempts &&
    row.billing_attempts <= row.actual.attempts && (billing || (!row.matched_attempts && row.billed_usd === null));
}
function validSummary(row: UsageSummary, billing: boolean) {
  return validUsage(row, billing) && count(row.roles) && row.roles > 0 &&
    [row.started_roles, row.verified_roles, row.billed_roles].every(n => count(n) && n <= row.roles) &&
    row.billed_roles <= Math.min(row.started_roles, row.verified_roles) &&
    (row.billed_roles > 0) === (row.billed_usd !== null) &&
    (row.delta_usd === null || (Number.isFinite(row.delta_usd) && row.billed_roles === row.roles));
}

// Team and batch costs are subtotals of fully reconciled lanes, in the
// order in which the host emitted them. A missing price is not a free turn.
function sameCharges(summary: UsageSummary, lanes: LaneUsage[]) {
  const charged = lanes.filter(lane => lane.billed_usd !== null);
  if (summary.billed_roles !== charged.length) return false;
  if (summary.billed_usd === null) return charged.length === 0;
  const subtotal = charged.reduce((total, lane) => total + lane.billed_usd!, 0);
  return Number.isFinite(subtotal) && Math.abs(summary.billed_usd - subtotal) <=
    Math.max(summary.billed_usd, subtotal) * Number.EPSILON * 8;
}

// The history link identifies a team inside a settled batch, never the most
// recent queue. A billing response may add charges but cannot reassign roles.
function matches(report: UsageReport, { workspace, batchId, teamId, status }: Props, local?: UsageReport) {
  if (!matchesUsage(report, workspace, batchId, null, local) ||
      report.teams.find(team => team.team_id === teamId)?.status !== status ||
      !validSummary(report.totals, report.with_billing)) return false;
  return report.teams.every((team, index) => {
    const old = local?.teams[index];
    if (!terminal(team.status) || typeof team.name !== "string" || (old && old.name !== team.name) ||
        !validSummary(team.totals, report.with_billing) ||
        (team.lanes.length && team.lanes.length !== team.totals.roles)) return false;
    const ids = new Set<string>();
    for (const [i, lane] of team.lanes.entries()) {
      if (!validUsage(lane, report.with_billing) || !lane.agent_id?.trim() || ids.has(lane.agent_id) ||
          typeof lane.name !== "string" || (old && old.lanes[i]?.name !== lane.name) || !count(lane.turns) ||
          (lane.model !== null && typeof lane.model !== "string") ||
          !Array.isArray(lane.models) || !lane.models.every(m => typeof m === "string") ||
          !["recorded", "partial", "missing", "not_started"].includes(lane.status) ||
          !["not_requested", "matched", "partial", "unmatched", "unavailable", "not_started"].includes(lane.billing) ||
          (lane.billing === "matched") !== (lane.billed_usd !== null)) return false;
      ids.add(lane.agent_id);
      if (lane.billed_usd !== null && (lane.status !== "recorded" || !lane.actual.attempts ||
          lane.matched_attempts !== lane.actual.attempts)) return false;
    }
    return sameCharges(team.totals, team.lanes);
  }) && sameCharges(report.totals, report.teams.flatMap(team => team.lanes));
}

const number = (n: number | null) => n === null ? "未记录" : n.toLocaleString("zh-CN");
const usd = (value: number) => value > 0 && value < 1e-8 ? "<$0.00000001" : format.format(value);
function cost(row: UsageSummary | LaneUsage) {
  if (row.billed_usd === null) return "未完整核对";
  const subtotal = "roles" in row && row.billed_roles < row.roles;
  return (subtotal ? "小计 " : "") + usd(row.billed_usd);
}

function TeamUsage({ team, billing }: { team: Team; billing: boolean }) {
  const { totals } = team;
  const partial = totals.verified_roles < totals.roles;
  const started = totals.started_roles > 0;
  return <section className="qu-report" aria-label="本队用量">
    <div className="rq-line">
      <strong title={team.team_id}>{team.name || team.team_id} · {states[team.status]}</strong>
      <span>{partial ? "有启动记录" : "已启动"} {totals.started_roles}/{totals.roles} 个角色</span>
    </div>
    {partial && <p className="rq-warning">本队回执不完整，仅列出已有记录。</p>}
    {started && totals.actual.attempts > 0 && <div>
      {number(totals.actual.calls)} 次调用 · {number(totals.actual.attempts)} 次请求 · 缓存读取 {number(totals.actual.cache_read_tokens)}
    </div>}
    {billing && <div>本队额度折算 {cost(totals)} · 完整核对 {totals.billed_roles}/{totals.roles} 个角色</div>}
    {totals.actual.attempts > 0 && <div>可核对 {totals.billing_attempts}/{totals.actual.attempts} 次请求
      {billing && " · 已匹配 " + totals.matched_attempts + " 次"}</div>}
    {!team.lanes.length ? <p>未记录角色明细</p> :
      <table className="qu-comparison" aria-label="角色请求与 Token">
        <thead><tr><th scope="col">角色</th><th scope="col">请求</th><th scope="col">输入 Token</th><th scope="col">输出 Token</th></tr></thead>
        <tbody>{labelRoles(team.lanes).map(lane => {
          const missing = lane.status === "missing" || (lane.status === "partial" && !lane.actual.attempts);
          return <tr key={lane.agent_id}>
            <th scope="row" title={lane.agent_id}>{lane.name || lane.agent_id}
              {lane.models.length > 0 && <div>{lane.models.join("、")}</div>}
              {lane.status === "partial" && <div>部分回执</div>}
              {billing && lane.actual.attempts > 0 && <div>{cost(lane)}</div>}
            </th>
            {lane.status === "not_started" || missing
              ? <td colSpan={3}>{missing ? "未记录" : "未启动"}</td>
              : <><td>{number(lane.actual.attempts)}</td><td>{number(lane.actual.input_tokens)}</td>
                <td>{number(lane.actual.output_tokens)}</td></>}
          </tr>;
        })}</tbody>
        {started && totals.actual.attempts > 0 && <tfoot><tr>
          <th scope="row">{partial ? "已记录" : "本队合计"}</th><td>{number(totals.actual.attempts)}</td>
          <td>{number(totals.actual.input_tokens)}</td><td>{number(totals.actual.output_tokens)}</td>
        </tr></tfoot>}
      </table>}
  </section>;
}

export function ReviewBatchUsage(props: Props) {
  const { token, workspace, batchId, teamId, status } = props;
  if (!token || !workspace || !batchId || !teamId || !terminal(status)) return null;
  return <Panel key={JSON.stringify([token, workspace, batchId, teamId, status])} {...props} />;
}

function Panel(props: Props) {
  const { batchId, teamId, token, disabled } = props;
  const [report, setReport] = useState<UsageReport>();
  const [pending, setPending] = useState<"local" | "billing">();
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const id = useId();
  const open = !!(report || pending || error);
  useLayoutEffect(() => () => request.current?.abort(), []);

  async function read(local?: UsageReport) {
    if (disabled || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setPending(local ? "billing" : "local");
    setError("");
    try {
      const data = await rpc<UsageReport>(token, "teams/refreshQueueUsage", { id: batchId, with_billing: !!local }, signal);
      if (signal.aborted) return;
      if (!matches(data, props, local)) {
        setReport(undefined);
        throw new Error("用量与本次团队回执不一致，请刷新记录。");
      }
      setReport(data);
    } catch (cause) {
      if (!signal.aborted) setError(errorText(cause) || "用量读取失败，请重试。");
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }
  function toggle() {
    if (!open) return void read();
    request.current?.abort();
    request.current = null;
    setPending(undefined);
    setError("");
    setReport(undefined);
  }

  const team = report && labelTeams(report.teams).find(t => t.team_id === teamId);
  const tags = report && duplicateTags(report.teams);
  if (tags) tags.set(teamId, ["当前团队", tags.get(teamId)].filter(Boolean).join(" · "));
  return <div className="rq-status qu-usage">
    <button type="button" className="rq-toggle" aria-expanded={open} aria-controls={id} disabled={disabled}
      onClick={toggle}><BarChartIcon aria-hidden="true" />查看本队用量<ChevronRightIcon aria-hidden="true" /></button>
    <div id={id} hidden={!open}>
      {pending && <p role="status">{pending === "local" ? "正在读取本地回执…" : "正在核对整批 KEI 用量…"}</p>}
      {error && <div className="rq-warning" role="alert">{error}</div>}
      {!report && error && <button className="sc-button" type="button" disabled={disabled} onClick={() => void read()}>重新读取</button>}
      {report && team && <>
        <TeamUsage team={team} billing={report.with_billing} />
        <p>本队用量涵盖这次派发的全部角色，含重试和协助。整批共 {report.teams.length} 个团队。</p>
        {report.totals.billing_attempts > report.totals.matched_attempts && <div className="qu-billing">
          <p>将查询整批请求对应的 KEI 近期用量日志。费用按额度折算，可能包含订阅额度。</p>
          <button type="button" className="sc-button" disabled={disabled || !!pending} onClick={() => void read(report)}>
            <ReaderIcon aria-hidden="true" />用 KEI Key 核对整批费用
          </button>
        </div>}
        {!team.totals.billing_attempts && team.totals.actual.attempts > 0 && <p>本队回执缺少可核对的 KEI 请求编号。</p>}
        <details>
          <summary>整批用量与预估对比 · {report.teams.length} 个团队</summary>
          <QueueUsageDetails report={report} tags={tags} />
        </details>
      </>}
    </div>
  </div>;
}
