import { lazy, Suspense, useLayoutEffect, useState, type ReactNode } from "react";
import { ChevronRightIcon, ReaderIcon } from "@radix-ui/react-icons";
import type { SessionEvent } from "./types";
import { receiptDuration, receiptSummary } from "./receiptSummary";
import { ConversationUsage } from "./ConversationUsage";
import { meter } from "./liveUsage";
import "./model-receipts.css";

const ReceiptDetails = lazy(() => import("./ReceiptDetails"));

export function ModelReceipts({ events, expanded = false, owner, sessionId, token, workspace, marker }: {
  events: SessionEvent[]; expanded?: boolean; owner?: string;
  sessionId?: string | null; token?: string; workspace?: string; marker?: ReactNode;
}) {
  const [open, setOpen] = useState(expanded || !!marker);
  const focused = !!marker;
  useLayoutEffect(() => { if (focused) setOpen(true); }, [focused]);
  const counts = receiptSummary(events);
  if (!counts.total) return null;
  const turnId = events[0].turn_id;
  return <section className="rc-receipts" data-memory-answer={marker ? true : undefined} tabIndex={marker ? -1 : undefined}>
    {marker}
    <button type="button" className="rc-toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
      <ReaderIcon aria-hidden="true" />
      <span>模型回执</span>
      {owner && <span className="rc-owner">{owner}</span>}
      <span>{counts.total} 次请求 · 累计 {receiptDuration(counts.elapsedMs)}</span>
      {!!counts.fallbacks && <b className="rc-owner">{counts.fallbacks} 次切换备用</b>}
      {!!counts.skipped && <b className="rc-warning">跳过 {counts.skipped} 条线路</b>}
      {!!counts.mismatched && <b className="rc-warning">{counts.mismatched} 次模型名有差异</b>}
      {!!counts.failed && <b className="rc-failure">{counts.failed} 次失败</b>}
      {!!counts.truncated && <b className="rc-warning">{counts.truncated} 次截断</b>}
      {!!counts.cancelled && <span>{counts.cancelled} 次取消</span>}
      {!!counts.unknown && <span>{counts.unknown} 次未回传模型名</span>}
      <ChevronRightIcon aria-hidden="true" />
    </button>
    {open && token && workspace && sessionId && turnId && events.every(e => e.turn_id === turnId) &&
      <ConversationUsage token={token} workspace={workspace}
        target={{ session_id: sessionId, turn_id: turnId }} reading={meter(events)} />}
    {open && <Suspense fallback={<span role="status">正在读取回执…</span>}>
      <ReceiptDetails key={events[0].id} events={events} />
    </Suspense>}
  </section>;
}
