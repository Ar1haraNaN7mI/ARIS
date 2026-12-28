import { useState, type ReactNode } from "react";
import { ChevronDownIcon, ChevronRightIcon } from "@radix-ui/react-icons";
import { compareAt, validRecordTime } from "./recordTime";
import type { MemoryPointer as Pointer } from "./types";

export type ResolvedMemory = Pointer & {
  version?: number; title?: string; content?: string; current?: boolean;
  deleted?: boolean; unavailable?: boolean; needs_confirmation?: boolean;
};
type Version = ResolvedMemory & { title: string; content: string; version: number };
export type Pair = { previous: Pointer; current: Pointer };
type Part = { current: string; previous: string; part: number };
export type ChangeSegments = Pair & { segments: { current: string; previous?: string; part?: number }[] };
export type Comparison = { previous: Version; current: Version; parts: Part[] };
export const pointerKey = ({ id, updated_at }: Pointer) => JSON.stringify([id, updated_at]);
export const pairKey = ({ previous, current }: Pair) =>
  JSON.stringify([previous.id, previous.updated_at, current.id, current.updated_at]);
export const pointer = ({ id, updated_at }: Pointer) => ({ id, updated_at });

export function comparisonPair(previous: Pointer, current: Pointer) {
  if (previous.id === current.id && previous.id.trim())
    return { previous: pointer(previous), current: pointer(current) };
}

export function requestedPairs(rows: { pair?: Pair }[]) {
  const pairs = new Map<string, Pair>();
  const starts = new Map<string, number>();
  const ends = new Map<string, number>();
  for (const { pair } of rows) {
    if (!pair || pairs.has(pairKey(pair)) || !validRecordTime(pair.previous.updated_at) ||
        !validRecordTime(pair.current.updated_at) || compareAt(pair.current.updated_at, pair.previous.updated_at) <= 0) continue;
    pairs.set(pairKey(pair), pair);
    const start = pointerKey(pair.previous), end = pointerKey(pair.current);
    starts.set(start, (starts.get(start) ?? 0) + 1);
    ends.set(end, (ends.get(end) ?? 0) + 1);
  }
  for (const [key, pair] of pairs) {
    if (starts.get(pointerKey(pair.previous)) !== 1 || ends.get(pointerKey(pair.current)) !== 1) pairs.delete(key);
  }
  return pairs;
}

function readable(row?: ResolvedMemory): row is Version {
  return !!row && !row.deleted && !row.unavailable && typeof row.title === "string" &&
    typeof row.content === "string" && Number.isSafeInteger(row.version) && (row.version ?? 0) > 0;
}

function checkSegments(change: ChangeSegments, rows: ReadonlyMap<string, ResolvedMemory>): Comparison | undefined {
  const previous = rows.get(pointerKey(change.previous));
  const current = rows.get(pointerKey(change.current));
  if (!readable(previous) || !readable(current) || current.version <= previous.version ||
      !Array.isArray(change.segments)) return;
  let oldOffset = 0, newOffset = 0;
  const parts: Part[] = [];
  for (const segment of change.segments) {
    if (typeof segment?.current !== "string" || !current.content.startsWith(segment.current, newOffset)) return;
    let old = segment.current;
    if ("part" in segment || "previous" in segment) {
      if (segment.part !== parts.length + 1 ||
          typeof segment.previous !== "string" || segment.previous === segment.current) return;
      old = segment.previous;
      parts.push({ part: segment.part, previous: segment.previous, current: segment.current });
    }
    if (!previous.content.startsWith(old, oldOffset)) return;
    newOffset += segment.current.length;
    oldOffset += old.length;
  }
  if (newOffset !== current.content.length || oldOffset !== previous.content.length ||
      (previous.content === current.content && parts.length)) return;
  return { previous, current, parts };
}

// Resolve by exact, requested pointers. A duplicated or missing record must not
// affect a different note, or make unverified diff text visible in the UI.
export function resolveChanges(requested: Map<string, Pointer>, pairs: Map<string, Pair>,
  references: ResolvedMemory[], comparisons?: ChangeSegments[]) {
  const rows = new Map<string, ResolvedMemory>();
  const checked = new Map<string, Comparison>();
  for (const item of references) {
    if (!item) continue;
    const key = pointerKey(item);
    const expected = requested.get(key);
    if (!expected) continue;
    if (rows.has(key) || (item.title != null && typeof item.title !== "string") ||
        (item.content != null && typeof item.content !== "string")) {
      rows.set(key, { ...expected, unavailable: true });
    } else rows.set(key, item);
  }
  if (pairs.size && Array.isArray(comparisons)) {
    const seen = new Set<string>();
    for (const record of comparisons) {
      if (!record?.previous || !record.current) continue;
      const key = pairKey(record);
      if (!pairs.has(key)) continue;
      if (seen.has(key)) { checked.delete(key); continue; }
      seen.add(key);
      const verified = checkSegments(record, rows);
      if (verified) checked.set(key, verified);
    }
  }
  return { rows, checked };
}

function whitespaceHint(text: string) {
  if (text.trim()) return "";
  if (/^ +$/.test(text)) return ` · ${text.length} 个空格`;
  if (/^\t+$/.test(text)) return ` · ${text.length} 个制表符`;
  if (/^\n+$/.test(text)) return ` · ${text.length} 次换行 (LF)`;
  if (/^(\r\n)+$/.test(text)) return ` · ${text.length / 2} 次换行 (CRLF)`;
  return " · 空白";
}

function ChangePart({ label, previous, current }: { label: string; previous: string; current: string }) {
  return <div className="mr-change-part">
    <small>{label}</small>
    {previous && <div><span>变更前{whitespaceHint(previous)}</span><del>{previous}</del></div>}
    {current && <div><span>变更后{whitespaceHint(current)}</span><ins>{current}</ins></div>}
  </div>;
}

export function MemoryChangeComparison({ comparison, label, compare, history, term }: {
  comparison: Comparison; label: string; compare: ReactNode; history: (version: Version) => ReactNode; term: string;
}) {
  const { previous, current, parts } = comparison;
  const renamed = previous.title !== current.title;
  const [manual, setManual] = useState<{ term: string; expanded: boolean }>();
  const unchanged = !renamed && !parts.length;
  const matches = (text: string) => text.toLocaleLowerCase().includes(term);
  const hiddenMatch = !!term && !matches(current.title) && !matches(previous.title) &&
    !parts.some(part => matches(part.current) || matches(part.previous));
  const expanded = manual?.term === term ? manual.expanded : hiddenMatch;
  return <li className="mr-change">
    <div className="mr-labels">
      <span className="mr-cited">{label}</span>
      {current.current === false && <span>此后已更新</span>}
      {current.needs_confirmation && <span className="mr-pending">当前待确认</span>}
    </div>
    {!renamed && <strong>{current.title}</strong>}
    {renamed && <ChangePart label="标题变更" previous={previous.title} current={current.title} />}
    {unchanged ? <div>另存为新版本，标题和正文相同。</div> : !parts.length ? <div>正文未变</div> :
      parts.map(part => <ChangePart key={part.part} label={`第 ${part.part} 处 · ${!part.previous ? "新增" : !part.current ? "删除" : "修改"}`}
        previous={part.previous} current={part.current} />)}
    <div className="mr-change-actions">
      {compare}
      <button type="button" aria-expanded={expanded} onClick={() => setManual({ term, expanded: !expanded })}>
        {expanded ? <ChevronDownIcon /> : <ChevronRightIcon />}{expanded ? "只看改动" : "展开两版原文"}
      </button>
      {hiddenMatch && <span>在原文中匹配</span>}
    </div>
    {expanded && [previous, current].map((row, index) => <div className="mr-change-text" key={row.version}>
      <div className="mr-labels">
        <span>{index ? "变更后" : "变更前"}</span>
        <strong>{row.title}</strong>{history(row)}
      </div>
      <p>{row.content}</p>
    </div>)}
  </li>;
}
