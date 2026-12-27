import { useEffect, useRef, useState } from "react";
import { ReaderIcon } from "@radix-ui/react-icons";
import { rpc } from "./api";
import { Breakdown, matched, price, usd, type Summary } from "./ConversationBreakdown";
import { receiptDuration } from "./receiptSummary";
import { recoveryStatus, type RecoveryBinding } from "./recoveryTrace";
import type { Team } from "./teamTypes";
import { matchesRecovery, runStamp, type Usage } from "./recoveryUsage";
import "./recovery-details.css";

const reasons = new Map([
  ["timeout","请求超时"], ["auth","认证或权限异常"], ["rate_limit","请求限流"],
  ["quota","额度不足"], ["connection","连接失败"], ["server","服务异常"],
  ["interrupted","执行中断"], ["dependency","前置任务未完成"], ["budget","预算限制"],
]);

type Props = RecoveryBinding & { team: Team; workspace?: string; token?: string };

function time(value?: string | null) {
  return value && Number.isFinite(Date.parse(value)) ?
    new Date(value).toLocaleString("zh-CN", {hour12:false}) : undefined;
}

function elapsed(start?: string | null, end?: string | null) {
  if (!start || !end) return;
  const ms = Date.parse(end) - Date.parse(start);
  return Number.isFinite(ms) && ms >= 0 ? receiptDuration(ms) : undefined;
}

function cost(s: Summary, cached: boolean) {
  if (!s.attempts) return s.incomplete ? "待核实" : "暂无请求";
  if (matched(s)) return "折算 " + usd(s.billed_usd!);
  return s.attempts + " 次请求" + (cached && s.priced_attempts === s.attempts && !s.incomplete ?
    " · 参考 " + price(s, true) : "");
}

function Meter({ token, workspace, run, lane, team }: Props & {token: string; workspace: string}) {
  const [report, setReport] = useState<Usage>();
  const [pending, setPending] = useState<"local" | "billing">();
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  async function load(billing: boolean) {
    if (request.current || (billing && run.status === "running")) return;
    const controller = request.current = new AbortController();
    setError("");
    setPending(billing ? "billing" : "local");
    try {
      const result = await rpc<Usage>(token, "teams/recoveryUsage", {
        workspace, id:team.id, run_id:run.id, ...(billing && { with_billing:true }),
      }, controller.signal);
      if (controller.signal.aborted) return;
      if (!matchesRecovery(result, workspace, team.id, run, billing)) {
        setReport(undefined);
        setError("续办范围或回执有变化，请重新读取。");
        return;
      }
      setReport(result);
    } catch {
      if (!controller.signal.aborted) setError(billing ? "未能核对 KEI 用量日志。" : "未能读取本次续办用量。");
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }
  // A closed dispatch is an immutable set of turns. During execution only
  // collect a snapshot on demand, never request billing on rerenders.
  useEffect(() => {
    if (run.status !== "running") void load(false);
    return () => { request.current?.abort(); request.current = null; };
  }, []);
  const row = report?.lanes.find(r => r.agent_id === lane.agent_id && r.session_id === lane.session_id);
  const cached = !!report?.prices_at && Number.isFinite(Date.parse(report.prices_at));
  return <div className="rh-meter">
    {pending && <div role="status">{pending === "billing" ? "正在核对 KEI 日志…" : "正在读取本地回执…"}</div>}
    {error && <div role="alert">{error}</div>}
    {report && row && <>
      {!!row.models.length && <div>本泳道请求模型 · {row.models.join("、")}</div>}
      {([["本泳道", row.totals], ["本次续办合计", report.totals], ["其中重试", report.retry_totals]] as const)
        .map(([label, totals]) => <details key={label}>
          <summary>{label}<span>{cost(totals, cached)}</span></summary>
          <Breakdown value={totals} billing={report.with_billing} cached={cached} />
          {totals === report.totals && report.lanes.length > 1 &&
            report.lanes.map((item,i) => <div className="rh-member" key={item.session_id}>
              <span>{run.lanes[i].name} · {recoveryStatus(run.lanes[i],run)}</span>
              <span>{cost(item.totals,cached)}</span>
            </div>)}
        </details>)}
      <div className="rh-note">合计含下游首次执行和受邀协作。重试只计上轮失败角色的新增请求。独立复盘和后台请求请看「项目用量」。</div>
      {report.with_billing && <div className="rh-note">{matched(report.totals)
        ? "KEI 额度折算可能含订阅额度。"
        : "本次已匹配 " + report.totals.matched_attempts + "/" + report.totals.attempts + " 次请求，费用未完整核对。"}</div>}
    </>}
    {(error || run.status === "running") && <button type="button" disabled={!!pending} onClick={() => void load(false)}>
      {report || error ? "重读本地用量" : "查看当前用量"}
    </button>}
    {run.status !== "running" && !!report?.totals.attempts && !matched(report.totals) &&
      <button type="button" disabled={!!pending} onClick={() => void load(true)}>
        <ReaderIcon aria-hidden="true" />用 KEI Key 核对本次续办
      </button>}
  </div>;
}

export function RecoveryDetails({ team, run, lane, workspace, token }: Props) {
  const duration = elapsed(lane.started_at, lane.ended_at);
  const wait = elapsed(run.started_at, lane.started_at);
  const total = elapsed(run.started_at, run.ended_at);
  const origin = lane.previous_status === "completed" ? "再次参与协作" : lane.previous_status === "pending" ?
    "此前待执行" : reasons.get(lane.cause || "") || (lane.previous_status === "cancelled" ? "上轮已停止" : "上轮失败，原因未分类");
  const retained = run.retained.map(id => team.agents.find(a => a.id === id)?.name || id);
  return <section className="rh-details" aria-label={lane.name + " 续办详情"}>
    <strong>{origin} · {recoveryStatus(lane,run)}</strong>
    <div>档案 · {lane.from_profile === lane.to_profile ? "沿用 " + lane.from_profile : lane.from_profile + " → " + lane.to_profile}</div>
    <div>续办 · {time(run.started_at) || "时间未记录"}{total && " · 全程 " + total}</div>
    {time(lane.started_at) && <div>开工 · {time(lane.started_at)}{wait && " · 等待 " + wait}</div>}
    {time(lane.ended_at) && <div>结束 · {time(lane.ended_at)}{duration && " · 历时 " + duration}</div>}
    {retained.length > 0 && <div>保留成果 · {retained.join("、")}</div>}
    {workspace && token && <Meter key={JSON.stringify([token,workspace,team.id,runStamp(run)])}
      team={team} run={run} lane={lane} workspace={workspace} token={token} />}
  </section>;
}
