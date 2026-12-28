import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { compareReading, type ReadingCheck } from "../resultComparisonModel";
import type { ResultSource } from "../types";
import type { ImpactRow } from "./MemoryImpact";
import { checkPublications, publicationTrail, recipientKey, type Scope } from "./memoryPublicationTrail";

vi.mock("../api", () => ({ rpc: vi.fn() }));
vi.mock("../resultComparisonModel", () => ({ compareReading: vi.fn() }));
afterEach(() => { vi.resetAllMocks(); });

const scope: Scope = {
  workspace: "/reports", id: "monthly", version: 2, head: 4, updatedAt: "2026-12-05T09:00:00.000000001Z",
  stamp: "2026-12-01T00:00:00Z",
};
const original: ResultSource = {
  team_id: "sales", team_name: "月报", agent_id: "编辑", agent_name: "小李", session_id: "writer",
  result_id: "sales.first", turn_id: "published-1", saved_at: "2026-12-01T08:00:00Z",
  relation: "cited", files: ["may.md"],
};
const revised: ResultSource = { ...original, result_id: "sales.next", turn_id: "published-2",
  saved_at: "2026-12-02T09:00:00Z", team_name: "销售月报", agent_name: "编辑" };
const other: ResultSource = { ...original, team_id: "finance", session_id: "finance-writer", result_id: "finance.first" };

function row(session: string, sources: ResultSource[], patch: Partial<ImpactRow> = {}): ImpactRow {
  return {
    kind: "team", id: "research", name: "复核", agent_id: session, agent_name: "分析师",
    version: scope.version, session_id: session, turn_id: "read-" + session, assistant_id: "answer-" + session,
    at: "2026-12-03T09:00:00.000000003Z", archived: false, active: false, delivery: false,
    searched: false, cited: false, provided: false, via_results: sources, ...patch,
  };
}
function impact(rows: ImpactRow[]) {
  return { workspace: scope.workspace, id: scope.id, latest_updated_at: scope.updatedAt,
    latest_version: scope.head, deleted: false, incomplete: false, rows };
}
function setup(rows: ImpactRow[]) {
  const plan = publicationTrail(rows, scope.version);
  const controller = new AbortController();
  const progress = vi.fn();
  const run = () => checkPublications("local", scope, plan, controller.signal, progress);
  return { controller, progress, plan, run };
}
function check(state: ReadingCheck["state"], current = revised): ReadingCheck {
  return { state, native: true, missing: false, ...(state !== "unavailable" && { current }),
    ...(state === "reread" && { reread: { turn_id: "later", at: scope.updatedAt } }) };
}

it("keeps the selected memory version and groups by the two participants, even after a rename", () => {
  const one = row("north", [revised, original, original, other]);
  const two = row("south", [original]);
  const rows = [row("elsewhere", [other], { version: 1 }), one, two,
    row("direct", [], { cited: true }), row("north", [other], { version: 3, id: "another-team" })];
  const plan = publicationTrail(rows, scope.version);
  expect(plan).toMatchObject({ publications: 3, recipients: 2, queries: 4 });
  const [sales, finance, south] = plan.routes;
  expect(plan.routes).toHaveLength(3);
  expect(sales.publisher).toBe(south.publisher);
  expect(sales.publisher).not.toBe(finance.publisher);
  expect(sales.recipient).toBe(recipientKey(one));
  expect(sales.recipient).not.toBe(south.recipient);
  expect(sales.readings.map(r => r.source)).toEqual([revised, original]);
  expect(sales.readings[1].records).toEqual([one]);
  expect(plan.signature).toBe(publicationTrail([one, two], scope.version).signature);
});

it("attributes a shared answer's publication and relation to the exact memory version", () => {
  const rows = [row("north", [original]), row("north", [{ ...original, relation: "result" }], { version: 1 })];
  const [old, selected] = [1, 2].map(version => publicationTrail(rows, version));
  expect(old.signature).not.toBe(selected.signature);
  expect(old.routes[0].readings[0]).toMatchObject({ source: { relation: "result" }, anchor: rows[1] });
  expect(selected.routes[0].readings[0]).toMatchObject({ source: { relation: "cited" }, anchor: rows[0] });
  expect(selected.queries).toBe(1);
  const identical = row("north", [original], { version: 1 });
  const earlier = publicationTrail([identical, { ...identical }], 1);
  expect(earlier.routes[0].readings[0].records).toHaveLength(1);
  expect(earlier.signature).not.toBe(selected.signature);
});

it("compares each edition once per recipient, anchored at the earliest complete answer in precise server order", async () => {
  const latest = row("north", [original, revised]);
  const earlier = row("north", [original], { at: "2026-12-03T09:00:00.000000002Z", turn_id: "earlier", assistant_id: "a" });
  const detached = row("north", [original], { at: "2026-12-03T09:00:00.000000001Z", assistant_id: undefined });
  const chat = row("chat", [original, revised], { kind: "chat", id: "chat", agent_id: undefined });
  const rows = [row("north", [original], { active: true }), latest, earlier, detached, chat];
  const { controller, progress, plan, run } = setup(rows);
  expect(plan.routes[0].readings[0].records).toEqual([rows[0], latest, earlier, detached]);
  expect(plan.queries).toBe(4);
  vi.mocked(rpc).mockResolvedValueOnce(impact(rows));
  let active = 0, peak = 0;
  vi.mocked(compareReading).mockImplementation(async (_token, _anchor, source) => {
    active++;
    peak = Math.max(active, peak);
    await Promise.resolve();
    active--;
    return check(source.result_id === revised.result_id ? "current" : "older");
  });
  const report = await run();
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "projectMemory/impact", { id: scope.id }, controller.signal);
  expect(peak).toBe(2);
  expect(compareReading).toHaveBeenCalledTimes(4);
  for (const [anchor, source] of [[earlier, original], [latest, revised], [chat, original], [chat, revised]] as const) {
    expect(compareReading).toHaveBeenCalledWith("local", {
      session_id: anchor.session_id, turn_id: anchor.turn_id, result_id: source.result_id,
    }, source, controller.signal);
  }
  expect(progress.mock.calls).toEqual([[1], [2], [3], [4]]);
  expect([...report.states.values()]).toEqual(["current", "current"]);
});

it("keeps unresolved receipts visible without issuing comparisons for them", async () => {
  const rows = [row("active", [original], { active: true }), row("archived", [original], { archived: true }),
    row("missing", [original], { assistant_id: undefined }), row("collision", [original]),
    row("collision", [original], { id: "other" }), row(original.session_id, [original]),
    row("chat", [original], { kind: "chat", id: "chat" }), row("ok", [original])];
  const { plan, run } = setup(rows);
  expect(plan.queries).toBe(1);
  expect(plan.routes.slice(0, -1).every(route => route.readings[0].problem && !route.readings[0].anchor)).toBe(true);
  vi.mocked(rpc).mockResolvedValueOnce(impact(rows));
  vi.mocked(compareReading).mockResolvedValueOnce(check("older"));
  const report = await run();
  expect(compareReading).toHaveBeenCalledTimes(1);
  expect([...report.states.values()].filter(s => s === "unavailable")).toHaveLength(7);
});

it("quarantines a disputed result identifier across recipients without hiding another author's publication", () => {
  const plan = publicationTrail([row("one", [original, other]), row("two", [{ ...original, files: ["june.md"] }])], scope.version);
  expect(plan.queries).toBe(1);
  expect(plan.routes.flatMap(r => r.readings).filter(r => r.anchor).map(r => r.source)).toEqual([other]);
  expect(publicationTrail([row("one", [original]), row("two", [{ ...original, relation: "searched" }])],
    scope.version).queries).toBe(0);
});

it("rechecks the project, head, authorship and answer identities before loading any comparison", async () => {
  const first = row("reader", [original]);
  const { run, progress } = setup([first]);
  const local = impact([first]);
  for (const patch of [{ workspace: "/other" }, { id: "other" }, { latest_version: 5 }, { deleted: true },
    { latest_updated_at: "2026-12-05T09:00:00.000000002Z" }, { rows: null }, { rows: [] },
    { rows: [{ ...first, assistant_id: "other" }] }, { rows: [{ ...first, turn_id: "other" }] },
    { rows: [{ ...first, version: 3 }] }, { rows: [{ ...first, archived: true }] },
    { rows: [row("reader", [{ ...original, relation: "searched" }])] },
    { rows: [row("reader", [{ ...original, agent_name: "renamed" }])] },
    { rows: [row("reader", [{ ...original, files: ["june.md"] }])] }]) {
    vi.mocked(rpc).mockResolvedValueOnce({ ...local, ...patch });
    await expect(run()).rejects.toThrow(/重新读取关系图/);
  }
  expect(compareReading).not.toHaveBeenCalled();
  expect(progress).not.toHaveBeenCalled();
});

it("requires every receipt to be old before marking a route old and isolates a failed check", async () => {
  const earlier = { ...original, result_id: "sales.zero", turn_id: "published-0" };
  const rows = [row("mixed", [original, earlier]), row("failed", [original, earlier]),
    row("old", [original]), row("seen", [original, earlier]), row("fresh", [revised])];
  const { run, progress, plan } = setup(rows);
  vi.mocked(rpc).mockResolvedValueOnce(impact(rows));
  vi.mocked(compareReading).mockImplementation(async (_token, anchor, source) => {
    if (source.result_id === earlier.result_id && anchor.session_id === "failed") throw new Error("private data");
    if (source.result_id === earlier.result_id) return check("unavailable");
    if (anchor.session_id === "seen") return check("reread");
    return check(source.result_id === revised.result_id ? "current" : "older");
  });
  const report = await run();
  expect([...report.states.values()]).toEqual(["unavailable", "unavailable", "older", "reread", "current"]);
  expect([...report.errors.keys()]).toEqual([plan.routes[1].readings[1].key]);
  expect([...report.errors.values()].join()).not.toContain("private data");
  expect(report.checks.size).toBe(plan.queries - 1);
  expect(progress).toHaveBeenLastCalledWith(plan.queries);
});

it("invalidates every path from a publisher who changed drafts during the scan, keeping independent paths", async () => {
  const rows = [row("north", [original, other]), row("south", [original])];
  const { run, plan } = setup(rows);
  vi.mocked(rpc).mockResolvedValueOnce(impact(rows));
  vi.mocked(compareReading).mockImplementation(async (_token, anchor, source) =>
    anchor.session_id === "south" ? check("older") : check("current", source));
  const report = await run();
  expect([...report.states.values()]).toEqual(["unavailable", "current", "unavailable"]);
  expect([...report.checks.keys()]).toEqual([plan.routes[1].readings[0].key]);
  expect(report.errors.size).toBe(2);
  expect([...report.errors.values()].every(reason => reason.includes("交付有变化"))).toBe(true);
});

it("stops before the local scan, after the scan, or while two comparisons are in flight", async () => {
  const rows = ["one", "two", "three", "four"].map(id => row(id, [original]));
  const before = setup(rows);
  before.controller.abort();
  await expect(before.run()).rejects.toMatchObject({ name: "AbortError" });
  expect(rpc).not.toHaveBeenCalled();
  const during = setup(rows);
  vi.mocked(rpc).mockResolvedValueOnce(impact(rows));
  const scan = during.run();
  during.controller.abort();
  await expect(scan).rejects.toMatchObject({ name: "AbortError" });
  expect(compareReading).not.toHaveBeenCalled();

  const { controller, progress, run } = setup(rows);
  vi.mocked(rpc).mockResolvedValueOnce(impact(rows));
  vi.mocked(compareReading).mockImplementation(async () => {
    await Promise.resolve();
    controller.abort();
    return check("older");
  });
  await expect(run()).rejects.toMatchObject({ name: "AbortError" });
  expect(compareReading).toHaveBeenCalledTimes(2);
  expect(progress).not.toHaveBeenCalled();
});
