import { hasText, objectValue, parseObject, peerActivity, reviewSource, sameSource, sourceMeta, sourceText, type PeerActivity } from "./peerSources";
import type { Team, TeamAgent } from "./teamTypes";
import { actionLabels, type ResultThreadTool } from "./collaborationActions";
import { toolState, toolStateLabels, type ToolState } from "./toolPresentation";
import { threadTool } from "./resultThreadTools";
import type { SessionEvent } from "./types";
import type { DraftPresentation } from "./draftPresentation";

export type PeerTool = {
  action: "sources" | "read_source" | "review_source" | "source_answer" | "read_draft" | "review_draft" | ResultThreadTool | "followup_thread";
  event: SessionEvent; result?: SessionEvent;
  detail: string; covered?: boolean; turnEnded?: boolean; unverified?: boolean;
};

// An operation may return transport success without a matching receipt.
// Keep that distinct from both a reported error and a call still in flight.
export function toolOutcome({ ok, toolReturned, running, unverified }: {
  ok?: boolean; toolReturned?: boolean; running?: boolean; unverified?: boolean;
}): { state: ToolState; label: string } {
  if (unverified && ok !== false) return { state: "unconfirmed", label: "未确认" };
  const state = toolState(ok, !!toolReturned, !!running);
  return { state, label: toolStateLabels[state] };
}

export function peerToolLabel(tool: PeerTool, showMissing = false) {
  const name = actionLabels[tool.action];
  if (!tool.unverified && tool.result?.ok !== false && (tool.result || !showMissing)) return name;
  return name + " · " + toolOutcome({ ok: tool.result?.ok, toolReturned: !!tool.result, unverified: tool.unverified }).label;
}

export function peerActivities(team: Team) {
  const activities = new Map<Team["events"][number], PeerActivity>();
  for (const event of team.events) {
    const activity = peerActivity(team, event);
    if (activity) activities.set(event, activity);
  }
  return activities;
}

// Pair only within a turn. Collapse a successful receipt into a durable actor
// event once; never hide pending tools, errors, or a distinct repeated read.
export function peerTools(events: SessionEvent[], teamId: string, agent: TeamAgent, activities: ReturnType<typeof peerActivities>, drafts: DraftPresentation) {
  const actor = agent.id;
  const views = new Map<SessionEvent, PeerTool>();
  const pending = new Map<string, SessionEvent>();
  const records = [...activities.values()].filter(record => record.reader === actor);
  const draftRecords = [...drafts.events.values()].filter(item => item.row.actorId === actor);
  const coveredDrafts = new Set<number>();
  let turn: string | undefined;
  for (const row of events) {
    if (row.type === "turn_start" || row.type === "turn_end" || row.type === "step_start" || row.type === "step_end") {
      if (row.type === "turn_start" || row.type === "turn_end") turn = row.type === "turn_start" ? row.id : undefined;
      for (const call of pending.values()) {
        const view = views.get(call);
        if (view) view.turnEnded = true;
      }
      pending.clear();
      continue;
    }
    const result = row.type === "tool_result" ? row : undefined;
    if (!result && row.type !== "tool_call") continue;
    const call = result && row.call_id ? pending.get(row.call_id) : undefined;
    if (row.call_id) pending.delete(row.call_id);
    const name = row.name || call?.name;
    if (name !== "agent_tunnel" && name !== "project_memory_search") continue;
    if (!result && row.call_id) pending.set(row.call_id, row);
    const event = call ?? row;
    const args = parseObject(event.arguments);
    const data = parseObject(result?.content);
    const turnId = event.turn_id || result?.turn_id || turn;
    if (name === "agent_tunnel") {
      const discussion = threadTool(teamId, agent, args, data, result, !!turnId && !!call && call.name === name &&
        (!turn || turn === turnId) && (!result?.turn_id || result.turn_id === turnId));
      if (discussion) {
        const view = { ...discussion, event, result };
        views.set(event, view);
        if (result) views.set(result, view);
        continue;
      }
    }
    const read = name === "project_memory_search";
    const draft = read ? objectValue(data?.proposal) : data;
    if (read ? args?.proposal_id !== undefined || !!draft :
      args?.action === "review_draft" || data?.type === "aris.proposal_review") {
      const action = read ? "read_draft" : "review_draft";
      const view: PeerTool = { action, event, result, detail: result?.ok === false ? "操作失败，未确认方案。"
        : result ? "回执不完整，无法核对方案。" : "等待方案回执。" };
      views.set(event, view);
      if (!result) continue;
      views.set(result, view);
      const input = read ? args : objectValue(args?.data);
      if (!call || !result.ok || !draft || !input || !turnId || (turn && turn !== turnId) ||
          (result.turn_id && result.turn_id !== turnId) || (call.name && call.name !== name)) continue;
      const i = draftRecords.findIndex(({ action: expected, target, row }) =>
        expected === action && row.turnId === turnId &&
        target.id === input.id && target.proposal_id === input.proposal_id &&
        target.id === draft.id && target.proposal_id === draft.proposal_id &&
        target.version === draft.version && target.updated_at === draft.updated_at &&
        (read ? input.version === undefined || input.version === target.version :
          args?.action === "review_draft" && draft.type === "aris.proposal_review" && target.version === input.version &&
          !!row.review && row.review.verdict === input.verdict && row.review.verdict === draft.verdict &&
          row.review.messageId === draft.message_id && row.review.tunnelId === draft.tunnel_id));
      if (i < 0) continue;
      if (!read && draft.duplicate === true) view.detail = "本轮已提交过意见，未重复通知作者。";
      else if (!coveredDrafts.has(i) && (read || draft.duplicate === false)) {
        coveredDrafts.add(i);
        view.covered = true;
      }
      continue;
    }
    if (read) continue;
    if (args?.action === "send" && hasText(args.reply_to) && result?.ok && data?.blocking === false) {
      const channel = objectValue(data.tunnel);
      const receipt = Array.isArray(channel?.messages) && channel.messages.length === 1 ? objectValue(channel.messages[0]) : undefined;
      const review = [...activities.values()].find(item => item.review?.tunnel.id === channel?.id && item.review?.message.id === args.reply_to)?.review;
      const reply = review?.tunnel.messages.find(message => message.id === receipt?.id && message.kind === receipt?.kind &&
        message.reply_to === args.reply_to && message.from === actor && (!message.turn_id || message.turn_id === turnId));
      if (review && reply && reviewSource(review.tunnel, reply)?.answer) {
        const view: PeerTool = { event, result, action: "source_answer", detail: reply.text, covered: true };
        views.set(event, view);
        views.set(result, view);
      }
      continue;
    }
    const action = args?.action ?? (data?.type === "aris.sources" ? "sources" : data?.type === "aris.source"
      ? "read_source" : data?.type === "aris.cross_review" ? "review_source" : undefined);
    if (action !== "sources" && action !== "read_source" && action !== "review_source") continue;
    const id = hasText(args?.source_id) ? args.source_id : undefined;
    const view: PeerTool = { action, event, result, detail: id ? `来源编号 ${id}` : action === "sources" ? "仅查看来源目录" : "尚未核对来源。" };
    views.set(event, view);
    if (!result) continue;
    views.set(result, view);
    if (result.ok === false) {
      view.detail = hasText(data?.error) ? data.error : result.content && !/^\s*[[{]/.test(result.content)
        ? result.content : "操作失败，未确认来源。";
      continue;
    }
    view.detail = "回执不完整，无法核对来源。";
    const consume = (matches: (item: PeerActivity) => boolean) => {
      if (!result.ok || !turnId || (result.turn_id && result.turn_id !== turnId)) return;
      const index = records.findIndex(item => item.turn === turnId && item.action === action && matches(item));
      if (index >= 0) { records.splice(index, 1); view.covered = true; }
    };
    if (action === "sources" && data?.type === "aris.sources" && Array.isArray(data.sources)) {
      const list = data.sources.map(sourceMeta);
      view.detail = list.length ? ["仅列出来源信息", ...list.map(source => source ? `${source.owner_id} · ${sourceText(source)}` : "来源记录不完整")].join("\n\n")
        : "暂无可查阅的来源。";
    } else if (action === "read_source" && data?.type === "aris.source") {
      const source = sourceMeta(data.source);
      if (!source || (id && id !== source.source_id)) continue;
      view.detail = `${source.owner_id} · ${sourceText(source)}`;
      consume(item => sameSource(item.source, source));
    } else if (action === "review_source" && data?.type === "aris.cross_review" && hasText(data.source_id) &&
      (!id || id === data.source_id) && hasText(data.tunnel_id) && hasText(data.message_id)) {
      view.detail = `来源编号 ${data.source_id}\n${data.duplicate ? "沿用已有的审阅问题" : "已发送审阅问题"}`;
      if (data.duplicate === false) consume(item => item.review?.tunnel.id === data.tunnel_id &&
        item.review?.message.id === data.message_id && item.source.source_id === data.source_id);
    }
  }
  return views;
}
