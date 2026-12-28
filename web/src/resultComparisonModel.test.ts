import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { checkComparison, compareReading } from "./resultComparisonModel";
import type { ResultSource } from "./types";

vi.mock("./api", () => ({ rpc: vi.fn() }));
const mock = vi.mocked(rpc);
afterEach(() => { mock.mockReset(); });

const at = "2026-12-21T08:00:00Z";
const author = { team_id: "sales", team_name: "销售", agent_id: "writer", agent_name: "主笔", session_id: "author" };
const original = { ...author, result_id: "sales.old", turn_id: "publish", files: ["sales.md"], saved_at: at };
const source: ResultSource = { ...original, relation: "cited" };
const anchor = { session_id: "reader", turn_id: "read", result_id: source.result_id };
const before = { action: "read", result: original, text: "原稿内容",
  files: [{ path: "sales.md", text: "销售额 1 万元", sha256: "first" }], references: [{ url: "https://example.org/a" }] };
const latest = { ...original, result_id: "sales.new", turn_id: "update", reference_count: 1 };
const current = { ...before, result: latest, text: "修订内容",
  files: [{ path: "sales.md", text: "销售额 2 万元", sha256: "second" }] };
const reread = { turn_id: "read-again", at };
const changed = { ...anchor, before, current, native_read: true, status: "changed", reread: null };
const check = (data: unknown, expected = source) => {
  mock.mockResolvedValueOnce(data);
  return compareReading("local", anchor, expected, new AbortController().signal);
};

it("uses one exact locator and retains only the current metadata and later read coordinates", async () => {
  const alias = { ...latest, result_id: "sales.intermediate", team_name: "旧名称", agent_name: "作者" };
  const extra = { text: "私有内容", arguments: { key: "secret" }, references: before.references };
  const result = { ...latest, ...extra, files: [...latest.files] };
  const input = { ...anchor, ...extra };
  const { signal } = new AbortController();
  mock.mockResolvedValueOnce({ ...changed, current: { ...current, result }, reread: { ...reread, result: alias, ...extra } });
  const reading = await compareReading("local", input, source, signal);
  expect(mock.mock.calls).toEqual([["local", "teams/compareResult", anchor, signal]]);
  expect(reading).toStrictEqual({ state: "reread", native: true, missing: false, current: latest, reread });
  expect(reading.current?.files).not.toBe(result.files);
});

it("distinguishes an older read from a current read even after a same-turn rename", async () => {
  expect(await check(changed)).toStrictEqual({ state: "older", current: latest, native: true, missing: false });
  expect(await check({ ...changed, status: "same", current: null, native_read: false }))
    .toStrictEqual({ state: "current", current: original, native: false, missing: false });
  const renamed = { ...original, team_name: "新团队名", result_id: "sales.rename" };
  expect(await check({ ...changed, current: { ...before, result: renamed }, reread: { ...reread, result: original } }))
    .toStrictEqual({ state: "current", current: renamed, native: true, missing: false, reread });
  for (const patch of [{ text: "同轮不同正文" }, { files: current.files }, { references: [] },
    { result: { ...renamed, saved_at: "2026-12-22T08:00:00Z" } }]) {
    await expect(check({ ...changed, current: { ...before, result: renamed, ...patch } })).rejects.toThrow();
  }
});

it("reports a missing snapshot only on a valid unavailable response", async () => {
  const unavailable = { ...changed, status: "unavailable", current: null };
  expect(await check(unavailable)).toStrictEqual({ state: "unavailable", native: true, missing: false });
  expect(await check({ ...unavailable, reason: "missing_snapshot" }))
    .toStrictEqual({ state: "unavailable", native: true, missing: true });
  for (const patch of [{ current }, { reread }, { before: null }, { reason: "unknown" }])
    await expect(check({ ...unavailable, ...patch })).rejects.toThrow();
});

it("rejects a misbound anchor, a substituted source or publisher, and incomplete documents", async () => {
  await expect(compareReading("local", { ...anchor, result_id: "another" }, source, new AbortController().signal))
    .rejects.toThrow();
  expect(mock).not.toHaveBeenCalled();
  for (const patch of [{ team_name: "其他团队" }, { agent_name: "另一人" }, { session_id: "other" },
    { turn_id: "wrong" }, { files: ["copy.md"] }, { saved_at: "2026-12-20T09:00:00Z" }])
    await expect(check(changed, { ...source, ...patch })).rejects.toThrow();
  for (const patch of [{ session_id: "other" }, { turn_id: "other" }, { result_id: "other" }, { native_read: "true" },
    { status: "same" }, { reason: "missing_snapshot" }, { error: "failed" }, { before: { ...before, truncated: true } },
    { current: { ...current, files: [] } }, { current: { ...current, references: [{ url: "file:///draft" }] } },
    { current: { ...current, result: { ...latest, agent_id: "someone" } } }])
    await expect(check({ ...changed, ...patch })).rejects.toThrow();
});

it("never credits malformed later reads or aliases that point at another publication", async () => {
  const alias = { ...latest, result_id: "sales.alias" };
  for (const patch of [{ turn_id: anchor.turn_id }, { turn_id: "" }, { at: "invalid" }, { result: null },
    { result: { ...alias, reference_count: 2 } }, { result: { ...alias, session_id: "foreign" } },
    { result: { ...alias, result_id: source.result_id } }, { result: { ...alias, files: ["other.md"] } },
    { result: { ...alias, turn_id: "different" } }])
    await expect(check({ ...changed, reread: { ...reread, ...patch } })).rejects.toThrow();
});

it("retains the full document and publisher checks for both existing comparison views", () => {
  const legacy = { ...changed, native_read: undefined };
  expect(checkComparison(legacy, { anchor, original: before })?.native).toBe(false);
  expect(checkComparison(legacy, { anchor, original: { ...before, text: "changed" } })).toBeUndefined();
  expect(checkComparison(legacy, { anchor, publisher: latest, currentRead: false })?.current).toEqual(expect.objectContaining({ result: latest }));
  expect(checkComparison(legacy, { anchor, publisher: latest, currentRead: true })).toBeUndefined();
  expect(checkComparison(legacy, { anchor, publisher: original, currentRead: false })).toBeUndefined();
});

it("avoids a cancelled lookup and drops an obsolete response even if the transport resolves", async () => {
  const aborted = new AbortController();
  aborted.abort();
  await expect(compareReading("local", anchor, source, aborted.signal)).rejects.toMatchObject({ name: "AbortError" });
  expect(mock).not.toHaveBeenCalled();
  const active = new AbortController();
  mock.mockResolvedValueOnce(changed);
  const pending = compareReading("local", anchor, source, active.signal);
  active.abort();
  await expect(pending).rejects.toMatchObject({ name: "AbortError" });
  expect(mock).toHaveBeenCalledTimes(1);
});
