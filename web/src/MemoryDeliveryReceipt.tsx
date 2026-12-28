import { lazy, Suspense, useState } from "react";
import { ChevronRightIcon, ReaderIcon } from "@radix-ui/react-icons";
import type { MemoryDelivery } from "./memoryDelivery";
import type { MemoryUpdateEvent } from "./memoryTrace";
import { receiptDifferences } from "./receiptSummary";
import "./model-receipts.css";

const ReceiptDetails = lazy(() => import("./ReceiptDetails"));

export function MemoryDeliveryReceipt({ event, delivery }: { event: MemoryUpdateEvent; delivery: MemoryDelivery }) {
  const [open, setOpen] = useState(false);
  const { requests, confirmed } = delivery;
  const label = confirmed ? "同步请求回执" : "同轮请求回执";
  const diff = confirmed && receiptDifferences(confirmed.receipt);
  return <section className="rc-receipts mr-delivery" aria-label={label}>
    <button type="button" className="rc-toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
      <ReaderIcon aria-hidden="true" />
      <span>{label}</span>
      {confirmed ? <>
        <span className="rc-owner">{confirmed.receipt.usage.reported_model?.trim() || "未回传模型名"}</span>
        {confirmed.receipt.attempt > 1 && <span>第 {confirmed.receipt.attempt} 次尝试成功</span>}
        {confirmed.receipt.route === "fallback" && <span className="rc-owner">备用线路</span>}
        {(diff?.request || diff?.response) && <b className="rc-warning">模型名有差异</b>}
      </> : <span>{requests.length} 次请求</span>}
      <ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <>
      {!confirmed && <div>{event.stage === "late"
        ? "本轮输出后才发现变化，以下请求未收到这次更新。"
        : "记录不足以定位同步请求，以下列出同轮可查的回执。"}</div>}
      <Suspense fallback={<span role="status">正在读取回执…</span>}>
        <ReceiptDetails key={confirmed?.id ?? event.turn_id} events={requests}
          focus={confirmed && { event: confirmed, label: "接收变更" }} />
      </Suspense>
    </>}
  </section>;
}
