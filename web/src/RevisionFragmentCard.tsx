import { useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ChevronRightIcon } from "@radix-ui/react-icons";
import { diffChars } from "diff";
import type { Fragment } from "./revisionFragments";
import "./revision-fragment-card.css";

type Side = "before" | "after";
type Props = { fragment: Fragment; highlight?: { side: Side; quote: string }; children?: ReactNode };
type Span = { start: number; end: number };

// Bound layout and character alignment work, never the underlying text. Large
// blocks keep both full texts accessible by page, with no array of lines.
const pageSize = 4096;
function edits({ before, after, coarse }: Fragment) {
  if (!before || !after || coarse || Math.max(before.text.length, after.text.length) > pageSize) return;
  const changes = diffChars(before.text, after.text, { maxEditLength: 96, timeout: 8 });
  if (!changes) return;
  const removed: Span[] = [], inserted: Span[] = [];
  let a = 0, b = 0;
  for (const change of changes) {
    const width = change.value.length;
    if (change.removed) removed.push({ start: a, end: a + width });
    if (change.added) inserted.push({ start: b, end: b + width });
    if (!change.added) a += width;
    if (!change.removed) b += width;
  }
  return { before: removed, after: inserted };
}

function excerpt(text: string, start: number, end: number, spans: Span[] | undefined, side: Side) {
  if (!spans?.length) return text.slice(start, end);
  const Tag = side === "before" ? "del" : "ins";
  const parts: ReactNode[] = [];
  let cursor = start;
  for (const span of spans) {
    const from = Math.max(start, span.start), to = Math.min(end, span.end);
    if (from >= to) continue;
    if (from > cursor) parts.push(text.slice(cursor, from));
    parts.push(<Tag key={from}>{text.slice(from, to)}</Tag>);
    cursor = to;
  }
  if (cursor < end) parts.push(text.slice(cursor, end));
  return parts;
}

function TextSide({ value, side, quote, spans }: {
  value: NonNullable<Fragment[Side]>; side: Side; quote?: string; spans?: Span[];
}) {
  const { start, end, heading, text } = value;
  const label = side === "before" ? "修改前" : "修改后";
  const [position, setPosition] = useState<{ text: string; quote?: string; match: number; page?: number }>();
  const active = position?.text === text && position.quote === quote ? position : undefined;
  const first = useMemo(() => quote ? text.indexOf(quote) : -1, [quote, text]);
  const match = active?.match ?? first;
  const next = useMemo(() => match < 0 || !quote ? -1 : text.indexOf(quote, match + 1), [match, quote, text]);
  // Shift page boundaries so a matching quote starts near the top, even
  // when its first and last characters straddle the usual boundary.
  const margin = Math.min(60, Math.max(0, pageSize - (quote?.length ?? 0)));
  const shifted = match >= 0 && match + (quote?.length ?? 0) > pageSize
    ? Math.max(0, match - margin) % pageSize : 0;
  const lead = shifted < pageSize / 4 ? shifted + pageSize : shifted;
  const pages = 1 + Math.max(0, Math.ceil((text.length - lead) / pageSize));
  const target = match < lead ? 0 : 1 + Math.floor((match - lead) / pageSize);
  const page = active?.page ?? target;
  function boundary(n: number) {
    if (n <= 0) return 0;
    if (n >= pages) return text.length;
    const p = lead + (n - 1) * pageSize;
    // Keep surrogate pairs and Windows line endings on one page.
    return /[\uDC00-\uDFFF]/.test(text[p]) || (text[p] === "\n" && text[p - 1] === "\r") ? p - 1 : p;
  }
  const from = boundary(page), to = boundary(page + 1);
  const left = Math.max(from, match), right = Math.min(to, match + (quote?.length ?? 0));
  const marked = match >= 0 && left < right;
  const body = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const pane = body.current;
    if (!pane) return;
    const mark = pane.querySelector("mark");
    pane.scrollTop = mark ? Math.max(0, mark.offsetTop - 32) : 0;
  }, [page, match, text, quote]);
  const show = (page: number) => setPosition({ text, quote, match, page });
  return <div className="rfc-side" data-side={side}>
    <div className="rfc-caption">
      <strong><span aria-hidden="true">{side === "before" ? "−" : "+"}</span> {label}</strong>
      <span>第 {start === end ? start : start + "–" + end} 行</span>
      {heading && <bdi>{heading}</bdi>}
    </div>
    <div ref={body} className="rfc-text" dir="auto" role="group" aria-label={label + "原文"}>
      {!text.length ? <small>内容为空</small> : marked ? <>
        {excerpt(text, from, left, spans, side)}
        <mark>{excerpt(text, left, right, spans, side)}</mark>
        {excerpt(text, right, to, spans, side)}
      </> : excerpt(text, from, to, spans, side)}
    </div>
    {quote && match < 0 && <small>在{label}原文中未找到这段引文。</small>}
    {(pages > 1 || next >= 0 || first !== match) && <div className="rfc-tools">
      {pages > 1 && <>
        <button type="button" disabled={page === 0} aria-label={label + "上一页"} onClick={() => show(page - 1)}>上一页</button>
        <span aria-live="polite">{page + 1} / {pages}</span>
        <button type="button" disabled={page + 1 === pages} aria-label={label + "下一页"} onClick={() => show(page + 1)}>下一页</button>
      </>}
      {match >= 0 && page !== target && <button type="button" onClick={() => show(target)}>回到引文</button>}
      {page === target && next >= 0 && <button type="button"
        onClick={() => setPosition({ text, quote, match: next })}>下一处匹配</button>}
      {page === target && next < 0 && first !== match &&
        <button type="button" onClick={() => setPosition(undefined)}>首处匹配</button>}
    </div>}
  </div>;
}

export function RevisionFragmentCard({ fragment, highlight, children }: Props) {
  const id = useId();
  const [open, setOpen] = useState(true);
  const { path, before, after } = fragment;
  const changes = useMemo(() => edits(fragment), [fragment.coarse, before?.text, after?.text]);
  useLayoutEffect(() => setOpen(true), [fragment.id, highlight?.side, highlight?.quote]);
  if (!before && !after) return null;
  const location = path ?? "正文";
  const action = before && after ? "修改" : after ? "新增" : "删除";
  return <div className="rfc-card">
    <button className="rfc-head" type="button" aria-expanded={open} aria-controls={open ? id : undefined}
      onClick={() => setOpen(v => !v)}>
      <ChevronRightIcon aria-hidden="true" />
      <strong>{action}</strong>
      <bdi>{location}</bdi>
      {!open && <small>{before ? "原稿第 " + before.start + " 行" : "新稿第 " + after!.start + " 行"}</small>}
      {before && after && !changes && <small>整段对照</small>}
    </button>
    {open && <div id={id} className="rfc-sides">{(["before", "after"] as const).map(side => {
      const value = fragment[side];
      return value && <TextSide key={side} side={side} value={value}
        spans={changes?.[side]} quote={highlight?.side === side ? highlight.quote : undefined} />;
    })}</div>}
    {children != null && <div className="rfc-controls">{children}</div>}
  </div>;
}
