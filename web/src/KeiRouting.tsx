import { ChevronRightIcon, MixerHorizontalIcon, ReloadIcon } from "@radix-ui/react-icons";
import { useLayoutEffect, useRef, useState } from "react";
import { errorText, rpc } from "./api";
import DeliveryFeedbackHistory from "./DeliveryFeedbackHistory";
import { categories, comparison, Evidence, qualitySnapshot, RouteReference } from "./ModelChoiceEvidence";
import { PartnerComparison, partnerGroups } from "./PartnerComparison";
import { CoworkComparison, coworkGroups } from "./CoworkComparison";
import { WorkflowExperience, type WorkflowSnapshot } from "./WorkflowExperience";
import type { Collaboration, CoworkGroup, KeiConfig, ModelEvidence, ModelQuality, ModelReference, TaskCategory, WorkflowGroup } from "./teamTypes";

type RecordRow = ModelReference & {
  history: Partial<Record<TaskCategory, ModelEvidence>>;
  quality?: Partial<Record<TaskCategory, ModelQuality>>;
  collaborations?: Collaboration[];
  cowork?: CoworkGroup[];
};
type Report = { profiles: Record<string, RecordRow>; learning_enabled: boolean; workspace?: string; workflows?: WorkflowGroup[] };
type Props = { token: string; saved: KeiConfig; busy: boolean };
type Operation = "records" | "prices" | "feedbackChanged";
const topics = Object.keys(categories) as TaskCategory[];

export function KeiRouting(props: Props) {
  const { token, saved } = props;
  // Replacing a binding retires both reads and prices. Unsaved input can
  // change freely while a lookup for the saved configuration is in flight.
  const scope = JSON.stringify([token, saved.revision ?? saved.profiles]);
  return <ReferencePanel key={scope} {...props} />;
}

function ReferencePanel({ token, saved, busy }: Props) {
  const [open, setOpen] = useState(false);
  const [report, setReport] = useState<Report>();
  const [historyRevision, setHistoryRevision] = useState(0);
  const [workflow, setWorkflow] = useState<WorkflowSnapshot>();
  const [selected, setSelected] = useState<TaskCategory>();
  const [pending, setPending] = useState<Operation>();
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const locked = busy || !!pending;

  function close() {
    request.current?.abort();
    request.current = null;
    setOpen(false);
    setReport(undefined);
    setWorkflow(undefined);
    setPending(undefined);
    setError("");
  }
  useLayoutEffect(() => () => request.current?.abort(), []);
  useLayoutEffect(() => { if (busy) close(); }, [busy]);

  async function load(operation: Operation) {
    if (busy || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setOpen(true);
    setError("");
    setPending(operation);
    try {
      const method = operation === "prices" ? "kei/routing/prices" : "kei/routing";
      const value = await rpc<Report>(token, method, {}, signal);
      if (signal.aborted) return;
      const models = new Map(saved.profiles.map(p => [p.id, saved.profile_status?.[p.id]?.model || p.model.trim()]));
      if (!value?.profiles || typeof value.learning_enabled !== "boolean" ||
        Object.entries(value.profiles).some(([id, row]) => !models.has(id) || (models.get(id) && models.get(id) !== row.model)))
        throw new Error("派工参考与已保存的档案不一致，请重新打开模型设置。");
      if (!value.learning_enabled || value.workspace !== report?.workspace) setWorkflow(undefined);
      setReport(value);
      // Local reads can see CLI withdrawals or expired price snapshots.
      // An in-panel withdrawal already returned the updated records.
      if (operation !== "feedbackChanged") setHistoryRevision(n => n + 1);
    } catch (reason) {
      if (!signal.aborted) setError(errorText(reason));
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }

  function feedbackChanged() {
    // An older in-flight snapshot must not reinstate a withdrawn rating,
    // including when refreshing the current counts fails.
    request.current?.abort();
    request.current = null;
    setReport(data => data && { ...data, workflows: undefined, profiles: Object.fromEntries(
      Object.entries(data.profiles).map(([key, row]) => [key, { ...row, quality: undefined, collaborations: undefined, cowork: undefined }])
    ) });
    void load("feedbackChanged");
  }

  const rows = report ? saved.profiles.flatMap(p =>
    Object.hasOwn(report.profiles, p.id) ? [{ profile: p, info: report.profiles[p.id] }] : []) : [];
  const learning = report?.learning_enabled;
  const profiles = rows.map(({ info }) => info);
  const groups = learning ? partnerGroups(profiles) : undefined;
  const helpers = learning ? coworkGroups(profiles) : undefined;
  const category = selected ?? (learning ? topics.find(key =>
    groups?.has(key) || helpers?.has(key) || profiles.some(info => info.history?.[key]?.turns || qualitySnapshot(info.quality?.[key]))) : undefined) ?? "general";
  const matches = groups?.get(category);
  const assistants = helpers?.get(category);
  return <div className="mc-routing">
    <button type="button" disabled={busy} aria-expanded={open} onClick={() => open ? close() : void load("records")}>
      <MixerHorizontalIcon />派工参考<ChevronRightIcon />
    </button>
    {open && <div className="mc-body">
      <div className="mc-controls">
        {learning && <label>任务类型
          <select aria-label="任务类型" value={category} onChange={event => setSelected(event.target.value as TaskCategory)}>
            {topics.map(key => <option key={key} value={key}>{categories[key]}</option>)}
          </select>
        </label>}
        <button type="button" className="outline-button" disabled={locked} onClick={() => void load("records")}>
          <ReloadIcon />刷新本地记录
        </button>
        <button type="button" className="outline-button" disabled={locked} onClick={() => void load("prices")}>
          刷新 KEI 公开价
        </button>
      </div>
      <div className="mc-note">{comparison}价格缓存 24 小时，手动刷新仅查询公开价，不调用模型。</div>
      <div className="mc-note">在「用量 → KEI 余额」开启派工前检查后，本地会合计共用同一 Key 的角色用量。在视觉能力、线路状态、同类表现和预算相近时，自动选模优先考虑 Key 额度预计够用的档案，再比较用户评价、耗时、价格和负载。</div>
      {pending && <div role="status">{pending === "prices" ? "正在刷新 KEI 公开价…" : "正在读取派工参考…"}</div>}
      {error && <div className="mc-incident" role="alert">{error}{report && " 以下保留上次读取结果。"}</div>}
      {report && <>
        {learning ? <div className="mc-note">同一模型的不同档案共享本项目近期记录。验证通过指已完成的轮次有检查记录，且各项检查均通过。</div>
          : <div>项目学习已关闭，仅显示模型、参考价和线路状态。</div>}
        {learning && <div className="mc-note">自动派工先比较直接上游组合相同的交付，再比较同类交付总体表现。每次只比较满 3 份评价的模型，采纳率距最高值 10 个百分点以内的模型和评价不足的模型继续参与后续比较。</div>}
        {learning && report.workflows && <WorkflowExperience key={"workflow-" + report.workspace} values={report.workflows}
          inspect={report.workspace ? path => setWorkflow({ ...path }) : undefined} />}
        {report.workspace && <DeliveryFeedbackHistory key={report.workspace} token={token} workflow={workflow}
          onClearWorkflow={() => setWorkflow(undefined)}
          workspace={report.workspace} historyRevision={historyRevision} onChanged={feedbackChanged} />}
        {matches && <PartnerComparison key={category} category={category} groups={matches} />}
        {assistants && <CoworkComparison key={"cowork-" + category} category={category} groups={assistants} />}
        <div className="mc-note">仅列出已保存的可用档案，线路状态取自读取时。</div>
        {!rows.length && <div>暂无可供派工的模型档案。</div>}
        <div className="mc-list">
          {rows.map(({ profile, info }) => <div className="mc-record" key={profile.id}>
            <div className="mc-evidence">
              <strong>{profile.name.trim() || profile.id}</strong>
              {info.model !== (profile.name.trim() || profile.id) && <code>{info.model}</code>}
              {info.reference_usd == null && <span>暂无公开价</span>}
              <RouteReference info={info} />
            </div>
            {learning && <Evidence history={info.history?.[category]} quality={info.quality?.[category]}
              hasCollaboration={matches && [...matches.values()].some(group => group.models.has(info.model))} />}
          </div>)}
        </div>
      </>}
    </div>}
  </div>;
}
