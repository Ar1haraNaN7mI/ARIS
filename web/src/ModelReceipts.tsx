import { lazy, Suspense, useState } from "react";
import { ChevronRightIcon, ReaderIcon } from "@radix-ui/react-icons";
import type { SessionEvent } from "./types";
import { receiptDuration, receiptSummary } from "./receiptSummary";
import "./model-receipts.css";

const ReceiptDetails = lazy(() => import("./ReceiptDetails"));

export function ModelReceipts({ events, expanded = false, owner }: {
  events: SessionEvent[]; expanded?: boolean; owner?: string;
}) {
  const [open, setOpen] = useState(expanded);
  const counts = receiptSummary(events);
  if (!counts.total) return null;
  return <section className="rc-receipts">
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
    {open && <Suspense fallback={<span role="status">正在读取回执…</span>}>
      <ReceiptDetails key={events[0].id} events={events} />
    </Suspense>}
  </section>;
}
