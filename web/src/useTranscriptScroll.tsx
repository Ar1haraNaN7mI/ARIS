import { useLayoutEffect, useMemo, useRef } from "react";
import { ArrowDownIcon, BookmarkFilledIcon } from "@radix-ui/react-icons";
import type { Destination } from "./ProjectSidebar";
import type { SessionResult } from "./types";
import "./answer-focus.css";

export type AnswerJump = { origin: NonNullable<Destination["origin"]>; clear: () => void };

// A fresh sessions/get includes the entire surviving log. Team deltas have
// already been merged by SessionCache. Never match a live preview, a tool
// event, an identically worded answer, or an event in a replacement session.
export function useTranscriptScroll(scope: string | undefined, sessionId: string | null | undefined,
  snapshot: SessionResult | undefined, jump: AnswerJump | undefined, revision: unknown, live?: unknown) {
  const ref = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const origin = jump?.origin;
  const loaded = !!sessionId && snapshot?.session.id === sessionId;
  const events = loaded && origin?.session === sessionId ? snapshot.session.events : undefined;
  const selected = useMemo(() => {
    if (!events || !origin?.assistant) return;
    const matches = events.filter(event => event.type === "assistant_message" &&
      event.id === origin.assistant && event.text?.trim());
    return matches.length === 1 ? matches[0] : undefined;
  }, [events, origin?.assistant]);
  const missing = !!origin?.assistant && !selected && (origin.session !== sessionId || loaded);

  // Center once when the answer arrives. Subsequent stream updates must not
  // pull the reader to the bottom or back to the highlighted paragraph.
  useLayoutEffect(() => {
    follow.current = !selected;
    const area = ref.current;
    const row = selected && area?.querySelector<HTMLElement>("article[data-memory-answer]");
    if (!area || !row) return;
    const bounds = row.getBoundingClientRect();
    area.scrollTop += bounds.top - area.getBoundingClientRect().top - Math.max(12, (area.clientHeight - bounds.height) / 2);
    if (document.activeElement === document.body) row.focus({ preventScroll: true });
  }, [scope, sessionId, selected?.id]);
  useLayoutEffect(() => {
    if (follow.current && ref.current) ref.current.scrollTop = ref.current.scrollHeight;
  }, [scope, sessionId, selected?.id, revision, live]);
  function onScroll() {
    const area = ref.current;
    if (area && !selected) follow.current = area.scrollHeight - area.scrollTop - area.clientHeight < 96;
  }

  return {
    scrollProps: { ref, onScroll }, selected,
    marker: selected && <div className="answer-jump">
      <span role="status"><BookmarkFilledIcon aria-hidden="true" />记忆关联回答</span>
      <button type="button" onClick={jump?.clear}><ArrowDownIcon aria-hidden="true" />回到最新</button>
    </div>,
    notice: missing && <div className="answer-jump" role="status">
      <span>{origin.session !== sessionId ? "原角色会话已变更，已打开团队对话。" : "会话中已找不到这条回答，历史记录可能已精简。"}</span>
      <button type="button" onClick={jump?.clear}>知道了</button>
    </div>,
  };
}
