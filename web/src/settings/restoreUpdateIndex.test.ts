import { expect, it } from "vitest";
import type { Delivery, Note } from "./inboxItems";
import type { ImpactRow } from "./MemoryImpact";
import { selectUpdates, updateIndex, type Reader, type UpdateSearch, type Updates } from "./updateIndex";

const at = "2026-12-20T07:15:00.123456789Z";
const a = { id: "price", title: "定价", version: 4, updated_at: at, deleted: false };
const b = { ...a, id: "usage", title: "费用", version: 2 };
const other = { ...a, id: "other" };
const pick = ({ id, version, updated_at }: Note) => ({ id, version, updated_at });
const restore = { id: "release", batch: "run-1", notes: [pick(a), pick(b)] };
const search: UpdateSearch = { query: "", note: "", filter: "all", restore };
const author = { agent_id: "writer", session_id: "article" };
const editor = { agent_id: "editor", session_id: "proof" };
const outside = { agent_id: "third", session_id: "ads" };
const team: Delivery = {
  team_id: "A", name: "同名团队", revision: "revision-A", archived: false, plan: [author, editor, outside],
  lanes: [
    { ...author, name: "主笔", status: "affected", files: ["guide.md"],
      memories: [{ id: a.id, version: 1, relation: "cited", change: "memory_updated" }] },
    { ...editor, name: "校对", status: "affected", files: ["final.md"],
      memories: [{ id: a.id, version: null, relation: "downstream", change: "downstream" }] },
    { ...outside, name: "广告", status: "affected", files: ["other.md"],
      memories: [{ id: other.id, version: 3, relation: "searched", change: "memory_updated" }] },
  ],
};
const second = { ...team, team_id: "B", revision: "revision-B", plan: [outside], lanes: team.lanes.slice(2) };
const old: ImpactRow = {
  kind: "chat", id: "A", name: "独立聊天", session_id: "A", version: 1, at, archived: false,
  turn_id: "answer", assistant_id: "old", provided: false, searched: true, cited: false, active: false, delivery: false,
};
const reader: Reader = { note_id: b.id, latest: old, previous: old, current: null, status: "pending" };
const report: Updates = { workspace: "/project", generated_at: at, incomplete: false, warnings: [],
  notes: [a, b, other], teams: [team, second], readers: [reader] };
const select = (query: Partial<UpdateSearch> = {}, value: Partial<Updates> = {}) =>
  selectUpdates(updateIndex({ ...report, ...value }), { ...search, ...query });
const ids = (value: ReturnType<typeof select>) => value.groups.flatMap(group => group.items.map(item => item.note.id));

it("filters exact restored heads before counting, preserves older evidence and sends the complete team plan", () => {
  const result = select();
  expect(result.restoreScope).toEqual({ current: new Set([a.id, b.id]), stale: 0, blocked: false });
  expect(ids(result)).toEqual([a.id, a.id, b.id]);
  expect(result.counts).toMatchObject({ all: 3, delivery: 2, pending: 3, current: 0 });
  expect(result.groups[0].name).toBe("同名团队 · A");
  expect(result.groups[0].items[0].links[0].version).toBe(1);
  expect(result.teams).toHaveLength(1);
  expect(result.teams[0].plan).toEqual([author, editor, outside]);
  expect(result.teams[0].lanes).toEqual(team.lanes);
  expect(select({ query: "final.md" }).teams[0].plan).toEqual(team.plan);
  expect(select({ query: "other.md" }).counts.all).toBe(0);
  expect(select({ note: other.id }).groups).toEqual([]);
  expect(select({ note: b.id }).teams).toEqual([]);
  expect(select({ filter: "current" }).counts.delivery).toBe(2);
  expect(select({ filter: "current" }).teams).toEqual([]);
});

it("intersects a restore with the exact conversation kind and ID without changing ordinary searches", () => {
  const chat = select({ conversation: { kind: "chat", id: "A" } });
  expect(ids(chat)).toEqual([b.id]);
  expect(chat.teams).toEqual([]);
  const sameId = select({ conversation: { kind: "team", id: "A" } });
  expect(sameId.scoped?.items.map(item => item.note.id)).toEqual([a.id, a.id]);
  expect(select({ conversation: { kind: "team", id: "B" } }).scoped).toBeUndefined();
  const plain = select({ restore: undefined, note: other.id });
  expect(plain.restoreScope).toBeUndefined();
  expect(ids(plain)).toEqual([other.id, other.id]);
  expect(plain.teams.map(row => row.team_id)).toEqual(["A", "B"]);
});

it.each([
  ["version", { ...b, version: b.version + 1 }],
  ["timestamp", { ...b, updated_at: "2026-12-20T07:15:00.123456788Z" }],
  ["deletion", { ...b, deleted: true }],
  ["missing", undefined],
  ["different id", { ...b, id: "new-id" }],
] as const)("counts stale %s and disables the entire batch even when filtering by another current note", (_, next) => {
  const result = select({ note: a.id }, { notes: next ? [a, next, other] : [a, other], readers: [] });
  expect(result.restoreScope).toEqual({ current: new Set([a.id]), stale: 1, blocked: true });
  expect(result.teams).toEqual([]);
  expect(ids(result)).toEqual([a.id, a.id]);
});

it("excludes both duplicate inputs and ambiguous report heads without accepting the last occurrence", () => {
  const duplicate = select({ restore: { ...restore, notes: [pick(b), pick(a), { ...pick(a), version: 3 }, pick(a)] } });
  expect(duplicate.restoreScope).toEqual({ current: new Set([b.id]), stale: 3, blocked: true });
  expect(ids(duplicate)).toEqual([b.id]);
  for (const first of [a, { ...a, deleted: true }]) {
    const result = select({}, { notes: [first, ...report.notes] });
    expect(result.restoreScope).toEqual({ current: new Set([b.id]), stale: 1, blocked: true });
    expect(ids(result)).toEqual([b.id]);
    expect(result.teams).toEqual([]);
  }
});

it("rejects an invalid or empty restore without falling back to all project teams", () => {
  for (const invalid of [null, {}, { ...restore, notes: [] }, { ...restore, id: "" }, { ...restore, batch: " " },
    { ...restore, notes: [null] }, { ...restore, notes: [{ ...pick(a), id: "" }] }]) {
    const view = select({ restore: invalid as UpdateSearch["restore"] });
    expect(view.restoreScope?.blocked).toBe(true);
    expect(view.counts.all).toBe(0);
    expect(view.teams).toEqual([]);
  }
  for (const bad of [{ ...a, updated_at: "invalid" }, { ...a, version: 0 }, { ...a, version: 3.5 }]) {
    const view = select({ restore: { ...restore, notes: [pick(bad)] } }, { notes: [bad, b, other] });
    expect(view.restoreScope).toEqual({ current: new Set(), stale: 1, blocked: true });
  }
});

it("lets the user inspect matched rows but disables dispatch on incomplete scans or ambiguous evidence", () => {
  for (const partial of [
    { incomplete: true }, { warnings: ["历史无法读取"] }, { readers: [reader, reader] },
    { readers: [{ ...reader, previous: { ...old, version: 6 } }] },
    { teams: [team, { ...team, revision: "other" }] },
  ]) {
    const result = select({}, partial);
    expect(result.restoreScope).toEqual({ current: new Set([a.id, b.id]), stale: 0, blocked: true });
    expect(ids(result)).toContain(a.id);
    expect(result.teams).toEqual([]);
  }
});

it("cannot use another note's work as the basis for an unresolved or orphan downstream delivery", () => {
  const lane = team.lanes[0];
  for (const change of ["memory_unavailable", "memory_conflict", "memory_expired", "memory_deleted"] as const) {
    const broken = { ...lane, memories: [{ ...lane.memories[0], change }] };
    expect(select({}, { teams: [{ ...team, lanes: [broken, ...team.lanes.slice(1)] }] }).restoreScope?.blocked).toBe(true);
  }
  const result = select({}, { teams: [{ ...team, lanes: team.lanes.slice(1) }] });
  expect(result.counts.delivery).toBe(1);
  expect(result.restoreScope?.blocked).toBe(true);
  expect(result.teams).toEqual([]);
});

it("recognizes a verified restored head with no associated tasks, without attributing another team's work", () => {
  const result = select({}, { readers: [] });
  expect(result.restoreScope).toEqual({ current: new Set([a.id, b.id]), stale: 0, blocked: false });
  expect(ids(result)).toEqual([a.id, a.id]);
  expect(result.teams.map(row => row.team_id)).toEqual(["A"]);
});
