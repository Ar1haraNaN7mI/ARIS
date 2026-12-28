import { diffArrays } from "diff";
import type { ResultDocument } from "./ResultChanges";

export type FragmentSide = { start: number; end: number; text: string; heading: string };
export type Fragment = { id: string; path: string | null; before?: FragmentSide; after?: FragmentSide; coarse?: boolean };

// Both sides advance independently. Scan headings once, including the line
// at which the change starts, so a renamed section carries both titles.
function headings(lines: string[]) {
  const parents: string[] = [];
  let next = 0, fence = "";
  return (index: number) => {
    while (next <= index) {
      const line = lines[next++].trimEnd();
      if (/^(?: {4}| *\t)/u.test(line)) continue;
      const run = /^ {0,3}(`{3,}|~{3,})/u.exec(line)?.[1];
      if (fence) {
        if (run?.startsWith(fence) && line.trimStart() === run) fence = "";
        continue;
      }
      if (run) { fence = run; continue; }
      const atx = /^ {0,3}(#{1,6})(?:[ \t]+(.*))?$/u.exec(line);
      let depth: number, title: string;
      if (atx) {
        depth = atx[1].length;
        title = (atx[2] ?? "").replace(/(?:^|\s)#+$/u, "");
      } else {
        if (!line || /^ *(?:>|[-+*] |\d+[.)] )/u.test(line)) continue;
        const underline = /^ {0,3}(=+|-+)$/u.exec(lines[next]?.trimEnd() ?? "");
        if (!underline) continue;
        depth = underline[1][0] === "=" ? 1 : 2;
        title = line;
        next++;
      }
      parents.length = depth - 1;
      parents.push(title.trim().replace(/^(\*\*|__|`)(.+)\1$/u, "$2"));
    }
    return parents.filter(Boolean).join(" / ");
  };
}

// Keep each terminator on its own line. A trailing newline doesn't create
// an extra line, and changing only CRLF to LF is a real edit.
function lines(text?: string): string[] {
  return text?.match(/[^\r\n]+(?:\r\n?|\n)?|\r\n?|\n/gu) ?? [];
}

function compare(path: string | null, before: string | undefined, after: string | undefined, out: Fragment[]) {
  if (before === after) return;
  const old = lines(before), current = lines(after);
  // An empty file still has an addressable first line when created or removed.
  if (!old.length && !current.length) (before === undefined ? current : old).push("");
  const oldHeading = headings(old), newHeading = headings(current);
  let start = 0, oldEnd = old.length, newEnd = current.length;
  while (start < oldEnd && start < newEnd && old[start] === current[start]) start++;
  while (oldEnd > start && newEnd > start && old[oldEnd - 1] === current[newEnd - 1]) {
    oldEnd--;
    newEnd--;
  }

  let a = start, b = start;
  function emit(endA: number, endB: number, coarse = false) {
    if (a === endA && b === endB) return;
    const fragment: Fragment = { id: JSON.stringify([path, a, endA, b, endB]), path };
    if (a < endA) fragment.before = { start: a + 1, end: endA, text: old.slice(a, endA).join(""), heading: oldHeading(a) };
    if (b < endB) fragment.after = { start: b + 1, end: endB, text: current.slice(b, endB).join(""), heading: newHeading(b) };
    if (coarse) fragment.coarse = true;
    out.push(fragment);
  }
  if (start === oldEnd || start === newEnd) return emit(oldEnd, newEnd);

  // Limit alignment work only. Even a wholesale rewrite keeps its full
  // changed middle on both sides without the identical prefix or suffix.
  const changes = diffArrays(old.slice(start, oldEnd), current.slice(start, newEnd), { maxEditLength: 512, timeout: 48 });
  if (!changes) return emit(oldEnd, newEnd, true);
  let i = start, j = start;
  for (const { added, removed, count } of changes) {
    if (added) j += count;
    else if (removed) i += count;
    else {
      emit(i, j);
      i += count;
      j += count;
      a = i;
      b = j;
    }
  }
  emit(i, j);
}

export function revisionFragments(before: ResultDocument, after: ResultDocument): Fragment[] {
  const out: Fragment[] = [];
  compare(null, before.text, after.text, out);
  const old = new Map(before.files.map(file => [file.path, file.text]));
  const current = new Map(after.files.map(file => [file.path, file.text]));
  for (const path of new Set([...old.keys(), ...current.keys()])) compare(path, old.get(path), current.get(path), out);
  return out;
}
