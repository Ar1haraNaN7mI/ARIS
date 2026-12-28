import { useLayoutEffect, useRef, useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import { BookmarkIcon, Cross1Icon, ReloadIcon } from "@radix-ui/react-icons";
import { rpc, errorText } from "./api";
import { HistoryButton } from "./MemoryReferences";
import { validRecordTime } from "./recordTime";
import type { MemoryPointer } from "./types";
import "./task-budget.css";
import "./memory-recall-preview.css";

export type RecallTarget = {
  token: string; workspace: string; teamId?: string; agentId?: string; sessionId?: string;
};
type Props = RecallTarget & { query: string; disabled: boolean; settings?: boolean };
const reasons = {
  id: "指定记忆", title: "标题匹配", content: "正文匹配", concept: "同义或跨语言匹配",
  project_alias: "项目缩写", merged: "合并前的记忆", background: "会话或任务背景",
  recent: "最近更新", required: "任务必读",
  pinned: "当前版本常驻", recalled: "已淡出，本轮直接命中",
};
type Item = MemoryPointer & {
  title: string; version: number; reasons: (keyof typeof reasons)[]; needs_confirmation: boolean;
};
type Report = {
  workspace: string; enabled: boolean; team_id?: string | null; agent_id?: string | null; session_id?: string | null;
  total: number; items: Item[];
};
type Previous = Pick<Item, "version" | "updated_at" | "needs_confirmation">;
type Changes = { previous: Map<string, Previous>; dropped: number };
type View = "loading" | { error: string } | (Report & { changes?: Changes });

// Retain only the version identities of surviving entries. Never keep the
// former titles of notes removed or no longer offered after a refresh.
function compareViews(before: Report, after: Report): Changes {
  const old = new Map(before.items.map(row => [row.id, row]));
  const previous = new Map<string, Previous>();
  for (const item of after.items) {
    const existing = old.get(item.id);
    if (!existing) continue;
    const { version, updated_at, needs_confirmation } = existing;
    if (version > item.version || (version === item.version &&
        (updated_at !== item.updated_at || existing.title !== item.title))) {
      throw new Error("返回的记忆版本与上次预览不一致，请重新预览。");
    }
    previous.set(item.id, { version, updated_at, needs_confirmation });
  }
  return { previous, dropped: old.size - previous.size };
}

function validItems({ enabled, total, items }: Report) {
  if (typeof enabled !== "boolean" || !Number.isSafeInteger(total) || !Array.isArray(items) ||
      total < items.length || (!enabled && total !== 0)) return false;
  const seen = new Set<string>();
  for (const row of items) {
    if (typeof row?.id !== "string" || !row.id.trim() || seen.has(row.id) ||
        typeof row.title !== "string" || !row.title.trim() || !validRecordTime(row.updated_at) ||
        !Number.isSafeInteger(row.version) || row.version < 1 || typeof row.needs_confirmation !== "boolean" ||
        !Array.isArray(row.reasons) || !row.reasons.length || new Set(row.reasons).size !== row.reasons.length ||
        row.reasons.some(key => typeof key !== "string" || !Object.hasOwn(reasons, key))) return false;
    seen.add(row.id);
  }
  return true;
}

export function MemoryRecallPreview({ token, workspace, teamId, agentId, sessionId, query, disabled, settings }: Props) {
  const [view, setView] = useState<View>();
  const request = useRef<AbortController | null>(null);
  const locked = disabled || !query.trim() || !token || !workspace ||
    [teamId, agentId, sessionId].some(id => id !== undefined && !id.trim()) ||
    (agentId ? !teamId || !sessionId : !!teamId && !!sessionId);

  // Invalidate displayed and pending results together. A change never sends a draft.
  useLayoutEffect(() => {
    setView(undefined);
    return () => { request.current?.abort(); request.current = null; };
  }, [token, workspace, teamId, agentId, sessionId, query, disabled]);

  function close() {
    request.current?.abort();
    request.current = null;
    setView(undefined);
  }

  async function preview() {
    if (locked || request.current) return;
    const controller = request.current = new AbortController();
    const { signal } = controller;
    setView("loading");
    try {
      const result = await rpc<Report>(token, "projectMemory/previewRecall", {
        workspace, query: query.trim(), ...(teamId ? { team_id: teamId } : {}),
        ...(agentId ? { agent_id: agentId } : {}), ...(sessionId ? { session_id: sessionId } : {}),
      }, signal);
      if (signal.aborted) return;
      if (result?.workspace !== workspace || (result.team_id ?? undefined) !== teamId ||
          (result.agent_id ?? undefined) !== agentId || (result.session_id ?? undefined) !== sessionId)
        throw new Error("返回的项目、会话或接收者与当前选择不符，请重新预览。");
      if (!validItems(result)) throw new Error("无法核对记忆版本或匹配原因，请重新预览。");
      const changes = result.enabled && view && typeof view === "object" && "items" in view && view.enabled
        ? compareViews(view, result) : undefined;
      setView({ ...result, changes });
    } catch (failure) {
      if (!signal.aborted) setView({ error: errorText(failure) || "读取记忆预览失败。" });
    } finally {
      if (request.current === controller) request.current = null;
    }
  }

  return <Dialog.Root open={!!view} onOpenChange={open => open ? void preview() : close()}>
    <Dialog.Trigger asChild>
      <button type="button" className={settings ? "sc-button" : "tb-trigger recall-trigger"} disabled={locked}
        title={settings ? "在搜索框输入任务，预览可能提供的记忆" : "按当前草稿预览可能提供的项目记忆"}>
        <BookmarkIcon aria-hidden="true" />记忆预览
      </button>
    </Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="tb-overlay recall-overlay" />
      <Dialog.Content className="tb-dialog recall-dialog">
        <header className="tb-line">
          <Dialog.Title>记忆预览</Dialog.Title>
          <Dialog.Close type="button" aria-label="关闭记忆预览"><Cross1Icon /></Dialog.Close>
        </header>
        <Dialog.Description>
          {settings ? "按搜索框中的任务在整个项目内预估，忽略列表筛选。" : "根据当前草稿预估，发送时会重新匹配。"}
          实际引用以回答中的记录为准。
        </Dialog.Description>
        {view === "loading" ? <p role="status">正在匹配项目记忆…</p> : view && <>
          <div className="tb-line">
            {"error" in view ? <p role="alert">{view.error}</p>
              : !view.enabled ? <p>项目记忆读取已关闭。</p>
              : !view.total ? <p>当前项目暂无可自动提供的记忆。</p>
              : <strong>预计提供 {view.items.length} 条 · 项目可用 {view.total} 条</strong>}
            <button type="button" onClick={() => void preview()}><ReloadIcon aria-hidden="true" />重新预览</button>
          </div>
          {"changes" in view && !!view.changes?.dropped &&
            <p role="status">上次预览中的 {view.changes.dropped} 条记忆本次未选中。</p>}
          {"items" in view && view.items.length > 0 && <ol>
            {view.items.map(item => {
              const old = view.changes?.previous.get(item.id);
              const base = old && old.version < item.version ? old : undefined;
              return <li key={item.id}>
                <div className="tb-line">
                  <strong>{item.title}</strong>
                  <HistoryButton token={token} workspace={workspace} pointer={item} version={item.version}
                    previewTitle={item.title} previewBase={base} heading="记忆预览" onUnavailable={error => setView({ error })} />
                </div>
                <div className="recall-reasons">
                  {view.changes && !old && <span>本次新增</span>}
                  {item.needs_confirmation && <b>待确认</b>}
                  {old?.needs_confirmation && !item.needs_confirmation && <span>待确认标记已解除</span>}
                  {item.reasons.map(key => <span key={key}>{reasons[key]}</span>)}
                </div>
              </li>;
            })}
          </ol>}
        </>}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
