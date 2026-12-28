import type { Revision } from "./memoryOrigins";

export type RestoreBatch = { id: string; batch: string };
export type RestoreLink = {
  id: string;
  batch?: string;
  fromTimeline?: boolean;
  stamps: { id: string; updated_at: string }[];
};

export function restoreOrigin(row: Revision): RestoreBatch | undefined {
  const mark = row.milestone;
  if (row.action === "rollback" && row.actor.kind === "user" && row.restored_from &&
      row.restored_from > 0 && row.restored_from < row.version &&
      typeof mark?.id === "string" && mark.id.trim() && typeof mark.batch === "string" && mark.batch.trim())
    return mark;
}

export function belongsTo(row: Revision, batch: RestoreBatch) {
  const origin = restoreOrigin(row);
  return origin?.id === batch.id && origin.batch === batch.batch;
}

// A snapshot may be restored many times. Resolve the exact committed heads
// from the receipt, never the most recent rollback or a matching title.
export function resolveRestore(rows: Revision[], link: RestoreLink) {
  const stamps = new Map(link.stamps.map(s => [s.id, s.updated_at]));
  if (!stamps.size || stamps.size !== link.stamps.length) return;
  let batch = link.batch;
  let focus: Revision | undefined;
  const matched = new Set<string>();
  for (const row of rows) {
    const { id, updated_at } = row.entry;
    if (!stamps.has(id) || stamps.get(id) !== updated_at) continue;
    const origin = restoreOrigin(row);
    if (!origin || origin.id !== link.id || matched.has(id) || (batch && batch !== origin.batch)) return;
    batch = origin.batch;
    matched.add(id);
    focus ??= row;
  }
  if (!focus || !batch || matched.size !== stamps.size) return;
  const mark = { id: link.id, batch };
  const group = rows.filter(row => belongsTo(row, mark));
  if (new Set(group.map(row => row.entry.id)).size !== group.length ||
      (!link.batch && group.length !== stamps.size)) return;
  return { mark, focus };
}
