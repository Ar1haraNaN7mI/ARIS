import { useMemo, useState } from "react";
import { Timestamp } from "./MergedProposalSources";
import { Difference } from "./MemoryDifference";
import { byline, contentOrigin, proposalSources, type Revision } from "./memoryOrigins";
import { changes } from "./timelineFilters";

type RangeProps = { id: string; history: Revision[]; from: number; to: number };

function Step({ before, row, origin }: { before: Revision; row: Revision; origin: Revision }) {
  const previous = before.entry;
  const next = row.entry;
  const versions: [number, number] = [before.version, row.version];
  const removed = row.action === "deleted";
  const restored = before.action === "deleted";
  const text = removed ? previous : next;
  return <div className="mt-step">
    {origin !== row && <p>原文来自 v{origin.version} · {byline(origin.actor)}</p>}
    {proposalSources(origin).map(p => <p key={p.id}>「{p.name}」提交者 · {byline(p.author)}</p>)}
    {removed || restored ? <>
      <small>{removed ? "删除前的内容" : "恢复后的内容"} · {text.title}</small>
      <p>{text.content}</p>
    </> : <>
      {previous.title !== next.title &&
        <Difference field="标题" before={previous.title} after={next.title} versions={versions} />}
      {previous.content !== next.content &&
        <Difference field="内容" before={previous.content} after={next.content} versions={versions} />}
      {previous.title === next.title && previous.content === next.content && <p>标题与正文未变。</p>}
    </>}
    {previous.source !== next.source && <p>{next.source === "user" ? "改由用户维护" : "改由智能体维护"}</p>}
  </div>;
}

function Steps({ id, history, from, to }: RangeProps) {
  const [selected, setSelected] = useState<number>();
  // Filters can hide interim edits. Reconstruct the range from the complete
  // history of just this note, independently of interleaved project events.
  const { rows, source } = useMemo(() => {
    const note = history.filter(r => r.entry.id === id && r.version <= to);
    return {
      rows: note.filter(r => r.version >= from).reverse(),
      source: new Map(note.map(r => [r.version, r])),
    };
  }, [id, history, from, to]);
  if (rows.length !== to - from + 1 || rows.some((r, i) => r.version !== from + i)) {
    return <p role="status">中间版本记录不完整，请刷新时间线后重试。</p>;
  }
  return <ol>{rows.map((row, i) => {
    const before = rows[i - 1];
    const expanded = selected === row.version;
    const { actor } = row;
    const session = actor.team_id && (actor.session_name || actor.session_id);
    return <li key={row.version}>
      <div className="mt-line">
        <strong>v{row.version}</strong>
        <span>{before ? changes(row, before) : "对比起点"}</span>
        <Timestamp value={row.entry.updated_at} />
        {before && <button type="button" className="sc-button" aria-expanded={expanded}
          aria-label={`查看 v${before.version} → v${row.version} 的改动`}
          onClick={() => setSelected(expanded ? undefined : row.version)}>
          {expanded ? "收起改动" : "查看改动"}
        </button>}
      </div>
      <div>{byline(actor)}{session && " · " + session}</div>
      {before && expanded && <Step before={before} row={row} origin={contentOrigin(row, source)} />}
    </li>;
  })}</ol>;
}

export function MemoryRange(props: RangeProps) {
  const [open, setOpen] = useState(false);
  return <details className="mt-range" onToggle={e => setOpen(e.currentTarget.open)}>
    <summary>逐次查看 v{props.from} → v{props.to}</summary>
    {open && <Steps {...props} />}
  </details>;
}
