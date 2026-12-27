type Change = { label: string; before?: string; after?: string };
type Group = { label: string; before: string[]; after: string[] };

// Exact titles only. A recommendation embedded in prose is not a section.
const label = /^((?:核心|主要|最终|研究|初步)?结论|(?:行动|具体|操作|下一步|改进|决策)?建议|(?:关键|主要|核心|研究)?发现|(?:最终|关键)?决策|(?:执行|内容)?摘要|结论与建议|下一步行动|conclusions?|recommendations?|(?:key |main )?findings|decisions?|(?:executive )?summary|abstract|key takeaways|next steps)(?:\s*[:：]\s*(.*))?$/iu;
const marker = /^(?:[-+*]\s+|[（(][\d一二三四五六七八九十]+[）)]|[\d一二三四五六七八九十]+[.、)）](?!\d))\s*/u;

function scan(text: string, side: "before" | "after", groups: Map<string, Group>) {
  const parents: string[] = [];
  let fence = "";
  let active: { group: Group; lines: string[]; heading: boolean } | undefined;
  function finish() {
    if (!active) return;
    const content = active.lines.join("\n").trim();
    if (content) active.group[side].push(content);
    active = undefined;
  }
  for (const raw of text.split(/\r\n?|\n/u)) {
    const line = raw.trim();
    const run = /^(`{3,}|~{3,})/u.exec(fence ? line : line.replace(marker, ""))?.[0];
    if (fence) {
      if (run?.startsWith(fence) && run === line) fence = "";
      continue;
    }
    if (/^(?: {4}| *\t)|^ {0,3}>/u.test(raw)) continue;
    if (run) { fence = run; continue; }
    const heading = /^(#{1,6})\s+(.+)$/u.exec(line);
    const title = heading ? heading[2].replace(/\s+#+$/u, "") : line;
    const plain = title.replace(marker, "").replace(/^(\*\*|__)(.+?)\1/u, "$2").trim().replace(marker, "");
    const match = label.exec(plain);
    if (!heading && !match) {
      if (!line && !active?.heading && active?.lines.length) finish();
      else if (line || active?.lines.length) active?.lines.push(raw);
      continue;
    }
    finish();
    if (heading) parents.length = heading[1].length - 1;
    if (match) {
      const context = parents.filter(Boolean);
      const key = JSON.stringify([...context, match[1].toLowerCase()]);
      let group = groups.get(key);
      if (!group) {
        group = { label: [...context, match[1]].join(" / "), before: [], after: [] };
        groups.set(key, group);
      }
      active = { group, lines: match[2] ? [match[2]] : [], heading: !!heading };
      if (!heading && match[2]) finish();
    }
    if (heading) parents.push(match?.[1] ?? title);
  }
  finish();
}

export function changedSections(oldText: string, newText: string): Change[] {
  const groups = new Map<string, Group>();
  scan(oldText, "before", groups);
  scan(newText, "after", groups);
  const changes: Change[] = [];
  for (const { label, before, after } of groups.values()) {
    if (before.length === 1 && after.length === 1) {
      if (before[0] !== after[0]) changes.push({ label, before: before[0], after: after[0] });
      continue;
    }
    // Repeated labels stay ambiguous even after equal occurrences cancel out.
    const counts = new Map<string, number>();
    for (const text of before) counts.set(text, (counts.get(text) ?? 0) - 1);
    for (const text of after) counts.set(text, (counts.get(text) ?? 0) + 1);
    for (const [text, count] of counts)
      for (let i = 0; i < Math.abs(count); i++)
        changes.push(count < 0 ? { label, before: text } : { label, after: text });
  }
  return changes;
}
