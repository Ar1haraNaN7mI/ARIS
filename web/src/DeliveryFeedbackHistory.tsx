import { ChevronRightIcon, ReloadIcon, StarIcon } from "@radix-ui/react-icons";
import { useId, useLayoutEffect, useRef, useState } from "react";
import { errorText, rpc } from "./api";
import { categories, upstream } from "./ModelChoiceEvidence";
import { efficiencySnapshot, PartnerMetrics } from "./PartnerEfficiency";
import { CoworkReceipt, validOrigin } from "./CoworkEvidence";
import { WorkflowDetails, workflowSnapshot, type WorkflowSnapshot } from "./WorkflowExperience";
import type { CoworkOrigin, Partner, PartnerEfficiency, TaskCategory, Workflow } from "./teamTypes";
import "./delivery-feedback-history.css";

type Props = {
  token: string; workspace: string; historyRevision?: number; onChanged?: () => void;
  workflow?: WorkflowSnapshot; onClearWorkflow?: () => void;
};
type Entry = {
  token: string; rated_at: string; rating: "adopted" | "revise";
  team_id: string; team_name: string; agent_id: string; agent_name: string;
  run_id: string; category: TaskCategory; model: string;
  inputs?: Partner[]; efficiency?: PartnerEfficiency | null;
  cowork?: CoworkOrigin | null;
  workflow?: Workflow | null;
};
type Report = { workspace: string; enabled: boolean; records: Entry[] };

function valid(row: Entry) {
  return row && (row.rating === "adopted" || row.rating === "revise") &&
    [row.token, row.agent_id, row.team_id, row.run_id, row.model].every(id => typeof id === "string" && id.trim()) &&
    typeof row.team_name === "string" && typeof row.agent_name === "string" &&
    Object.hasOwn(categories, row.category) && Number.isFinite(Date.parse(row.rated_at)) &&
    (row.cowork == null || validOrigin(row.cowork));
}

export default function DeliveryFeedbackHistory(props: Props) {
  return <Panel key={JSON.stringify([props.token, props.workspace])} {...props} />;
}

function Panel({ token, workspace, historyRevision, onChanged, workflow, onClearWorkflow }: Props) {
  const panel = useId();
  const heading = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [report, setReport] = useState<Report>();
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const active = useRef<AbortController | null>(null);
  const requestedRevision = useRef(historyRevision);
  useLayoutEffect(() => () => active.current?.abort(), []);

  async function inspect(forget?: string) {
    if (active.current) return;
    const controller = new AbortController();
    active.current = controller;
    requestedRevision.current = historyRevision;
    setBusy(true);
    setError(""); setNotice("");
    try {
      const data = await rpc<Report>(token, "teams/feedbackHistory", forget ? { workspace, forget } : { workspace }, controller.signal);
      if (controller.signal.aborted) return;
      if (data?.workspace !== workspace || !Array.isArray(data.records) ||
        !data.records.every(valid) || new Set(data.records.map(row => row.token)).size !== data.records.length ||
        (forget && data.records.some(row => row.token === forget)))
        throw new Error("交付评价与当前项目或操作不符，请重新读取。");
      setReport(data);
      if (forget) {
        setNotice("已撤销评价。");
        onChanged?.();
      }
    } catch (failure) {
      if (!controller.signal.aborted) {
        setReport(undefined);
        setError(errorText(failure) || "交付评价读取失败，请重试。");
      }
    } finally {
      if (!controller.signal.aborted) {
        active.current = null;
        setBusy(false);
      }
    }
  }

  // A manual refresh can finish during an in-flight withdrawal. Wait for
  // the mutation to settle before rereading history with the same filters.
  useLayoutEffect(() => {
    if (open && !busy && requestedRevision.current !== historyRevision) void inspect();
  }, [open, busy, historyRevision]);

  // Selecting a structure is an explicit request for the matching history.
  // Reuse an open list, including any withdrawal in progress.
  useLayoutEffect(() => {
    if (!workflow) return;
    setOpen(true);
    setSearch("");
    setFilter("");
    heading.current?.focus();
    if (!open || !report) void inspect();
  }, [workflow]);

  const words = search.trim().toLowerCase().split(/\s+/);
  // History is newest first in ledger order. Classify before the search
  // and rating filters so hiding a newer vote never promotes an older one.
  const latest = new Set<string>();
  const rows = report?.records.map(r => {
    const path = r.cowork ? undefined : workflowSnapshot(r.workflow, r.category);
    const superseded = latest.has(r.team_id);
    if (workflow && workflow.key === path?.key) latest.add(r.team_id);
    return { ...r, partners: r.cowork ? undefined : upstream(r.inputs)?.label, path, superseded,
      effort: efficiencySnapshot(r.efficiency, 1) };
  }).filter(r => {
    if (filter && r.rating !== filter) return false;
    if (workflow && workflow.key !== r.path?.key) return false;
    const line = [r.team_name, r.team_id, r.agent_name, r.agent_id, r.run_id, r.model, categories[r.category], r.partners,
      r.path && ["分工", r.path.caption, r.path.nodes.length + "人",
        ...r.path.nodes.map(n => categories[n.category])].join(" "),
      r.cowork ? "协助" : "交付", r.cowork?.requester_id, r.cowork?.requester_model, r.cowork?.tunnel_id,
      r.cowork?.invite_id, r.cowork?.message_id].join(" ").toLowerCase();
    return words.every(word => line.includes(word));
  }) ?? [];
  return <section className="df-history">
    <button ref={heading} type="button" aria-expanded={open} aria-controls={open ? panel : undefined} disabled={busy}
      onClick={() => { setOpen(!open); if (!open) void inspect(); else onClearWorkflow?.(); }}>
      <StarIcon aria-hidden="true" />本项目交付评价<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <div id={panel}>
      {workflow && <div className="mc-controls">
        <span>仅看此分工 · {workflow.caption} · {workflow.nodes.length} 人</span>
        <button type="button" onClick={onClearWorkflow}>清除分工筛选</button>
      </div>}
      <div className="df-query">
        <input type="search" aria-label="搜索交付评价" placeholder="会话、角色、模型、搭档、任务类型或规模"
          value={search} onChange={e => setSearch(e.target.value)} />
        <select aria-label="筛选交付评价" value={filter} onChange={e => setFilter(e.target.value)}>
          <option value="">全部评价</option><option value="adopted">已采纳</option><option value="revise">需返工</option>
        </select>
        <button type="button" disabled={busy} aria-label="刷新交付评价" onClick={() => void inspect()}><ReloadIcon aria-hidden="true" /></button>
      </div>
      {error && <div role="alert" className="mc-incident">{error}</div>}
      <div role="status" className="mc-note">{busy ? "正在核对交付评价…" : notice}
        {report && !busy && (report.records.length ? `显示 ${rows.length} / ${report.records.length} 条` : "本项目还没有交付评价。")}
      </div>
      {rows.some(r => r.effort?.median_cost_microusd != null) &&
        <div className="mc-note">整轮估价按历史用量和当前 KEI 公开价上界折算，实际费用以账单为准。</div>}
      {report && rows.length > 0 && <ul>
        {rows.map(r => <li key={r.token}>
          <div>
            <strong>{r.team_name || r.team_id} · {r.agent_name || r.agent_id}</strong>
            <div>{r.cowork && "协助 · "}{categories[r.category]} · {r.model} · <span className={r.rating === "adopted" ? "mc-price" : "mc-incident"}>
              {r.rating === "adopted" ? "已采纳" : "需返工"}</span></div>
            {r.partners && <div>直接上游 · {r.partners}</div>}
            {workflow && report.enabled && <div className="mc-note">
              {r.superseded ? "该团队已有更新评价" : "本次计入分工统计"}
            </div>}
            {r.path && <WorkflowDetails path={r.path} />}
            {r.cowork && <CoworkReceipt source={r.cowork} />}
            {r.effort && <PartnerMetrics data={r.effort} total={1} context="history" />}
            <time className="mc-note" dateTime={r.rated_at}>{new Date(r.rated_at).toLocaleString("zh-CN")}</time>
            <details><summary>{r.cowork ? "协助编号" : "交付编号"}</summary>团队 {r.team_id} · 角色 {r.agent_id} · 运行 {r.run_id}
              {r.cowork && <div>通道 {r.cowork.tunnel_id} · 邀请 {r.cowork.invite_id} · 成果 {r.cowork.message_id}</div>}
            </details>
          </div>
          <button type="button" disabled={busy} aria-label={`撤销评价 · ${r.team_name} · ${r.agent_name} · ${r.model}${r.cowork ? " · 协助 " + r.cowork.message_id : ""}`}
            onClick={() => void inspect(r.token)}>撤销评价</button>
        </li>)}
      </ul>}
      {report && !rows.length && !!report.records.length && <div>没有符合条件的交付评价。</div>}
    </div>}
  </section>;
}
