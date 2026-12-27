import { expect, it } from "vitest";
import { contentTrace, filterRevisions, type Revision } from "./memoryOrigins";

const original: Revision = {
  action: "created", version: 1,
  actor: { kind: "agent", via: "chat", session_id: "first" },
  entry: { id: "note", title: "排期", content: "周三", source: "agent", updated_at: "2026-10-01T00:00:00Z" },
};
const rewrite: Revision = {
  action: "edited", version: 2,
  actor: { kind: "agent", via: "chat", session_id: "second" },
  entry: { ...original.entry, content: "周五", updated_at: "2026-10-02T00:00:00Z" },
};
const confirmation: Revision = {
  action: "confirmed", version: 3, actor: { kind: "user", via: "panel" },
  entry: { ...rewrite.entry, source: "user", updated_at: "2026-10-03T00:00:00Z" },
};
const rollback: Revision = {
  action: "rollback", version: 4, restored_from: 3, actor: { kind: "user", via: "cli" },
  entry: { ...confirmation.entry, updated_at: "2026-10-04T00:00:00Z" },
};

it("finds ordinary rollbacks and confirmations by the actual draft writer, stopping at the last edit", () => {
  const direct = { ...rollback, restored_from: 2 };
  const interleaved = { ...original, entry: { ...original.entry, id: "different" } };
  for (const head of [direct, rollback]) {
    const rows = [head, confirmation, rewrite, interleaved, original];
    expect(contentTrace(head, rows).source).toBe(rewrite);
    expect(filterRevisions(rows, "second")).toEqual([head, confirmation, rewrite]);
    expect(filterRevisions(rows, "first")).toEqual([interleaved, original]);
  }
  expect(contentTrace(rollback, [rollback, confirmation, rewrite]).confirmation).toBe(confirmation);
  expect(contentTrace(direct, [direct, confirmation, rewrite]).confirmation).toBeUndefined();
});

it("does not infer a writer across gaps, duplicate versions, deletion, changed text, or another note", () => {
  const invalid: Revision[][] = [
    [original], [rewrite, rewrite],
    [{ ...rewrite, action: "deleted" }],
    [{ ...rewrite, entry: { ...rewrite.entry, id: "other" } }],
    [{ ...rewrite, entry: { ...rewrite.entry, title: "排期变更" } }],
    [{ ...rewrite, entry: { ...rewrite.entry, content: "周五 " } }],
    [{ ...rewrite, actor: confirmation.actor }],
    [{ ...rewrite, entry: { ...rewrite.entry, source: "user" } }],
  ];
  for (const previous of invalid) {
    const rows = [rollback, confirmation, ...previous];
    expect(contentTrace(confirmation, rows).source).toBe(confirmation);
    expect(contentTrace(rollback, rows).source).toBe(confirmation);
    expect(filterRevisions(rows, "second")).not.toContain(rollback);
  }
  const unlinked = { ...rollback, restored_from: 2 };
  expect(contentTrace(unlinked, [unlinked, rewrite]).source).toBe(unlinked);
  const plainEdit: Revision = { ...confirmation, action: "edited" };
  expect(contentTrace(plainEdit, [plainEdit, rewrite]).source).toBe(plainEdit);
});

it("resolves a long rollback chain once per search without retaining results between queries", () => {
  let reads = 0;
  const chain = Array.from({ length: 4096 }, (_, i): Revision => ({
    ...rollback, version: i + 4,
    get restored_from() { reads++; return i + 3; },
  })).reverse();
  const rows = [...chain, confirmation, rewrite, original];
  const results = filterRevisions(rows, "second");
  expect(reads).toBe(chain.length);
  expect(results).toHaveLength(rows.length - 1);
  expect(results.every((row, i) => row === rows[i])).toBe(true);
  // A subsequent snapshot can omit the original writer, even for the same ID.
  expect(filterRevisions([...chain, confirmation, original], "second")).toHaveLength(0);
});

it("keeps interleaved feed order and separates gaps, duplicates, and sparse runs without scanning missing numbers", () => {
  const direct: Revision = { ...rollback, version: 6, restored_from: 2 };
  const through: Revision = { ...rollback, version: 7, restored_from: 6 };
  const tombstone: Revision = { ...rollback, version: 5, action: "deleted" };
  const other = { ...tombstone, entry: { ...tombstone.entry, id: "other" } };
  const high = { ...rewrite, version: Number.MAX_SAFE_INTEGER - 1 };
  const highRestore = { ...rollback, version: high.version + 1, restored_from: high.version };
  const shuffled = [through, other, highRestore, confirmation, rewrite, high, direct, rollback];
  const disconnected = [highRestore, confirmation, rewrite, high, rollback];
  expect(filterRevisions(shuffled, "second")).toEqual(disconnected);
  expect(filterRevisions([...shuffled, tombstone, tombstone], "second")).toEqual(disconnected);
  expect(filterRevisions([...shuffled, tombstone], "second")).toEqual(shuffled.filter(row => row !== other));
  const earlier = new Map([[3, confirmation], [2, rewrite]]);
  expect(contentTrace(rollback, earlier)).toEqual({ source: rewrite, confirmation });
  expect(earlier.has(4)).toBe(false);
});
