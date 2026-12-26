import { ChatBubbleIcon, ChevronDownIcon, ChevronRightIcon, ReloadIcon, Share1Icon } from "@radix-ui/react-icons";
import { useState } from "react";
import { profileProblem } from "./modelChoices";
import type { ImpactControls, ImpactLane, ImpactReason } from "./useDeliveryImpact";
import "./delivery-dependencies.css";

const labels: Record<ImpactLane["status"], string> = {
  affected: "待更新", current: "可沿用", active: "执行中", unverified: "待核对", unpublished: "未交付",
};
const changes: Record<ImpactReason["kind"], string> = {
  source_updated: "交付已更新", file_changed: "本地文件有改动", file_missing: "找不到文件",
  file_unavailable: "无法读取文件", upstream_affected: "需先更新", discussion_changed: "协作结论有变化",
  unverified: "尚无可核对的版本", source_unavailable: "缺少可用交付", graph_changed: "依赖关系有变化",
  unpublished: "尚未交付", new_version: "回执已更新，内容相同",
};

function DependencyList({ controls }: { controls: ImpactControls }) {
  const { report, workers, config, planned, blocked, canRefresh, openAgent, submit, busy } = controls;
  if (!report) return null;
  const roles = new Map(workers.map(a => [a.id, a]));
  const lanes = new Map(report.lanes.map(lane => [lane.agent_id, lane]));
  const sources = new Set(report.lanes.flatMap(lane => lane.reasons.map(reason => reason.source_id)));
  const others = report.lanes.filter(lane => !planned.includes(lane.agent_id));
  const visible = others.filter(lane => lane.status !== "current" || lane.reasons.length || sources.has(lane.agent_id));
  const unchanged = others.filter(lane => !visible.includes(lane));
  const name = (id: string) => roles.get(id)?.name || id;
  function row(lane: ImpactLane) {
    const id = lane.agent_id;
    const profileId = roles.get(id)!.profile_id;
    const status = config?.profile_status?.[profileId];
    const model = status?.model || config?.profiles.find(p => p.id === profileId)?.model || profileId;
    const problem = config?.profile_status && !status ? "模型档案已移除" : profileProblem(status);
    return <li key={id} className="di-role">
      <div className="di-name">
        <button onClick={() => openAgent(id)} aria-label={`打开${name(id)}的对话`}><ChatBubbleIcon />{name(id)}</button>
        <span>{model}</span>
        <strong data-status={lane.status}>{labels[lane.status]}</strong>
      </div>
      {!!lane.depends_on.length && <div>依据 · {lane.depends_on.map(name).join("、")}</div>}
      {!!lane.files.length && <div>负责 · {lane.files.join("、")}</div>}
      {lane.reasons.map((reason, i) => {
        const version = [reason.before, reason.after].filter(Boolean).join(" → ");
        return <div className="di-reason" key={i} title={version || undefined}>
          {reason.source_id && reason.source_id !== id && <b>{name(reason.source_id)} · </b>}
          {changes[reason.kind]}{reason.path && <span> · {reason.path}</span>}
        </div>;
      })}
      {planned.includes(id) && problem && <div className="di-warning">KEI API · {problem}</div>}
    </li>;
  }
  return <div className="di-list">
    {blocked && <p className="di-warning" role="status">{blocked}</p>}
    {!!visible.length && <ul>{visible.map(row)}</ul>}
    {report.waves.map((wave, index) => <div key={index} className="di-wave">
      <div>第 {index + 1} 批{wave.length > 1 && " · 可并行"}</div>
      <ul>{wave.map(id => row(lanes.get(id)!))}</ul>
    </div>)}
    {!!unchanged.length && <details open={!visible.length && !planned.length}>
      <summary>沿用 {unchanged.length} 个角色的交付</summary>
      <ul>{unchanged.map(row)}</ul>
    </details>}
    {canRefresh && <div className="di-action">
      <p>先保存文件快照，再按现有权限分批调用模型。待更新角色可能改写各自负责的交付。</p>
      <button className="aw-button primary" disabled={busy} onClick={() => void submit()}>只更新受影响角色</button>
    </div>}
  </div>;
}

export function DeliveryDependencies({ controls, stale = false }: { controls: ImpactControls; stale?: boolean }) {
  const { report, blocked, planned, phase, error, busy, reload, active } = controls;
  const [expanded, setExpanded] = useState<boolean>();
  const count = planned.length;
  const needsReview = !!blocked || report?.lanes.some(lane => lane.status !== "current");
  const open = !!report && (expanded ?? (stale || !!needsReview || !!count));
  const label = active ? "执行结束后核对" : phase === "sending" ? "正在提交…" : phase === "accepted" ? "更新已启动"
    : error ? "需重新核对" : !report ? "正在核对…" : blocked ? "需先处理" : count ? `${count} 个角色待更新`
    : needsReview ? "待核对" : "交付一致";
  return <section className="delivery-dependencies" aria-label="交付依赖">
    <div className="di-heading">
      <button disabled={!report} aria-expanded={open} onClick={() => setExpanded(!open)}>
        <Share1Icon />交付依赖 <span role="status">{label}</span>{report && (open ? <ChevronDownIcon /> : <ChevronRightIcon />)}
      </button>
      {!active && <button className="aw-icon" title="重新核对交付依赖" aria-label="重新核对交付依赖"
        disabled={busy || phase === "sending" || (!report && !error)} onClick={reload}><ReloadIcon /></button>}
    </div>
    {error && <p className="di-warning" role="alert">{error}</p>}
    {open && <DependencyList controls={controls} />}
  </section>;
}
