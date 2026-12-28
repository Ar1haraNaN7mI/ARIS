import { afterEach, expect, it, vi } from "vitest";
import type { Fragment } from "./revisionFragments";
import { readMarks, saveMarks, type MarkScope } from "./revisionMarks";

const scope: MarkScope = {
  workspace: "C:\\Users\\作者甲\\项目", request: "dispatch-secret", before: "old-1", after: "new-2", accept: "accept-3",
};
const side = { start: 1, end: 3, text: "待发布原文", heading: "内部小节" };
const fragments: Fragment[] = [
  { id: "正文位置", path: null, before: side },
  { id: "附件/草稿.md:1-3", path: "附件/草稿.md", before: side, after: side },
  { id: "附件/定稿.md:1-3", path: "附件/定稿.md", after: side },
];
const ids = [fragments[2].id, fragments[0].id];
const empty = { ids: [], stale: false, unavailable: false };
const stale = { ...empty, stale: true };
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); localStorage.clear(); });

it("round-trips multiple marks without storing project paths, IDs or manuscript details", () => {
  expect(readMarks(scope, fragments)).toEqual(empty);
  expect(saveMarks(scope, fragments, [...ids, ids[0]])).toBe(true);
  expect(readMarks({ ...scope }, structuredClone(fragments))).toEqual({ ...empty, ids });
  expect(localStorage.length).toBe(1);
  const key = localStorage.key(0)!;
  const stored = key + localStorage.getItem(key);
  for (const privateText of [...Object.values(scope), "作者甲", "附件", side.heading, side.text, ...fragments.map(f => f.id)])
    expect(stored).not.toContain(privateText);
  expect(saveMarks(scope, fragments, ["不存在"])).toBe(false);
  expect(readMarks(scope, fragments).ids).toEqual(ids);
});

it("isolates each project, dispatch, pair of editions and acceptance, including on clear", () => {
  saveMarks(scope, fragments, ids);
  for (const name of Object.keys(scope) as (keyof MarkScope)[]) {
    const other = { ...scope, [name]: scope[name] + ".other" };
    expect(readMarks(other, fragments)).toEqual(empty);
    expect(saveMarks(other, fragments, [fragments[1].id])).toBe(true);
    expect(saveMarks(other, fragments, [])).toBe(true);
    expect(readMarks(other, fragments)).toEqual(empty);
    expect(readMarks(scope, fragments).ids).toEqual(ids);
  }
  expect(saveMarks({ ...scope, workspace: "" }, fragments, ids)).toBe(false);
  expect(saveMarks(scope, [], [])).toBe(true);
  expect(localStorage.length).toBe(0);
});

it("never reassigns marks by index after a coarse comparison, reordering or line shifts", () => {
  saveMarks(scope, fragments, ids);
  const [first, middle, last] = fragments;
  for (const changed of [
    [first, last, middle], [first, last], [first, middle, { ...last, coarse: true }],
    [{ ...first, before: { ...side, start: 2 } }, middle, last],
    [first, middle, { ...last, after: { ...side, end: 4 } }],
    [first, middle, { ...last, path: "另一份.md" }],
  ]) expect(readMarks(scope, changed)).toEqual(stale);
  expect(readMarks(scope, fragments).ids).toEqual(ids);
});

it("flags corrupt or misplaced records and allows clearing them", () => {
  saveMarks(scope, fragments, ids);
  const key = localStorage.key(0)!;
  const saved = JSON.parse(localStorage.getItem(key)!);
  for (const value of ["{", "null", ...[[], [0, 0], [1, 2], [4], [0.5], ["0"]]
    .map(indexes => JSON.stringify({ ...saved, indexes }))]) {
    localStorage.setItem(key, value);
    expect(readMarks(scope, fragments)).toEqual(stale);
  }
  expect(saveMarks(scope, fragments, [])).toBe(true);
  expect(readMarks(scope, fragments)).toEqual(empty);
});

it("reports unavailable storage and preserves previous marks when the quota is exhausted", () => {
  saveMarks(scope, fragments, ids);
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("quota"); });
  expect(saveMarks(scope, fragments, [fragments[1].id])).toBe(false);
  expect(readMarks(scope, fragments).ids).toEqual(ids);
  vi.stubGlobal("localStorage", undefined);
  expect(readMarks(scope, fragments)).toEqual({ ...empty, unavailable: true });
  expect(saveMarks(scope, fragments, ids)).toBe(false);
  expect(saveMarks(scope, fragments, [])).toBe(false);
});
