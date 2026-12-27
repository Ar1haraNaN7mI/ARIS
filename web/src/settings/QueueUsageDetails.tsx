import { ChevronRightIcon } from "@radix-ui/react-icons";
import { format, upperPrice } from "../publicPrice";
import { phases, states } from "./queuePlan";
import { labelTeams } from "./teamLabels";
import type { Counts, LaneUsage, UsageReport, UsageSummary } from "./usageReport";

const statuses = { recorded: "回执完整", partial: "部分回执", missing: "回执缺失", not_started: "未启动" };
const billingState = {
  not_requested: "未核对", matched: "已核对", partial: "部分匹配", unmatched: "未匹配",
  unavailable: "日志暂不可用", not_started: "未启动",
};
const usd = (n: number) => n > 0 && n < 1e-8 ? "<$0.00000001" : format.format(n);
const number = (n: number | null) => n == null ? "未记录" : n.toLocaleString("zh-CN");
const counts: [string, (row: Counts) => number | null][] = [
  ["调用", c => c.calls], ["请求", c => c.attempts], ["重试", c => c.attempts - c.calls],
  ["输入 Token", c => c.input_tokens], ["输出 Token", c => c.output_tokens], ["缓存读取", c => c.cache_read_tokens],
];

function complete(s: UsageSummary) {
  return s.roles > 0 && s.started_roles === s.roles && s.verified_roles === s.roles &&
    s.billed_roles === s.roles && s.billed_usd != null;
}

function billed(row: UsageSummary | LaneUsage, billing: boolean, incomplete: boolean) {
  if (!billing) return "未核对";
  if ("billing" in row) {
    if (row.billing !== "matched") return billingState[row.billing];
    return row.status === "recorded" && row.billed_usd != null ? usd(row.billed_usd) : "未完整核对";
  }
  if (!row.billed_roles || row.billed_usd == null) return "未完整核对";
  return (incomplete || !complete(row) ? "小计 " : "") + usd(row.billed_usd);
}

function Comparison({ row, billing, incomplete = false }: {
  row: UsageSummary | LaneUsage; billing: boolean; incomplete?: boolean;
}) {
  const total = "roles" in row;
  const missing = total ? incomplete || row.verified_roles < row.roles || !row.roles : row.status === "missing" || row.status === "partial";
  const idle = total ? !missing && !row.started_roles : row.status === "not_started";
  const unknown = missing && !row.actual.attempts;
  const delta = total && billing && !missing && complete(row) && row.high_usd != null ? row.delta_usd : null;
  return <>
    {total && <div>{missing ? "有启动记录" : "已启动"} {row.started_roles}/{row.roles} 个角色 · 可确认状态 {row.verified_roles}/{row.roles}
      {billing && " · 完整核对 " + row.billed_roles + " 个角色"}</div>}
    <table className="qu-comparison" aria-label="派工预估与本批用量">
      <thead><tr><th scope="col">项目</th><th scope="col">派工预估</th><th scope="col">{missing ? "本批已记录" : "本批实际"}</th></tr></thead>
      <tbody>
        <tr><th scope="row">费用 USD</th><td>{upperPrice(row.high_usd)}</td>
          <td>{idle ? "未启动" : unknown ? "未记录" : billed(row, billing, incomplete)}</td></tr>
        {!total && <tr><th scope="row">模型</th><td>{row.model || "未记录"}</td>
          <td>{idle ? "未启动" : row.models.join("、") || "未记录"}</td></tr>}
        {counts.map(([key, get]) => <tr key={key}><th scope="row">{key}</th>
          <td>{row.planned.attempts ? number(get(row.planned)) : "—"}</td>
          <td>{idle || unknown ? "—" : number(get(row.actual))}</td></tr>)}
      </tbody>
    </table>
    {delta != null && <strong className="qu-delta">{delta === 0 ? "与预估上界持平"
      : (delta > 0 ? "高于预估上界 " : "低于预估上界 ") + usd(Math.abs(delta))}</strong>}
    {row.actual.attempts > 0 && <div className="qu-coverage">
      可核对 {row.billing_attempts}/{row.actual.attempts} 次请求
      {billing && " · 已匹配 " + row.matched_attempts + "/" + row.actual.attempts + " 次请求"}
    </div>}
  </>;
}

export function QueueUsageDetails({ report, tags }: { report: UsageReport; tags?: Map<string, string> }) {
  const { with_billing: billing, totals } = report;
  return <section className="qu-report" aria-label="批次用量">
    <div className="rq-line"><strong>{report.resumed_from && "续办 · "}{phases[report.status]} · {report.teams.length} 个团队</strong>
      <time dateTime={report.created_at}>{new Date(report.created_at).toLocaleString("zh-CN")} 派工</time>
    </div>
    <div>批次编号 <code>{report.id}</code></div>
    {report.resumed_from && <div>仅统计本次勾选的团队 · 上批编号 <code>{report.resumed_from}</code></div>}
    {report.budget_usd != null && <div>启动时预估上限 {usd(report.budget_usd)}</div>}
    {report.incomplete && <p className="rq-warning">本批本地记录不完整，仅展示可查用量。缺失的回执无法确认费用。</p>}
    <Comparison row={totals} billing={billing} incomplete={report.incomplete} />
    <p>派工预估沿用上次交付用量，费用列为当时的预估上界。本批统计角色请求，含重试、备用、协助和失败请求，不含独立复盘和后续补参。</p>
    {billing && <p>本批费用按 KEI 日志额度折算，可能包含订阅额度，钱包扣款请以 KEI 账单为准。
      {(report.incomplete || !complete(totals)) && "小计只包含完整核对的角色。"}
      {totals.delta_usd == null && "全部角色已启动、完整核对且有预估上界时才显示差额。"}</p>}
    {labelTeams(report.teams, tags).map(team => <details key={team.team_id}>
      <summary><ChevronRightIcon aria-hidden="true" /><strong title={team.team_id}>{team.name || team.team_id}</strong>
        <span>{states[team.status]} · {team.totals.roles} 个角色</span></summary>
      <div className="qu-body">
        <Comparison row={team.totals} billing={billing} />
        {!team.lanes.length && <div>未记录角色明细</div>}
        {team.lanes.map((lane, index) => <details key={lane.agent_id + "-" + index}>
          <summary><ChevronRightIcon aria-hidden="true" /><strong title={lane.agent_id}>{lane.name || lane.agent_id}</strong>
            <span>{statuses[lane.status]}{lane.turns > 0 && " · " + lane.turns + " 轮"}</span></summary>
          <div className="qu-body"><Comparison row={lane} billing={billing} /></div>
        </details>)}
      </div>
    </details>)}
  </section>;
}
