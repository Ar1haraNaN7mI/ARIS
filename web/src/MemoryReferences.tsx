import { lazy, Suspense, useEffect, useRef, useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import {
  BookmarkIcon, ChevronRightIcon, CounterClockwiseClockIcon, MagnifyingGlassIcon,
  QuoteIcon, ReaderIcon, ReloadIcon,
} from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { MemoryDeliveryReceipt } from "./MemoryDeliveryReceipt";
import { matchesResultSource, MemoryResultSources } from "./MemoryResultSources";
import {
  comparisonPair, MemoryChangeComparison, pairKey, pointer, pointerKey as keyOf, requestedPairs, resolveChanges,
  type ChangeSegments, type Pair, type ResolvedMemory,
} from "./MemoryChangeComparison";
import { changeLabels, memoryReviewDraft, updateExplanation, updateLabel, type MemoryUpdateEvent } from "./memoryTrace";
import type { MemoryPointer as Pointer, MemoryReference } from "./types";
import "./memory-references.css";

const MemoryTimeline = lazy(() => import("./settings/MemoryTimeline").then(({ MemoryTimeline }) => ({ default: MemoryTimeline })));

type Props = { token?: string; workspace?: string; references: MemoryReference[] };
type DisplayRow = Pointer & Partial<MemoryReference> & { label?: string; pair?: Pair; summary?: string };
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
  event.changes.forEach(({ previous, current, kind }, i) => {
    const label = (event.changes.length > 1 ? `${i + 1}. ` : "") + changeLabels[kind];
    if (current && keyOf(current) !== keyOf(previous)) {
      const pair = kind === "updated" ? comparisonPair(previous, current) : undefined;
      rows.push({ ...pointer(previous), label: label + " · 变更前", pair, summary: label },
        { ...pointer(current), label: label + " · 变更后", pair });
    } else rows.push({ ...pointer(previous), label });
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
  const [resolution, setResolution] = useState<ReturnType<typeof resolveChanges>>();
  const rows = resolution?.rows;
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const cited = references.filter(ref => ref.cited).length;
  const indirect = references.filter(ref => ref.via_results?.length).length;

  useEffect(() => () => request.current?.abort(), []);

  function unavailable(reason: string) {
    setResolution(undefined);
    setError(reason);
  }
  async function resolve() {
    if (!token || !workspace || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setResolution(undefined);
    setError("");
    try {
      const unique = new Map(references.map(ref => [keyOf(ref), pointer(ref)]));
      const pairs = requestedPairs(update ? references : []);
      const result = await rpc<{ workspace: string; references: ResolvedMemory[]; comparisons?: ChangeSegments[] }>(
        token, "projectMemory/resolveReferences", {
          references: [...unique.values()],
          ...(pairs.size ? { workspace, comparisons: [...pairs.values()] } : {}),
        }, controller.signal);
      if (controller.signal.aborted) return;
      if (result.workspace !== workspace) throw new Error("当前项目已变化，请重新打开会话。");
      setResolution(resolveChanges(unique, pairs, result.references, result.comparisons));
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
      setResolution(undefined);
      setError("");
      setQuery("");
    }
  }

  const busy = !!token && !!workspace && !rows && !error;
  const term = query.trim().toLocaleLowerCase();
  const matches = (row?: ResolvedMemory) => row && !row.deleted && !row.unavailable &&
    (row.title?.toLocaleLowerCase().includes(term) || row.content?.toLocaleLowerCase().includes(term));
  const listed = !open ? [] : references.flatMap(ref => {
    const comparison = ref.pair && resolution?.checked.get(pairKey(ref.pair));
    return comparison && !ref.summary ? [] : [{ ref, comparison }];
  });
  const shown = rows && term ? listed.filter(({ ref, comparison }) => {
    if (comparison) return matches(comparison.previous) || matches(comparison.current);
    const row = rows.get(keyOf(ref));
    return matches(row) || (row && !row.deleted && !row.unavailable && matchesResultSource(ref.via_results, term));
  }) : listed;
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
      {update?.delivery && <MemoryDeliveryReceipt event={update} delivery={update.delivery} />}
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
      {rows && (references.length > 5 || !!indirect || !!resolution?.checked.size || !!query) && <label className="mr-search">
        <MagnifyingGlassIcon aria-hidden="true" />
        <input type="search" aria-label={update ? "搜索变更记录" : fromThread ? "搜索随稿记忆" : "搜索本次回答的记忆"}
          placeholder={indirect ? "记忆、来源团队、角色或文件" : "搜索记忆标题或正文"} value={query}
          onChange={event => setQuery(event.target.value)} />
        <span>{shown.length} / {listed.length}</span>
      </label>}
      {rows && !shown.length && <span role="status">没有匹配的记忆</span>}
      {!busy && !error && !!shown.length && <ul>
        {[...shown].sort((a, b) => priority(b.ref) - priority(a.ref)).map(({ ref, comparison }) => {
          const key = keyOf(ref);
          if (comparison && ref.summary && token && workspace) {
            const { current, previous } = comparison;
            return <MemoryChangeComparison key={JSON.stringify([ref.summary, key])} label={ref.summary}
              comparison={comparison} term={term}
              compare={<HistoryButton token={token} workspace={workspace} pointer={current} version={current.version}
                onUnavailable={unavailable} update heading={heading}
                previewBase={{ version: previous.version, updated_at: previous.updated_at }} />}
              history={item => <HistoryButton token={token} workspace={workspace} pointer={item} version={item.version}
                onUnavailable={unavailable} update heading={heading} />} />;
          }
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
              {!!row.version && Number.isSafeInteger(row.version) && row.version > 0 && token && workspace && <HistoryButton token={token} workspace={workspace}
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
