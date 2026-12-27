import { useId, useLayoutEffect, useRef, useState } from "react";
import { CheckCircledIcon, CheckIcon, ChevronRightIcon, ClockIcon, CrossCircledIcon, DotIcon, ResetIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { ReviewReceipts } from "./ReviewReceipts";
import type { ReviewCheck } from "./reviewCheck";
import type { SyncState } from "./MemorySync";
import {
  decisionKey, decisionLabels, isDecisionLog, sameReviewCheck, saveReviewDecision,
  type DecisionLog, type DecisionStatus,
} from "./reviewDecision";

type Stamp = Pick<DecisionLog, "id" | "version" | "updated_at">;
export type DecisionControls = {
  token: string; workspace: string; editing?: string;
  setEditing: (id?: string) => void; onSaved: (decision: DecisionLog) => void;
};
type Review = { at: string; version: number; model: string; returned_model?: string | null;
  checks?: ReviewCheck[]; decisions?: DecisionLog[] };
type Props = {
  note: Stamp; review: Review; check: ReviewCheck; previous?: DecisionLog;
  controls: DecisionControls; disabled: boolean; focused?: boolean;
};

const icons = { accepted: CheckIcon, deferred: ClockIcon, dismissed: CrossCircledIcon,
  completed: CheckCircledIcon, reopened: ResetIcon };
const actions: Record<DecisionStatus, string> = {
  accepted: "采纳", deferred: "暂缓", dismissed: "驳回", completed: "标记完成", reopened: "重新打开",
};
const stale = "建议或记忆版本已变化。请先复制需要保留的备注，再取消编辑并刷新复核状态。";
const sameModel = (a: Pick<Review, "model" | "returned_model">, b: Pick<Review, "model" | "returned_model">) =>
  a.model === b.model && (a.returned_model ?? null) === (b.returned_model ?? null);

// Bind the history to the exact report. A1 can refer to a different role
// after a new review, and two watched notes may have identical suggestions.
export function decisionLogs(note: Stamp, review: Review) {
  const logs = new Map<string, DecisionLog>();
  if (review.decisions == null) return logs;
  if (!Array.isArray(review.decisions) || review.version !== note.version) return;
  for (const item of review.decisions) {
    if (!isDecisionLog(item) || item.id !== note.id || item.updated_at !== note.updated_at ||
        item.version !== note.version || item.reviewed_at !== review.at || !sameModel(item, review) || logs.has(item.check.id) ||
        !review.checks?.some(c => sameReviewCheck(c, item.check))) return;
    logs.set(item.check.id, item);
  }
  return logs;
}

export function ReviewDecisionCard({ note, review, check, previous, controls, disabled, focused }: Props) {
  const { token, workspace, editing, setEditing, onSaved } = controls;
  const key = decisionKey(note, review.at, check.id);
  const id = useId();
  const [open, setOpen] = useState(!!focused);
  // Only an explicit status choice overrides the latest receipt. A comment
  // alone must follow a concurrent CLI decision when the user refreshes.
  const [override, setOverride] = useState<DecisionStatus | "">("");
  const [comment, setComment] = useState("");
  const [pending, setPending] = useState<"save" | "refresh">();
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const request = useRef<AbortController | null>(null);
  const choice = useRef<HTMLSelectElement>(null);
  useLayoutEffect(() => {
    if (focused) choice.current?.focus();
  }, [focused]);
  useLayoutEffect(() => () => request.current?.abort(), []);

  const last = previous?.events.at(-1);
  const Icon = last ? icons[last.status] : DotIcon;
  const label = last ? decisionLabels[last.status] : "待处理";
  const owner = key === editing;
  const locked = disabled || !!pending || (!!editing && !owner);
  const selected = override || last?.status;
  const unchanged = selected === last?.status && (!comment.trim() || comment.trim() === last?.note);
  const canSave = !locked && !!selected && !unchanged && (!!last || selected !== "reopened");

  function edit(next: DecisionStatus | "", text: string) {
    setOverride(next);
    setComment(text);
    setNotice("");
    setEditing(text || next ? key : undefined);
  }

  function clear() {
    setComment("");
    setOverride("");
    setError("");
    setNotice("");
    setEditing(undefined);
  }

  async function run(action: "save" | "refresh") {
    if (request.current || locked || (action === "save" && !canSave)) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setEditing(key);
    setPending(action);
    setError("");
    setNotice("");
    try {
      if (action === "save" && selected) {
        const result = await saveReviewDecision(token, workspace, note, review.at, check, previous,
          selected, comment, signal);
        if (signal.aborted) return;
        if (!sameModel(result, review)) throw new Error(stale);
        onSaved(result);
        clear();
        setNotice("处理记录已保存。");
      } else {
        // Refresh only this suggestion. Never run the model or replay a
        // failed write, and never apply a draft to a replacement review.
        const state = await rpc<SyncState>(token, "projectMemory/sync", {}, signal);
        if (signal.aborted) return;
        const fresh = state.workspace === workspace && state.notes.find(n => n.id === note.id);
        if (!fresh || !fresh.enabled || fresh.status !== "complete" || !fresh.result ||
            fresh.version !== note.version || fresh.updated_at !== note.updated_at ||
            fresh.result.at !== review.at || fresh.result.version !== review.version || !sameModel(fresh.result, review) ||
            !fresh.result.checks?.some(c => sameReviewCheck(c, check))) throw new Error(stale);
        const logs = decisionLogs(note, fresh.result);
        const latest = logs?.get(check.id);
        if (!logs || previous?.events.some((event, i) => {
          const row = latest?.events[i];
          return !row || event.at !== row.at || event.status !== row.status || event.via !== row.via || event.note !== row.note;
        })) throw new Error(stale);
        if (latest) onSaved(latest);
        setNotice("已读取最新记录，草稿已保留。请核对后保存。");
      }
    } catch (reason) {
      if (!signal.aborted) setError(errorText(reason) || "保存失败，请核对最新记录。");
    } finally {
      if (!signal.aborted) { request.current = null; setPending(undefined); }
    }
  }

  return <div className="msync-decision" aria-busy={!!pending}>
    <button className="mu-link" type="button" aria-expanded={open} aria-controls={id}
      aria-label={"处理建议 · " + check.id + " · " + label}
      onClick={() => {
        if (owner) { choice.current?.focus(); return; }
        setNotice(""); setOpen(!open);
      }}>
      <Icon aria-hidden="true" />{label}
      <span>{last ? "处理记录 " + last.sequence : "记录决定"}</span>
      <ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <div id={id} className="msync-editor">
      <div className="msync-line">
        <select className="sc-input" aria-label={"处理方式 · " + check.id} disabled={locked}
          ref={choice} value={selected ?? ""} onChange={e => {
            const next = e.currentTarget.value as DecisionStatus | "";
            edit(next === last?.status ? "" : next, comment);
          }}>
          {!last && <option value="">请选择处理方式</option>}
          {Object.entries(actions).map(([value, name]) => (value !== "reopened" || last) &&
            <option value={value} key={value}>{name}</option>)}
        </select>
        {owner && <button type="button" className="mu-link" disabled={!!pending}
          onClick={clear}>取消编辑</button>}
        <button type="button" className="sc-button sc-primary" disabled={!canSave}
          onClick={() => void run("save")}>{pending === "save" ? "保存中…" : "保存决定"}</button>
      </div>
      <textarea className="sc-input" rows={2} aria-label={"处理备注 · " + check.id} value={comment}
        onChange={e => edit(override, e.currentTarget.value)} disabled={locked}
        placeholder="备注（选填），记录判断依据或处理结果" />
      <div>决定和备注只保存在本项目，不会发送给模型或触发任务。</div>
      {error && <div role="alert" className="pm-error">{error}{" "}
        <button type="button" className="mu-link" disabled={locked}
          onClick={() => void run("refresh")}>{pending === "refresh" ? "读取中…" : "核对最新记录"}</button>
      </div>}
      {notice && <div role="status">{notice}</div>}
      {previous && <ReviewReceipts token={token} workspace={workspace} log={previous} disabled={locked || owner} />}
      {previous && <ol aria-label={"处理记录 · " + check.id}>
        {previous.events.slice().reverse().map(event => <li key={event.sequence}>
          <strong>{decisionLabels[event.status]}</strong> · 用户{event.via === "cli" ? "（命令行）" : "（面板）"}
          <time dateTime={event.at}>{new Date(event.at).toLocaleString("zh-CN", { hour12: false })}</time>
          {event.note && <p>{event.note}</p>}
        </li>)}
      </ol>}
    </div>}
  </div>;
}
