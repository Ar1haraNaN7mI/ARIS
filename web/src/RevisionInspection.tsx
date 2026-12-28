import { useEffect, useState, useMemo, useId, type ReactNode } from "react";
import { BookmarkIcon, BookmarkFilledIcon, ChevronRightIcon, MagnifyingGlassIcon } from "@radix-ui/react-icons";
import { errorText } from "./api";
import { revisionTurns } from "./revisionLookup";
import { compareDispatch, labels, type Comparison } from "./revisionComparison";
import { readMarks, saveMarks, type MarkScope } from "./revisionMarks";
import type { Fragment } from "./revisionFragments";
import { RevisionFragmentCard } from "./RevisionFragmentCard";
import type { Dispatch } from "./revisionHistoryModel";
import type { RevisionItem } from "./revisionPlan";
import "./revision-inspection.css";

type Props = {
  token: string; workspace: string; dispatch: Dispatch; disabled: boolean;
  onPrepare?: (items: RevisionItem[]) => void;
  renderEvidence?: (turn: string) => ReactNode;
};

// Each loader is mounted for one immutable dispatch/turn. Collapse, refresh
// and project changes cancel pending reads, including a queued StrictMode read.
function Load<T>({ fetch, children }: {
  fetch: (signal: AbortSignal) => Promise<T>; children: (value: T) => ReactNode;
}) {
  const [value, set] = useState<{ data: T } | { error: string }>();
  const [attempt, retry] = useState(0);
  useEffect(() => {
    const request = new AbortController();
    const { signal } = request;
    const timer = setTimeout(() => { request.abort(); set({ error: "读取修订记录超时。" }); }, 30_000);
    queueMicrotask(async () => {
      if (signal.aborted) return;
      try {
        const data = await fetch(signal);
        if (!signal.aborted) set({ data });
      } catch (error) {
        if (!signal.aborted) set({ error: errorText(error) || "未能读取本轮记录。" });
      } finally { clearTimeout(timer); }
    });
    return () => { clearTimeout(timer); request.abort(); };
  }, [attempt]);
  if (!value) return <p role="status">正在核对本次派工与作者交付…</p>;
  if ("error" in value) return <p role="alert">{value.error} <button type="button" className="ri-button"
    onClick={() => { set(undefined); retry(a => a + 1); }}>重新读取</button></p>;
  return children(value.data);
}

export function RevisionInspection(props: Props) {
  const { token, workspace, dispatch } = props;
  return <section className="ri-panel" aria-label="按修订意见查看改动">
    <Load key={JSON.stringify([token, workspace, dispatch.id])}
      fetch={signal => revisionTurns(token, workspace, dispatch, signal)}>
      {turns => turns.length ? <Turns {...props} turns={turns} /> :
        <p>还没有可核对的已结束轮次。作者交付后，请刷新派工记录。</p>}
    </Load>
  </section>;
}

function Turns({ turns, ...props }: Props & { turns: string[] }) {
  const [turn, select] = useState(turns.at(-1)!);
  const { token, workspace, dispatch } = props;
  return <>
    {turns.length > 1 && <label className="ri-tools">执行轮次
      <select value={turn} onChange={e => select(e.currentTarget.value)}>
        {turns.map((id, i) => <option value={id} key={id}>第 {i + 1} 轮 · {id}</option>)}
      </select>
    </label>}
    <Load key={turn} fetch={signal => compareDispatch(token, workspace, dispatch, turn, signal)}>
      {comparison => <Inspector {...props} pair={comparison} />}
    </Load>
  </>;
}

function Inspector({ workspace, dispatch, disabled, onPrepare, renderEvidence, pair }: Props & { pair: Comparison }) {
  const { entries, fragments, before, after, beforeNotes, afterNotes } = pair;
  const [index, select] = useState(0);
  const [evidence, show] = useState(false);
  const [scopes] = useState(() => dispatch.items.map(({ thread }): MarkScope => ({
    workspace, request: dispatch.id, before: before.result.result_id, after: after.result.result_id,
    accept: thread.messages.at(-1)!.id,
  })));
  const [marks, update] = useState(() => scopes.map(scope => readMarks(scope, fragments)));
  const needs = (i: number) => !marks[i].ids.length && !entries[i].focus && entries[i].state !== "retained";
  const pending = dispatch.items.filter((_, i) => needs(i));
  const mark = marks[index];
  const change = (ids: string[]) => {
    const saved = saveMarks(scopes[index], fragments, ids);
    update(all => all.map((prior, i) => i === index ? { ids, unavailable: !saved, stale: false } : prior));
  };
  const annotation = entries[index];
  const { thread, note } = dispatch.items[index];
  const { reader } = thread.binding;
  const auto = entries.filter(e => e.focus).length;
  const linked = new Set([...mark.ids, annotation.focus?.id]);
  const selected = fragments.filter(f => linked.has(f.id));
  const [question, reply, accepted] = thread.messages.slice(-3);
  const position = annotation.focus;
  function render(fragment: Fragment) {
    const pinned = mark.ids.includes(fragment.id);
    const hit = position?.id === fragment.id ? position : undefined;
    return <RevisionFragmentCard key={fragment.id} fragment={fragment} highlight={hit}>
      {hit && <strong>引文在{hit.side === "before" ? "原稿" : "新稿"}第 {hit.line} 行</strong>}
      <button className="ri-button" type="button" aria-pressed={pinned}
        onClick={() => change(pinned ? mark.ids.filter(id => id !== fragment.id) : [...mark.ids, fragment.id])}>
        {pinned ? <BookmarkFilledIcon /> : <BookmarkIcon />}{pinned ? "取消标记" : "标记到第 " + (index + 1) + " 条"}
      </button>
    </RevisionFragmentCard>;
  }
  return <>
    <div className="ri-tools">
      <strong>{fragments.length} 处改动 · 引文定位 {auto}/{entries.length} 条</strong>
      {!!pending.length && <button type="button" className="ri-button" onClick={() => {
        for (let d = 1; d <= entries.length; d++) {
          const next = (index + d) % entries.length;
          if (needs(next)) { select(next); break; }
        }
      }}>下一条待核对（{pending.length}）<ChevronRightIcon /></button>}
    </div>
    <details className="ri-meta">
      <summary>底稿与交付轮次{(beforeNotes || afterNotes) && " · 另看修订说明"}</summary>
      <p>本次派工底稿 <code>{before.result.turn_id}</code></p>
      <p>作者交付 <code>{after.result.turn_id}</code></p>
      {(beforeNotes || afterNotes) && <p>以下说明单独展示。引文仅在稿件正文和交付文件中查找。</p>}
      {beforeNotes && <pre>{beforeNotes}</pre>}
      {afterNotes && <pre>{afterNotes}</pre>}
    </details>
    {renderEvidence && <button type="button" className="ri-button" aria-expanded={evidence}
      disabled={disabled && !evidence} onClick={() => show(!evidence)}>
      本轮模型回执与项目记忆<ChevronRightIcon aria-hidden="true" />
    </button>}
    {evidence && renderEvidence?.(after.result.turn_id)}
    <div className="ri-index" role="group" aria-label="选择修订意见">
      {entries.map((e, i) => <button type="button" key={scopes[i].accept} aria-pressed={i === index}
        className="ri-button" onClick={() => select(i)}>
        {i + 1} · {marks[i].ids.length ? "已标记" : e.focus ? "已定位" : e.state === "retained" ? "原稿已有" : "待核对"}
      </button>)}
    </div>
    <div className="ri-summary" aria-live="polite">
      <strong>第 {index + 1} 条 · <bdi>{reader.agent_name || reader.agent_id}</bdi></strong>
      <p dir="auto">{question.text}</p>
      {note.trim() && <p dir="auto">补充要求 · {note}</p>}
      <details>
        <summary>协商答复与采纳原文</summary>
        <p dir="auto">{reply.text}</p><p dir="auto">{accepted.text || "已采纳"}</p>
      </details>
      <div className="ri-label">{labels[annotation.state]}</div>
      {annotation.statement && <p dir="auto">作者说明 · {annotation.statement}</p>}
      {mark.stale && <p>改动分段已变化，请重新标记。<button type="button" className="ri-button"
        onClick={() => change([])}>清空失效标记</button></p>}
      {mark.unavailable && <p role="status">浏览器无法保存标记，当前面板关闭后需重新核对。</p>}
    </div>
    <div key={index}>
      {selected.map(render)}
      {!fragments.length && <p>这两版的稿件正文与文件内容相同。</p>}
      {!!fragments.length && <p className="ri-hint">标记仅保存在本机浏览器。引文和标记用于定位，是否解决请对照意见判断。</p>}
      {fragments.length > selected.length && <Finder fragments={fragments.filter(f => !linked.has(f.id))}
        render={render} initial={!selected.length} />}
    </div>
    {onPrepare && <div className="ri-tools ri-prepare">
      <button type="button" className="ri-button" disabled={disabled}
        onClick={() => onPrepare([dispatch.items[index]])}>将第 {index + 1} 条加入修订草稿</button>
      {pending.length > 1 && <button type="button" className="ri-button" disabled={disabled}
        onClick={() => onPrepare(pending)}>加入全部待核对意见（{pending.length}）</button>}
    </div>}
  </>;
}

function Finder({ fragments, render, initial }: {
  fragments: Fragment[]; render: (value: Fragment) => ReactNode; initial: boolean;
}) {
  const id = useId();
  const [open, show] = useState(initial), [query, search] = useState(""), [limit, more] = useState(4);
  const filtered = useMemo(() => {
    const key = query.trim().toLowerCase();
    if (!key || !open) return fragments;
    return fragments.filter(f => [f.path ?? "正文", f.before?.text, f.before?.heading, f.after?.text, f.after?.heading]
      .some(field => field?.toLowerCase().includes(key)));
  }, [fragments, query, open]);
  return <>
    <button className="ri-button" type="button" aria-expanded={open} aria-controls={open ? id : undefined}
      onClick={() => show(!open)}><MagnifyingGlassIcon />查找其他改动（{fragments.length}）</button>
    {open && <div id={id}>
      <input type="search" className="ri-search" placeholder="搜索文件、章节或改动原文" aria-label="查找改动"
        value={query} onChange={e => { search(e.currentTarget.value); more(4); }} />
      {filtered.slice(0, limit).map(render)}
      {!filtered.length && <p>没有符合条件的改动。</p>}
      {limit < filtered.length && <button type="button" className="ri-button" onClick={() => more(limit + 4)}>
        更多改动（剩余 {filtered.length - limit} 处）</button>}
    </div>}
  </>;
}
