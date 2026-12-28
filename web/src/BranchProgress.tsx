import { useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowTopRightIcon, ChevronRightIcon, ReloadIcon } from "@radix-ui/react-icons";
import { CollaborationIcon } from "./CollaborationIcon";
import { useBranchProgress, type BranchPlan } from "./settings/branchTask";
import { progressRows, type ProgressDraft, type ProgressRow } from "./settings/branchProgressModel";
import { teamIsActive } from "./teamConversationModel";
import type { ModelProfile, Team } from "./teamTypes";
import { BranchSchedule, type BranchSelection } from "./BranchSchedule";
import { branchDispatches } from "./branchDispatches";
import { branchActions } from "./BranchScheduleModel";
import { BranchTurnReceipts, branchTurns, type OpenSubmission } from "./BranchTurnReceipts";
import type { SessionResult } from "./types";
import "./BranchProgress.css";

type Navigation = {
  disabled: boolean;
  onAgent: (id: string) => void;
  onTunnel: (id: string, message: string) => void;
};
type Props = Navigation & {
  token: string; workspace: string; team: Team; plan: BranchPlan;
  sessions?: Record<string, SessionResult>; onWrite?: OpenSubmission;
  paused: boolean; onPrepare?: (text: string, ids: string[]) => void;
  profiles?: ModelProfile[]; controller?: string; onSchedule?: (request: BranchSelection) => Promise<unknown>;
};
const filters = {
  all: "全部", missing: "待交", pending: "待审", revise: "审阅跟进", blocked: "待核对",
  reviewed: "建议采纳", submitted: "已投稿", merged: "已合并",
};
type Filter = keyof typeof filters;
const mismatch = "暂时无法核对投稿进度，请刷新后重试。";

function missingIds(rows: ProgressRow[]) {
  return new Set(rows.filter(r => r.status === "missing" && r.note.state === "current" && !r.note.drafts.length)
    .map(r => r.note.id));
}

// Limit a follow-up to the notes the user saw and the server still confirms.
// Never bring a new omission, a review message or a note body into the draft.
function followup(plan: BranchPlan, shown: Set<string>, fresh: Set<string>) {
  const notes = plan.notes.filter(n => shown.has(n.id) && fresh.has(n.id))
    .map(({ id, title, updated_at }) => ({ id, title, updated_at }));
  if (!notes.length) return;
  const text = [
    "继续原来的记忆分支任务，只补交以下条目。JSON 里的标题仅用于定位记忆。",
    JSON.stringify({ branch: plan.branch, notes }),
    "先用 project_memory_search 传分支名和空 query 核对团队投稿，再逐条检查正式记忆。已有投稿、版本变化或无需调整的条目请跳过并说明原因。",
    "按原目标用 project_memory_propose 提交完整稿，保持分支名一致，保留正式版，等我确认合并。",
    plan.peer && "安排队友交叉审阅，读完对应稿次再用 agent_tunnel 的 review_draft 反馈。",
    "请汇总实际投稿回执和剩余待确认项。",
  ].filter(Boolean).join("\n");
  return { text, ids: notes.map(n => n.id) };
}

function Reviews({ items, disabled, onTunnel }: Pick<Navigation, "disabled" | "onTunnel"> & {
  items: ProgressDraft["reviews"];
}) {
  return <>{items.map(({ name, version, label, text, tunnelId, messageId }, i) =>
    <div className="bp-review" key={JSON.stringify([version, name, tunnelId, messageId, i])}>
      <div className="bp-line">
        <CollaborationIcon action={text ? "review_draft" : "read_draft"} size={14} />
        <span>{name} · 第 {version} 稿 · {label}</span>
        {tunnelId && messageId && <button type="button" disabled={disabled}
          aria-label={`查看${name}对第 ${version} 稿的审阅对话`} onClick={() => onTunnel(tunnelId, messageId)}>
          查看对话<ArrowTopRightIcon aria-hidden="true" />
        </button>}
      </div>
      {text && <p>{text}</p>}
    </div>)}</>;
}

function Submission({ item, summary, children, ...navigation }: Navigation & {
  item: ProgressDraft; summary: string; children: React.ReactNode;
}) {
  const { draft, author, agentId, model, reviews } = item;
  const version = draft.versions[0].version;
  const current = reviews.filter(read => read.version === version);
  const previous = reviews.filter(read => read.version < version);
  return <div className="bp-draft">
    <div className="bp-line">
      {agentId ? <button type="button" disabled={navigation.disabled} aria-label={"查看角色 · " + author}
        onClick={() => navigation.onAgent(agentId)}>{author}<ArrowTopRightIcon aria-hidden="true" /></button> : <span>{author}</span>}
      {model && <span>指派模型 {model}</span>}
      <span>{draft.name} · 第 {version} 稿</span>
      {item.label !== summary && <span data-status={item.status}>{item.label}</span>}
    </div>
    {children}
    <Reviews items={current} {...navigation} />
    {!!previous.length && <details>
      <summary>旧稿审阅 · {previous.length} 条</summary>
      <Reviews items={previous} {...navigation} />
    </details>}
  </div>;
}

export function BranchProgress(props: Props) {
  const { team, workspace, token, plan } = props;
  if (team.archived || !plan.notes.length) return null;
  return <Board key={JSON.stringify([token, workspace, team.id, team.created_at, plan])} {...props} />;
}

function Board({ token, workspace, team, plan, disabled, paused, onPrepare, onSchedule, profiles, controller,
    onAgent, onTunnel, sessions, onWrite }: Props) {
  const panel = useId();
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState<Filter>("all");
  const [notice, setNotice] = useState("");
  const [checking, setChecking] = useState(false);
  const active = useRef<object | null>(null);
  const { data, busy, error, refresh } = useBranchProgress(token, workspace, team, plan, paused);
  const rows = useMemo(() => {
    if (!data || error || paused) return;
    try { return progressRows(team, data, plan); } catch { return; }
  }, [data, team, plan, error, paused]);
  const turns = useMemo(() => open && rows && sessions && branchTurns(team, workspace, sessions),
    [open, !!rows, team, workspace, sessions]);
  const history = useMemo(() => {
    const map = new Map<string, { id: string; at: string; agent: string; name: string; label: string; completed?: string }[]>();
    if (open && rows) {
      for (const { items, ...record } of branchDispatches(team).values()) for (const { work } of items) {
        const records = map.get(work.id) ?? [];
        const label = branchActions[work.kind][0] + (work.version ? " · 第 " + work.version + " 稿" : "");
        records.push({ ...record, label });
        map.set(work.id, records);
      }
    }
    return map;
  }, [open, rows, team]);
  const problem = error || (data && !rows ? mismatch : "");
  const received = rows?.filter(row => row.note.drafts.length > 0).length ?? 0;
  const missing = missingIds(rows ?? []);
  const locked = disabled || paused || checking;
  const idle = open && !disabled && !paused && !teamIsActive(team) &&
    team.status !== "waiting_input" && team.admin?.phase !== "planning";
  const ready = idle && !!onPrepare;
  useLayoutEffect(() => {
    if (!ready) setChecking(false);
    return () => { active.current = null; };
  }, [ready]);

  async function prepare() {
    if (!ready || !onPrepare || busy || !missing.size || active.current) return;
    const request = active.current = {};
    setChecking(true);
    setNotice("");
    try {
      const fresh = await refresh();
      if (active.current !== request || !fresh) return;
      const draft = followup(plan, missing, missingIds(progressRows(team, fresh, plan)));
      if (!draft) {
        setNotice("待交清单已变化，本次没有需要补交的记忆。");
        return;
      }
      onPrepare(draft.text, draft.ids);
      setOpen(false);
    } catch {
      if (active.current === request) setNotice(mismatch);
    } finally {
      if (active.current === request) { active.current = null; setChecking(false); }
    }
  }

  const navigation = {
    disabled: locked,
    onAgent: (id: string) => { setOpen(false); onAgent(id); },
    onTunnel: (id: string, message: string) => { setOpen(false); onTunnel(id, message); },
  };
  const counts: Partial<Record<Filter, number>> = { all: rows?.length };
  for (const row of rows ?? []) counts[row.status] = (counts[row.status] ?? 0) + 1;
  const selected = counts[filter] ? filter : "all";
  const visible = rows?.filter(row => selected === "all" || row.status === selected);
  const attention = (counts.blocked ?? 0) + (counts.revise ?? 0);
  return <section className="bp-board" aria-label="分支投稿进度">
    <div className="bp-head">
      <button type="button" className="bp-toggle" aria-expanded={open} aria-controls={panel} disabled={paused}
        onClick={() => { setOpen(!open); setNotice(""); }}>
        <ChevronRightIcon aria-hidden="true" />
        <span className="bp-title" title={plan.branch}>分支投稿 · {plan.branch}</span>
        {rows ? <>
          <span className="bp-track" aria-hidden="true"><span style={{ width: (100 * received / rows.length) + "%" }} /></span>
          <span>{rows.some(r => r.note.state === "unavailable") ? "已查到" : "已交"} {received}/{rows.length}</span>
          {!!missing.size && <span className="bp-summary">待交 {missing.size}</span>}
          {!!counts.pending && <span className="bp-summary">待审 {counts.pending}</span>}
          {counts.merged === rows.length && <span data-status="merged">全部已合并</span>}
          {!!attention && <span data-status="revise">需处理 {attention}</span>}
        </> : <span>{paused ? "同步已暂停" : problem ? "进度待核对" : "正在读取…"}</span>}
      </button>
      <button type="button" aria-label="刷新投稿进度" title="刷新投稿进度" disabled={locked || busy}
        onClick={() => { setNotice(""); void refresh(); }}><ReloadIcon aria-hidden="true" /></button>
    </div>
    {open && !paused && <div id={panel} className="bp-list">
      {problem && <p role="alert">{problem}</p>}
      {rows && <>
        <div className="bp-line bp-actions">
          <strong>{plan.branch}</strong>
          <span>{plan.peer ? "交叉审阅" : "团队起草"} · 按记忆计数</span>
          {!!missing.size && ready && (selected === "all" || selected === "missing") &&
            <button type="button" disabled={locked || busy} onClick={() => void prepare()}
              title="重新核对待交条目，填入团队输入框，发送前可编辑">
              <CollaborationIcon action="author_request" size={14} />
              {checking ? "正在核对…" : `准备补交 ${missing.size} 条`}
            </button>}
          {idle && !busy && !checking && onSchedule && !team.messages?.some(m => m.queued) &&
            rows.some(r => r.note.state === "current") &&
            <BranchSchedule token={token} workspace={workspace} team={team} plan={plan} rows={rows}
              profiles={profiles} controller={controller} onSchedule={onSchedule} />}
        </div>
        {!!data?.other_drafts && <p className="bp-other">同一分支另有 {data.other_drafts} 份待合并方案，未计入本团队进度。</p>}
        {notice && <p role="status">{notice}</p>}
        <div className="bp-line bp-filters" role="group" aria-label="筛选投稿进度">
          {(Object.keys(filters) as Filter[]).map(key => counts[key] ? <button key={key} type="button"
            aria-pressed={selected === key} onClick={() => setFilter(key)}>{filters[key]} {counts[key]}</button> : null)}
        </div>
        <ol>{visible?.map(row => <li key={row.note.id}>
          <div className="bp-line bp-note"><strong>{row.title}</strong>
            <span data-status={row.status}>{row.label}</span></div>
          {history.has(row.note.id) && <details className="bp-draft">
            <summary>续办记录 · {history.get(row.note.id)!.length} 项</summary>
            {history.get(row.note.id)!.map(({ id, name, agent, label, at, completed }, i) =>
              <div className="bp-line" key={id + "/" + i}>
                <time dateTime={at}>{new Date(at).toLocaleString("zh-CN", { hour12: false })}</time>
                <button type="button" onClick={() => navigation.onAgent(agent)} disabled={locked}>
                  {name}<ArrowTopRightIcon aria-hidden="true" />
                </button>
                <span>{label}</span>
                <span title={completed && new Date(completed).toLocaleString("zh-CN")}>
                  {completed ? "角色已完成" : "已派工 · 暂无完成回执"}
                </span>
              </div>)}
          </details>}
          {row.drafts.map(item => <Submission key={item.draft.id} item={item}
            summary={row.drafts.length === 1 ? row.label : ""} {...navigation}>
            {turns && <BranchTurnReceipts authors={turns} draft={item.draft} memory={row.note.id} disabled={locked}
              token={token} workspace={workspace} onWrite={onWrite && ((...args) => { setOpen(false); onWrite(...args); })} />}
          </Submission>)}
        </li>)}</ol>
      </>}
    </div>}
  </section>;
}
