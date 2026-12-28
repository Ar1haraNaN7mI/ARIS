import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDownIcon, BookmarkFilledIcon } from "@radix-ui/react-icons";
import type { Destination } from "./ProjectSidebar";
import type { ReceiptLocation } from "./FollowupLinks";
import type { SessionResult } from "./types";
import { findWritingResult } from "./memoryWriteFocus";
import { receiptGroups } from "./receiptSummary";
import { MemoryCheckAction, type ReviewTarget } from "./MemoryCheckAction";
import { readReceipt } from "./resultRead";
import { comparable } from "./resultDocument";
import { readerRequest } from "./resultNavigation";
import { isRunningState } from "./events";
import "./answer-focus.css";

export type AnswerJump = {
  origin: NonNullable<Destination["origin"]> & {
    receipt?: { kind: ReceiptLocation["kind"] | "revision"; turn: string; team: string; workspace: string };
  };
  clear: () => void;
};

// A fresh sessions/get includes the entire surviving log. Team deltas have
// already been merged by SessionCache. Match answers by ID and writes by their
// successful tool results. Never search a replacement session by message text.
export function useTranscriptScroll(scope: string | undefined, sessionId: string | null | undefined,
  snapshot: SessionResult | undefined, jump: AnswerJump | undefined, revision: unknown, live?: unknown,
  review?: ReviewTarget) {
  const ref = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const origin = jump?.origin;
  const loaded = !!sessionId && snapshot?.session.id === sessionId;
  const events = loaded && origin?.session === sessionId ? snapshot.session.events : undefined;
  const read = origin?.resultRead;
  const selected = useMemo(() => {
    if (!events) return;
    if (read) {
      const receipt = readReceipt(events, read.turn, read.resultId);
      if (receipt && receipt.at === read.at && comparable(receipt.payload)?.result.result_id === read.resultId)
        return events[receipt.index];
      return;
    }
    if (origin?.receipt) {
      const group = receiptGroups(events).get(origin.receipt.turn);
      const stage = origin.receipt.kind === "admin" ? "admin" : "worker";
      return group?.every(row => row.receipt.stage === stage) ? group[0] : undefined;
    }
    if (origin?.write) {
      return findWritingResult(events, origin.write) ?? receiptGroups(events).get(origin.write.turn)?.[0];
    }
    if (!origin?.assistant) return;
    const matches = events.filter(event => event.type === "assistant_message" &&
      event.id === origin.assistant && event.text?.trim());
    return matches.length === 1 ? matches[0] : undefined;
  }, [events, origin?.assistant, origin?.write, origin?.receipt, read]);
  const missing = !!(origin?.assistant || origin?.write || origin?.receipt || read) && !selected && (origin?.session !== sessionId || loaded);
  const focusLabel = read ? "项目成果读取回执" : origin?.receipt
    ? { admin: "Admin 派工回执", previous: "上次交付回执", current: "续办执行回执", revision: "修订交付回执" }[origin.receipt.kind]
    : !origin?.write ? "记忆关联回答" : selected?.type === "model_receipt"
    ? "未找到原写入明细，已定位到当轮回执"
    : origin.write.proposal ? "方案提交位置 · 第 " + origin.write.proposal.version + " 稿" : "项目记忆写入位置";

  // Center once when the answer arrives. Subsequent stream updates must not
  // pull the reader to the bottom or back to the highlighted paragraph.
  useLayoutEffect(() => {
    follow.current = !selected;
    const area = ref.current;
    const row = selected && area?.querySelector<HTMLElement>("[data-memory-answer]");
    if (!area || !row) return;
    const bounds = row.getBoundingClientRect();
    area.scrollTop += bounds.top - area.getBoundingClientRect().top - Math.max(12, (area.clientHeight - bounds.height) / 2);
    if (document.activeElement === document.body) row.focus({ preventScroll: true });
  }, [scope, sessionId, selected?.id, origin?.receipt]);
  useLayoutEffect(() => {
    if (follow.current && ref.current) ref.current.scrollTop = ref.current.scrollHeight;
  }, [scope, sessionId, selected?.id, revision, live]);
  // Consume a request once. An unavailable recipient must never get a
  // delayed draft after finishing other work, nor inherit another user's edit.
  const consumed = useRef<typeof read>(undefined);
  const [blocked, setBlocked] = useState<typeof read>();
  useLayoutEffect(() => {
    if (!read?.prepare || !selected || !snapshot || consumed.current === read) return;
    consumed.current = read;
    const { session, state } = snapshot;
    const ready = review?.workspace === read.workspace && session.cwd === read.workspace &&
      !review.archived && !session.archived && !isRunningState(state) &&
      (read.kind === "chat" ? !review.teamId && read.id === session.id :
        read.id === review.teamId && !!review.actorId && (!origin?.agent || review.actorId === origin.agent));
    if (ready && review?.onPrepareReview) review.onPrepareReview(readerRequest(read));
    else setBlocked(read);
  }, [read, selected, snapshot, origin?.agent, review]);
  function onScroll() {
    const area = ref.current;
    if (area && !selected) follow.current = area.scrollHeight - area.scrollTop - area.clientHeight < 96;
  }

  return {
    scrollProps: { ref, onScroll }, selected,
    marker: selected && <div className="answer-jump">
      <span role="status"><BookmarkFilledIcon aria-hidden="true" />{focusLabel}</span>
      {read && blocked === read && <span role="alert">会话忙碌或状态已变化，未写入复核草稿。</span>}
      {origin?.memoryCheck && review && snapshot && <MemoryCheckAction target={review} snapshot={snapshot}
        origin={origin} answer={selected} check={origin.memoryCheck} onDone={jump?.clear} />}
      <button type="button" onClick={jump?.clear}><ArrowDownIcon aria-hidden="true" />回到最新</button>
    </div>,
    notice: missing && <div className="answer-jump" role="status">
      <span>{origin?.session !== sessionId ? "原角色会话已变更，已打开团队对话。" : read
        ? "原会话中找不到这次读取的完整回执，请刷新读者列表。" : origin?.receipt
        ? "已打开原会话，聊天中暂时找不到这一轮的回执。用量明细仍按留存记录统计。" : origin?.write
        ? "已打开原会话，写入明细和当轮回执已不在聊天记录中。" : "会话中已找不到这条回答，历史记录可能已精简。"}</span>
      <button type="button" onClick={jump?.clear}>知道了</button>
    </div>,
  };
}
