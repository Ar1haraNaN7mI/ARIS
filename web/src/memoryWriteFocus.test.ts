import { expect, it } from "vitest";
import { findWritingResult, type WriteFocus } from "./memoryWriteFocus";
import type { SessionEvent } from "./types";

const at = "2026-03-14T12:00:00.123456789Z";
const write: WriteFocus = { turn: "turn-a", id: "note", updatedAt: at };
const merged: WriteFocus = { ...write, proposal: { id: "draft", version: 2 } };
const start: SessionEvent = { type: "turn_start", id: write.turn, at };
const end: SessionEvent = { type: "turn_end", id: "end", at };
const saved = { saved: true, id: write.id, updated_at: at };
const proposed = {
  status: "pending_user_review", id: write.id, proposal_id: "draft", version: 2,
  name: "修订方案", base_version: 1, updated_at: "2026-03-10T12:00:00Z", official_changed: false,
};

function result(data: unknown, overrides: Partial<SessionEvent> = {}): SessionEvent {
  return {
    type: "tool_result", id: "result", at, name: "project_memory_save", call_id: "call",
    ok: true, content: JSON.stringify(data), ...overrides,
  };
}

function draft(data: unknown): SessionEvent {
  return result(data, { name: "project_memory_propose", id: "draft-result" });
}

it("returns the exact original save receipt, preserving nanosecond precision", () => {
  const target = result(saved);
  const events = [
    start, result({ ...saved, id: "another" }, { id: "other-note" }),
    result({ ...saved, updated_at: "2026-03-14T12:00:00.123456780Z" }, { id: "other-version" }),
    target, end,
  ];
  expect(findWritingResult(events, write)).toBe(target);
});

it("requires an explicit matching turn start and stops at either turn boundary", () => {
  const other = { ...start, id: "turn-b", turn_id: write.turn };
  const event = result(saved, { turn_id: write.turn });
  expect(findWritingResult([event, other, event, start, end, event], write)).toBeUndefined();
  expect(findWritingResult([start, other, event], write)).toBeUndefined();
  expect(findWritingResult([start, { ...event, turn_id: "turn-b" }], write)).toBeUndefined();
  const target = result(saved, { id: "right-turn" });
  expect(findWritingResult([other, event, start, target], write)).toBe(target);
});

it("ignores failed, malformed, truncated and unrelated events even inside the correct turn", () => {
  const events = [
    start, result(saved, { ok: false }), result(saved, { ok: undefined }),
    result({ ...saved, saved: false }), result(saved, { content: JSON.stringify(saved).slice(0, -1) }),
    result({ ...saved, truncated: true }), result(null), result([saved]), result(JSON.stringify(saved)),
    result(saved, { type: "tool_call" }), result(saved, { name: "project_memory_search" }),
    draft(saved), result(saved, { id: "" }),
  ];
  expect(findWritingResult(events, write)).toBeUndefined();
  const target = result(saved);
  expect(findWritingResult([...events, target], write)).toBe(target);
});

it("matches a merged proposal by entry, proposal and revision regardless of merge date", () => {
  const target = draft(proposed);
  const events = [
    start, result(saved), result(proposed), draft({ ...proposed, id: "another" }),
    draft({ ...proposed, proposal_id: "draft-2" }), draft({ ...proposed, version: 1 }),
    draft({ ...proposed, version: "2" }), draft({ ...proposed, status: "failed" }),
    draft({ ...proposed, official_changed: true }),
  ];
  expect(findWritingResult(events, merged)).toBeUndefined();
  expect(findWritingResult([...events, target, end], merged)).toBe(target);
});

it("declines ambiguous matches in the same turn or overlapping log segments", () => {
  const first = result(saved);
  const second = result(saved, { id: "another-result" });
  expect(findWritingResult([start, first, second, end], write)).toBeUndefined();
  expect(findWritingResult([start, first, end, start, second], write)).toBeUndefined();
  expect(findWritingResult([start, draft(proposed), draft(proposed)], merged)).toBeUndefined();
});

it("rejects missing version anchors and unsafe revision numbers", () => {
  expect(findWritingResult([start, result({ ...saved, updated_at: "" })],
    { ...write, updatedAt: "" })).toBeUndefined();
  for (const version of [0, 1.5, Number.MAX_SAFE_INTEGER + 1]) {
    expect(findWritingResult([start, draft({ ...proposed, version })],
      { ...write, proposal: { id: "draft", version } })).toBeUndefined();
  }
});
