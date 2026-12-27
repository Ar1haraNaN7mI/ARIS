import { useId, useMemo, useState, type ReactNode } from "react";
import { ChevronRightIcon } from "@radix-ui/react-icons";
import { Difference } from "./settings/MemoryDifference";
import { nonempty, sourceLink } from "./resultDocument";
import { changedSections } from "./resultSections";
import type { ResultSource } from "./types";
import "./result-changes.css";

export type ResultDocument = {
  result: Omit<ResultSource, "relation">;
  text: string;
  files: { path: string; text: string; sha256: string }[];
  references: { url: string }[];
};

type Part = { path?: string; old?: string; next?: string };
type Statement = { text: string; section: string; count: number; numbers: { start: number; value: string }[] };
type Change = { old?: Statement; next?: Statement };

function links(document: ResultDocument) {
  return new Set(document.references.map(sourceLink).filter(nonempty));
}

function compare(before: ResultDocument, current: ResultDocument) {
  const oldFiles = new Map(before.files.map(file => [file.path, file.text]));
  const newFiles = new Map(current.files.map(file => [file.path, file.text]));
  const files: Part[] = [];
  for (const path of new Set([...oldFiles.keys(), ...newFiles.keys()])) {
    const old = oldFiles.get(path), next = newFiles.get(path);
    if (old !== next) files.push({ path, old, next });
  }
  const body = before.text === current.text ? undefined : { old: before.text, next: current.text };
  const oldUrls = links(before), newUrls = links(current);
  const added = [...newUrls].filter(url => !oldUrls.has(url));
  const removed = [...oldUrls].filter(url => !newUrls.has(url));
  const parts: Part[] = body ? [body, ...files] : files;
  return { body, files, parts, added, removed };
}

// Keep the exact text and units. Numeric identifiers, calendar labels and
// links stay in the comparison key, so Q1 cannot silently turn into Q2.
const numeric = /https?:\/\/[^\s<>()，。！？；]+|\d{4}[-/.]\d{1,2}[-/.]\d{1,2}|[+−-]?(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?(?:[eE][+-]?\d+)?/giu;
function statements(content: string) {
  const grouped = new Map<string, Map<string, Statement>>();
  const headings: string[] = [];
  let section = "";
  for (const line of content.split(/\r\n?|\n/u)) {
    const heading = /^(#{1,6})\s+(.+)$/u.exec(line.trim());
    if (heading) {
      headings.length = heading[1].length - 1;
      headings.push(heading[2]);
      section = headings.filter(Boolean).join(" / ");
    }
    const lineText = line.replace(/^\s*\d+[.)、]\s+/u, "");
    for (const phrase of lineText.split(/[。！？；;]|[.!?](?=\s|$)/u)) {
      const text = phrase.trim();
      if (!/\d/u.test(text)) continue;
      const numbers: Statement["numbers"] = [];
      const skeleton = text.replace(numeric, (value: string, start: number) => {
        if (/^https?:|^\d{4}[-/.]\d{1,2}[-/.]/iu.test(value)) return value;
        const end = start + value.length;
        if (/[a-z_#第]/iu.test(text[start - 1] ?? "") ||
            /[年月日季周]/u.test(text[end] ?? "") ||
            /(?:产品|型号|编号|第)\s*$/u.test(text.slice(Math.max(0, start - 6), start)) ||
            (/^\d{4}$/u.test(value) && /[-/.]/u.test(text[end] ?? ""))) return value;
        numbers.push({ start, value });
        return "\0";
      });
      if (!numbers.length) continue;
      // Bare values with no metric name are insertions/removals only.
      const key = JSON.stringify([section, /\p{L}/u.test(skeleton) ? skeleton : text]);
      let group = grouped.get(key);
      if (!group) { group = new Map(); grouped.set(key, group); }
      const existing = group.get(text);
      if (existing) existing.count++;
      else group.set(text, { text, section, count: 1, numbers });
    }
  }
  return grouped;
}

// Cancel equal occurrences first, independently per document and section.
// Repeated labels without a unique counterpart remain separate statements.
function numericChanges(part: Part): Change[] {
  const old = statements(part.old ?? ""), next = statements(part.next ?? "");
  const rows: Change[] = [];
  for (const key of new Set([...old.keys(), ...next.keys()])) {
    const a = old.get(key), b = next.get(key);
    for (const item of a?.values() ?? []) {
      const same = b?.get(item.text);
      if (!same) continue;
      const count = Math.min(same.count, item.count);
      item.count -= count;
      same.count -= count;
    }
    const removed = [...(a?.values() ?? [])].filter(item => item.count);
    const added = [...(b?.values() ?? [])].filter(item => item.count);
    if (removed.length === 1 && added.length === 1 && removed[0].count === added[0].count)
      rows.push({ old: removed[0], next: added[0] });
    else {
      for (const item of removed) rows.push({ old: item });
      for (const item of added) rows.push({ next: item });
    }
  }
  return rows;
}

function Highlight({ item, other }: { item: Statement; other?: Statement }) {
  const pieces: ReactNode[] = [];
  let offset = 0;
  item.numbers.forEach(({ start, value }, i) => {
    if (other?.numbers[i]?.value === value) return;
    pieces.push(item.text.slice(offset, start), <mark key={start}>{value}</mark>);
    offset = start + value.length;
  });
  return <>{pieces}{item.text.slice(offset)}</>;
}

function Numbers({ parts }: { parts: Part[] }) {
  const changes = useMemo(() => parts.flatMap(part => numericChanges(part).map(row => ({ ...row, path: part.path }))), [parts]);
  const [limit, setLimit] = useState(12);
  if (!changes.length) return <div>未发现有变化的数字表述。</div>;
  return <div>
    <small>按正文和各文件分别核对。措辞、单位或指标不同的表述分列为新增和移除。</small>
    {changes.slice(0, limit).map(({ old, next, path }, i) => {
      const item = (old ?? next)!;
      return <div className="rcg-claim" key={i}>
        <strong>{old && next ? "变更" : old ? "移除" : "新增"} · {path ? "文件 " + path : "正文"}
          {item.section && " · " + item.section}{item.count > 1 && " × " + item.count}</strong>
        {old && <div className="rcg-old"><small>原稿</small><Highlight item={old} other={next} /></div>}
        {next && <div className="rcg-next"><small>当前稿</small><Highlight item={next} other={old} /></div>}
      </div>;
    })}
    {changes.length > limit && <button type="button" onClick={() => setLimit(limit + 12)}>更多数字表述（剩余 {changes.length - limit} 条）</button>}
  </div>;
}

function Expand({ label, children }: { label: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  return <div className="rcg-entry">
    <button type="button" aria-expanded={open} aria-controls={id} onClick={() => setOpen(value => !value)}>
      <ChevronRightIcon aria-hidden="true" />{label}
    </button>
    <div id={id} hidden={!open}>{open && children}</div>
  </div>;
}

function TextChange({ part, heading }: { part: Part; heading?: string }) {
  const { path, old, next } = part;
  const field = heading || path || "正文";
  const label = heading ? (old == null ? "新增 · " : next == null ? "移除 · " : "修改 · ") + heading
    : !path ? "正文已修改" : (old == null ? "新增文件 · " : next == null ? "移除文件 · " : "修改文件 · ") + path;
  return <Expand label={label}>
    {old != null && next != null
      ? <Difference field={field} before={old} after={next} labels={["原稿", "当前稿"]} />
      : <div className={old == null ? "rcg-next" : "rcg-old"}>
          <small>{old == null ? "当前稿" : "原稿"}</small>
          <pre>{(old ?? next) || "空文件"}</pre>
        </div>}
  </Expand>;
}

export function ResultChanges({ before, current }: { before: ResultDocument; current: ResultDocument }) {
  const { body, files, parts, added, removed } = useMemo(() => compare(before, current), [before, current]);
  const sections = useMemo(() => parts.flatMap(part =>
    changedSections(part.old ?? "", part.next ?? "").map(row => ({
      heading: (part.path || "正文") + " · " + row.label,
      old: row.before, next: row.after,
    }))), [parts]);
  const inserted = files.filter(file => file.old == null).length;
  const deleted = files.filter(file => file.next == null).length;
  const sourcesChanged = !!(added.length || removed.length);
  return <section className="result-changes" aria-label="成果差异"
    key={JSON.stringify([before.result.result_id, current.result.result_id])}>
    {!parts.length && !sourcesChanged ? <strong>正文、文件和可用来源链接相同</strong> : <>
      <div className="rcg-overview">
        <strong>{body ? "正文有变化" : "正文相同"}</strong>
        <span>{files.length ? "文件修改 " + (files.length - inserted - deleted) + " · 新增 " + inserted + " · 移除 " + deleted : "文件相同"}</span>
        <span>{sourcesChanged ? "来源链接新增 " + added.length + " · 移除 " + removed.length : "来源链接相同"}</span>
      </div>
      {sections.length > 0 && <Expand label={"重点段落变化 · " + sections.length + " 处"}>
        {sections.map((section, i) => <TextChange key={i} part={section} heading={section.heading} />)}
      </Expand>}
      {parts.some(part => /\d/u.test(part.old ?? "") || /\d/u.test(part.next ?? "")) &&
        <Expand label="核对数字表述"><Numbers parts={parts} /></Expand>}
      {body && <TextChange part={body} />}
      {files.map(part => <TextChange key={part.path} part={part} />)}
      {sourcesChanged && <Expand label="查看来源链接变化">
        {[...added, ...removed].map((url, index) => <div className="rcg-link" key={url}>
          <span>{index < added.length ? "新增" : "移除"}</span>
          <a href={url} target="_blank" rel="noopener noreferrer">{url}</a>
        </div>)}
      </Expand>}
    </>}
  </section>;
}
