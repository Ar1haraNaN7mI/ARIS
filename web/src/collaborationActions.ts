import type { TeamTunnel, TunnelMessage } from "./teamTypes";
import { reviewSource } from "./peerSources";

export type ResultThreadTool = "ask_author" | "result_threads" | "read_thread" | "reply_thread" | "accept_thread" | "close_thread";
export type CollaborationAction = ResultThreadTool | "followup_thread" | "consultation_preserved" | TunnelMessage["kind"] | "open" | "close" | "read" | "resume" |
  "delivery_reused" | "admin_replanned" | "capacity_offer" | "capacity_reserved" | "idle_invite" |
  "sources" | "read_source" | "review_source" | "source_answer" | "read_draft" | "review_draft" |
  "author_request" | "author_retry" | "author_done" | "author_stopped" |
  "end_followup" | "handoff" | "dispatch" | "create" | "cowork_turn_started" | "cowork_turn_finished" | "final_review" | "dependency_refresh" | "review_followup";

export const actionLabels: Record<CollaborationAction, string> = {
  delivery_reused: "沿用交付", admin_replanned: "重新规划",
  capacity_offer: "分担建议", capacity_reserved: "主任务额度预留", idle_invite: "动态分担邀请",
  message: "发言", notice: "通知", question: "请求答复", answer: "答复",
  proposal: "提议", accept: "同意提议", cowork_invite: "协作邀请",
  cowork_accept: "接受协作", cowork_decline: "婉拒协作", cowork_result: "交付协作成果",
  open: "开启通道", close: "关闭通道", read: "读取通道", resume: "唤醒泳道",
  end_followup: "结束跟进", handoff: "交接", dispatch: "分工", create: "创建角色",
  cowork_turn_started: "独立协作开工", cowork_turn_finished: "返回主任务",
  final_review: "终稿复核", dependency_refresh: "按依赖更新", review_followup: "复盘修订",
  sources: "查看来源目录", read_source: "查阅来源", review_source: "交叉审阅", source_answer: "审阅答复",
  read_draft: "查阅记忆方案", review_draft: "审阅记忆方案",
  author_request: "请原作者处理", author_retry: "原作者续办", author_done: "原作者已处理", author_stopped: "原作者处理未完成",
  ask_author: "向原作者提问", result_threads: "查看成果协商", read_thread: "读取协商原文",
  reply_thread: "跨团队答复", followup_thread: "继续追问", accept_thread: "采纳答复", close_thread: "结束成果协商",
  consultation_preserved: "已保留原交付",
};

export function messageAction(message: TunnelMessage, tunnel?: TeamTunnel): CollaborationAction {
  if (message.kind === "cowork_invite" && message.idle_only === true) return "idle_invite";
  const review = tunnel && reviewSource(tunnel, message);
  if (review) return review.answer ? "source_answer" : "review_source";
  if (message.kind === "message") {
    if (message.expects_reply) return "question";
    if (message.reply_to) return "answer";
    if (message.expects_reply === false) return "notice";
  }
  return Object.hasOwn(actionLabels, message.kind) ? message.kind : "message";
}

export function toolAction(name: string | undefined, args: unknown): CollaborationAction | undefined {
  if (name === "create_sub_agents") return "create";
  if (name === "dispatch_sub_agents") return "dispatch";
  if (name === "project_memory_search" && args && typeof args === "object" && "proposal_id" in args) return "read_draft";
  if (name !== "agent_tunnel" || !args || typeof args !== "object" || !("action" in args)) return;
  switch (args.action) {
    case "ask_author": case "result_threads": case "read_thread": case "reply_thread":
    case "accept_thread": case "close_thread": return args.action;
    case "sources": case "read_source": case "review_source": case "review_draft": return args.action;
    case "open": case "close": case "read": case "accept": return args.action;
    case "send":
      if ("expects_reply" in args && args.expects_reply === true) return "question";
      // A reference may resolve to an answer or a passive acknowledgment on
      // the server. The persisted peer message carries the definitive kind.
      return "reply_to" in args && args.reply_to ? "message" : "notice";
    case "ask": return "question";
    case "propose": return "proposal";
    case "invite": return "idle_only" in args && args.idle_only === true ? "idle_invite" : "cowork_invite";
    case "accept_work": return "cowork_accept";
    case "decline_work": return "cowork_decline";
    case "complete_work": return "cowork_result";
  }
}
