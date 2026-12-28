import { useEffect, useReducer } from "react";
import type { InboxItem } from "./resultInboxModel";

export type InboxAction = "prioritize" | "unprioritize" | "snooze" | "resume";

const timestamp = /^\d{4}-\d\d-(\d\d)[Tt](?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d{1,9})?(?:[Zz]|[+-](?:[01]\d|2[0-3]):[0-5]\d)$/;

function reminderMillis(value: unknown) {
  if (typeof value !== "string") return;
  const parts = timestamp.exec(value);
  if (!parts) return;
  // Date.parse silently moves February 30 into March. Check the calendar
  // day without the offset before accepting the encoded instant.
  const day = Number(parts[1]);
  if (day > 28 && new Date(value.slice(0, 10)).getUTCDate() !== day) return;
  const ms = Date.parse(value);
  if (Number.isFinite(ms)) return ms;
}

export function validReminder(value: unknown): value is string {
  return reminderMillis(value) !== undefined;
}

function subMillis(value: string) {
  const digits = value.match(/\.(\d+)/)?.[1] ?? "";
  return Number(digits.slice(3, 9).padEnd(6, "0"));
}

// Wake on the first representable millisecond at or after a server deadline.
function deadline(item: InboxItem) {
  const value = item.remind_at;
  if (!value) return;
  const ms = reminderMillis(value);
  return ms === undefined ? undefined : ms + (subMillis(value) ? 1 : 0);
}

export function reminderState(item: InboxItem, now: number): "later" | "due" | "normal" {
  const at = deadline(item);
  return at === undefined ? "normal" : at > now ? "later" : "due";
}

export function sortInbox(items: InboxItem[], now: number, order: "newest" | "oldest"): InboxItem[] {
  const rows = items.map(item => {
    const state = reminderState(item, now);
    const rank = state === "later" ? 3 : item.priority ? 0 : state === "due" ? 1 : 2;
    const time = state === "later" ? item.remind_at! : item.at;
    return { item, rank, ms: Date.parse(time), ns: subMillis(time) };
  });
  rows.sort((a, b) => a.rank - b.rank ||
    (a.rank === 3 || order === "oldest" ? 1 : -1) * (a.ms - b.ms || a.ns - b.ns));
  return rows.map(row => row.item);
}

function customTime(value: string) {
  const parts = /^(\d{4})-(\d\d)-(\d\d)T(\d\d):(\d\d)(?::(\d\d)(?:\.(\d{1,3}))?)?$/.exec(value);
  if (!parts) throw new Error("请选择有效的本地日期和时间。");
  const [, year, month, day, hour, minute, second] = parts.map(Number);
  const ms = Number((parts[7] ?? "").padEnd(3, "0"));
  const date = new Date(year, month - 1, day, hour, minute, second || 0, ms);
  // Also reject local wall times skipped by a daylight-saving transition.
  if (date.getFullYear() !== year || date.getMonth() + 1 !== month || date.getDate() !== day ||
      date.getHours() !== hour || date.getMinutes() !== minute || date.getSeconds() !== (second || 0))
    throw new Error("所选日期或时间在当前时区无效，请重新选择。");
  return date;
}

export function reminderTime(value: string, now: number): string {
  const local = new Date(now);
  const date = value === "15m" ? new Date(now + 15 * 60_000) :
    value === "1h" ? new Date(now + 60 * 60_000) :
    value === "tomorrow" ? new Date(local.getFullYear(), local.getMonth(), local.getDate() + 1, 9) :
    customTime(value);
  if (!Number.isFinite(date.getTime()) || !(date.getTime() > now)) throw new Error("请选择未来的提醒时间。");
  return date.toISOString();
}

// No background polling. A single timer serves every team in this project.
// A clock correction, system sleep or tab suspension can change the wall time
// independently of the timer, so always compute deadlines from the current time.
export function useInboxClock(items: InboxItem[]): number {
  const [revision, tick] = useReducer(n => n + 1, 0);
  const now = Date.now();
  let next: number | undefined;
  for (const item of items) {
    const at = deadline(item);
    if (at === undefined) continue;
    next ??= Infinity;
    if (at > now && at < next) next = at;
  }
  useEffect(() => {
    if (next === undefined) return;
    let timer: number | undefined;
    const resume = () => {
      window.clearTimeout(timer);
      if (!document.hidden) tick();
    };
    if (!document.hidden && next !== Infinity) {
      timer = window.setTimeout(resume, Math.max(0, Math.min(next - Date.now(), 2_147_483_647)));
    }
    window.addEventListener("focus", resume);
    window.addEventListener("pageshow", resume);
    document.addEventListener("visibilitychange", resume);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("focus", resume);
      window.removeEventListener("pageshow", resume);
      document.removeEventListener("visibilitychange", resume);
    };
  }, [items, next, revision]);
  return now;
}
