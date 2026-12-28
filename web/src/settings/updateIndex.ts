import { canUpdate, changes, deliveryVersion, groupTeams, relations, statuses, type Delivery, type Inbox, type Note } from "./inboxItems";
import type { RestoreBatch } from "./milestoneHistory";
import { duplicateTags } from "./teamLabels";
import { matchesImpact, type ImpactRow } from "./MemoryImpact";
import { matchesResultSource } from "../MemoryResultSources";
import type { AttentionConversation } from "../projectAttention";

export const readerLabels = {
  current: "已检索或引用当前版", indirect: "经成果收到当前版", mixed: "新旧版并存",
  pending: "未见当前版查阅记录", provided: "仅系统提供", deleted: "记忆已删除",
};
export const updateFilters = {
  all: "全部", pending: "待核对", delivery: "交付受影响", current: "已查当前版",
  indirect: "经成果收到", provided: "仅提供", archived: "已归档",
};
export type UpdateSearch = {
  filter: keyof typeof updateFilters; query: string; note: string; conversation?: AttentionConversation;
  restore?: RestoreBatch & { notes: Pick<Note, "id" | "version" | "updated_at">[] };
};
export type Reader = {
  note_id: string; status: keyof typeof readerLabels;
  latest: ImpactRow; current: ImpactRow | null; previous: ImpactRow | null;
};
export type Updates = Omit<Inbox, "issues" | "proposals"> & { readers: Reader[] };
type Lane = Delivery["lanes"][number];
type Link = Lane["memories"][number];
export type UpdateItem = {
  key: string; note: Note; role: string; session: string; reader?: Reader; lane?: Lane; links: Link[];
};
export type UpdateGroup = {
  key: string; id: string; name: string; kind: "chat" | "team"; archived: boolean;
  items: UpdateItem[]; team?: Delivery;
};
const actor = (row: ImpactRow) => [row.kind, row.id, row.agent_id, row.session_id];
const used = (r?: ImpactRow | null) => !!(r?.searched || r?.cited || r?.via_results?.length);

export function receiptRows(reader: Reader) {
  const unique = new Map<string, ImpactRow>();
  for (const row of [reader.previous, reader.current, reader.latest]) {
    if (row) unique.set(JSON.stringify([row.turn_id, row.assistant_id, row.active, row.version]), row);
  }
  return [...unique.values()];
}

export function receiptRelation(row: ImpactRow) {
  return row.cited ? "cited" : row.searched ? "searched" : row.via_results?.length ? "result" : "provided";
}

function needsReview(item: UpdateItem) {
  const r = item.reader;
  return r?.status === "pending" || r?.status === "mixed" ||
    (r?.status === "deleted" && used(r.previous)) || item.links.some(link => link.relation !== "provided");
}

function matchesFilter(group: UpdateGroup, item: UpdateItem, filter: UpdateSearch["filter"]) {
  if (filter === "all") return true;
  if (group.archived) return filter === "archived";
  if (filter === "pending") return needsReview(item);
  if (filter === "delivery") return item.links.some(link => link.relation !== "provided");
  return item.reader?.status === filter;
}

// Read evidence and delivery reasons can come from different turns. Join only
// the exact role session and note, even if display names match across teams.
export function updateIndex(value: Updates) {
  const notes = new Map<string, Note>();
  const ambiguous = new Set<string>(), uncertain = new Set<string>();
  for (const note of value.notes) {
    if (notes.has(note.id)) ambiguous.add(note.id);
    notes.set(note.id, note);
  }
  const warnings = new Set(value.warnings);
  const groups = new Map<string, UpdateGroup>();
  const items = new Map<string, UpdateItem>();
  const groupFor = (kind: UpdateGroup["kind"], id: string, name: string, archived: boolean) => {
    const key = JSON.stringify([kind, id]);
    let group = groups.get(key);
    if (!group) {
      group = { key, kind, id, name: name || id, archived, items: [] };
      groups.set(key, group);
    } else if (group.archived !== archived) {
      group.archived = true;
      warnings.add("扫描期间会话归档状态发生变化，请刷新后再操作。");
    }
    return group;
  };
  function record(group: UpdateGroup, role: string, agent: string | undefined, session: string, note: Note) {
    const key = JSON.stringify([group.key, agent, session, note.id]);
    let item = items.get(key);
    if (!item) {
      item = { key, role, session, note, links: [] };
      items.set(key, item);
      group.items.push(item);
    }
    return item;
  }
  for (const reader of value.readers) {
    const note = notes.get(reader.note_id);
    const row = reader.latest;
    if (!note || !row?.id || !row.session_id || !Object.hasOwn(readerLabels, reader.status) ||
      (row.kind !== "team" && (row.kind !== "chat" || row.id !== row.session_id)) ||
      (reader.current && (note.deleted || reader.current.version !== note.version)) ||
      (reader.previous && reader.previous.version >= note.version) ||
      [reader.previous, reader.current, row].some(r => r && (!r.turn_id ||
        !Number.isSafeInteger(r.version) || r.version < 1 || r.version > note.version ||
        r.archived !== row.archived || JSON.stringify(actor(r)) !== JSON.stringify(actor(row))))) {
      warnings.add("部分会话与版本回执不符，已跳过这些记录。");
      continue;
    }
    const group = groupFor(row.kind, row.id, row.name, row.archived);
    const role = row.kind === "chat" ? "独立聊天" : row.agent_name || row.agent_id || "团队角色";
    const item = record(group, role, row.agent_id, row.session_id, note);
    if (item.reader || (reader.status === "deleted") !== note.deleted) uncertain.add(note.id);
    item.reader = reader;
  }
  for (const team of groupTeams(value.teams)) {
    const group = groupFor("team", team.team_id, team.name, team.archived);
    group.team = team;
    const sources = new Set<string>(), inherited = new Set<string>();
    for (const lane of team.lanes) for (const link of lane.memories) {
      const note = notes.get(link.id);
      if (!note || !lane.agent_id || !lane.session_id) {
        team.revision = "";
        continue;
      }
      const item = record(group, lane.name || lane.agent_id, lane.agent_id, lane.session_id, note);
      item.lane = lane;
      item.links.push(link);
      // Delivery versions refer to the original input, not to today's head.
      // An inherited dependency must have a source in this same team and note.
      if (link.relation === "downstream") {
        inherited.add(note.id);
        if (link.change !== "downstream" || link.version != null) uncertain.add(note.id);
      } else if (!deliveryVersion(note, link) || (link.relation === "provided" ? link.change !== "memory_provided" :
        link.change !== "memory_updated" && link.change !== "memory_merged")) {
        uncertain.add(note.id);
      } else if (link.relation !== "provided") sources.add(note.id);
    }
    for (const id of inherited) if (!sources.has(id)) uncertain.add(id);
    if (!team.revision) warnings.add("部分交付缺少完整的角色或版本记录，请刷新后核对。");
  }
  const rows = [...groups.values()].filter(group => group.items.length);
  const tagsFor = (kind: UpdateGroup["kind"]) => duplicateTags(rows.filter(group => group.kind === kind)
    .map(group => ({ team_id: group.id, name: group.name })));
  const tags = tagsFor("team"), chats = tagsFor("chat");
  const noteTags = duplicateTags(value.notes.map(note => ({ team_id: note.id, name: note.title })));
  for (const group of rows) {
    const tag = (group.kind === "team" ? tags : chats).get(group.id);
    if (tag) group.name += " · " + tag;
    if (group.team) group.team.name = group.name;
    group.items.sort((a, b) => Number(needsReview(b)) - Number(needsReview(a)));
  }
  const priority = (group: UpdateGroup) => group.archived ? 3 : group.team && canUpdate(group.team) ? 0 :
    group.items.some(needsReview) ? 1 : 2;
  rows.sort((a, b) => priority(a) - priority(b));
  return { groups: rows, notes, noteTags, tags, warnings: [...warnings], incomplete: value.incomplete, ambiguous, uncertain };
}

const identifier = (s: string) => typeof s === "string" && !!s && !/\s/.test(s);
const timestamp = (s: string) => typeof s === "string" &&
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?(?:Z|[+-]\d{2}:\d{2})$/.test(s) && Number.isFinite(Date.parse(s));

function resolveRestoreScope(data: ReturnType<typeof updateIndex>, restore: UpdateSearch["restore"]) {
  if (restore === undefined) return;
  const current = new Set<string>();
  const picks = Array.isArray(restore?.notes) ? restore.notes : [];
  if (!picks.length || !identifier(restore.id) || !identifier(restore.batch))
    return { current, stale: picks.length, blocked: true };
  const seen = new Set<string>();
  let blocked = data.incomplete !== false || data.warnings.length > 0;
  for (const pick of picks) {
    if (!identifier(pick?.id)) continue;
    const { id, version, updated_at } = pick;
    const note = data.notes.get(id);
    // Repeated IDs are ambiguous even when one copy matches. Preserve the
    // full wire timestamp: distinct sub-millisecond heads have equal Date values.
    if (seen.has(id)) { current.delete(id); continue; }
    seen.add(id);
    if (data.ambiguous.has(id) || note?.deleted !== false || !Number.isSafeInteger(version) || version < 2 ||
        note.version !== version || !timestamp(updated_at) || note.updated_at !== updated_at) continue;
    current.add(id);
    if (data.uncertain.has(id)) blocked = true;
  }
  const stale = picks.length - current.size;
  return { current, stale, blocked: blocked || stale > 0 };
}

function matchesItem(item: UpdateItem, term: string) {
  const { note, role, session, reader, lane, links } = item;
  return [note.title, note.id, role, session, reader && readerLabels[reader.status], lane?.agent_id,
    lane && statuses[lane.status], ...lane?.files ?? [], ...links.flatMap(m => [relations[m.relation], changes[m.change]])]
    .some(s => s?.toLocaleLowerCase().includes(term)) ||
    (reader && receiptRows(reader).some(r => matchesImpact(r, "all", term))) ||
    links.some(m => matchesResultSource(m.via_results, term));
}

export function selectUpdates(data: ReturnType<typeof updateIndex>, search: UpdateSearch) {
  const term = search.query.trim().toLocaleLowerCase();
  const filters = Object.keys(updateFilters) as UpdateSearch["filter"][];
  const counts = Object.fromEntries(filters.map(key => [key, 0])) as Record<UpdateSearch["filter"], number>;
  const teams: Delivery[] = [];
  const groups: UpdateGroup[] = [];
  const { conversation } = search;
  const restoreScope = resolveRestoreScope(data, search.restore);
  let scoped: UpdateGroup | undefined;
  for (const group of data.groups) {
    const permitted = restoreScope ? group.items.filter(item => restoreScope.current.has(item.note.id)) : group.items;
    if (!permitted.length) continue;
    if (conversation) {
      if (group.kind !== conversation.kind || group.id !== conversation.id) continue;
      scoped = restoreScope ? { ...group, items: permitted } : group;
    }
    const match = !term || [group.id, group.name, group.team?.blocked].some(s => s?.toLocaleLowerCase().includes(term));
    const items = permitted.filter(item => {
      if ((search.note && search.note !== item.note.id) || (!match && !matchesItem(item, term))) return false;
      for (const key of filters) if (matchesFilter(group, item, key)) counts[key]++;
      return matchesFilter(group, item, search.filter);
    });
    if (!items.length) continue;
    groups.push({ ...group, items });
    // The displayed note must actually be linked to actionable delivery work.
    // The existing batch service then rechecks the complete team plan.
    if (!restoreScope?.blocked && !group.archived && group.team && canUpdate(group.team) &&
      items.some(item => item.lane?.status === "affected" && item.links.some(m => m.relation !== "provided")))
      teams.push(group.team);
  }
  return { groups, counts, teams, scoped, restoreScope };
}
