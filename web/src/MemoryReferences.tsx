import { lazy, Suspense, useEffect, useRef, useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import {
  BookmarkIcon, ChevronRightIcon, CounterClockwiseClockIcon, MagnifyingGlassIcon,
  QuoteIcon, ReaderIcon, ReloadIcon,
} from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { matchesResultSource, MemoryResultSources } from "./MemoryResultSources";
import { changeLabels, memoryReviewDraft, updateExplanation, updateLabel, type MemoryUpdateEvent } from "./memoryTrace";
import type { MemoryPointer as Pointer, MemoryReference } from "./types";
import "./memory-references.css";

const MemoryTimeline = lazy(() => import("./settings/MemoryTimeline").then(({ MemoryTimeline }) => ({ default: MemoryTimeline })));

type Props = { token?: string; workspace?: string; references: MemoryReference[] };
type Resolved = Pointer & {
  version?: number;
  title?: string;
  content?: string;
  current?: boolean;
  deleted?: boolean;
  unavailable?: boolean;
  needs_confirmation?: boolean;
};
const keyOf = ({ id, updated_at }: Pointer) => JSON.stringify([id, updated_at]);
type DisplayRow = Pointer & Partial<MemoryReference> & { label?: string };
const priority = (ref: DisplayRow) => ref.cited ? 3 : ref.searched ? 2 : ref.via_results?.length ? 1 : 0;

export function UpdateIcon({ late }: { late?: boolean }) {
  return <svg viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor"
    strokeWidth="1.6" strokeLinejoin="round" strokeLinecap="round" aria-hidden="true">
    <path d="M4 2.5h11v15l-5.5-3.2L4 17.5z"/>
    {late ? <path d="M9.5 5v4m0 2.1v.2" /> : <path d="M12.3 7a3 3 0 1 0 0 3M12.3 4.8V7H10"/>}
  </svg>;
}

type ReviewAction = { onPrepareReview?: (text: string) => void };

export function MemoryUpdate({ event, token, workspace, owner, onPrepareReview }: Omit<Props, "references"> & ReviewAction & {
  event: MemoryUpdateEvent; owner?: string;
}) {
  // An observed change is not a citation or evidence of model attention.
  // Flags can change without creating a revision, so show that version once.
  const rows: DisplayRow[] = [];
  const version = ({ id, updated_at }: Pointer, label: string) => ({ id, updated_at, label });
  event.changes.forEach(({ previous, current, kind }, i) => {
    const label = (event.changes.length > 1 ? `${i + 1}. ` : "") + changeLabels[kind];
    if (current && keyOf(current) !== keyOf(previous)) {
      rows.push(version(previous, label + " · 变更前"), version(current, label + " · 变更后"));
    } else rows.push(version(previous, label));
  });
  const scope = JSON.stringify([token, workspace, event.id, event.stage, event.changes]);
  return <Disclosure key={scope} token={token} workspace={workspace} references={rows} update={event} owner={owner}
    onPrepareReview={onPrepareReview} />;
}

export function MemoryReferences({ token, workspace, references, fromThread }: Props & { fromThread?: boolean }) {
  if (!references.length) return null;
  // Polling replaces the enclosing turn object. Keep an expanded disclosure
  // only while the project, credentials and actual versions stay the same.
  const scope = JSON.stringify([token, workspace, references.map(keyOf)]);
  return <Disclosure key={scope} token={token} workspace={workspace} references={references} fromThread={fromThread} />;
}

function Disclosure({ token, workspace, references, update, owner, onPrepareReview, fromThread }: Omit<Props, "references"> & ReviewAction & {
  references: DisplayRow[]; update?: MemoryUpdateEvent; owner?: string; fromThread?: boolean;
}) {
  const heading = update ? "变更记录" : fromThread ? "提问时随稿传递的记忆" : "回答时的项目记忆";
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [rows, setRows] = useState<Map<string, Resolved>>();
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const cited = references.filter(ref => ref.cited).length;
  const indirect = references.filter(ref => ref.via_results?.length).length;

  useEffect(() => () => request.current?.abort(), []);

  function unavailable(reason: string) {
    setRows(undefined);
    setError(reason);
  }
  async function resolve() {
    if (!token || !workspace || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setRows(undefined);
    setError("");
    try {
      const unique = new Map(references.map(ref => [keyOf(ref), { id: ref.id, updated_at: ref.updated_at }]));
      const result = await rpc<{ workspace: string; references: Resolved[] }>(token, "projectMemory/resolveReferences", {
        references: [...unique.values()],
      }, controller.signal);
      if (controller.signal.aborted) return;
      if (result.workspace !== workspace) throw new Error("当前项目已变化，请重新打开会话。");
      setRows(new Map(result.references.map(row => [keyOf(row), row])));
    } catch (failure) {
      if (!controller.signal.aborted) unavailable(errorText(failure));
    } finally {
      if (request.current === controller) request.current = null;
    }
  }
  function toggle() {
    setOpen(!open);
    if (!open) void resolve();
    else {
      request.current?.abort();
      request.current = null;
      setRows(undefined);
      setError("");
      setQuery("");
    }
  }

  const busy = !!token && !!workspace && !rows && !error;
  const term = query.trim().toLocaleLowerCase();
  const shown = rows && term ? references.filter(ref => {
    const row = rows.get(keyOf(ref));
    return row && !row.deleted && !row.unavailable &&
      (row.title?.toLocaleLowerCase().includes(term) || row.content?.toLocaleLowerCase().includes(term)
        || matchesResultSource(ref.via_results, term));
  }) : references;
  return <div className="mr" data-memory-update={update?.stage}>
    <button type="button" className="mr-toggle" aria-expanded={open} data-cited={!!cited} onClick={toggle}>
      {update ? <>
        <UpdateIcon late={update.stage === "late"} />
        <span>{updateLabel(update)} {update.changes.length} 条</span>
        {owner && <span>{owner}</span>}
        <time dateTime={update.at}>{new Date(update.at).toLocaleTimeString("zh-CN")}</time>
      </> : <><BookmarkIcon aria-hidden="true" />项目记忆 · {cited ? `明确引用 ${cited}/${references.length}` : `${references.length} 条`}</>}
      {!!indirect && <span>· 经项目成果 {indirect} 条</span>}
      <ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <div className="mr-details" aria-busy={busy}>
      {update && <div>{updateExplanation(update)}</div>}
      {busy && <span role="status">正在读取记忆来源…</span>}
      {error && <div className="mr-status" role="alert">{error}
        <button type="button" onClick={() => void resolve()}><ReloadIcon aria-hidden="true" />重试</button>
      </div>}
      {rows && <div className="mr-status">
        <span>{heading}</span>
        {update?.stage === "late" && onPrepareReview && !update.changes.some(c => c.kind === "disabled" || c.kind === "unavailable") &&
          <button type="button" title="填入原会话输入框，由你确认发送" onClick={() => {
            const topics = references.flatMap(ref => {
              const row = rows.get(keyOf(ref));
              return row?.title && !row.deleted && !row.unavailable ? [row.title] : [];
            });
            onPrepareReview(memoryReviewDraft(update, topics));
          }}><ReaderIcon aria-hidden="true" />起草复核消息</button>}
        <button type="button" onClick={() => void resolve()}><ReloadIcon aria-hidden="true" />刷新来源</button>
      </div>}
      {rows && (references.length > 5 || !!indirect) && <label className="mr-search">
        <MagnifyingGlassIcon aria-hidden="true" />
        <input type="search" aria-label={update ? "搜索变更记录" : fromThread ? "搜索随稿记忆" : "搜索本次回答的记忆"}
          placeholder={indirect ? "记忆、来源团队、角色或文件" : "搜索记忆标题或正文"} value={query}
          onChange={event => setQuery(event.target.value)} />
        <span>{shown.length} / {references.length}</span>
      </label>}
      {rows && !shown.length && <span role="status">没有匹配的记忆</span>}
      {!busy && !error && !!shown.length && <ul>
        {[...shown].sort((a, b) => priority(b) - priority(a)).map(ref => {
          const key = keyOf(ref);
          const row = rows?.get(key);
          const visible = row && !row.deleted && !row.unavailable;
          const pending = visible && row.needs_confirmation;
          return <li key={ref.label ? JSON.stringify([ref.label, key]) : key}>
            <div className="mr-labels">
              {ref.label && <span className="mr-cited">{ref.label}</span>}
              {ref.cited && <span className="mr-cited"><QuoteIcon aria-hidden="true" />明确引用</span>}
              {ref.searched && <span><MagnifyingGlassIcon aria-hidden="true" />检索命中</span>}
              {ref.provided && <span><ReaderIcon aria-hidden="true" />系统提供</span>}
              {visible && row.current === false && <span>此后已更新</span>}
              {(ref.needs_confirmation || pending) && <span className="mr-pending">
                {ref.needs_confirmation ? (pending ? "待确认" : fromThread ? "提问时待确认" : "回答时待确认") : "当前待确认"}
              </span>}
            </div>
            {visible ? <>
              <strong>{row.title}</strong>
              <p>{row.content}</p>
              <MemoryResultSources sources={ref.via_results} version={row.version} />
              {!!row.version && token && workspace && <HistoryButton token={token} workspace={workspace}
                pointer={row} version={row.version} onUnavailable={unavailable} update={!!update} heading={heading} fromThread={fromThread} />}
            </> : <span>{!rows ? "重新打开项目可查看原文" : row?.deleted ? "记忆已删除" : "原版本不可用"}</span>}
          </li>;
        })}
      </ul>}
    </div>}
  </div>;
}

export function HistoryButton({ token, workspace, pointer, version, onUnavailable, update, fromThread, previewTitle, previewBase, heading }: {
  token: string; workspace: string; pointer: Pointer; version: number; onUnavailable: (reason: string) => void;
  update?: boolean; fromThread?: boolean; previewTitle?: string; previewBase?: { version: number; updated_at: string }; heading: string;
}) {
  const [open, setOpen] = useState(false);
  return <Dialog.Root open={open} onOpenChange={setOpen}>
    <Dialog.Trigger type="button" className="mr-history">
      <CounterClockwiseClockIcon aria-hidden="true" />{previewBase
        ? `对比 v${previewBase.version} → v${version}` : `版本历史 · v${version}`}
    </Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="sc-overlay mr-overlay" />
      <Dialog.Content className="sc-dialog mr-dialog" aria-describedby={undefined}>
        <Dialog.Title className="mr-dialog-title">{heading} · v{version}</Dialog.Title>
        <Suspense fallback={<span role="status">正在打开版本历史…</span>}>
          <MemoryTimeline token={token} workspace={workspace} id={pointer.id} onBack={() => setOpen(false)}
            reference={{ version, updated_at: pointer.updated_at, onUnavailable, update, fromThread, previewTitle, previewBase }} />
        </Suspense>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
