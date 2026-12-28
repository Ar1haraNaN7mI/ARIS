import { withDelivery, type MemoryDelivery } from "./memoryDelivery";
import type { ReceiptEvent } from "./receiptSummary";
import type { MemoryChange, MemoryPointer, MemoryReference, SessionEvent } from "./types";

export type MemoryUpdateEvent = SessionEvent & {
  delivery?: MemoryDelivery;
  type: "memory_update"; turn_id: string; stage: "refreshed" | "late"; changes: MemoryChange[];
};
export const changeLabels: Record<MemoryChange["kind"], string> = {
  updated: "版本已更新", withdrawn: "记忆已撤回", flagged: "需要确认", cleared: "已解除提醒",
  merged: "重复记忆已合并", disabled: "记忆读取已关闭", unavailable: "记忆暂不可用", restored: "记忆已恢复",
};

function validPointer(value?: MemoryPointer) {
  return typeof value?.id === "string" && value.id.trim() && typeof value.updated_at === "string" &&
    Number.isFinite(Date.parse(value.updated_at));
}

function recorded(event: SessionEvent): event is MemoryUpdateEvent {
  return event.type === "memory_update" && !!event.id && !!event.turn_id &&
    (event.stage === "refreshed" || event.stage === "late") && Array.isArray(event.changes) &&
    event.changes.length > 0 && event.changes.every(change => change && Object.hasOwn(changeLabels, change.kind)
      && validPointer(change.previous) && (change.current == null || validPointer(change.current)));
}

// Index by log position. Incremental reads can overlap, including instances
// of the same event object. Compaction can remove the first turn's start.
export function memoryUpdates(events: SessionEvent[], groups?: ReadonlyMap<string, ReceiptEvent[]>) {
  const updates = new Map<number, MemoryUpdateEvent>();
  const seen = new Set<string>();
  let turn: string | undefined;
  events.forEach((event, index) => {
    if (event.type === "turn_start") turn = event.id;
    if (event.type === "turn_end") turn = "";
    if (!recorded(event) || seen.has(event.id) || (turn !== undefined && turn !== event.turn_id)) return;
    seen.add(event.id);
    updates.set(index, event);
  });
  return updates.size ? withDelivery(events, updates, groups) : updates;
}

export function updateLabel(event: MemoryUpdateEvent) {
  return event.stage === "late" ? "记忆变更 · 待核对" : "记忆变更 · 已同步";
}

export function updateExplanation(event: MemoryUpdateEvent) {
  return event.stage === "late"
    ? "模型返回时才发现记忆变化。本次请求未收到更新，请核对相关回答和操作。"
    : "本次请求已带上记忆变更，可对照后续回答和操作。";
}

// The draft is user-visible and editable. Include the source time and topic,
// never copy note bodies or assume the version in the alert is still current.
export function memoryReviewDraft(event: MemoryUpdateEvent, topics: string[]) {
  const date = new Date(event.at).toLocaleString("zh-CN", { hour12: false });
  const titles = [...new Set(topics)];
  const scope = titles.length ? "涉及的记忆标题为" + titles.map(title => "「" + title + "」").join("、") + "。" : "";
  return `请复核本会话在 ${date} 附近的答复和交付。${scope}先查当前项目记忆，核对当时的依据。这轮只列出受影响的结论和建议改法，已完成的操作无需重跑。`;
}

export function appendReviewDraft(draft: string, request: string) {
  return draft.includes(request) ? draft : (draft.trim() ? draft + "\n\n" : "") + request;
}

// Read one merged session log at a time. Traces follow their answer, including
// across incremental reads. Compaction can remove the first turn_start.
export function answerReferences(events: SessionEvent[]) {
  const byAnswer = new Map<SessionEvent, MemoryReference[]>();
  let turn: string | undefined;
  for (let index = 0; index < events.length; index++) {
    const trace = events[index];
    if (trace.type === "turn_start") turn = trace.id;
    if (trace.type === "turn_end") turn = undefined;
    if (trace.type !== "memory_trace" || !trace.assistant_id || !trace.turn_id ||
        (turn && turn !== trace.turn_id) || !trace.references?.length) continue;
    const answer = events[index - 1];
    if (answer?.type === "assistant_message" && answer.id === trace.assistant_id && answer.text?.trim())
      byAnswer.set(answer, trace.references);
  }
  return byAnswer;
}
