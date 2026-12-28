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
export type ProposalVersion = Pick<Entry, "title" | "content" | "updated_at"> & {
  version: number; actor: Actor; branch?: string;
};

// Only pending, single-author team drafts can be shared through the agent tool.
// Missing older submissions cannot prove that all edits belonged to the author.
export function canInviteReviewer(versions: ProposalVersion[] | undefined, latest: ProposalVersion | undefined) {
  if (!versions || !latest?.actor || versions[0] !== latest || versions.length !== latest.version) return false;
  const owner = latest.actor;
  return [owner.team_id, owner.agent_id, owner.session_id].every(id => typeof id === "string" && id.trim()) &&
    versions.every((row, i) => row?.version === latest.version - i &&
      row.actor?.kind === "agent" && row.actor.via === "team" && row.actor.team_id === owner.team_id &&
      row.actor.agent_id === owner.agent_id && row.actor.session_id === owner.session_id);
}

export type MergedProposal = {
  id: string; name: string; base_version: number; version: number; creator: Actor; author: Actor;
  adjusted: boolean; versions?: ProposalVersion[]; branch?: string; branch_batch?: string;
};
export type Revision = {
  entry: Entry;
  version: number;
  action: "created" | "edited" | "confirmed" | "rollback" | "deleted" | "legacy";
  actor: Actor;
  restored_from?: number;
  partial_restore?: { from_version: number; base_version: number; title: boolean; parts: number[] };
  milestone?: { id: string; batch: string };
  proposal?: MergedProposal;
  proposals?: MergedProposal[];
};

// A partial restoration is a new user edit with two inputs. It never
// delegates authorship of the entire entry to either source.
export function partialOrigin(row: Revision) {
  const p = row.partial_restore;
  if (!p || row.action !== "edited" || row.actor.kind !== "user" || row.entry.source !== "user" ||
      row.proposal || row.proposals?.length || row.milestone || row.restored_from != null ||
      !Number.isSafeInteger(row.version) || p.base_version !== row.version - 1 ||
      !Number.isSafeInteger(p.from_version) || p.from_version < 1 || p.from_version >= p.base_version ||
      typeof p.title !== "boolean" || !Array.isArray(p.parts) || (!p.title && !p.parts.length) ||
      !p.parts.every((n, i) => Number.isSafeInteger(n) && n > (i ? p.parts[i - 1] : 0))) return;
  return p;
}

// The original single-proposal receipt and a joint merge carry the same
// author/draft information. Never pick a representative author for a merge.
export function proposalSources(row: Revision): MergedProposal[] {
  if (row.proposals?.length) return row.proposals;
  return row.proposal ? [row.proposal] : [];
}

export type BranchBatch = { name: string; batch: string };
export type BranchLink = BranchBatch & { stamps: { id: string; updated_at: string }[]; fromTimeline?: boolean };

// A draft may be merged on its own while assigned to a branch. Only the
// recorded batch identifies an actual multi-note merge, never the name.
export function branchOrigin(row: Revision): BranchBatch | undefined {
  if (row.action !== "edited" || row.actor.kind !== "user") return;
  const sources = proposalSources(row);
  const { branch, branch_batch } = sources[0] ?? {};
  if (typeof branch === "string" && branch.trim() && typeof branch_batch === "string" && branch_batch.trim() &&
    sources.every(p => p.branch === branch && p.branch_batch === branch_batch))
    return { name: branch, batch: branch_batch };
}

export function inBranchBatch(row: Revision, mark: BranchBatch) {
  const origin = branchOrigin(row);
  return origin?.batch === mark.batch && origin.name === mark.name;
}

export function resolveBranch(rows: Revision[], link: BranchLink) {
  const stamps = new Map(link.stamps.map(s => [s.id, s.updated_at]));
  if (!stamps.size || stamps.size !== link.stamps.length) return;
  const group = rows.filter(row => inBranchBatch(row, link));
  if (new Set(group.map(row => row.entry.id)).size !== group.length ||
      (!link.fromTimeline && group.length !== stamps.size)) return;
  const matching = group.filter(({ entry }) => stamps.get(entry.id) === entry.updated_at);
  if (matching.length === stamps.size) return matching[0];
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

type VersionIndex = Map<number, Revision | undefined>;
type ContentTrace = { source: Revision; confirmation?: Revision };

function indexVersion(index: VersionIndex, row: Revision) {
  // An ambiguous version has no trustworthy attribution.
  index.set(row.version, index.has(row.version) ? undefined : row);
}

// Resolve each contiguous run once, oldest first, independent of feed order.
// Missing or ambiguous versions start a new run. Tombstones preserve the
// sequence but can never be chosen as an origin.
function traceVersions(index: VersionIndex, resolved: Map<Revision, ContentTrace>) {
  for (const [first, start] of index) {
    if (!start || !Number.isSafeInteger(first) || first < 1 || (first > 1 && index.get(first - 1))) continue;
    for (let n = first; Number.isSafeInteger(n); n++) {
      const row = index.get(n);
      if (!row) break;
      if (row.action !== "rollback" && row.action !== "confirmed") continue;
      const version = row.action === "confirmed" ? n - 1 : row.restored_from;
      if (!version || !Number.isSafeInteger(version) || version < first || version >= n) continue;
      const target = index.get(version);
      if (!target || target.action === "deleted" || target.entry.id !== row.entry.id ||
        target.entry.content !== row.entry.content || target.entry.title !== row.entry.title) continue;
      if (row.action === "confirmed") {
        // Only an unchanged, immediately preceding agent draft can be confirmed.
        if (row.actor.kind === "user" && row.entry.source === "user" &&
          target.actor.kind === "agent" && target.entry.source === "agent" &&
          (target.action === "created" || target.action === "edited"))
          resolved.set(row, { source: target, confirmation: row });
      } else {
        resolved.set(row, resolved.get(target) ?? { source: target });
      }
    }
  }
}

export function contentTrace(row: Revision, history: Revision[] | ReadonlyMap<number, Revision | undefined>): ContentTrace {
  if (row.action !== "rollback" && row.action !== "confirmed") return { source: row };
  const index: VersionIndex = new Map();
  if (Array.isArray(history)) {
    for (const item of history) if (item.entry.id === row.entry.id) indexVersion(index, item);
  } else {
    for (const [version, item] of history) {
      if (item && item.entry.id === row.entry.id && item.version === version) index.set(version, item);
      else index.set(version, undefined);
    }
  }
  if (index.has(row.version) && !index.get(row.version)) return { source: row };
  // Callers can pass only the earlier versions. Never modify their index.
  index.set(row.version, row);
  const resolved = new Map<Revision, ContentTrace>();
  traceVersions(index, resolved);
  return resolved.get(row) ?? { source: row };
}

export function contentOrigin(row: Revision, history: Revision[] | Map<number, Revision>) {
  return contentTrace(row, history).source;
}

function actorKeywords(actor: Actor) {
  return [byline(actor), actor.session_id, actor.session_name, actor.agent_id, actor.agent_name,
    actor.team_id, actor.team_name, actor.evidence?.from_name, actor.evidence?.to_name,
    actor.evidence?.tunnel_id, actor.evidence?.message_id, actor.evidence?.related_id];
}

// Resolve from the complete scoped history before applying any filters. A
// writer, model or keyword filter can hide intermediate links in a rollback.
export function revisionTraces(rows: Revision[]) {
  const records = new Map<string, VersionIndex>();
  for (const row of rows) {
    let note = records.get(row.entry.id);
    if (!note) records.set(row.entry.id, note = new Map());
    indexVersion(note, row);
  }
  const resolved = new Map<Revision, ContentTrace>();
  for (const index of records.values()) traceVersions(index, resolved);
  return resolved;
}

export function filterRevisions(rows: Revision[], term: string) {
  const resolved = revisionTraces(rows);
  // Repeated restorations share exact title, body and proposal metadata.
  // Keep only this query's boolean matches and return the original feed order.
  const matches = (value?: string) => value?.toLocaleLowerCase().includes(term);
  const found = new Map<Revision, boolean>();
  return rows.filter(row => {
    const trace = resolved.get(row);
    const source = trace?.source ?? row;
    if (!found.has(source)) {
      const fields = [source.entry.title, source.entry.content, ...actorKeywords(source.actor)];
      const partial = partialOrigin(source);
      if (partial) fields.push("局部回滚", "v" + partial.from_version, "v" + partial.base_version);
      found.set(source, fields.some(matches) || proposalSources(source).some(proposal =>
        [proposal.name, proposal.id, proposal.branch, proposal.branch_batch,
          ...actorKeywords(proposal.author), ...actorKeywords(proposal.creator)].some(matches) ||
        proposal.versions?.some(version => matches(version.branch) || actorKeywords(version.actor).some(matches))));
    }
    return found.get(source) ||
      (row.action === "rollback" && row.milestone &&
        ["快照恢复", row.milestone.id, row.milestone.batch].some(value => typeof value === "string" && matches(value))) ||
      (source !== row && actorKeywords(row.actor).some(matches)) ||
      (trace?.confirmation && trace.confirmation !== row && actorKeywords(trace.confirmation.actor).some(matches));
  });
}
