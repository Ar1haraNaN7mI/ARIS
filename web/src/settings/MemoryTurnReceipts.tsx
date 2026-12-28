import { lazy, Suspense, useEffect, useState } from "react";
import { ChevronRightIcon, ReloadIcon, StopwatchIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { ConversationUsage } from "../ConversationUsage";
import { Choice } from "../ModelChoiceEvidence";
import { meter } from "../liveUsage";
import { answerReferences } from "../memoryTrace";
import { receiptDuration, receiptGroups, receiptSummary } from "../receiptSummary";
import type { Session, SessionResult } from "../types";
import { checkMemorySource, type WritingSource } from "./memoryOrigins";
import { peerReadsBeforeWrite } from "./memoryPeerReads";
import { memoryWriteReceipt } from "./memoryWriteReceipt";
import { sourceTitle } from "../peerSources";
import { CollaborationIcon } from "../CollaborationIcon";
import { MemoryDispatch } from "./MemoryDispatch";
import type { Destination } from "../ProjectSidebar";
import "../model-receipts.css";
import "./memory-turn-receipts.css";

const ReceiptDetails = lazy(() => import("../ReceiptDetails"));
type Props = {
  token: string; workspace: string; sessionId: string; turnId: string;
  assistantId?: string; memoryId?: string; updatedAt?: string; disabled: boolean;
  writing?: WritingSource;
  proposalRef?: { id: string; version: number };
  onSource?: (target: Destination) => void;
  draftNumber?: number;
};

function extract(session: Session & { archived?: boolean }, { sessionId, workspace, turnId, assistantId, memoryId, updatedAt, writing, proposalRef }: Props) {
  if (!sessionId || !turnId || session?.id !== sessionId || (session.cwd && session.cwd !== workspace)
    || !Array.isArray(session.events)) throw new Error(writing ? "会话与写入来源不符，请刷新版本历史。" : "会话与所选项目记录不符，请刷新影响范围。");
  if (session.archived) throw new Error("来源会话已归档，请先在项目侧栏恢复会话。");
  const { events } = session;
  // An active turn or retained delivery may have no surviving answer. When
  // there is an answer anchor, validate the exact adjacent trace as well.
  if (assistantId) {
    const references = answerReferences(events);
    const found = events.some((answer, index) => answer.id === assistantId &&
      events[index + 1]?.turn_id === turnId &&
      references.get(answer)?.some(ref => (!memoryId || ref.id === memoryId) &&
        (!updatedAt || ref.updated_at === updatedAt)));
    if (!found) throw new Error("原回答或记忆引用已变化，无法核对这轮请求。请刷新影响范围。");
  }
  // A rollback uses the original version's timestamp. A proposal has its
  // own draft number and may have been merged much later by the user.
  const requests = receiptGroups(events).get(turnId) ?? [];
  const write = writing && memoryId && updatedAt && !!writing.proposal === !!proposalRef
    ? { turn: turnId, id: memoryId, updatedAt, proposal: proposalRef } : undefined;
  const reads = write && writing?.target.kind === "team" ? peerReadsBeforeWrite(events, write) : [];
  const request = write && writing && memoryWriteReceipt(events, requests, write,
    writing.target.kind === "team" ? "worker" : "chat", writing.model);
  return { requests, reads, request };
}

export function MemoryTurnReceipts(props: Props) {
  const { token, workspace, sessionId, turnId, assistantId, memoryId, writing } = props;
  const identity = [token, workspace, sessionId, turnId, assistantId, memoryId, props.updatedAt,
    writing?.target.kind, writing?.target.id, writing?.agentId, writing?.model, writing?.assignment?.profile_id,
    writing?.proposal, props.proposalRef?.id, props.proposalRef?.version];
  return <Disclosure key={JSON.stringify(identity)} {...props} />;
}

function Disclosure(props: Props) {
  const [open, setOpen] = useState(false);
  return <div className="mi-turn">
    {props.writing?.assignment && <Choice choice={props.writing.assignment} savedAtWrite />}
    <button type="button" className="mi-toggle" aria-expanded={open} disabled={props.disabled}
      onClick={() => setOpen(!open)}>
      <StopwatchIcon aria-hidden="true" />{props.draftNumber ? "第 " + props.draftNumber + " 稿模型回执"
        : props.writing?.proposal ? "方案提交当轮模型回执" : props.writing ? "写入当轮模型回执" : "本轮模型回执"}<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <TurnDetails {...props} />}
  </div>;
}

function ConsultedSources({ reads, writing, sessionId, turnId, disabled, onSource }: Pick<Props,
  "writing" | "sessionId" | "turnId" | "disabled" | "onSource"> & { reads: ReturnType<typeof peerReadsBeforeWrite> }) {
  if (!reads.length || writing?.target.kind !== "team") return null;
  return <details className="mi-consulted">
    <summary>{writing.proposal ? "提交前" : "写入前"}查阅的协作资料 · {reads.length} 份</summary>
    <p className="mi-note">以下为作者当轮查阅记录。是否采纳请对照版本正文。</p>
    <ul>{reads.map(({source, reviewed, review}) =>
      <li key={source.source_id}>
        <CollaborationIcon action={reviewed ? "review_source" : "read_source"} />
        <div>
          <strong>来源角色 · {source.owner_id}</strong> · {reviewed ? "已向作者发起审阅" : "已查阅"}
          <div>{sourceTitle(source)}</div>
          <time dateTime={source.observed_at}>记录于 {new Date(source.observed_at).toLocaleString("zh-CN")}</time>
          <details><summary>来源编号</summary><code>{source.source_id}</code></details>
          {review && onSource && <button type="button" disabled={disabled} className="sc-button"
            onClick={() => onSource({ ...writing.target, origin: {
              session: sessionId, tunnel: review.tunnel, message: review.message, review: { turn: turnId, source },
            } })}>查看审阅问答</button>}
        </div>
      </li>)}</ul>
  </details>;
}

function TurnDetails(props: Props) {
  const [details, setDetails] = useState<ReturnType<typeof extract>>();
  const events = details?.requests;
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    async function load() {
      try {
        if (props.writing) {
          await checkMemorySource(props.token, props.workspace, props.writing.target, signal);
          if (signal.aborted) return;
        }
        const { session } = await rpc<SessionResult>(props.token, "sessions/get", { id: props.sessionId }, signal);
        if (!signal.aborted) setDetails(extract(session, props));
      } catch (reason) {
        if (!signal.aborted) setError(errorText(reason) || "读取回执失败");
      }
    }
    void load();
    return () => controller.abort();
  }, [revision]); // The enclosing disclosure remounts on any change of identity.

  if (!events && !error) return <span role="status">正在读取本轮回执…</span>;
  const summary = receiptSummary(events ?? []);
  const write = details?.request?.receipt;
  const label = props.writing?.proposal ? "提交此稿" : "写入此版";
  return <div className="rc-receipts">
    {!error && props.writing && <div>开工指派模型 <strong>{props.writing.model || "未记录"}</strong></div>}
    {!error && write && <div className="mi-write-route" role="group" aria-label={label + "的模型请求"}>
      <strong>{label}</strong>
      <span>请求 <b>{write.usage.requested_model}</b></span>
      <span>回执 <b>{write.usage.reported_model?.trim() || "未回传"}</b></span>
      {write.route === "fallback" && <span className="rc-owner">切换备用</span>}
    </div>}
    {!error && details && props.writing?.target.kind === "team" && props.writing.agentId &&
      <MemoryDispatch {...props} teamId={props.writing.target.id} agentId={props.writing.agentId}
        model={props.writing.assignment === undefined ? props.writing.model : undefined} />}
    {!error && details && <ConsultedSources {...props} reads={details.reads} />}
    <div className="mi-turn-summary">
      {error ? <span className="rc-failure" role="alert">{error}</span> : events?.length
        ? <span>整轮共 {summary.total} 次请求 · 累计 {receiptDuration(summary.elapsedMs)}
          {!!summary.fallbacks && <b className="rc-owner"> · {summary.fallbacks} 次切换备用</b>}
          {!!summary.skipped && <b className="rc-warning"> · 跳过 {summary.skipped} 条线路</b>}
          {!!summary.mismatched && <b className="rc-warning"> · {summary.mismatched} 次模型名有差异</b>}</span>
        : <span role="status">这轮会话暂无可查的模型回执。</span>}
      <button className="sc-icon-button" type="button" title="刷新本轮回执" aria-label="刷新本轮回执"
        disabled={props.disabled} onClick={() => { setDetails(undefined); setError(""); setRevision(revision + 1); }}>
        <ReloadIcon aria-hidden="true" />
      </button>
    </div>
    {!error && events && <ConversationUsage token={props.token} workspace={props.workspace}
      target={{ session_id: props.sessionId, turn_id: props.turnId }} reading={meter(events)} disabled={props.disabled} />}
    {!!events?.length && <>
      <div className="mi-note">{props.draftNumber
        ? "用量与费用包含提交第 " + props.draftNumber + " 稿当轮的所有请求。"
        : props.writing?.proposal
        ? "包含最后一次提交方案当轮的所有请求。用量与费用涵盖该轮工作，合并操作由用户完成。"
        : props.writing
        ? "包含该轮所有请求。用量与费用涵盖整轮工作，单次记忆写入的成本未单独统计。"
        : "包含该轮所有请求。记忆引用按回答记录。"}</div>
      <Suspense fallback={<span role="status">正在加载请求明细…</span>}><ReceiptDetails events={events}
        focus={details?.request && { event: details.request, label }} /></Suspense>
    </>}
  </div>;
}
