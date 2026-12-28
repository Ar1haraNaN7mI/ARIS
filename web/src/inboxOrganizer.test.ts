import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { createAttentionFeed } from "./attentionFeed";
import { checkedInbox, savedReminder, type InboxItem } from "./resultInboxModel";
import type { AttentionSummary } from "./projectAttention";

vi.mock("./api", () => ({ rpc: vi.fn() }));
const workspace = "/work";
const token = "local";
const head: InboxItem = {
  tunnel_id: "channel", message_id: "question", kind: "question", at: "2026-01-01T01:02:03Z",
  result_id: "author.rev", published_turn: "edition", reader_turn: "read",
  reader: { team_id: "ops", agent_id: "edit", session_id: "s1", team_name: "运营", agent_name: "编辑" },
  publisher: { team_id: "author", agent_id: "edit", session_id: "s2", team_name: "财务", agent_name: "编辑" },
};
const base = { workspace, tunnel_id: head.tunnel_id, message_id: head.message_id };
const reminder = { priority: true, reminder_revision: "latest", remind_at: null };
const saved = { ...base, ...reminder, private_text: "secret" };
const shelf = { workspace, enabled: true, incomplete: false, items: [head] };
const light: AttentionSummary = { workspace, revision: "rev", has_history: false, issues: 0, proposals: 0,
  suggestions: 0, accepted: 0, reviewing: 0, blocked: 0, warnings: [], incomplete: false, result_inbox: shelf };
const advance = (ms: number) => vi.advanceTimersByTimeAsync(ms);
const mock = vi.mocked(rpc);
let stop: () => void;
async function start() {
  const feed = createAttentionFeed(token, workspace);
  stop = feed.start();
  await advance(450);
  return {
    feed, organize: feed.snapshot().organizeInbox!,
    current: () => feed.snapshot().summary?.result_inbox?.items[0],
  };
}
beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-01-02T00:00:00Z"));
  mock.mockReset().mockResolvedValue(light);
});
afterEach(() => {
  stop?.();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it("keeps a damaged reminder visible without taking labels, contents or routing from the receipt", () => {
  for (const invalid of [{ ...reminder, remind_at: "2027-02-30T17:00:00Z" },
    { ...reminder, reminder_revision: "" }, { ...reminder, priority: 1 }, { priority: true }]) {
    const projected = checkedInbox({ ...shelf, items: [{ ...head, ...invalid, text: "secret" }] }, workspace);
    expect(projected).toEqual({ ...shelf, incomplete: true });
  }
  const value = checkedInbox({ ...shelf, items: [{ ...head, ...reminder, text: "secret" }] }, workspace);
  expect(value.items).toEqual([{ ...head, ...reminder }]);
  for (const invalid of [{ ...saved, message_id: "other" }, { ...saved, workspace: "/alt" },
    { ...saved, tunnel_id: "else" }, { ...saved, priority: false }, { ...saved, remind_at: "2027-02-01T00:00:00Z" }])
    expect(() => savedReminder(invalid, workspace, head, "prioritize")).toThrow();
  expect(savedReminder({ ...saved, priority: false, remind_at: "2026-01-05T01:00:00Z" },
    workspace, head, "snooze", "2026-01-05T01:00:00.000Z").remind_at).toBe("2026-01-05T01:00:00Z");
});

it("uses one guarded write at a time, checks the receipt and broadcasts no identifying data", async () => {
  const post = vi.fn(), close = vi.fn();
  vi.stubGlobal("BroadcastChannel", class { postMessage = post; close = close; });
  const { organize, current } = await start();
  let resolve!: (v:unknown) => void;
  mock.mockImplementationOnce(() => new Promise(r => { resolve = r; }));
  const first = organize(head, "prioritize");
  await expect(organize(head, "prioritize")).rejects.toThrow(/正在更新/);
  expect(mock.mock.calls[1]).toEqual([token, "teams/organizeInbox",
    { ...base, action: "prioritize", expected_revision: "" }, expect.any(AbortSignal)]);
  expect(current()).toEqual(head);
  resolve(saved);
  await first;
  expect(post.mock.calls).toEqual([["changed"]]);
  expect(current()).toEqual({ ...head, ...reminder });
  await expect(organize(head, "prioritize")).rejects.toThrow(/已变化/);
  await expect(organize(current()!, "snooze", head.at)).rejects.toThrow(/未来/);
  expect(mock).toHaveBeenCalledTimes(2);
  stop();
  await expect(organize(current()!, "resume")).rejects.toThrow(/切换/);
  expect(close).toHaveBeenCalled();
});

it("coalesces edits from other windows into one local read without sending an echo", async () => {
  const post = vi.fn();
  let notify!: (data: string) => void;
  vi.stubGlobal("BroadcastChannel", class {
    constructor() { notify = data => this.onmessage?.({ data }); }
    onmessage?: (event: { data: string }) => void;
    postMessage = post;
    close() {}
  });
  const { current } = await start();
  mock.mockResolvedValueOnce({ ...light, result_inbox: { ...shelf, items: [{ ...head, ...reminder }] } });
  notify("unexpected");
  await advance(250);
  expect(mock).toHaveBeenCalledOnce();
  for (let index = 0; index < 5; index++) notify("changed");
  await advance(250);
  expect(current()?.priority).toBe(true);
  expect(mock.mock.calls.map(call => call.slice(0, 3))).toEqual(Array(2).fill(
    [token, "projectMemory/attention", { workspace, include_updates: false }]));
  expect(post).not.toHaveBeenCalled();
});

it("discards a slow probe that predates an update, then checks current local state once", async () => {
  const { feed, organize, current } = await start();
  let resolve!: (v:unknown) => void;
  mock.mockImplementationOnce(() => new Promise(r => { resolve = r; })).mockResolvedValueOnce(saved)
    .mockResolvedValueOnce({ ...light, result_inbox: { ...shelf, items: [{ ...head, ...reminder }] } });
  const changes: (boolean | undefined)[] = [];
  const unsubscribe = feed.subscribe(() => changes.push(current()?.priority));
  feed.snapshot().refreshInbox!();
  await advance(10);
  await organize(head, "prioritize");
  changes.length = 0;
  resolve(light);
  await advance(300);
  unsubscribe();
  expect(changes.length).toBeGreaterThan(0);
  expect(changes.every(Boolean)).toBe(true);
  expect(current()).toEqual({ ...head, ...reminder });
  expect(mock.mock.calls.map(call => call[1])).toEqual(["projectMemory/attention", "projectMemory/attention",
    "teams/organizeInbox", "projectMemory/attention"]);
});

it("retains a successful edit when an older memory history scan completes", async () => {
  let resolve!: (v:unknown) => void;
  mock.mockResolvedValueOnce({ ...light, has_history: true })
    .mockImplementationOnce(() => new Promise(r => { resolve = r; })).mockResolvedValueOnce(saved);
  const { organize, current, feed } = await start();
  expect(feed.snapshot().loading).toBe(true);
  await organize(head, "prioritize");
  resolve({ ...light, has_history: true, conversations: [{ id: "chat", kind: "chat", pending: 1, delivery: 0 }] });
  await advance(5);
  expect(feed.snapshot().summary?.conversations?.[0].pending).toBe(1);
  expect(current()?.reminder_revision).toBe("latest");
});

it("does not transplant a late acknowledgement onto the next message or repeat a stale write", async () => {
  const { organize, current, feed } = await start();
  let resolve!: (v:unknown) => void;
  const next = { ...head, kind: "reply", message_id: "answer" };
  mock.mockImplementationOnce(() => new Promise(r => { resolve = r; }))
    .mockResolvedValue({ ...light, result_inbox: { ...shelf, items: [next] } });
  const write = organize(head, "prioritize");
  feed.snapshot().refreshInbox!();
  await advance(20);
  resolve(saved);
  await expect(write).rejects.toThrow(/已变化/);
  await advance(500);
  expect(current()).toEqual(next);
  expect(mock.mock.calls.filter(call => call[1] === "teams/organizeInbox")).toHaveLength(1);
});

it("reloads after conflicting revisions and cancels a pending request on logout", async () => {
  const { organize, current } = await start();
  mock.mockRejectedValueOnce(new Error("这条协商的提醒已更新"))
    .mockResolvedValueOnce({ ...light, result_inbox: { ...shelf, items: [{ ...head, ...reminder }] } });
  await expect(organize(head, "prioritize")).rejects.toThrow(/已更新/);
  await advance(300);
  expect(current()?.reminder_revision).toBe("latest");
  let resolve!: (v:unknown) => void;
  mock.mockImplementationOnce(() => new Promise(r => { resolve = r; }));
  const write = organize(current()!, "unprioritize");
  const last = mock.mock.calls.at(-1)!;
  expect(last[2]).toEqual({ ...base, action: "unprioritize", expected_revision: "latest" });
  stop();
  expect(last[3]?.aborted).toBe(true);
  resolve({ ...base, ...reminder, reminder_revision: "after-close", priority: false });
  await expect(write).rejects.toThrow(/切换/);
  expect(current()?.priority).toBe(true);
});
