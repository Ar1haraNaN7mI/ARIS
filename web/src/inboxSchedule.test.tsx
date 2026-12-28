import { act, cleanup, renderHook } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { reminderState, reminderTime, sortInbox, useInboxClock, validReminder } from "./inboxSchedule";
import type { InboxItem } from "./resultInboxModel";

const now = Date.parse("2027-01-01T00:00:00Z");
const stamp = (ms: number) => new Date(now + ms).toISOString();
function item(id: string, time: number | string = 0, reminder?: number | string, priority = false): InboxItem {
  const reader = { team_id: "one", agent_id: "edit", session_id: "s1", team_name: "运营", agent_name: "编辑" };
  const publisher = { ...reader, team_id: "two", session_id: "s2", team_name: "财务" };
  return {
    tunnel_id: id, message_id: "m-" + id, kind: "reply", at: typeof time === "string" ? time : stamp(time),
    result_id: "two." + id, reader_turn: "reader", published_turn: "author", reader, publisher, priority,
    remind_at: typeof reminder === "number" ? stamp(reminder) : reminder,
  };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it("keeps deferred items in deadline order after active priorities, due items and other conversations", () => {
  const rows = [item("open", -2), item("future", -9, 2, true), item("priority", -5, undefined, true),
    item("due", -1, 0), item("urgent", -8, -1, true), item("first", -10, 1),
    item("waiting", -6), item("overdue", -4, -3)];
  const ids = (order: "oldest" | "newest") => sortInbox(rows, now, order).map(row => row.tunnel_id);
  expect(ids("newest")).toEqual(["priority", "urgent", "due", "overdue", "open", "waiting", "first", "future"]);
  expect(ids("oldest")).toEqual(["urgent", "priority", "overdue", "due", "waiting", "open", "first", "future"]);
  expect(rows[0].tunnel_id).toBe("open");
  expect(sortInbox(rows, now + 2, "oldest")[0]).toBe(rows[1]);
});

it("compares nanoseconds across offset dates, preserves exact ties and never restores a reminder early", () => {
  const almost = "2027-01-01T00:00:00.000000001Z";
  const later = "2026-12-31T20:00:00.000000002-04:00";
  const same = "2027-01-01T08:00:00.000000001+08:00";
  const rows = [item("a", almost), item("b", later), item("c", same), item("d", 0, later), item("e", 0, same)];
  expect(sortInbox(rows, now, "newest").map(row => row.tunnel_id)).toEqual(["b", "a", "c", "e", "d"]);
  expect(sortInbox(rows, now, "oldest").map(row => row.tunnel_id)).toEqual(["a", "c", "b", "e", "d"]);
  expect(reminderState(rows[4], now)).toBe("later");
  expect(reminderState(rows[4], now + 1)).toBe("due");
});

it("never hides a conversation behind an invalid or zone-less reminder", () => {
  expect(validReminder("2028-02-29T00:00:00.999999999+08:00")).toBe(true);
  for (const invalid of ["2027-02-29T06:00:00Z", "2027-03-01T24:00:00Z", "2027-03-01T10:00:00",
    "2027-03-01T10:00:00+12:64", "2027-03-01", "2027-03-01T00:00:00.1234567890Z", "", undefined]) {
    expect(validReminder(invalid)).toBe(false);
    expect(reminderState(item("open", 0, invalid), now)).toBe("normal");
  }
});

it("measures short presets as elapsed time and tomorrow as the next local calendar day at nine", () => {
  const local = new Date(2027, 11, 31, 23, 55, 12, 150).getTime();
  expect(Date.parse(reminderTime("15m", local)) - local).toBe(900_000);
  expect(Date.parse(reminderTime("1h", local)) - local).toBe(3_600_000);
  expect(reminderTime("tomorrow", local)).toBe(new Date(2028, 0, 1, 9).toISOString());
  expect(reminderTime("2028-02-29T10:01", local)).toBe(new Date(2028, 1, 29, 10, 1).toISOString());
  expect(reminderTime("2028-02-29T10:01:02.4", local)).toBe(new Date(2028, 1, 29, 10, 1, 2, 400).toISOString());
});

it("rejects past times, invalid local calendar input and values that would normalize to a different day", () => {
  for (const invalid of ["", "2027-02-29T08:00", "2028-04-31T08:00", "2028-01-01T24:00", "2028-01-01T12:60",
    "2028-01-01T09:01:60", "2028-01-01T12:00Z", "2028-01-01", "2025-01-01T12:00"]) {
    expect(() => reminderTime(invalid, now)).toThrow(/日期|时间/);
  }
  expect(() => reminderTime("2027-05-01T12:00", new Date(2027, 4, 1, 12).getTime())).toThrow(/未来/);
});

function clock(rows: InboxItem[]) {
  vi.useFakeTimers();
  vi.setSystemTime(now);
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  const hook = renderHook(useInboxClock, { wrapper: StrictMode, initialProps: rows });
  return { ...hook, hidden };
}

it("uses one timer and reschedules on replacement, expiration, removal and unmount", () => {
  const { result, rerender, unmount } = clock([item("one", 0, 300), item("two", 0, 400)]);
  expect(vi.getTimerCount()).toBe(1);
  rerender([item("earlier", 0, 100), item("same", 0, 100), item("last", 0, 500)]);
  act(() => vi.advanceTimersByTime(100));
  expect(result.current).toBe(now + 100);
  expect(vi.getTimerCount()).toBe(1);
  act(() => vi.advanceTimersByTime(300));
  expect(result.current).toBe(now + 100);
  act(() => vi.advanceTimersByTime(100));
  expect(result.current).toBe(now + 500);
  expect(vi.getTimerCount()).toBe(0);
  rerender([item("new", 0, 700)]);
  rerender([]);
  expect(vi.getTimerCount()).toBe(0);
  rerender([item("new", 0, 900)]);
  unmount();
  expect(vi.getTimerCount()).toBe(0);
});

it("suppresses background timers and recalculates after sleep, pageshow and clock corrections", () => {
  const { hidden, result } = clock([item("x", 0, 100)]);
  hidden.mockReturnValue(true);
  act(() => document.dispatchEvent(new Event("visibilitychange")));
  expect(vi.getTimerCount()).toBe(0);
  vi.setSystemTime(now + 200);
  hidden.mockReturnValue(false);
  act(() => document.dispatchEvent(new Event("visibilitychange")));
  expect(result.current).toBe(now + 200);
  expect(vi.getTimerCount()).toBe(0);
  vi.setSystemTime(now + 50);
  act(() => window.dispatchEvent(new Event("focus")));
  expect(result.current).toBe(now + 50);
  expect(vi.getTimerCount()).toBe(1);
  vi.setSystemTime(now + 250);
  act(() => window.dispatchEvent(new Event("pageshow")));
  expect(result.current).toBe(now + 250);
  expect(vi.getTimerCount()).toBe(0);
});

it("re-arms the same deadline after a wall clock change and an inbox refresh", () => {
  const { result, rerender } = clock([item("x", 0, 100)]);
  vi.setSystemTime(now + 75);
  rerender([item("x", 0, 100, true)]);
  act(() => vi.advanceTimersByTime(25));
  expect(result.current).toBe(now + 100);
  expect(vi.getTimerCount()).toBe(0);
});

it("chains long deadlines without overflowing the browser timeout or spinning", () => {
  const limit = 2_147_483_647;
  const { result } = clock([item("future", 0, limit + 100)]);
  act(() => vi.advanceTimersByTime(limit));
  expect(result.current).toBe(now + limit);
  expect(vi.getTimerCount()).toBe(1);
  act(() => vi.advanceTimersByTime(100));
  expect(result.current).toBe(now + limit + 100);
  expect(vi.getTimerCount()).toBe(0);
});
