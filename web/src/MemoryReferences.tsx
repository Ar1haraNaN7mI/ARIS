import { lazy, Suspense, useEffect, useRef, useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import {
  BookmarkIcon, ChevronRightIcon, CounterClockwiseClockIcon, MagnifyingGlassIcon,
  QuoteIcon, ReaderIcon, ReloadIcon,
} from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import type { MemoryReference } from "./types";
import "./memory-references.css";

const MemoryTimeline = lazy(() => import("./settings/MemoryTimeline").then(({ MemoryTimeline }) => ({ default: MemoryTimeline })));

type Props = { token?: string; workspace?: string; references: MemoryReference[] };
type Pointer = Pick<MemoryReference, "id" | "updated_at">;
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
const priority = (ref: MemoryReference) => ref.cited ? 2 : ref.searched ? 1 : 0;

export function MemoryReferences({ token, workspace, references }: Props) {
  if (!references.length) return null;
  // Polling replaces the enclosing turn object. Keep an expanded disclosure
  // only while the project, credentials and actual versions stay the same.
  const scope = JSON.stringify([token, workspace, references.map(keyOf)]);
  return <Disclosure key={scope} token={token} workspace={workspace} references={references} />;
}

function Disclosure({ token, workspace, references }: Props) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [rows, setRows] = useState<Map<string, Resolved>>();
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const cited = references.filter(ref => ref.cited).length;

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
      const result = await rpc<{ workspace: string; references: Resolved[] }>(token, "projectMemory/resolveReferences", {
        references: references.map(({ id, updated_at }) => ({ id, updated_at })),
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
      (row.title?.toLocaleLowerCase().includes(term) || row.content?.toLocaleLowerCase().includes(term));
  }) : references;
  return <div className="mr">
    <button type="button" className="mr-toggle" aria-expanded={open} data-cited={!!cited} onClick={toggle}>
      <BookmarkIcon aria-hidden="true" />项目记忆 · {cited ? `明确引用 ${cited}/${references.length}` : `${references.length} 条`}
      <ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <div className="mr-details" aria-busy={busy}>
      {busy && <span role="status">正在读取记忆来源…</span>}
      {error && <div className="mr-status" role="alert">{error}
        <button type="button" onClick={() => void resolve()}><ReloadIcon aria-hidden="true" />重试</button>
      </div>}
      {rows && <div className="mr-status">
        <span>回答时的项目记忆</span>
        <button type="button" onClick={() => void resolve()}><ReloadIcon aria-hidden="true" />刷新来源</button>
      </div>}
      {rows && references.length > 5 && <label className="mr-search">
        <MagnifyingGlassIcon aria-hidden="true" />
        <input type="search" aria-label="搜索本次回答的记忆" placeholder="搜索记忆标题或正文" value={query}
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
          return <li key={key}>
            <div className="mr-labels">
              {ref.cited && <span className="mr-cited"><QuoteIcon aria-hidden="true" />明确引用</span>}
              {ref.searched && <span><MagnifyingGlassIcon aria-hidden="true" />检索命中</span>}
              {ref.provided && <span><ReaderIcon aria-hidden="true" />系统提供</span>}
              {visible && row.current === false && <span>此后已更新</span>}
              {(ref.needs_confirmation || pending) && <span className="mr-pending">
                {ref.needs_confirmation ? (pending ? "待确认" : "回答时待确认") : "当前待确认"}
              </span>}
            </div>
            {visible ? <>
              <strong>{row.title}</strong>
              <p>{row.content}</p>
              {!!row.version && token && workspace && <HistoryButton token={token} workspace={workspace}
                pointer={row} version={row.version} onUnavailable={unavailable} />}
            </> : <span>{!rows ? "重新打开项目可查看原文" : row?.deleted ? "记忆已删除" : "原版本不可用"}</span>}
          </li>;
        })}
      </ul>}
    </div>}
  </div>;
}

function HistoryButton({ token, workspace, pointer, version, onUnavailable }: {
  token: string; workspace: string; pointer: Pointer; version: number; onUnavailable: (reason: string) => void;
}) {
  const [open, setOpen] = useState(false);
  return <Dialog.Root open={open} onOpenChange={setOpen}>
    <Dialog.Trigger type="button" className="mr-history">
      <CounterClockwiseClockIcon aria-hidden="true" />版本历史 · v{version}
    </Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="sc-overlay mr-overlay" />
      <Dialog.Content className="sc-dialog mr-dialog" aria-describedby={undefined}>
        <Dialog.Title className="mr-dialog-title">回答时的项目记忆 · v{version}</Dialog.Title>
        <Suspense fallback={<span role="status">正在打开版本历史…</span>}>
          <MemoryTimeline token={token} workspace={workspace} id={pointer.id} onBack={() => setOpen(false)}
            reference={{ version, updated_at: pointer.updated_at, onUnavailable }} />
        </Suspense>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
