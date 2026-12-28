import { findWritingResult, type WriteFocus } from "../memoryWriteFocus";
import type { ReceiptEvent } from "../receiptSummary";
import type { ModelReceipt, SessionEvent } from "../types";

// A tool call id is issued by the provider. The transport call id is issued
// by ARIS. Only the enclosing step can relate the two, never a timestamp or
// a turn's final model. Missing boundaries leave the full turn available.
export function memoryWriteReceipt(events: SessionEvent[], requests: ReceiptEvent[], write: WriteFocus,
  stage: "worker" | "chat", assigned?: string): ReceiptEvent | undefined {
  const result = findWritingResult(events, write);
  if (!result?.call_id?.trim()) return;
  const position = events.indexOf(result);
  let start = position, end = position;
  const boundary = (e: SessionEvent) => ["step_start", "step_end", "turn_start", "turn_end", "user_message"].includes(e.type);
  while (start > 0 && !boundary(events[start])) start--;
  while (end < events.length && !boundary(events[end])) end++;
  const left = events[start], right = events[end];
  if (left.type !== "step_start" || right?.type !== "step_end" || !left.id?.trim() || right.id !== left.id ||
      left.turn_id !== write.turn || right.turn_id !== write.turn) return;

  const step = events.slice(start + 1, end);
  if (step.some(e => e.turn_id !== undefined && e.turn_id !== write.turn)) return;
  const pair = step.filter(e => (e.type === "tool_call" || e.type === "tool_result") && e.call_id === result.call_id);
  const call = pair[0];
  if (pair.length !== 2 || pair[1] !== result || call.type !== "tool_call" || call.name !== result.name ||
      !call.id?.trim() || result.id === call.id) return;

  const attempts = step.filter(e => e.type === "model_receipt");
  const response = attempts.at(-1);
  const winner = requests.find(row => row === response);
  if (!winner || winner.receipt.status !== "success" || !winner.receipt.usage.requested_model?.trim()) return;
  const batch = requests.filter(row => row.receipt.call_id === winner.receipt.call_id);
  if (batch.length !== attempts.length || batch.some((row, i) => row !== attempts[i] ||
      row.receipt.stage !== stage || row.receipt.attempt !== i + 1 ||
      (row !== winner && !retryable(row.receipt)) ||
      (assigned && row.receipt.assigned_model && assigned !== row.receipt.assigned_model))) return;

  // A successful model response precedes the assistant event and every
  // operation in its batch. Never move a later response onto an earlier tool.
  const answer = step.filter(e => e.type === "assistant_message");
  const firstTool = step.findIndex(e => e.type === "tool_call" || e.type === "tool_result");
  if (answer.length !== 1 || !answer[0].id?.trim() ||
      step.indexOf(winner) >= step.indexOf(answer[0]) || step.indexOf(answer[0]) >= firstTool) return;
  let turns = 0, steps = 0;
  for (const event of events) {
    if (event.type === "turn_start" && event.id === write.turn) turns++;
    if (event.type === "step_start" && event.id === left.id && event.turn_id === write.turn) steps++;
    if (event !== winner && event.id === winner.id) return;
  }
  if (turns === 1 && steps === 1) return winner;
}

function retryable(receipt: ModelReceipt) {
  return receipt.status === "failed" || receipt.status === "timeout" || receipt.status === "truncated";
}
