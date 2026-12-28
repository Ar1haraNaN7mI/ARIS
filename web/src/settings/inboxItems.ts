import type { Issue } from "./ProjectMemory";
import { byline, type Actor } from "./memoryOrigins";
import { duplicateTags } from "./teamLabels";
import type { MemoryStamp } from "./queuePlan";
import type { DecisionFilter } from "./reviewDecision";
import type { ResultSource } from "../types";
import { reviewLinks, type ReviewLink, type ReviewState } from "./inboxReviewIndex";

export type Note = { id: string; title: string; version: number; updated_at: string; deleted: boolean };
export type InboxAuthorReview = {
  team_id: string; team_name: string; author_id: string; author_name: string; author_session_id: string;
  reviewer_id: string; reviewer_name: string; tunnel_id: string; message_id: string; dispatch_id: string;
  verdict: "question" | "revise"; status: "interrupted" | "failed" | "cancelled" | "completed" | "pending";
  at: string; updated_at: string; official_updated_at: string; version: number; attempts: number; archived: boolean;
};
export type Candidate = {
  id: string; entry_id: string; name: string; base_version: number; version: number;
  creator: Actor; author: Actor; updated_at: string; conflicts: ("title" | "content")[];
  author_reviews?: InboxAuthorReview[];
};
export const relations = { cited: "明确引用", searched: "主动检索", result: "经项目成果", provided: "仅系统提供", downstream: "连带影响" };
export const changes = {
  memory_updated: "已修改", memory_merged: "已合并", memory_conflict: "内容冲突",
  memory_expired: "可能过期", memory_deleted: "已删除", memory_unavailable: "依据缺失",
  memory_provided: "仅系统提供", downstream: "连带影响",
};
export const statuses = {
  affected: "待更新", review: "建议核对", unverified: "依据待核实", active: "执行中",
  unpublished: "未交付", current: "已是最新版",
};
type Role = { agent_id: string; session_id: string };
type Memory = { id: string; version?: number | null; relation: keyof typeof relations; change: keyof typeof changes; via_results?: ResultSource[] };
export type DeliveryVersion = { note: Note; version: number; relation: Exclude<Memory["relation"], "downstream"> };
export type ReviewedVersion = {
  review: MemoryStamp & { version: number };
  comparison?: { from: number; check_id: string; reviewed_at: string };
  list?: DecisionFilter;
};
export type HistoryTarget = DeliveryVersion | { dispatch: MemoryStamp; wasActive?: boolean } | ReviewedVersion;

export function deliveryVersion(note: Note | undefined, memory: Pick<Memory, "version" | "relation">): DeliveryVersion | undefined {
  const { version, relation } = memory;
  if (!note || !note.id || !note.updated_at || !Number.isSafeInteger(note.version) ||
    !version || !Number.isSafeInteger(version) || version < 1 || version > note.version ||
    (version === note.version && note.deleted) ||
    (relation !== "cited" && relation !== "searched" && relation !== "result" && relation !== "provided")) return;
  return { note, version, relation };
}
type Lane = Role & { name: string; files: string[]; status: keyof typeof statuses; memories: Memory[] };
export type Delivery = {
  team_id: string; name: string; revision: string; archived: boolean; blocked?: string | null;
  plan: Role[]; lanes: Lane[];
};
export type Inbox = {
  workspace: string; generated_at: string; incomplete: boolean; warnings: string[];
  notes: Note[]; proposals: Candidate[]; issues: Issue[]; teams: Delivery[];
};
export const issueNames = { conflict: "内容冲突", expired: "可能过期", duplicate: "疑似重复", merged: "已合并" };
export const filters = { all: "全部", proposals: "备选方案", followups: "审阅跟进", issues: "整理提醒", update: "可更新", review: "只核对", archived: "已归档" };
export type InboxSearch = { filter: keyof typeof filters; query: string; review?: ReviewState };
type Card = { key: string; search: string } & (
  { kind: "proposals"; proposal: Candidate; reviews: ReviewLink[] } |
  { kind: "issues"; issue: Issue } |
  { kind: "review" | "archived" | "update"; team: Delivery }
);

// Follow-ups are a view into the existing proposals. They never add a
// duplicate inbox item or become candidates for a delivery refresh.
export function selectInbox(items: Card[], { query, filter, review }: InboxSearch) {
  const term = query.trim().toLocaleLowerCase();
  const matches: Card[] = [];
  const reviews: ReviewLink[] = [];
  let hasReviews = false;
  for (const item of items) {
    const hit = !term || item.search.toLocaleLowerCase().includes(term);
    if (item.kind !== "proposals") {
      if (hit) matches.push(item);
      continue;
    }
    hasReviews ||= item.reviews.length > 0;
    const rows = hit ? item.reviews : item.reviews.filter(r => r.search.includes(term));
    if (hit || rows.length) matches.push({ ...item, reviews: rows });
    reviews.push(...rows);
  }
  const visible: Card[] = [];
  for (const item of matches) {
    if (filter === "all" || item.kind === filter) visible.push(item);
    if (filter === "followups" && item.kind === "proposals") {
      const rows = review ? item.reviews.filter(r => r.state === review) : item.reviews;
      if (rows.length) visible.push({ ...item, reviews: rows });
    }
  }
  return { matches, reviews, visible, hasReviews };
}

const roleKey = ({ agent_id, session_id }: Role) => JSON.stringify([agent_id, session_id]);
function distinct<T>(rows: T[], key: (item: T) => string) {
  return [...new Map(rows.map(item => [key(item), item])).values()];
}

// A team can cite several changed notes through the same role. Never turn
// that into multiple estimates, or combine plans from different revisions.
export function groupTeams(teams: Delivery[]) {
  const grouped = new Map<string, Delivery>();
  for (const team of teams) {
    const prior = grouped.get(team.team_id);
    if (!prior) {
      grouped.set(team.team_id, { ...team, lanes: [...team.lanes], plan: [...team.plan] });
      continue;
    }
    if (prior.revision !== team.revision || prior.archived !== team.archived) prior.revision = "";
    prior.archived ||= team.archived;
    prior.blocked ||= team.blocked;
    prior.plan.push(...team.plan);
    prior.lanes.push(...team.lanes);
  }
  for (const team of grouped.values()) {
    team.plan = distinct(team.plan, roleKey);
    const lanes = new Map<string, Lane>();
    for (const row of team.lanes) {
      const key = roleKey(row);
      const lane = lanes.get(key);
      if (!lane) lanes.set(key, { ...row, files: [...row.files], memories: [...row.memories] });
      else {
        if (lane.status !== row.status) team.revision = "";
        lane.files = [...new Set([...lane.files, ...row.files])];
        lane.memories.push(...row.memories);
      }
    }
    team.lanes = [...lanes.values()];
    for (const lane of team.lanes) {
      const merged = new Map<string, Memory>();
      for (const m of lane.memories) {
        const key = JSON.stringify([m.id, m.version, m.relation, m.change]);
        const sources = [...(merged.get(key)?.via_results ?? []), ...(m.via_results ?? [])];
        merged.set(key, sources.length ? { ...m, via_results: distinct(sources, source => source.result_id) } : m);
      }
      lane.memories = [...merged.values()];
    }
    const roles = distinct([...team.lanes, ...team.plan], roleKey);
    if (!team.lanes.length || roles.some(role => !role.agent_id || !role.session_id) ||
      new Set(roles.map(role => role.agent_id)).size !== roles.length) team.revision = "";
  }
  return [...grouped.values()];
}

export function canUpdate(team: Delivery) {
  return !!team.revision && !team.archived && !team.blocked && !!team.plan.length &&
    team.lanes.some(lane => lane.status === "affected") && !team.lanes.some(lane => lane.status === "active");
}

export function inboxItems(value: Inbox) {
  const notes = new Map(value.notes.map(note => [note.id, note]));
  const warnings = new Set(value.warnings);
  const items: Card[] = [];
  function noteTitle(id: string) {
    const note = notes.get(id);
    if (!note) warnings.add("部分记忆已缺失，只显示留存的关联记录。");
    return note?.title ?? "";
  }
  const proposals = distinct(value.proposals, item => JSON.stringify([item.entry_id, item.id]))
    .sort((a, b) => Number(!!b.conflicts.length) - Number(!!a.conflicts.length));
  for (const proposal of proposals) {
    items.push({ key: "proposal:" + JSON.stringify([proposal.entry_id, proposal.id]), kind: "proposals", proposal,
      reviews: reviewLinks(proposal, notes.get(proposal.entry_id), warnings),
      search: [proposal.name, byline(proposal.creator), byline(proposal.author), noteTitle(proposal.entry_id),
        proposal.conflicts.length ? "冲突" : ""].join(" ") });
  }
  for (const issue of distinct(value.issues, item => item.id)) {
    if (issue.kind === "merged") continue;
    items.push({ key: "issue:" + issue.id, kind: "issues", issue,
      search: [issueNames[issue.kind], issue.reason, noteTitle(issue.entry_id), issue.related_id && noteTitle(issue.related_id)].join(" ") });
  }
  const teams = groupTeams(value.teams);
  const tags = duplicateTags(teams);
  for (const team of teams) {
    const tag = tags.get(team.team_id);
    if (tag) team.name += " · " + tag;
    if (!team.revision) warnings.add("部分团队的版本或角色记录不完整，请刷新后再打开交付。");
    const kind = team.archived ? "archived" : canUpdate(team) ? "update" : "review";
    const search = [team.name, team.team_id, team.blocked, filters[kind], ...team.lanes.flatMap(lane =>
      [lane.name, statuses[lane.status], ...lane.files, ...lane.memories.flatMap(memory =>
        [noteTitle(memory.id), relations[memory.relation], changes[memory.change],
          ...(notes.get(memory.id)?.deleted === false ? memory.via_results ?? [] : []).flatMap(s =>
            [relations.result, s.team_name, s.agent_name, s.result_id, ...s.files])])])].join(" ");
    items.push({ key: "team:" + team.team_id, kind, team, search });
  }
  const teamIds = new Set(teams.map(t => t.team_id));
  for (const item of items) if (item.kind === "proposals")
    for (const link of item.reviews) teamIds.add(link.row.team_id);
  return { notes, items, tags, warnings: [...warnings], teamCount: teamIds.size };
}
