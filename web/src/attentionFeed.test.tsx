import { act, cleanup, render, renderHook, screen } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { createAttentionFeed, useAttentionFeed, useTeamAttention } from "./attentionFeed";
import { AttentionContext, invalidateAttention, useProjectAttention, type AttentionSummary } from "./projectAttention";
import type { Team } from "./teamTypes";

vi.mock("./api", () => ({ rpc: vi.fn() }));
const workspace = "/reports";
const light: AttentionSummary = {
  workspace, revision: "a", has_history: true, suggestions: 2, accepted: 1, reviewing: 0, blocked: 0,
  proposals: 1, issues: 0, incomplete: false, warnings: [],
};
const complete: AttentionSummary = { ...light, conversations: [
  { kind: "team", id: "t", pending: 3, delivery: 1 }, { kind: "chat", id: "t", pending: 1, delivery: 0 },
] };
const inbox = { workspace, enabled: true, incomplete: false, items: [{
  reader: { team_id: "one", agent_id: "edit", session_id: "s1", team_name: "运营", agent_name: "编辑" },
  publisher: { team_id: "two", agent_id: "edit", session_id: "s2", team_name: "研究", agent_name: "编辑" },
  kind: "question", tunnel_id: "one-thread", message_id: "one-message", result_id: "two.v1",
  reader_turn: "read", published_turn: "write", at: "2026-12-10T12:00:00Z",
}] };
let stop: (() => void) | undefined;
let hidden: boolean;
const tick = (ms: number) => vi.advanceTimersByTimeAsync(ms);
const calls = () => vi.mocked(rpc).mock.calls.map(row => row[2]?.include_updates);
function start() {
  const feed = createAttentionFeed("local", workspace);
  stop = feed.start();
  return feed;
}
beforeEach(() => {
  vi.useFakeTimers();
  hidden = false;
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
  vi.mocked(rpc).mockReset().mockImplementation(async (_token, method, params) => {
    expect(method).toBe("projectMemory/attention");
    expect(params?.workspace).toBe(workspace);
    return params?.include_updates ? complete : light;
  });
});
afterEach(() => {
  stop?.(); stop = undefined;
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it("skips history scans for untouched projects, including refresh after a chat", async () => {
  vi.mocked(rpc).mockResolvedValue({ ...light, has_history: false, suggestions: 0, accepted: 0, proposals: 0 });
  const feed = start();
  await tick(500);
  invalidateAttention(workspace);
  await tick(1_000);
  expect(calls()).toEqual([false, false]);
  expect(feed.snapshot().summary?.conversations).toEqual([]);
});

it("retains an independent sanitized inbox across a full scan and discards it on invalid or disabled responses", async () => {
  const extra = { ...inbox, items: [{ ...inbox.items[0], text: "private", transcript: ["private"] }] };
  vi.mocked(rpc).mockResolvedValueOnce({ ...light, result_inbox: extra })
    .mockResolvedValueOnce({ ...complete, result_inbox: { ...inbox, items: [] } });
  const feed = start();
  await tick(500);
  expect(feed.snapshot().summary).toEqual({ ...complete, result_inbox: inbox });
  for (const invalid of [{ ...inbox, workspace: "/other" }, { ...inbox, items: [...inbox.items, ...inbox.items] }]) {
    vi.mocked(rpc).mockResolvedValueOnce({ ...light, result_inbox: invalid });
    feed.snapshot().refreshInbox!();
    expect(feed.snapshot().inboxLoading).toBe(true);
    await tick(250);
    expect(feed.snapshot().inboxLoading).toBe(false);
    expect(feed.snapshot().summary).toEqual({ ...complete, result_inbox: { ...inbox, items: [], incomplete: true } });
  }
  vi.mocked(rpc).mockResolvedValueOnce({ ...light, result_inbox: { ...inbox, enabled: false } });
  feed.snapshot().refreshInbox!();
  await tick(250);
  expect(feed.snapshot().summary?.result_inbox).toEqual({ ...inbox, items: [], enabled: false });
  expect(calls()).toEqual([false, true, false, false, false]);
});

it("updates a restored delivery on successful tunnel events without re-reading history or polling ordinary tools", async () => {
  const feed = start();
  const event = { at: "2026-12-10T12:00:00Z", kind: "tool_finished", message: "agent_tunnel: completed" };
  const team = { id: "team", status: "completed", agents: [{ run_id: "same" }] } as Team;
  const view = renderHook((events: Team["events"]) => useTeamAttention(workspace, [{ ...team, events }], true),
    { initialProps: [] as Team["events"] });
  await tick(500);
  vi.mocked(rpc).mockResolvedValueOnce({ ...light, result_inbox: inbox });
  view.rerender([event]);
  await tick(200);
  expect(feed.snapshot().summary).toEqual({ ...complete, result_inbox: inbox });
  view.rerender([event, { ...event, message: "read: completed" }, { ...event, message: "agent_tunnel: failed" }]);
  await tick(200);
  expect(calls()).toEqual([false, true, false]);
  vi.mocked(rpc).mockResolvedValueOnce({ ...light, has_history: false, result_inbox: { ...inbox, items: [] } });
  view.rerender([event, event]);
  await tick(200);
  expect(feed.snapshot().summary?.result_inbox?.items).toEqual([]);
  expect(calls()).toEqual([false, true, false, false]);
});

it("collects current KEI decisions independently of the committed note revision", async () => {
  const feed = start();
  await tick(500);
  expect(feed.snapshot().summary).toEqual(complete);
  vi.mocked(rpc).mockResolvedValueOnce({ ...light, accepted: 0, suggestions: 1, reviewing: 1 });
  invalidateAttention(workspace, "settings");
  await tick(250);
  expect(feed.snapshot().summary).toMatchObject({ accepted: 0, suggestions: 1, conversations: complete.conversations });
  expect(calls()).toEqual([false, true, false]);
  vi.mocked(rpc).mockResolvedValueOnce({ ...light, suggestions: 3 });
  await tick(10_000);
  expect(feed.snapshot().summary?.suggestions).toBe(3);
  expect(calls()).toEqual([false, true, false, false]);
  vi.mocked(rpc).mockResolvedValueOnce({ ...light, revision: "b" })
    .mockResolvedValueOnce({ ...complete, revision: "b", conversations: [] });
  invalidateAttention(workspace, "settings");
  await tick(250);
  expect(feed.snapshot().summary?.conversations).toEqual([]);
  expect(calls().slice(-2)).toEqual([false, true]);
});

it("limits one in-flight scan and follows a burst of changed deliveries with a single fresh read", async () => {
  let respond!: (result: AttentionSummary) => void;
  vi.mocked(rpc).mockResolvedValueOnce(light).mockImplementationOnce(() => new Promise(resolve => { respond = resolve; }));
  const feed = start();
  await tick(500);
  for (let n = 0; n < 12; n++) invalidateAttention(workspace);
  await tick(1_500);
  expect(calls()).toEqual([false, true]);
  const seen: (number | undefined)[] = [];
  const unsub = feed.subscribe(() => seen.push(feed.snapshot().summary?.conversations?.length));
  respond({ ...complete, conversations: [] });
  await tick(10);
  expect(calls()).toEqual([false, true, false, true]);
  expect(seen).not.toContain(0);
  expect(feed.snapshot().summary?.conversations?.length).toBe(2);
  unsub();
  invalidateAttention("/someone-else");
  await tick(2_000);
  expect(calls()).toHaveLength(4);
});

it("suspends reads out of view and rechecks a stale conversation once on return", async () => {
  const feed = start();
  await tick(500);
  hidden = true;
  document.dispatchEvent(new Event("visibilitychange"));
  await tick(300_000);
  expect(calls()).toHaveLength(2);
  hidden = false;
  document.dispatchEvent(new Event("visibilitychange"));
  window.dispatchEvent(new Event("focus"));
  await tick(500);
  expect(calls()).toEqual([false, true, false, true]);
  expect(feed.snapshot().loading).toBe(false);
});

it("does not call a partial response clean or scan every time the reviewer reports progress", async () => {
  const partial = { ...light, reviewing: 1, incomplete: true, warnings: ["部分会话暂时无法核对"] };
  vi.mocked(rpc).mockResolvedValue(partial);
  const feed = start();
  await tick(35_000);
  expect(calls().filter(Boolean)).toHaveLength(1);
  expect(feed.snapshot().summary?.incomplete).toBe(true);
  expect(feed.snapshot().summary?.conversations).toBeUndefined();
  feed.snapshot().refresh();
  await tick(10);
  expect(calls().filter(Boolean)).toHaveLength(2);
});

it("drops untrusted IDs on a wrong project, duplicate badge or failed scan, and recovers on refresh", async () => {
  const feed = start();
  await tick(500);
  const bad = complete.conversations![0];
  for (const value of [{ ...complete, workspace: "/other" }, { ...complete, conversations: [bad, bad] },
    { ...complete, conversations: [{ ...bad, delivery: bad.pending + 1 }] }]) {
    vi.mocked(rpc).mockResolvedValueOnce(light).mockResolvedValueOnce(value);
    feed.snapshot().refresh();
    await tick(10);
    expect(feed.snapshot().error).toContain("会话影响");
    expect(feed.snapshot().summary?.conversations).toBeUndefined();
  }
  vi.mocked(rpc).mockRejectedValueOnce(new Error("private details"));
  feed.snapshot().refresh();
  await tick(10);
  expect(feed.snapshot().summary).toBeUndefined();
  expect(feed.snapshot().error).not.toContain("private");
  feed.snapshot().refresh();
  await tick(10);
  expect(feed.snapshot()).toMatchObject({ summary: complete, error: "", loading: false });
});

function Marker({ path }: { path: string }) {
  const state = useProjectAttention(path);
  return <span data-testid="marker">{state?.summary?.proposals ?? "—"}</span>;
}
function Workbench({ path, conversation }: { path: string; conversation: string }) {
  const feed = useAttentionFeed("local", path);
  return <AttentionContext.Provider value={feed}><Marker key={conversation} path={path} /></AttentionContext.Provider>;
}
it("retains one observer between conversations, cancels on project switch and ignores late responses", async () => {
  const view = render(<StrictMode><Workbench path={workspace} conversation="one" /></StrictMode>);
  await act(() => tick(500));
  expect(screen.getByTestId("marker").textContent).toBe("1");
  view.rerender(<StrictMode><Workbench path={workspace} conversation="two" /></StrictMode>);
  await act(() => tick(500));
  expect(calls()).toEqual([false, true]);
  let respond!: (value: AttentionSummary) => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => { respond = resolve; }));
  invalidateAttention(workspace);
  await act(() => tick(900));
  const signal = vi.mocked(rpc).mock.calls.at(-1)![3];
  const next = "/other";
  view.rerender(<StrictMode><Workbench path={next} conversation="one" /></StrictMode>);
  expect(signal?.aborted).toBe(true);
  expect(screen.getByTestId("marker").textContent).toBe("—");
  vi.mocked(rpc).mockResolvedValueOnce({ ...light, workspace: next, has_history: false, proposals: 9 });
  await act(() => tick(500));
  respond(complete);
  await act(() => tick(10));
  expect(screen.getByTestId("marker").textContent).toBe("9");
  view.unmount();
  await tick(300_000);
  expect(calls().length).toBe(4);
});

it("uses terminal runs and membership, never streaming progress or a renamed role, to refresh badges", async () => {
  start();
  const task = (status: Team["status"], name = "first", run_id = "r1") =>
    ({ id: "team", name, status, agents: [{ run_id }] } as Team);
  const view = renderHook(({ teams }) => useTeamAttention(workspace, teams, true),
    { initialProps: { teams: [task("running")] } });
  await tick(500);
  view.rerender({ teams: [task("running", "edited")] });
  await tick(1_000);
  expect(calls().length).toBe(2);
  view.rerender({ teams: [task("completed")] });
  await tick(1_000);
  expect(calls().length).toBe(4);
  view.rerender({ teams: [task("completed", "title")] });
  await tick(1_000);
  expect(calls().length).toBe(4);
  view.rerender({ teams: [task("completed", "title", "r2")] });
  await tick(1_000);
  view.rerender({ teams: [] });
  await tick(1_000);
  expect(calls().length).toBe(8);
});
