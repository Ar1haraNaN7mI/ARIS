import { lazy, Suspense, useEffect, useState } from "react";
import { ChevronRightIcon, ReloadIcon, StopwatchIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { ConversationUsage } from "../ConversationUsage";
import { meter } from "../liveUsage";
import { answerReferences } from "../memoryTrace";
import { receiptDuration, receiptGroups, receiptSummary, type ReceiptEvent } from "../receiptSummary";
import type { Session, SessionResult } from "../types";
import { checkMemorySource, type WritingSource } from "./memoryOrigins";
import "../model-receipts.css";
import "./memory-turn-receipts.css";

const ReceiptDetails = lazy(() => import("../ReceiptDetails"));
type Props = {
  token: string; workspace: string; sessionId: string; turnId: string;
  assistantId?: string; memoryId?: string; updatedAt?: string; disabled: boolean;
  writing?: WritingSource;
  draftNumber?: number;
};

function extract(session: Session & { archived?: boolean }, { sessionId, workspace, turnId, assistantId, memoryId, updatedAt, writing }: Props) {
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
  return receiptGroups(events).get(turnId) ?? [];
}

export function MemoryTurnReceipts(props: Props) {
  const { token, workspace, sessionId, turnId, assistantId, memoryId, writing } = props;
  const identity = [token, workspace, sessionId, turnId, assistantId, memoryId, props.updatedAt, writing?.target.kind, writing?.target.id, writing?.proposal];
  return <Disclosure key={JSON.stringify(identity)} {...props} />;
}

function Disclosure(props: Props) {
  const [open, setOpen] = useState(false);
  return <div className="mi-turn">
    <button type="button" className="mi-toggle" aria-expanded={open} disabled={props.disabled}
      onClick={() => setOpen(!open)}>
      <StopwatchIcon aria-hidden="true" />{props.draftNumber ? "第 " + props.draftNumber + " 稿模型回执"
        : props.writing?.proposal ? "方案提交当轮模型回执" : props.writing ? "写入当轮模型回执" : "本轮模型回执"}<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <TurnDetails {...props} />}
  </div>;
}

function TurnDetails(props: Props) {
  const [events, setEvents] = useState<ReceiptEvent[]>();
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
        if (!signal.aborted) setEvents(extract(session, props));
      } catch (reason) {
        if (!signal.aborted) setError(errorText(reason) || "读取回执失败");
      }
    }
    void load();
    return () => controller.abort();
  }, [revision]); // The enclosing disclosure remounts on any change of identity.

  if (!events && !error) return <span role="status">正在读取本轮回执…</span>;
  const summary = receiptSummary(events ?? []);
  return <div className="rc-receipts">
    {!error && props.writing && <div>开工指派模型 <strong>{props.writing.model || "未记录"}</strong></div>}
    <div className="mi-turn-summary">
      {error ? <span className="rc-failure" role="alert">{error}</span> : events?.length
        ? <span>整轮共 {summary.total} 次请求 · 累计 {receiptDuration(summary.elapsedMs)}
          {!!summary.fallbacks && <b className="rc-owner"> · {summary.fallbacks} 次切换备用</b>}
          {!!summary.skipped && <b className="rc-warning"> · 跳过 {summary.skipped} 条线路</b>}
          {!!summary.mismatched && <b className="rc-warning"> · {summary.mismatched} 次模型名有差异</b>}</span>
        : <span role="status">这轮会话暂无可查的模型回执。</span>}
      <button className="sc-icon-button" type="button" title="刷新本轮回执" aria-label="刷新本轮回执"
        disabled={props.disabled} onClick={() => { setEvents(undefined); setError(""); setRevision(revision + 1); }}>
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
      <Suspense fallback={<span role="status">正在加载请求明细…</span>}><ReceiptDetails events={events} /></Suspense>
    </>}
  </div>;
}
