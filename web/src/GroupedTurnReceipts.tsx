import { useLayoutEffect, useRef, useState } from "react";
import { ReaderIcon } from "@radix-ui/react-icons";
import { rpc } from "./api";
import { verifiedReceipts } from "./groupedReceipts";
import { ModelReceipts } from "./ModelReceipts";
import type { Reading, Turn } from "./editionUsageModel";
import type { ReceiptEvent } from "./receiptSummary";

type Props = { token: string; workspace: string; turn: Turn; reading: Reading; disabled: boolean };

export function GroupedTurnReceipts(props: Props) {
  const { token, workspace, turn, reading, disabled } = props;
  if (disabled || !reading.totals.attempts || reading.totals.incomplete) return null;
  return <Disclosure key={JSON.stringify([token, workspace, turn.session_id, turn.turn_id, reading])} {...props} />;
}

// Keep the transcript out of the usage summary. Read it only when the user
// asks to inspect this turn, and only retain the matching request receipts.
function Disclosure({ token, workspace, turn, reading }: Props) {
  const request = useRef<AbortController | null>(null);
  const [open, expand] = useState(false);
  const [events, show] = useState<ReceiptEvent[]>();
  const [error, fail] = useState("");
  function close() {
    request.current?.abort();
    request.current = null;
    expand(false); show(undefined); fail("");
  }
  useLayoutEffect(() => () => { request.current?.abort(); request.current = null; }, []);
  async function read() {
    if (request.current) return;
    const controller = request.current = new AbortController();
    expand(true); fail("");
    const timer = setTimeout(() => {
      if (request.current !== controller) return;
      controller.abort(); request.current = null;
      fail("读取本轮明细超时，请重试。");
    }, 30_000);
    controller.signal.onabort = () => clearTimeout(timer);
    try {
      const data = await rpc<unknown>(token, "sessions/get", { id: turn.session_id }, controller.signal);
      if (request.current !== controller) return;
      const rows = verifiedReceipts(data, workspace, turn, reading);
      if (rows?.length) show(rows);
      else fail("会话中的回执与用量明细无法完整对应，请重新读取用量。");
    } catch {
      if (request.current === controller) fail("暂时无法读取这轮的模型回执。");
    } finally {
      clearTimeout(timer);
      if (request.current === controller) request.current = null;
    }
  }
  return <div className="cu-receipt-links">
    <button type="button" aria-expanded={open} onClick={() => open ? close() : void read()}>
      <ReaderIcon aria-hidden="true" />{open ? "收起请求回执" : "查看请求回执"}</button>
    {open && (error ? <span className="cu-warning" role="alert">{error}
      <button type="button" onClick={() => void read()}>重试</button></span>
      : events ? <ModelReceipts events={events} expanded /> : <span role="status">正在核对本轮请求…</span>)}
  </div>;
}
