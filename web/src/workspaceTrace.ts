import type { ModelProfile, Team, TeamAgent } from "./teamTypes";
import { adminAgent, conversationAgents } from "./teamConversationModel";
import { dispatchWave } from "./dispatchWave";
import { revisionDispatches, revisionDetail, revisionLabel } from "./revisionDispatchModel";
import { fixDetail, fixLabel, reviewFixDispatches } from "./reviewFixDispatch";
import type { CapacityOffer, CapacityReservation } from "./capacityOffer";
import { missingAuthor, reusedFiles, teamEventRows, type ReusedDelivery } from "./deliveryReuse";
import { compareAt, time } from "./recordTime";
import type { RecoveryBinding } from "./recoveryTrace";
import { peerActivities, peerToolLabel, peerTools } from "./peerTools";
import { draftPresentation, taggedOpinion, type DraftPresentation } from "./draftPresentation";
import { isDraftEvent } from "./proposalReviews";
import { isSourceEvent, missingReview, missingSource, peerTitle, reviewSource, sourceText, type PeerActivity } from "./peerSources";
import { mirrorsReceivedTunnelMessage } from "./tunnelMessages";
import { actionLabels, messageAction, toolAction, type CollaborationAction } from "./collaborationActions";
import type { SessionEvent, SessionResult } from "./types";
import { presentSessionEvent, presentTool, type ToolView } from "./toolPresentation";
import { sessionModelIdentities, type SessionModelIdentity } from "./sessionModelIdentity";
import { receiptGroups, receiptSummary, type ReceiptEvent } from "./receiptSummary";
import { memoryUpdates, updateExplanation, updateLabel, type MemoryUpdateEvent } from "./memoryTrace";

export type TraceKind = "start" | "message" | "reply" | "tool" | "artifact" | "checkpoint" | "merge" | "wait" | "error" | "complete" | "cancelled" | "model" | "note" | "tunnel" | "receipt" | "memory"
  | "budget_changed" | "budget_reached" | "dispatch_wave" | "capacity_offer" | "capacity_reserved" | "peer_source" | "delivery_reused" | "recovery";
export type ReceiptState = "success" | "mismatch" | "failed" | "cancelled" | "truncated" | "unknown";
export type TraceEdgeKind = "sequence" | "dependency" | "handoff" | "dispatch" | "tunnel" | "source" | "reuse" | "recovery";
export type TraceNode = {
  id: string; revision: string; teamId: string; laneId?: string; agentId?: string; at: string;
  kind: TraceKind; label: string; detail: string; source: "team" | "session" | "checkpoint" | "handoff" | "tunnel" | "peer";
  tunnelId?: string; tunnelMessageId?: string; sentNodeId?: string; tunnelOrder?: number;
  action?: CollaborationAction; tool?: ToolView; toolReturned?: boolean; unverified?: boolean;
  eventId?: string; anchorEventId?: string; ok?: boolean; running?: boolean; arguments?: unknown; result?: string; toolTurnId?: string;
  identity?: SessionModelIdentity;
  receipts?: ReceiptEvent[]; receiptState?: ReceiptState;
  recovery?: RecoveryBinding;
  offer?: CapacityOffer;
  reservation?: CapacityReservation;
  update?: MemoryUpdateEvent;
  parentIds: string[]; parentKinds: Record<string, TraceEdgeKind>; y: number; durationMs?: number;
  teamEventKind?: string; handoffFrom?: string;
  reusedFrom?: string; reusedInputs?: Set<string>; reusedLabel?: string;
  checkpointId?: string; files?: Team["checkpoints"][number]["files"];
  summaryEvent?: Team["events"][number];
};
export type TraceLane = {
  id: string; kind: "agent" | "admin"; agent: TeamAgent; label: string;
  team: Team; color: string; nodes: TraceNode[]; width: number; height: number;
  model: string; waitingReason?: string;
};
export type WorkspaceTrace = { lanes: TraceLane[]; teamEvents: Map<string, TraceNode[]> };
export type TraceHistory = { revisions: Set<string>; latest: number; baseline?: number; present?: boolean };

// The column identity belongs to the role, never to its current model.
const LANE_COLORS = ["#3B82F6", "#8B5CF6", "#10B981", "#DB2777", "#0891b2", "#b58430"];
export const traceLabels: Record<TraceKind, string> = {
  recovery: "泳道续办",
  delivery_reused: "沿用交付",
  peer_source: "跨角色来源",
  dispatch_wave: "派工批次",
  capacity_offer: "分担建议",
  capacity_reserved: actionLabels.capacity_reserved,
  budget_changed: "预算变更", budget_reached: "预算受限",
  tunnel: "角色协商", receipt: "模型回执", memory: "记忆变更",
  start: "开始", message: "消息", reply: "回复", tool: "工具调用", artifact: "文件写入",
  checkpoint: "检查点", merge: "依赖汇合", wait: "等待确认", error: "错误", complete: "阶段完成",
  cancelled: "已停止", model: "模型切换", note: "运行记录",
};

const key = (...parts: string[]) => parts.map(encodeURIComponent).join("/");
export const traceLaneId = (teamId: string, agentId: string) => key("role", teamId, agentId);
const nodeId = (teamId: string, ...parts: string[]) => key("trace", teamId, ...parts);
function hash(text: string) { let value = 2166136261; for (const char of text) value = Math.imul(value ^ char.charCodeAt(0), 16777619); return value >>> 0; }
function compact(text: string, limit = 42) { const value = text.replace(/\s+/g, " ").trim(); return value.length > limit ? `${value.slice(0, limit)}…` : value; }
function checkpointLabel(label: string) { return ({ "Before run": "运行前快照", "After run": "运行后快照", "Before restore (undo)": "恢复前备份" } as Record<string, string>)[label] || label; }
function toolLabel(event: SessionEvent, ok?: boolean) { return `${event.name || "工具"}${ok === false ? " · 失败" : ""}`; }
function toolFile(argumentsValue: unknown): string | undefined {
  if (!argumentsValue || typeof argumentsValue !== "object" || Array.isArray(argumentsValue)) return;
  const value = argumentsValue as Record<string, unknown>;
  const path = value.path || value.file_path;
  return typeof path === "string" && path.trim() ? path : undefined;
}

// One stable marker per turn. Each arriving attempt revises the marker and
// moves it to that attempt's timestamp without creating extra lane entries.
function receiptNode(team: Team, agent: TeamAgent, receipts: ReceiptEvent[]): TraceNode {
  const last = receipts[receipts.length - 1];
  const { receipt, turn_id: turnId } = last;
  const { total, elapsedMs, mismatched, failed, cancelled, truncated, unknown, fallbacks, skipped } = receiptSummary(receipts);
  const id = nodeId(team.id, "receipt", agent.id, agent.session_id!, turnId);
  const issues = [
    fallbacks && `${fallbacks} 次切换备用`,
    skipped && `跳过 ${skipped} 条线路`,
    mismatched && `${mismatched} 次模型名有差异`, failed && `${failed} 次失败`, truncated && `${truncated} 次截断`,
    cancelled && `${cancelled} 次取消`, unknown && `${unknown} 次未返回模型名`,
  ].filter(Boolean);
  const receiptState: ReceiptState = mismatched ? "mismatch" : failed ? "failed" : truncated ? "truncated" :
    cancelled ? "cancelled" : unknown ? "unknown" : "success";
  const label = [`模型回执 · ${total} 次`, ...issues].join(" · ");
  const detail = [`最近一次指派 ${receipt.assigned_model || "未记录"}`,
    `请求 ${receipt.usage.requested_model || "未记录"}`, `回执 ${receipt.usage.reported_model || "未提供"}`].join("\n");
  return {
    id, revision: `${id}/${key(last.id)}`, teamId: team.id, laneId: traceLaneId(team.id, agent.id), agentId: agent.id,
    at: last.at, kind: "receipt", source: "session", eventId: last.id, anchorEventId: receipts[0].id,
    label, detail, durationMs: elapsedMs, receipts, receiptState, parentIds: [], parentKinds: {}, y: 0,
  };
}

function sessionNodes(team: Team, agent: TeamAgent, events: SessionEvent[], profiles: ModelProfile[], sources: ReturnType<typeof peerActivities>, drafts: DraftPresentation): TraceNode[] {
  const nodes: TraceNode[] = [];
  const identities = sessionModelIdentities(events, profiles);
  const groups = receiptGroups(events);
  const updates = memoryUpdates(events, groups);
  const sourceTools = peerTools(events, team.id, agent, sources, drafts);
  const pending = new Map<string, TraceNode>();
  let turnId: string | undefined;
  const occurrences = new Map<string, number>();
  const isAdmin = !!team.admin && team.admin.session_id === agent.session_id;
  const closeTurn = () => { for (const node of pending.values()) node.running = false; pending.clear(); };
  for (const [index, raw] of events.entries()) {
    if (drafts.authorBrief(raw, agent)) continue;
    const sourceTool = sourceTools.get(raw);
    if (sourceTool && (sourceTool.covered || raw !== sourceTool.event)) continue;
    if (raw.type === "memory_update") {
      const update = updates.get(index);
      if (update) {
        const id = nodeId(team.id, "session", agent.id, agent.session_id || "", raw.type, raw.id);
        nodes.push({
          id, revision: id, teamId: team.id, laneId: traceLaneId(team.id, agent.id), agentId: agent.id,
          at: raw.at, kind: "memory", source: "session", eventId: raw.id, anchorEventId: raw.id, parentIds: [], parentKinds: {}, y: 0,
          identity: identities.get(raw.id), label: updateLabel(update), detail: updateExplanation(update), update,
        });
      }
      continue;
    }
    if (raw.type === "model_receipt" && raw.turn_id) {
      const receipts = groups.get(raw.turn_id);
      if (receipts?.at(-1) === raw) {
        nodes.push(receiptNode(team, agent, receipts));
        groups.delete(raw.turn_id);
      }
      continue;
    }
    const event = presentSessionEvent(raw);
    if (event.type === "turn_start" || event.type === "turn_end") {
      turnId = event.type === "turn_start" ? event.id : undefined;
    }
    if (event.type === "turn_start" || event.type === "turn_end" || event.type === "step_start" || event.type === "step_end") {
      closeTurn();
      continue;
    }
    if (!["user_message", "assistant_message", "tool_call", "tool_result", "system_note"].includes(event.type)) continue;
    if (event.type === "system_note" && mirrorsReceivedTunnelMessage(team, agent.id, event.id)) continue;
    const call = event.type === "tool_result" && event.call_id ? pending.get(event.call_id) : undefined;
    if (call && event.call_id && (!event.name || !call.tool?.name || call.tool.name === event.name)) {
      const node = call;
      node.durationMs = Math.max(0, time(event.at) - time(node.at));
      node.at = event.at; node.eventId = event.id; node.revision = `${node.id}/result/${key(event.type, event.id, event.at)}`;
      node.ok = event.ok; node.running = false; node.result = event.content; node.toolReturned = true;
      if (event.name === "project_results") node.toolTurnId = turnId;
      node.tool = presentTool(node.tool?.name || event.name, node.arguments);
      node.label = `${node.action ? actionLabels[node.action] : event.name || node.label}${event.ok === false ? " · 失败" : ""}`;
      const path = toolFile(node.arguments);
      if (event.ok && path && ["write_file", "edit_file", "create_file"].includes(node.tool.name)) { node.kind = "artifact"; node.label = path; }
      pending.delete(event.call_id);
      continue;
    }
    const kind: TraceKind = event.type === "user_message" ? isAdmin ? "message" : "note" : event.type === "assistant_message" ? "reply" : event.type.startsWith("tool_") ? "tool" : "note";
    const recordKey = key(event.type, event.id);
    const occurrence = occurrences.get(recordKey) || 0; occurrences.set(recordKey, occurrence + 1);
    const id = nodeId(team.id, "session", agent.id, agent.session_id || "", event.type, event.id, String(occurrence));
    if (sourceTool) {
      const { action, result, detail, unverified } = sourceTool;
      nodes.push({ id, revision: result ? `${id}/result/${key(result.id)}` : id, teamId: team.id,
        laneId: traceLaneId(team.id, agent.id), agentId: agent.id, at: result?.at || event.at,
        kind: "tool", source: "session", eventId: result?.id || event.id, anchorEventId: event.id,
        label: peerToolLabel(sourceTool), detail, action, tool: presentTool(event.name || "agent_tunnel", event.arguments),
        toolReturned: !!result, unverified, ok: unverified ? undefined : result?.ok,
        running: !result && !sourceTool.turnEnded && agent.status === "running" && team.status === "running",
        identity: identities.get(event.id), parentIds: [], parentKinds: {}, y: 0 });
      continue;
    }
    const action = kind === "tool" ? toolAction(event.name, event.arguments) : undefined;
    const node: TraceNode = {
      id, revision: id, teamId: team.id, laneId: traceLaneId(team.id, agent.id), agentId: agent.id,
      at: event.at, kind, source: "session", eventId: event.id, anchorEventId: event.id, parentIds: [], parentKinds: {}, y: 0,
      identity: identities.get(event.id),
      label: event.type === "user_message" ? isAdmin ? compact(event.text || "消息") : "接收执行上下文" : kind === "reply" ? compact(event.text || "模型回复") : kind === "tool" ? toolLabel(event, event.ok) : compact(event.text || "运行记录"),
      action, tool: kind === "tool" ? presentTool(event.name, event.arguments) : undefined, toolReturned: event.type === "tool_result",
      detail: event.text || event.name || "", arguments: event.arguments, result: event.content, ok: event.ok,
      running: event.type === "tool_call" && agent.status === "running" && ["planning", "running", "cancelling"].includes(team.status),
    };
    nodes.push(node);
    if (raw.type === "skill_loaded" && node.tool) node.label = node.tool.label;
    if (action) node.label = actionLabels[action];
    if (event.type === "tool_call" && event.call_id) pending.set(event.call_id, node);
  }
  return nodes;
}

function teamNode(team: Team, event: Team["events"][number], occurrence: number, agent?: TeamAgent): TraceNode {
  let kind: TraceKind = "note", label = event.message;
  let ok: boolean | undefined;
  let action: CollaborationAction | undefined;
  const channel = event.kind.startsWith("tunnel_") ? team.tunnels?.find((t) => event.message.startsWith(t.id + ": ")) : undefined;
  switch (event.kind) {
    case "budget_changed": case "budget_reached":
      kind = event.kind;
      label = [traceLabels[kind], event.message].filter(Boolean).join(" · ");
      break;
    case "created": kind = "start"; label = "工作区已创建"; break;
    case "started": kind = "start"; label = "开始执行"; break;
    case "admin_started": kind = "start"; label = "ARIS · 正在处理"; break;
    case "admin_replanned": action = event.kind; label = `重新规划 · ${event.message}`; break;
    case "delivery_reused": kind = event.kind; action = event.kind; break;
    case "admin_answered": kind = "complete"; label = "ARIS · 已回复"; break;
    case "admin_delegated": kind = "merge"; action = "dispatch"; label = "ARIS · 已安排协作"; break;
    case "admin_continued": kind = "note"; label = "ARIS · 原会话自动续办"; break;
    case "worker_continued": kind = "note"; label = `${agent?.name || "智能体"} · 原泳道自动续办`; break;
    case "admin_failed": kind = "error"; label = "ARIS · 未完成"; break;
    case "admin_cancelled": kind = "cancelled"; label = "ARIS · 已停止"; break;
    case "admin_stopped": kind = "note"; label = "ARIS · 处理已停止"; break;
    case "subagent_created": kind = "note"; action = "create"; label = `已创建 · ${agent?.name || event.message}`; break;
    case "agent_started": kind = "start"; label = agent ? `${agent.name} · 开始` : event.message; break;
    case "agent_finished":
      kind = /:\s*failed$/.test(event.message) ? "error" : /:\s*cancelled$/.test(event.message) ? "cancelled" : /:\s*completed$/.test(event.message) ? "complete" : "note";
      label = `${agent?.name || "智能体"} · ${kind === "complete" ? "完成" : kind === "error" ? "失败" : kind === "cancelled" ? "停止" : "结束"}`;
      break;
    case "tool": kind = "tool"; break;
    case "tool_finished": kind = "tool"; ok = /:\s*completed$/.test(event.message) ? true : /:\s*failed$/.test(event.message) ? false : undefined; label = event.message.replace(/:\s*completed$/, " · 返回").replace(/:\s*failed$/, " · 失败"); break;
    case "approval_needed": kind = "wait"; label = "等待确认"; break;
    case "user_message": case "message_queued": kind = "message"; label = compact(event.message); break;
    case "messages_applied": kind = "message"; label = "已接收补充要求"; break;
    case "model_changed": kind = "model"; label = compact(event.message); break;
    case "checkpoint": kind = "checkpoint"; label = checkpointLabel(event.message); break;
    case "tunnel_resumed": kind = "start"; action = "resume"; label = "继续处理协作请求"; break;
    case "cowork_turn_started": kind = "start"; action = event.kind; label = actionLabels[action]; break;
    case "cowork_turn_finished": kind = "note"; action = event.kind; label = actionLabels[action]; break;
    case "consultation_preserved":
    case "dependency_refresh":
    case "final_review": kind = "note"; action = event.kind; label = actionLabels[action]; break;
    case "tunnel_followup_ended": action = "end_followup"; label = "协作跟进已结束"; break;
    case "tunnel_opened": case "tunnel_closed": case "tunnel_decision": case "tunnel_message": {
      kind = "tunnel";
      action = ({ tunnel_opened: "open", tunnel_closed: "close", tunnel_decision: "accept", tunnel_message: "message" } as const)[event.kind];
      label = channel ? `${actionLabels[action]} · ${channel.topic}` : actionLabels[action];
      break;
    }
    case "agent_error": case "error": case "interrupted": kind = "error"; label = compact(event.message); break;
    case "cancelled": case "cancelling": kind = "cancelled"; label = event.kind === "cancelled" ? "执行已停止" : "正在停止"; break;
    case "finished": kind = event.message === "All agents completed" ? "complete" : "error"; label = kind === "complete" ? "流程完成" : "流程未完成"; break;
    case "restored": kind = "checkpoint"; label = "已恢复登记文件"; break;
    case "handoff": kind = "merge"; action = "handoff"; label = compact(event.message); break;
  }
  const id = nodeId(team.id, "team", event.at, event.kind, event.agent_id || "", String(occurrence));
  return { id, revision: `${id}/${hash(event.message)}`, teamId: team.id, agentId: event.agent_id || undefined,
    at: event.at, kind, action, tool: kind === "tool" ? presentTool(event.message.replace(/:\s*(completed|failed)$/, "")) : undefined,
    toolReturned: event.kind === "tool_finished", tunnelId: channel?.id, label: compact(label), detail: event.message, source: "team", teamEventKind: event.kind, ok, parentIds: [], parentKinds: {}, y: 0 };
}

const byTime = (a: TraceNode, b: TraceNode) => compareAt(a.at, b.at) || (a.tunnelOrder ?? -1) - (b.tunnelOrder ?? -1);
const gap = (node: TraceNode) => node.kind === "tool" ? 28 : 43;

function arrangeRoleLanes(lanes: TraceLane[]) {
  const byAgent = new Map(lanes.map((lane) => [lane.agent.id, lane]));
  const latest = new Map<string, TraceNode>();
  const deliveries = new Map<string, TraceNode>();
  const sent = new Map<string, TraceNode>();
  const consumed = new Map<string, Map<string, string>>();
  const lastStart = new Map<string, TraceNode>();
  let dispatch: TraceNode | undefined;
  const link = (node: TraceNode, parent: TraceNode | undefined, kind: TraceEdgeKind) => {
    if (!parent || parent.id === node.id || compareAt(parent.at, node.at) > 0 || node.parentIds.includes(parent.id)) return;
    node.parentIds.push(parent.id); node.parentKinds[parent.id] = kind;
    node.y = Math.max(node.y, parent.y + gap(node));
  };
  for (const node of lanes.flatMap((lane) => lane.nodes).sort(byTime)) {
    const lane = byAgent.get(node.agentId!);
    if (!lane) continue;
    const previous = latest.get(lane.agent.id);
    node.y = 24;
    link(node, previous, node.recovery ? "recovery" : "sequence");
    if (node.sentNodeId) link(node, sent.get(node.sentNodeId), node.kind === "delivery_reused" ? "reuse" : node.source === "peer" ? "source" : "tunnel");
    else if (node.source === "tunnel" || node.source === "peer") sent.set(node.id, node);
    // A recovery marker describes the approved plan. Dependencies are only
    // consumed when a worker actually starts, which can be much later.
    const starting = node.teamEventKind === "agent_started" || (!previous && !node.recovery && node.source !== "tunnel" && node.source !== "peer" && !node.handoffFrom && node.teamEventKind !== "subagent_created");
    if (starting && lane.kind !== "admin") {
      const priorInputs = consumed.get(lane.agent.id) || new Map<string, string>();
      let newInputs = 0;
      for (const dependency of lane.agent.depends_on) {
        const delivery = deliveries.get(dependency);
        if (delivery && priorInputs.get(dependency) !== delivery.id) {
          priorInputs.set(dependency, delivery.id);
          if (node.reusedInputs?.has(dependency)) continue; // The receipt below supplies the precise historical edge.
          link(node, delivery, "dependency"); newInputs++;
        }
      }
      consumed.set(lane.agent.id, priorInputs);
      if (node.teamEventKind === "agent_started" && newInputs > 1) node.kind = "merge";
      // A later direct continuation is not a fresh dispatch from an old admin turn.
      const priorStart = lastStart.get(lane.agent.id);
      if (!lane.agent.depends_on.length && dispatch && (!priorStart || compareAt(priorStart.at, dispatch.at) < 0)) link(node, dispatch, "dispatch");
      lastStart.set(lane.agent.id, node);
    }
    if (node.handoffFrom) {
      const source = latest.get(node.handoffFrom);
      link(node, source, "handoff");
      const delivered = deliveries.get(node.handoffFrom);
      if (source && delivered?.id === source.id && lane.agent.depends_on.includes(node.handoffFrom)) {
        const inputs = consumed.get(lane.agent.id) || new Map<string, string>();
        inputs.set(node.handoffFrom, source.id); consumed.set(lane.agent.id, inputs);
      }
      lastStart.set(lane.agent.id, node);
    }
    if (node.teamEventKind === "admin_delegated") dispatch = node;
    latest.set(lane.agent.id, node);
    if (node.kind === "reply" || node.kind === "artifact" || (node.teamEventKind === "agent_finished" && node.kind === "complete")) deliveries.set(lane.agent.id, node);
  }
  for (const lane of lanes) {
    lane.nodes.sort(byTime);
    lane.height = lane.nodes.reduce((height, node) => Math.max(height, node.y + 72), 280);
  }
}

function sourceNodes(team: Team, activity: PeerActivity, roles: Map<string, TraceLane>, index: number) {
  if (activity.review) return; // The tunnel itself owns both ends and the exact message link.
  const reader = roles.get(activity.reader), owner = roles.get(activity.source.owner_id);
  if (!reader || !owner) return;
  const read = activity.action === "read_source";
  const [from, to] = read ? [owner, reader] : [reader, owner];
  const id = nodeId(team.id, "peer", activity.event.at, activity.reader, activity.turn, activity.source.source_id, String(index));
  const base = { teamId: team.id, at: activity.event.at, kind: "peer_source" as const, source: "peer" as const, y: 0,
    action: activity.action, detail: [peerTitle(activity, team), sourceText(activity.source), !read && missingReview].filter(Boolean).join("\n") };
  from.nodes.push({ ...base, id, revision: id, laneId: from.id, agentId: from.agent.id, tunnelOrder: 2 * index,
    label: read ? `被 ${to.label} 查阅` : `交叉审阅 → ${to.label}`, parentIds: [], parentKinds: {} });
  to.nodes.push({ ...base, id: id + "/to", revision: id + "/to", laneId: to.id, agentId: to.agent.id, sentNodeId: id,
    tunnelOrder: 2 * index + 1, label: read ? `查阅 ${from.label} 的来源` : `交叉审阅 ← ${from.label}`, parentIds: [], parentKinds: {} });
}

function reuseNodes(team: Team, reuse: ReusedDelivery, at: string, index: number, roles: Map<string, TraceLane>) {
  const target = roles.get(reuse.recipient.id);
  if (!target) return;
  for (const source of reuse.sources) {
    const owner = source.author && roles.get(source.author.id);
    const id = nodeId(team.id, "reuse", reuse.recipient.id, reuse.turn, source.id, source.turn);
    const author = source.author?.name || missingAuthor;
    const reusedLabel = reusedFiles(source);
    const base = { kind: "delivery_reused" as const, action: "delivery_reused" as const, source: "peer" as const,
      at, teamId: team.id, y: 0, reusedLabel, detail: `${author} → ${reuse.recipient.name}\n${reusedLabel}\n上轮交付 · ${source.turn}\n本轮接收 · ${reuse.turn}` };
    if (owner) owner.nodes.push({ ...base, id, revision: id, laneId: owner.id, agentId: owner.agent.id, tunnelOrder: 2 * index,
      label: `沿用交付 → ${reuse.recipient.name}`, parentIds: [], parentKinds: {} });
    target.nodes.push({ ...base, id: id + "/to", revision: id + "/to", laneId: target.id, agentId: target.agent.id,
      sentNodeId: owner && id, reusedFrom: owner?.agent.id, tunnelOrder: 2 * index + 1,
      label: owner ? `沿用交付 ← ${author}` : `沿用交付 · ${missingAuthor}`, parentIds: [], parentKinds: {} });
  }
}

export function projectWorkspaceTrace(teams: Team[], profiles: ModelProfile[] = [], activeTeamId?: string, sessions: Record<string, SessionResult> = {}): WorkspaceTrace {
  const lanes: TraceLane[] = [];
  const teamEvents = new Map<string, TraceNode[]>();
  for (const team of teams) {
    const sources = peerActivities(team);
    const drafts = draftPresentation(team);
    const admin = adminAgent(team);
    const agents = conversationAgents(team).map((agent) => {
      const original = team.agents.find((value) => value.id === agent.id);
      return original ? { ...agent, name: original.name } : agent;
    });
    const roles = new Map<string, TraceLane>();
    const records: TraceNode[] = [];
    teamEvents.set(team.id, records);
    const toolCoverage = new Map<string, string>();
    for (const [roleIndex, agent] of agents.entries()) {
      const id = traceLaneId(team.id, agent.id);
      const profile = profiles.find((value) => value.id === agent.profile_id);
      const kind = agent.session_id && agent.session_id === team.admin?.session_id ? "admin" : "agent";
      const colorIndex = hash(team.id) + roleIndex;
      const lane: TraceLane = { id, kind, agent, label: agent.name, team, color: LANE_COLORS[colorIndex % LANE_COLORS.length],
        model: kind === "admin" ? team.admin!.model_id || profile?.model || agent.profile_id : profile?.model || profile?.name || agent.profile_id,
        nodes: [], width: 124, height: 280 };
      roles.set(agent.id, lane); lanes.push(lane);
      const snapshot = team.id === activeTeamId ? sessions[agent.id] : undefined;
      if (snapshot && agent.session_id && snapshot.session.id === agent.session_id) {
        lane.nodes = sessionNodes(team, agent, snapshot.session.events, profiles, sources, drafts);
        if (snapshot.session.events.some((event) => event.type === "tool_call" || event.type === "tool_result")) {
          toolCoverage.set(agent.id, snapshot.session.events.reduce((at, event) => event.type !== "model_receipt" && event.type !== "memory_update" && compareAt(event.at, at) > 0 ? event.at : at, ""));
        }
      }
    }
    const occurrences = new Map<string, number>();
    let batch = 0;
    let waiting: Map<string, string> | undefined;
    const starts = new Map<string, TraceNode>();
    const revisions = revisionDispatches(team);
    const fixes = reviewFixDispatches(team);
    for (const { index, event, reuse, recovery, offer, reservation, draft, followup, branch } of teamEventRows(team, drafts)) {
      if (revisions.mirrors.has(index) || fixes.mirrors.has(index)) continue;
      if (branch) {
        const lane = event.agent_id && roles.get(event.agent_id);
        if (!lane) continue;
        const id = nodeId(team.id, event.kind, branch.anchor);
        lane.nodes.push({ id, revision: id, teamId: team.id, at: event.at, source: "team",
          agentId: lane.agent.id, laneId: lane.id, teamEventKind: event.kind, action: branch.action,
          kind: branch.done ? "note" : "message", label: compact(branch.label), detail: branch.detail,
          anchorEventId: branch.anchor, ok: branch.done || undefined, parentIds: [], parentKinds: {}, y: 0 });
        continue;
      }
      if (followup) {
        const lane = roles.get(followup.author.id);
        if (!lane) continue;
        const ended = followup.action === "author_done" || followup.action === "author_stopped";
        const id = nodeId(team.id, event.kind, followup.messageId);
        lane.nodes.push({ id, revision: id, teamId: team.id, at: event.at, source: "team",
          agentId: lane.agent.id, laneId: lane.id, teamEventKind: event.kind, action: followup.action,
          kind: ended ? "note" : "message", label: followup.title, detail: followup.detail,
          anchorEventId: followup.messageId + (ended ? "/result" : ""), ok: ended ? !followup.failed : undefined,
          tunnelId: followup.review.tunnelId, tunnelMessageId: followup.review.messageId,
          parentIds: [], parentKinds: {}, y: 0 });
        continue;
      }
      if (event.kind === "edition_revision" || event.kind === "review_followup") {
        const plan = (event.kind === "review_followup" ? fixes : revisions).plans.get(event.message);
        const lane = plan && roles.get(plan.author.id);
        if (plan && lane) {
          const id = nodeId(team.id, event.kind, event.message);
          lane.nodes.push({ id, revision: id, teamId: team.id, at: event.at, kind: "message", source: "team",
            agentId: lane.agent.id, laneId: lane.id, teamEventKind: event.kind,
            ...("review_id" in plan
              ? { action: "review_followup" as const, label: fixLabel(plan), detail: fixDetail(plan), anchorEventId: event.message }
              : { action: "dispatch" as const, label: revisionLabel(plan), detail: revisionDetail(plan) }),
            parentIds: [], parentKinds: {}, y: 0 });
        }
        // The opaque request ID is never a second message. Unverified
        // instructions keep their original user_message representation.
        continue;
      }
      if (isDraftEvent(event)) {
        if (draft?.action === "review_draft") continue; // The verified notice provides both endpoints.
        const id = nodeId(team.id, "proposal", String(index), event.at);
        const from = draft && roles.get(draft.target.author_id);
        const to = draft && roles.get(draft.row.actorId);
        if (draft && from && to) {
          const base = { teamId: team.id, at: event.at, kind: "peer_source" as const, source: "peer" as const,
            action: draft.action, detail: draft.detail, y: 0 };
          from.nodes.push({ ...base, id, revision: id, laneId: from.id, agentId: from.agent.id, tunnelOrder: 2 * index,
            label: `${draft.label} → ${to.label} 查阅`, parentIds: [], parentKinds: {} });
          to.nodes.push({ ...base, id: id + "/to", revision: id + "/to", laneId: to.id, agentId: to.agent.id, sentNodeId: id,
            label: `查阅 ${from.label} 的${draft.label}`, tunnelOrder: 2 * index + 1, parentIds: [], parentKinds: {} });
        } else {
          records.push({ id, revision: id, teamId: team.id, at: event.at, kind: "peer_source", source: "team",
            label: event.message, detail: event.message, parentIds: [], parentKinds: {}, y: 0 });
        }
        continue;
      }
      if (event.kind === "capacity_offer" || event.kind === "capacity_reserved") {
        const capacity = offer ?? reservation;
        const lane = capacity?.actor ? roles.get(capacity.actor) : undefined;
        const id = nodeId(team.id, event.kind === "capacity_offer" ? "capacity" : "reservation",
          capacity?.actor || "", offer?.turn || String(index));
        // The same opportunity can later gain an invitation, an acceptance
        // and an outcome. Only the original offer starts a lane animation.
        const node: TraceNode = { id, revision: id, teamId: team.id, at: event.at, offer, reservation,
          agentId: lane?.agent.id, laneId: lane?.id, source: "team", kind: event.kind, action: event.kind,
          teamEventKind: event.kind, label: event.message, detail: capacity?.detail ?? event.message,
          parentIds: [], parentKinds: {}, y: 0 };
        if (lane) lane.nodes.push(node);
        else records.push(node);
        continue;
      }
      if (event.kind === "recovery_started") {
        const lane = recovery && roles.get(recovery.lane.agent_id);
        // Status, turns and elapsed time change in place. Only the original
        // approval creates a node and emits a new flight.
        const id = recovery
          ? nodeId(team.id, "recovery", recovery.run.id, recovery.lane.agent_id, recovery.lane.session_id)
          : nodeId(team.id, "recovery-missing", String(index));
        const record = recovery?.lane;
        const start = record?.started_at && Date.parse(record.started_at);
        const end = record?.ended_at && Date.parse(record.ended_at);
        const durationMs = typeof start === "number" && typeof end === "number" && end >= start ? end - start : undefined;
        const node: TraceNode = {
          id, revision: id, teamId: team.id, laneId: lane?.id, agentId: lane?.agent.id, recovery,
          at: event.at, kind: "recovery", source: "team", teamEventKind: event.kind, label: event.message,
          detail: record ? [record.name, record.from_profile === record.to_profile ? "沿用原档案" : "已更换档案",
            record.turns.length ? record.turns.length + " 轮执行" : "暂无执行轮次"].join(" · ") : event.message,
          durationMs, parentIds: [], parentKinds: {}, y: 0,
        };
        if (lane) lane.nodes.push(node);
        else records.push(node);
        continue;
      }
      if (reuse) {
        const start = starts.get(reuse.recipient.id);
        if (start) start.reusedInputs = new Set(reuse.sources.map(row => row.id));
        reuseNodes(team, reuse, event.at, index, roles);
        continue;
      }
      if (isSourceEvent(event)) {
        const activity = sources.get(event);
        if (activity) sourceNodes(team, activity, roles, index);
        else {
          const id = nodeId(team.id, "peer", event.at, String(index));
          records.push({ id, revision: id, teamId: team.id, at: event.at, kind: "peer_source", source: "team",
            label: missingSource, detail: missingSource, action: event.kind === "peer_source_read" ? "read_source" : "review_source",
            parentIds: [], parentKinds: {}, y: 0 });
        }
        continue;
      }
      const recordKey = key(event.at, event.kind, event.agent_id || "");
      const occurrence = occurrences.get(recordKey) || 0; occurrences.set(recordKey, occurrence + 1);
      if (event.kind === "dispatch_wave") {
        const wave = dispatchWave(team, event.message, ++batch);
        const id = nodeId(team.id, "team", event.at, event.kind, String(batch));
        records.push({ id, revision: `${id}/${hash(event.message)}`, teamId: team.id, at: event.at, kind: event.kind,
          teamEventKind: event.kind, label: wave.label, detail: wave.detail, source: "team", action: "dispatch",
          parentIds: [], parentKinds: {}, y: 0 });
        waiting = wave.waiting;
        continue;
      }
      if (["started", "admin_started", "finished", "cancelled", "interrupted", "budget_reached"].includes(event.kind)) waiting = undefined;
      if (event.agent_id && event.kind === "agent_started") waiting?.delete(event.agent_id);
      const node = teamNode(team, event, occurrence, roles.get(event.agent_id || "")?.agent);
      if (event.kind === "started" || event.kind === "admin_started") starts.clear();
      if (event.kind === "agent_started" && event.agent_id) starts.set(event.agent_id, node);
      if (event.kind === "agent_finished" && event.agent_id) starts.delete(event.agent_id);
      // Only an explicit role ID or an explicit admin event has a role owner.
      const owner = event.agent_id || (event.kind.startsWith("admin_") ? admin?.id : undefined);
      const lane = owner ? roles.get(owner) : undefined;
      const coveredThrough = owner ? toolCoverage.get(owner) : undefined;
      const coveredSummary = ["tool", "tool_finished"].includes(event.kind) && coveredThrough && compareAt(event.at, coveredThrough) <= 0;
      const durableHandoff = event.kind === "handoff" && team.handoffs.some((handoff) => handoff.to === event.agent_id && event.message === `${handoff.from} → ${handoff.to}: ${handoff.instruction}`);
      const tunnelSummary = node.tunnelId && ["tunnel_message", "tunnel_decision"].includes(event.kind);
      if (!lane || coveredSummary || durableHandoff || tunnelSummary) {
        // Detailed tool records cover an older prefix of this role's session.
        // Preserve its summaries in the record drawer, without guessing call IDs.
        records.push(node);
      } else {
        node.agentId = lane.agent.id; node.laneId = lane.id; lane.nodes.push(node);
      }
    }
    for (const channel of team.tunnels || []) for (const message of channel.messages) {
      const from = roles.get(message.from), to = roles.get(message.to);
      if (!from || !to || from === to || !channel.participants.includes(message.from) || !channel.participants.includes(message.to)) continue;
      const sentId = nodeId(team.id, "tunnel", channel.id, message.id, "send");
      const receivedId = nodeId(team.id, "tunnel", channel.id, message.id, "receive");
      const review = reviewSource(channel, message);
      const draft = drafts.opinion(channel.id, message);
      const action = draft?.action ?? messageAction(message, channel);
      const verb = draft?.label ?? actionLabels[action];
      const base = { teamId: team.id, tunnelId: !draft && taggedOpinion(message) ? undefined : channel.id,
        tunnelMessageId: draft || review || action === "idle_invite" ? message.id : undefined,
        at: message.at, kind: "tunnel" as const, action, source: "tunnel" as const,
        detail: draft?.detail ?? (review ? `${message.text}\n${sourceText(review.source)}` : message.text), y: 0 };
      from.nodes.push({ ...base, id: sentId, revision: sentId, laneId: from.id, agentId: from.agent.id, tunnelOrder: 2 * message.seq,
        label: `${verb} → ${to.label}`, parentIds: [], parentKinds: {} });
      to.nodes.push({ ...base, id: receivedId, revision: receivedId, laneId: to.id, agentId: to.agent.id, tunnelOrder: 2 * message.seq + 1,
        sentNodeId: sentId, label: `${verb} ← ${from.label}`, parentIds: [], parentKinds: {} });
    }
    for (const handoff of team.handoffs) {
      const id = nodeId(team.id, "handoff", handoff.id);
      const from = roles.get(handoff.from)?.agent.name || handoff.from;
      const to = roles.get(handoff.to)?.agent.name || handoff.to;
      const node: TraceNode = { id, revision: id, teamId: team.id, agentId: handoff.to, at: handoff.at, kind: "merge", action: "handoff", source: "handoff",
        label: `交接 · ${from} → ${to}`, detail: `${handoff.instruction}\n\n来源交付：\n${handoff.summary}`, handoffFrom: handoff.from,
        parentIds: [], parentKinds: {}, y: 0 };
      const target = roles.get(handoff.to);
      if (target) { node.laneId = target.id; target.nodes.push(node); } else records.push(node);
    }
    for (const checkpoint of team.checkpoints) {
      const id = nodeId(team.id, "checkpoint", checkpoint.id);
      // capture() persists a timestamped checkpoint then its summary. Match each
      // nearby summary once, never merge distinct checkpoints by label alone.
      const summary = records.filter((node) => node.teamEventKind === "checkpoint" && node.detail === checkpoint.label &&
        compareAt(node.at, checkpoint.at) >= 0 && time(node.at) - time(checkpoint.at) < 1000).sort(byTime)[0];
      if (summary) records.splice(records.indexOf(summary), 1);
      const original = summary && team.events.find((event) => event.kind === "checkpoint" && event.at === summary.at && event.message === checkpoint.label);
      records.push({ id, revision: id, teamId: team.id, at: checkpoint.at, kind: "checkpoint", source: "checkpoint", checkpointId: checkpoint.id, files: checkpoint.files, summaryEvent: original,
        label: checkpointLabel(checkpoint.label), detail: checkpoint.files.map((file) => `${file.path} · ${file.exists ? `${file.size} bytes` : "未创建"}`).join("\n"),
        parentIds: [], parentKinds: {}, y: 0 });
    }
    if (team.status === "running" && !team.archived && waiting) {
      for (const lane of roles.values()) if (lane.kind === "agent" && lane.agent.status === "pending") {
        lane.waitingReason = waiting.get(lane.agent.id);
      }
    }
    arrangeRoleLanes([...roles.values()]);
    records.sort(byTime);
  }
  return { lanes, teamEvents };
}

const historyScopes = new WeakMap<Map<string, TraceHistory>, { baseline: number }>();
/** Observe all lanes when possible. A filtered-out lane returning to view gets
 * a fresh baseline; a genuinely new role can emit records after the first frame. */
export function newTraceNodes(lanes: TraceLane[], previous: Map<string, TraceHistory>): TraceNode[] {
  const added: TraceNode[] = [];
  const scope = historyScopes.get(previous);
  const visibleIds = new Set(lanes.map((lane) => lane.id));
  for (const [id, before] of previous) if (!visibleIds.has(id)) before.present = false;
  let newestInView = 0;
  for (const lane of lanes) {
    const before = previous.get(lane.id);
    const reappearing = before?.present === false;
    let baseline = before?.baseline ?? before?.latest ?? scope?.baseline;
    const revisions = before?.revisions || new Set<string>();
    let latest = 0;
    for (const node of lane.nodes) {
      const timestamp = time(node.at);
      latest = Math.max(latest, timestamp);
      if (scope && !reappearing && baseline !== undefined && timestamp > baseline && node.agentId && !revisions.has(node.revision)) added.push(node);
      revisions.add(node.revision);
    }
    if (reappearing) baseline = Math.max(latest, before?.baseline || 0);
    newestInView = Math.max(newestInView, latest);
    previous.set(lane.id, { revisions, latest: Math.max(latest, before?.latest || 0), baseline, present: true });
  }
  if (!scope) {
    const baseline = newestInView || Date.now();
    historyScopes.set(previous, { baseline });
    for (const lane of lanes) previous.get(lane.id)!.baseline ??= baseline;
  }
  return added;
}
