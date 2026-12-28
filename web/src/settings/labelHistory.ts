import { rpc } from "../api";
import type { Revision } from "./memoryOrigins";

type Annotation = { id: string; version: number; updated_at: string; labels: string[] };
export type LabelHistory = {
  labels_supported?: boolean;
  version_labels?: Annotation[];
  labels_unavailable?: string[];
};
type History = LabelHistory & { workspace: string; versions: Revision[] };

export class LabelConflict extends Error {
  constructor(readonly latest: string[]) { super("其他窗口已修改本版标签。"); }
}

function equal(a: string[], b: string[]) {
  return a.length === b.length && a.every((s, i) => s === b[i]);
}
function validLabels(values: unknown): values is string[] {
  return Array.isArray(values) && values.every(x => typeof x === "string" && x.length &&
    x === x.trim() && !/[\u0000-\u001f\u007f-\u009f\u2028\u2029]/.test(x)) && new Set(values).size === values.length;
}

function exact(row: Revision, item?: Annotation) {
  return item?.id === row.entry.id && item.version === row.version && row.action !== "deleted" &&
    item.updated_at === row.entry.updated_at && validLabels(item.labels);
}

// Never join a bookmark by title, matching text or a neighbouring version.
// Malformed data in one note must not hide other notes or imply an empty edit.
export function labelIndex(history?: History) {
  const byRow = new Map<Revision, string[]>(), unavailable = new Set<string>();
  const enabled = history?.labels_supported === true;
  if (history && enabled) {
    const rows = new Map<string, Map<number, Revision>>();
    for (const row of history.versions) {
      let note = rows.get(row.entry.id);
      if (!note) rows.set(row.entry.id, note = new Map());
      if (note.has(row.version)) unavailable.add(row.entry.id);
      note.set(row.version, row);
    }
    const failures = history.labels_unavailable === undefined ? [] : history.labels_unavailable;
    const data = history.version_labels === undefined ? [] : history.version_labels;
    if (!Array.isArray(failures) || failures.some(id => typeof id !== "string") || !Array.isArray(data) ||
        data.some(item => typeof item?.id !== "string")) {
      for (const id of rows.keys()) unavailable.add(id);
    } else {
      for (const id of failures) if (rows.has(id)) unavailable.add(id);
      for (const item of data) {
        const note = rows.get(item.id);
        if (!note) continue;
        const row = note.get(item.version);
        if (!row || byRow.has(row) || !exact(row, item)) unavailable.add(item.id);
        else byRow.set(row, item.labels);
      }
      for (const row of byRow.keys()) if (unavailable.has(row.entry.id)) byRow.delete(row);
    }
  }
  const suggestions = new Set<string>();
  for (const values of byRow.values()) for (const label of values) suggestions.add(label);
  return { byRow, unavailable, enabled, suggestions: Array.from(suggestions) };
}

export function labelOptions(index: ReturnType<typeof labelIndex>, rows: Revision[]) {
  const counts = new Map<string, number>();
  let labeled = 0;
  for (const row of rows) {
    const labels = index.byRow.get(row);
    if (!labels?.length) continue;
    labeled++;
    for (const name of labels) counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  if (!labeled) return [];
  // Separate control values from user text, including literal "*" and "#".
  return [{ value: "*", label: "有标签 · " + labeled }, ...Array.from(counts, ([name, count]) =>
    ({ value: "#" + name, label: name + " · " + count }))];
}

export function relabel<T extends History>(history: T, row: Revision, labels: string[]): T {
  const rest = (history.version_labels ?? []).filter(item => item.id !== row.entry.id || item.version !== row.version);
  if (labels.length) rest.push({ id: row.entry.id, version: row.version, updated_at: row.entry.updated_at, labels });
  return { ...history, version_labels: rest };
}

// A dropped response might already have committed. Read this one note once
// and compare. Never retry a write or resolve someone else's edit silently.
export async function saveVersionLabels(token: string, workspace: string, row: Revision, expected: string[],
    labels: string[], signal: AbortSignal): Promise<void> {
  signal.throwIfAborted();
  if (row.action === "deleted" || !validLabels(labels) || !validLabels(expected))
    throw new Error("请选择保留正文的版本，填写不同的单行标签。");
  const { id, updated_at } = row.entry;
  const changed = "暂时无法核对标签，请刷新历史。";
  try {
    const reply = await rpc<{ workspace: string; version_label: Annotation }>(token,
      "projectMemory/setVersionLabels", { workspace, id, version: row.version, updated_at, expected, labels }, signal);
    signal.throwIfAborted();
    if (reply?.workspace !== workspace || !exact(row, reply.version_label) ||
        !equal(labels, reply.version_label.labels)) throw new Error(changed);
  } catch (failure) {
    signal.throwIfAborted();
    const fresh = await rpc<History>(token, "projectMemory/history", { id }, signal).catch(() => undefined);
    signal.throwIfAborted();
    if (!fresh || fresh.workspace !== workspace || fresh.labels_supported !== true ||
        !Array.isArray(fresh.versions) || fresh.versions.some(v => v?.entry?.id !== id)) throw new Error(changed);
    const match = fresh.versions.find(v => v.version === row.version);
    const index = labelIndex(fresh);
    if (!match || match.action === "deleted" || match.entry.updated_at !== updated_at ||
        index.unavailable.has(id)) throw new Error(changed);
    const current = index.byRow.get(match) ?? [];
    if (equal(current, labels)) return;
    if (!equal(current, expected)) throw new LabelConflict(current);
    throw failure;
  }
}
