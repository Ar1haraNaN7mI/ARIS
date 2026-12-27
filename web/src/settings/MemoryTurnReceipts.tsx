import { lazy, Suspense, useEffect, useState } from "react";
import { ChevronRightIcon, ReloadIcon, StopwatchIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { answerReferences } from "../memoryTrace";
import { receiptDuration, receiptGroups, receiptSummary, type ReceiptEvent } from "../receiptSummary";
import type { Session, SessionResult } from "../types";
import "../model-receipts.css";
import "./memory-turn-receipts.css";

const ReceiptDetails = lazy(() => import("../ReceiptDetails"));
type Props = {
  token: string; workspace: string; sessionId: string; turnId: string;
  assistantId?: string; memoryId?: string; updatedAt?: string; disabled: boolean;
};

function extract(session: Session, { sessionId, workspace, turnId, assistantId, memoryId, updatedAt }: Props) {
  if (!sessionId || !turnId || session?.id !== sessionId || (session.cwd && session.cwd !== workspace)
    || !Array.isArray(session.events)) throw new Error("会话与所选项目记录不符，请刷新影响范围。");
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
  const { token, workspace, sessionId, turnId, assistantId, memoryId } = props;
  return <Disclosure key={JSON.stringify([token, workspace, sessionId, turnId, assistantId, memoryId, props.updatedAt])} {...props} />;
}

function Disclosure(props: Props) {
  const [open, setOpen] = useState(false);
  return <div className="mi-turn">
    <button type="button" className="mi-toggle" aria-expanded={open} disabled={props.disabled}
      onClick={() => setOpen(!open)}>
      <StopwatchIcon aria-hidden="true" />本轮模型回执<ChevronRightIcon aria-hidden="true" />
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
    rpc<SessionResult>(props.token, "sessions/get", { id: props.sessionId }, signal)
      .then(({ session }) => { if (!signal.aborted) setEvents(extract(session, props)); })
      .catch(reason => { if (!signal.aborted) setError(errorText(reason) || "读取回执失败"); });
    return () => controller.abort();
  }, [revision]); // The enclosing disclosure remounts on any change of identity.

  if (!events && !error) return <span role="status">正在读取本轮回执…</span>;
  const summary = receiptSummary(events ?? []);
  return <div className="rc-receipts">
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
    {!!events?.length && <>
      <div className="mi-note">包含该轮所有请求。记忆引用按回答记录。</div>
      <Suspense fallback={<span role="status">正在加载请求明细…</span>}><ReceiptDetails events={events} /></Suspense>
    </>}
  </div>;
}
