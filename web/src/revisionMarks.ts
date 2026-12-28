import type { Fragment } from "./revisionFragments";
import { nonempty, record } from "./resultDocument";

export type MarkScope = { workspace: string; request: string; before: string; after: string; accept: string };
type Marks = { ids: string[]; stale: boolean; unavailable: boolean };

// Local lookup only. Neither the workspace nor the fragment IDs (which
// contain full file paths) belong in storage keys or values.
function fingerprint(parts: unknown[]) {
  const text = JSON.stringify(parts);
  let a = 2166136261, b = 5381;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    a = Math.imul(a ^ code, 16777619);
    b = Math.imul(b, 33) + code;
  }
  return (a >>> 0).toString(36) + "." + (b >>> 0).toString(36);
}

function keyFor({ workspace, request, before, after, accept }: MarkScope) {
  const parts = [workspace, request, before, after, accept];
  if (parts.every(nonempty)) return "aris.revision.marks.1." + fingerprint(parts);
}

// A timed-out diff can merge several edits. Check the ordered layout as a
// whole before interpreting any saved index in the two immutable editions.
function layout(key: string, fragments: Fragment[], indexes: number[]) {
  return fingerprint([key, indexes, fragments.map(({ path, before, after, coarse }) =>
    [path, before?.start, before?.end, after?.start, after?.end, !!coarse])]);
}

export function readMarks(scope: MarkScope, fragments: Fragment[]): Marks {
  const key = keyFor(scope);
  const unavailable = { ids: [], stale: false, unavailable: true };
  if (!key) return unavailable;
  let raw: string | null;
  try { raw = localStorage.getItem(key); }
  catch { return unavailable; }
  if (raw === null) return { ids: [], stale: false, unavailable: false };

  const stale = { ids: [], stale: true, unavailable: false };
  let saved: unknown;
  try { saved = JSON.parse(raw); }
  catch { return stale; }
  if (!record(saved)) return stale;
  const indexes = saved.indexes;
  if (!Array.isArray(indexes) || !indexes.length || indexes.length > fragments.length ||
      !indexes.every(i => Number.isSafeInteger(i) && i >= 0 && i < fragments.length) ||
      new Set(indexes).size !== indexes.length || saved.layout !== layout(key, fragments, indexes)) return stale;
  return { ids: indexes.map(i => fragments[i].id), stale: false, unavailable: false };
}

export function saveMarks(scope: MarkScope, fragments: Fragment[], ids: string[]): boolean {
  const key = keyFor(scope);
  if (!key) return false;
  try {
    if (!ids.length) localStorage.removeItem(key);
    else {
      const positions = new Map(fragments.map((fragment, i) => [fragment.id, i]));
      const indexes = [...new Set(ids)].map(id => positions.get(id) ?? -1);
      if (positions.size !== fragments.length || indexes.includes(-1)) return false;
      localStorage.setItem(key, JSON.stringify({ indexes, layout: layout(key, fragments, indexes) }));
    }
    return true;
  } catch { return false; }
}
