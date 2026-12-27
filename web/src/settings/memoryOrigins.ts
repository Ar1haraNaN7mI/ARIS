import { rpc } from "../api";
import type { Destination } from "../ProjectSidebar";
import type { ModelChoice } from "../teamTypes";
import type { Entry } from "./ProjectMemory";

export type Actor = {
  kind: "user" | "agent" | "unknown";
  via: "panel" | "cli" | "chat" | "team" | "legacy";
  session_id?: string;
  turn_id?: string;
  session_name?: string;
  team_id?: string;
  team_name?: string;
  agent_id?: string;
  agent_name?: string;
  model?: string;
  assignment?: ModelChoice | null;
  evidence?: {
    kind: "decision" | "cowork_result";
    tunnel_id: string; message_id: string; related_id: string;
    topic: string; from_name: string; to_name: string; at: string;
  };
};
export type ProposalVersion = Pick<Entry, "title" | "content" | "updated_at"> & { version: number; actor: Actor };
export type MergedProposal = {
  id: string; name: string; base_version: number; version: number; creator: Actor; author: Actor;
  adjusted: boolean; versions?: ProposalVersion[];
};
export type Revision = {
  entry: Entry;
  version: number;
  action: "created" | "edited" | "confirmed" | "rollback" | "deleted" | "legacy";
  actor: Actor;
  restored_from?: number;
  proposal?: MergedProposal;
  proposals?: MergedProposal[];
};

// The original single-proposal receipt and a joint merge carry the same
// author/draft information. Never pick a representative author for a merge.
export function proposalSources(row: Revision): MergedProposal[] {
  if (row.proposals?.length) return row.proposals;
  return row.proposal ? [row.proposal] : [];
}

const channels = { panel: "项目记忆面板", cli: "命令行", chat: "独立聊天", team: "协作会话", legacy: "旧版" };

export function byline(actor: Actor) {
  if (actor.via === "legacy") return "旧版未记录创建会话和智能体";
  const agent = actor.agent_name || actor.agent_id;
  const who = actor.kind === "user" ? "用户" : actor.kind === "agent" ? agent || "智能体" : "来源未知";
  const where = actor.team_name || actor.team_id || actor.session_name || actor.session_id;
  if (actor.evidence) {
    const action = actor.kind === "user" ? "用户保存" : actor.kind === "agent" ? "智能体引用" : "来源未知";
    const kind = actor.evidence.kind === "decision" ? "双方确认的决定" : "协作交付";
    return [action, actor.kind === "agent" && agent, kind, actor.evidence.topic, where, actor.model].filter(Boolean).join(" · ");
  }
  return [who, channels[actor.via], where, actor.kind === "user" && agent ? "发给 " + agent : "", actor.model]
    .filter(Boolean).join(" · ");
}

export function sourceTarget(actor: Actor, revision?: Revision, proposal = revision?.proposal): Destination | undefined {
  if (actor.evidence) {
    if (!actor.team_id) return;
    const evidence = actor.evidence;
    return { kind: "team", id: actor.team_id, origin: {
      session: actor.session_id, agent: actor.agent_id, evidence: evidence.kind,
      tunnel: evidence.tunnel_id, message: evidence.message_id, related: evidence.related_id,
    } };
  }
  // Navigate with stable identifiers only. A rollback points to its original
  // writing revision, while a merged proposal points to the exact submitted draft.
  const write = actor.kind === "agent" && actor.turn_id && actor.session_id && revision &&
    (revision.action === "created" || revision.action === "edited") ? {
      turn: actor.turn_id, id: revision.entry.id, updatedAt: revision.entry.updated_at,
      ...(proposal && { proposal: { id: proposal.id, version: proposal.version } }),
    } : undefined;
  const origin = { session: actor.session_id, ...(write && { write }) };
  if (actor.via === "team" && actor.team_id) {
    return { kind: "team", id: actor.team_id, origin: { ...origin, agent: actor.agent_id } };
  }
  if (actor.via === "chat" && actor.session_id) {
    return { kind: "chat", id: actor.session_id, origin };
  }
}

// A worker session is listed under its team, not as an independent chat.
// Recheck the directory on each explicit open or refresh, before reading it.
export async function checkMemorySource(token: string, workspace: string, target: Destination, signal: AbortSignal) {
  const { conversations } = await rpc<{ conversations: (Destination & { archived?: boolean })[] }>(
    token, "projects/history", { path: workspace, all: true }, signal);
  if (signal.aborted) return;
  const source = conversations.find(item => item.kind === target.kind && item.id === target.id);
  if (!source) throw new Error("当前项目中找不到来源会话，可能已移除。");
  if (source.archived) throw new Error("来源会话已归档，请先在项目侧栏恢复会话。");
}

export type WritingSource = {
  target: { kind: Destination["kind"]; id: string }; agentId?: string; model?: string; proposal?: boolean;
  // Only old entries (undefined) may fall back to the original team. An
  // inconsistent snapshot (null) must not silently adopt a newer binding.
  assignment?: ModelChoice | null;
};

function writeAssignment(actor: Actor): ModelChoice | null | undefined {
  if (actor.assignment == null) return;
  const { profile_id, model, category, mode, reason, requires_vision, history, quality, collaboration, key_fit, route_load } = actor.assignment;
  if (actor.via !== "team" || model !== actor.model ||
      ![actor.team_id, actor.agent_id, profile_id, model].every(id => typeof id === "string" && id.trim()) ||
      model.includes("://") || profile_id.includes("://")) return null;
  // Keep the memory record separate from live pricing, account and route data.
  const partner = collaboration?.efficiency
    ? { ...collaboration, efficiency: { ...collaboration.efficiency, median_cost_microusd: undefined } }
    : collaboration;
  return { profile_id, model, category, mode, reason, requires_vision, history, quality, collaboration: partner, key_fit, route_load };
}

export function writingTurn({ actor: owner, action, proposal }: Revision) {
  if (action !== "created" && action !== "edited") return;
  return authorTurn(proposal?.author ?? owner, !!proposal);
}

export function authorTurn(actor: Actor, proposal: boolean) {
  if (actor.kind !== "agent" ||
    (actor.via !== "team" && actor.via !== "chat") ||
    typeof actor.session_id !== "string" || !actor.session_id.trim() ||
    typeof actor.turn_id !== "string" || !actor.turn_id.trim()) return;
  const target = sourceTarget(actor);
  if (!target?.id) return;
  return { sessionId: actor.session_id, turnId: actor.turn_id,
    writing: { target: { kind: target.kind, id: target.id }, agentId: actor.agent_id, model: actor.model,
      assignment: writeAssignment(actor), proposal } };
}

// Follow only earlier revisions of this note. The rollback itself belongs
// to the user, while its verbatim text may originate in an agent exchange.
export function contentOrigin(row: Revision, earlier: Revision[] | Map<number, Revision>) {
  if (row.action !== "rollback") return row;
  const byVersion = earlier instanceof Map ? earlier : new Map(earlier.map(item => [item.version, item]));
  let source = row;
  while (source.action === "rollback" && source.restored_from && source.restored_from < source.version) {
    const target = byVersion.get(source.restored_from);
    if (!target || target.action === "deleted" || target.entry.id !== row.entry.id ||
      target.entry.content !== row.entry.content || target.entry.title !== row.entry.title) break;
    source = target;
  }
  return source;
}

function actorKeywords(actor: Actor) {
  return [byline(actor), actor.session_id, actor.session_name, actor.agent_id, actor.agent_name,
    actor.team_id, actor.team_name, actor.evidence?.from_name, actor.evidence?.to_name,
    actor.evidence?.tunnel_id, actor.evidence?.message_id, actor.evidence?.related_id];
}

export function filterRevisions(rows: Revision[], term: string) {
  const records = new Map<string, Map<number, Revision>>();
  for (const row of rows) {
    let note = records.get(row.entry.id);
    if (!note) records.set(row.entry.id, note = new Map());
    note.set(row.version, row);
  }
  return rows.filter(row => {
    const source = contentOrigin(row, records.get(row.entry.id)!);
    const fields = [row.entry.title, row.entry.content, ...actorKeywords(row.actor)];
    const matches = (value?: string) => value?.toLocaleLowerCase().includes(term);
    return fields.some(matches) || proposalSources(source).some(proposal =>
      [proposal.name, proposal.id, ...actorKeywords(proposal.author), ...actorKeywords(proposal.creator)].some(matches) ||
      proposal.versions?.some(version => actorKeywords(version.actor).some(matches)));
  });
}
