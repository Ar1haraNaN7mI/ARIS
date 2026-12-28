import { record } from "./resultDocument";
import type { ResultThread } from "./resultThreadModel";
import type { Selection } from "./revisionPlan";

export function revisionKey(workspace: string, thread: ResultThread) {
  const { publisher, result_id, published_turn } = thread.binding;
  return JSON.stringify(["aris.revision.1", workspace, publisher.team_id, publisher.agent_id,
    publisher.session_id, result_id, published_turn]);
}

// No participant labels, published text or transcripts in the scratch copy.
// IDs are immutable even when the team changes its display name.
function sourceKey({ id, binding, messages }: ResultThread) {
  const { reader, reader_turn } = binding;
  return JSON.stringify([id, reader.team_id, reader.agent_id, reader.session_id, reader_turn,
    ...messages.map(m => m.id)]);
}

export function saveRevision(key: string, choice?: Selection) {
  try {
    if (choice) sessionStorage.setItem(key, JSON.stringify({ instruction: choice.instruction,
      items: choice.items.map(({ thread, note }) => ({ source: sourceKey(thread), note })) }));
    else sessionStorage.removeItem(key);
    return true;
  } catch { return false; }
}

export function openRevision(key: string, threads: ResultThread[]): { choice: Selection; status: string } {
  const fresh = { instruction: "", items: threads.map(thread => ({ thread, note: "" })) };
  try {
    const raw = sessionStorage.getItem(key);
    if (!raw) return { choice: fresh, status: "" };
    const value: unknown = JSON.parse(raw);
    if (!record(value) || typeof value.instruction !== "string" || !Array.isArray(value.items)) throw new Error();
    const pending = new Map(threads.map(thread => [sourceKey(thread), thread]));
    const items = [];
    for (const item of value.items) {
      if (!record(item) || typeof item.note !== "string" || typeof item.source !== "string") throw new Error();
      const thread = pending.get(item.source);
      if (thread) {
        items.push({ thread, note: item.note });
        pending.delete(item.source);
      }
    }
    const missing = value.items.length - items.length;
    return { choice: { items, instruction: value.instruction }, status: missing ?
      "已恢复上次编辑，另有 " + missing + " 条来源已变化，请核对选择。" : "已恢复本窗口的修订草稿。" };
  } catch {
    return { choice: { instruction: "", items: [] }, status: "暂时无法读取草稿，请重新选择意见。" };
  }
}
