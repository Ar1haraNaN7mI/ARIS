import { useMemo } from "react";
import { diffChars } from "diff";

// Bound the work of aligning scattered edits, never the text displayed.
// A wholesale rewrite still gets both complete texts and their common ends.
function highlightEdits(before: string, after: string) {
  const edits = diffChars(before, after, { maxEditLength: 512, timeout: 48 });
  if (edits) {
    return {
      oldText: edits.map(({ added, removed, value }, index) =>
        added ? null : removed ? <mark key={index}>{value}</mark> : value),
      newText: edits.map(({ added, removed, value }, index) =>
        removed ? null : added ? <mark key={index}>{value}</mark> : value),
    };
  }
  const a = Array.from(before);
  const b = Array.from(after);
  let start = 0, end = 0;
  const limit = Math.min(a.length, b.length);
  while (start < limit && a[start] === b[start]) start++;
  while (end < limit - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end++;
  const highlight = (chars: string[]) => <>
    {chars.slice(0, start).join("")}<mark>{chars.slice(start, chars.length - end).join("")}</mark>
    {chars.slice(chars.length - end).join("")}
  </>;
  return { oldText: highlight(a), newText: highlight(b) };
}

export function Difference({ field, before, after, versions, labels }: {
  field: string; before: string; after: string; versions?: [number, number]; labels?: [string, string];
}) {
  const { oldText, newText } = useMemo(() => highlightEdits(before, after), [before, after]);
  return <div className="mt-difference">
    <div><small>{field} · {labels?.[0] ?? (versions ? "v" + versions[0] : "修改前")}</small><p>{oldText}</p></div>
    <div><small>{field} · {labels?.[1] ?? (versions ? "v" + versions[1] : "修改后")}</small><p>{newText}</p></div>
  </div>;
}
