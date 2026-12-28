import { hasText, objectValue } from "./peerSources";
import { checkedThread } from "./resultThreadModel";
import type { ResultThreadTool } from "./collaborationActions";
import type { SessionEvent } from "./types";
import type { TeamAgent } from "./teamTypes";

type Fields = Record<string, unknown>;
const messageActions = {
  question: "ask_author", reply: "reply_thread", followup: "reply_thread", accept: "accept_thread", close: "close_thread",
} as const;
const commands = new Set<string>(["result_threads", "read_thread", ...Object.values(messageActions)]);
type Display = { action: ResultThreadTool | "followup_thread"; detail: string; unverified?: boolean };

export function isResultThreadAction(action?: string) {
  return action === "followup_thread" || (!!action && commands.has(action));
}

function receiptAction(receipt?: Fields): ResultThreadTool | undefined {
  if (receipt?.type === "aris.result_threads") return "result_threads";
  if (receipt?.type === "aris.result_thread") return "read_thread";
  if (receipt?.type === "aris.result_message" && typeof receipt.kind === "string" && Object.hasOwn(messageActions, receipt.kind))
    return messageActions[receipt.kind as keyof typeof messageActions];
}

// Do not echo a raw transcript or rejected tool arguments to the timeline.
// Only the participants' panel renders full authenticated conversations.
export function threadTool(team: string, actor: TeamAgent, args: Fields | undefined, receipt: Fields | undefined,
  result: SessionEvent | undefined, paired: boolean): Display | undefined {
  const raw = args?.action;
  const received = receiptAction(receipt);
  const action = typeof raw === "string" && commands.has(raw) ? raw as ResultThreadTool : received;
  if (!action) return;
  if (!result) return { action, detail: "等待成果协商回执。" };
  if (result.ok === false) return { action, detail: "本次操作未确认，请在当前角色的成果协商中核对。" };
  const invalid = { action, detail: "协商回执与本轮操作不匹配。", unverified: true };
  if (!paired || !args || raw !== action || received !== action || result.ok !== true || !receipt) return invalid;
  if (action === "result_threads") {
    if (!Array.isArray(receipt.threads)) return invalid;
    let incoming = 0;
    for (const value of receipt.threads) {
      const row = objectValue(value);
      if (!row || !hasText(row.tunnel_id) || typeof row.incoming !== "boolean") return invalid;
      if (row.incoming) incoming++;
    }
    return { action, detail: `共 ${receipt.threads.length} 条成果协商，${incoming} 条待查看。` };
  }
  if (action === "read_thread") {
    if (!actor.session_id) return invalid;
    const thread = checkedThread(receipt.thread, {
      workspace: "", team_id: team, agent_id: actor.id, session_id: actor.session_id,
    });
    if (!thread || thread.id !== args.tunnel_id || thread.side !== receipt.role) return invalid;
    const { reader, publisher } = thread.binding;
    return { action, detail: `${reader.team_name} ↔ ${publisher.team_name} · ${thread.messages.length} 条消息\n通道 ${thread.id}` };
  }
  const followup = action === "reply_thread" && receipt.kind === "followup";
  if (!hasText(receipt.tunnel_id) || !hasText(receipt.message_id) ||
      typeof receipt.written !== "boolean" || receipt.scheduled !== false || receipt.blocking === true ||
      (action === "ask_author" ? !hasText(args.result_id) || receipt.reply_to != null :
        args.tunnel_id !== receipt.tunnel_id || !hasText(args.reply_to) || receipt.reply_to !== args.reply_to)) return invalid;
  return { action: followup ? "followup_thread" : action,
    detail: [receipt.written ? "双方可见，未启动其他任务。" : "沿用原消息，未重复发送。",
      `通道 ${receipt.tunnel_id}`, `消息 ${receipt.message_id}`].join("\n") };
}
