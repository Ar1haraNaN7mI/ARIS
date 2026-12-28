import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { readMergeReviews, type DraftInput } from "./mergeReviewModel";
import type { Actor, ProposalVersion } from "./memoryOrigins";

vi.mock("../api", () => ({ rpc: vi.fn() }));
const mock = vi.mocked(rpc);
afterEach(() => { mock.mockReset(); });

const at = "2026-12-05T00:00:00.000000001Z";
const workspace = "C:\\reports";
const actor: Actor = { kind: "agent", via: "team", team_id: "sales", agent_id: "editor", session_id: "s1" };
const version: ProposalVersion = { actor, updated_at: at, version: 2, title: "月报", content: "按到账日" };
function draft(id: string, owner: Partial<Actor> = {}): DraftInput {
  return { id, name: "同名方案", versions: [{ ...version, actor: { ...actor, ...owner } }, { ...version, version: 1 }] };
}
function run(items: DraftInput[], signal = new AbortController().signal) {
  return readMergeReviews("local", workspace, "note", items, signal);
}
function directory(...ids: string[]) {
  return { conversations: ids.map(id => ({ id, kind: "team" })) };
}
function member(id: string, session_id: string) {
  return { id, session_id, name: "复核人", prompt: "私人提示", output: "私人答复" };
}
const team = { id: "sales", agents: [member("editor", "s1"), member("peer", "s2"), member("other", "s3")],
  events: [], private: "原始事件" };
function record(proposal_id: string, patch = {}) {
  const data = { id: "note", proposal_id, version: 2, updated_at: at, author_id: "editor",
    author_session_id: "s1", session_id: "s2", turn_id: "read-" + proposal_id, ...patch };
  const event = { kind: "proposal_read", at, agent_id: "peer", message: JSON.stringify(data) };
  const verdict = { ...data, verdict: "revise", tunnel_id: "t-" + proposal_id, message_id: "m-" + proposal_id };
  const opinion = { ...event, kind: "proposal_review", message: JSON.stringify(verdict) };
  const message = { id: verdict.message_id, kind: "notice", session_id: "s2", turn_id: data.turn_id, at, from: "peer",
    to: "editor", data: { ...verdict, type: "aris.proposal_review" }, text: "补充币种" };
  return { event, opinion, tunnel: { id: verdict.tunnel_id, participants: ["editor", "peer"], messages: [message] } };
}

it("reads only once per team and pairs exact latest drafts with their validated notices, in selection order", async () => {
  const a = record("a"), b = record("b");
  const invalid = [{ id: "other" }, { version: 1 }, { updated_at: "2026-12-05T00:00:00.000000002Z" },
    { author_id: "other", author_session_id: "s3" }, { session_id: "s3" }].map(patch => record("c", patch).event);
  const events = [b.event, b.opinion, a.event, a.event, a.opinion, a.opinion, ...invalid];
  const corrupt = { ...b.tunnel, messages: [{ ...b.tunnel.messages[0], expects_reply: true }] };
  mock.mockResolvedValueOnce(directory("sales")).mockResolvedValueOnce({ team: { ...team, events, tunnels: [a.tunnel, corrupt] } });
  const { signal } = new AbortController();
  const result = await run([draft("c"), draft("a"), draft("b")], signal);
  expect(mock.mock.calls).toEqual([
    ["local", "projects/history", { path: workspace, all: true }, signal],
    ["local", "teams/inspect", { id: "sales", workspace }, signal],
  ]);
  expect(result.incomplete).toBe(false);
  expect(result.rows.map(row => row.draft.id)).toEqual(["c", "a", "b"]);
  expect(result.rows.map(row => row.reads.length)).toEqual([0, 1, 1]);
  expect(result.rows[1].reads[0]).toEqual({ actorId: "peer", name: "复核人（peer）", sessionId: "s2",
    turnId: "read-a", at, review: { at, verdict: "revise", tunnelId: "t-a", messageId: "m-a", text: "补充币种" } });
  expect(result.rows[2].reads[0].review).toBeUndefined();
  expect(JSON.stringify(result)).not.toMatch(/私人提示|私人答复|原始事件/);
});

it("keeps personal, ambiguous and missing drafts out of all requests, even after a team authored an earlier revision", async () => {
  const user = draft("user", { kind: "user", via: "panel" });
  const result = await run([user, draft("chat", { via: "chat" }), { id: "lost", name: "旧方案" },
    draft("same"), draft("same", { team_id: "another" }), draft("unknown", { session_id: undefined }),
    { ...draft("order"), versions: [{ ...version, version: 1 }, version] }]);
  expect(result.incomplete).toBe(true);
  expect(result.rows.every(row => !!row.problem && !row.reads.length)).toBe(true);
  expect(result.rows[0].problem).toContain("用户");
  expect(await run([])).toEqual({ rows: [], incomplete: false });
  expect(mock).not.toHaveBeenCalled();
});

it("only inspects a unique matching unarchived team from the workspace directory", async () => {
  const ids = ["archived", "missing", "chat", "twice", "renamed", "wrong", "gone", "ok"];
  mock.mockResolvedValueOnce({ conversations: [
    ...directory("twice", "twice", "renamed", "wrong", "gone", "ok").conversations,
    { id: "archived", kind: "team", archived: true }, { id: "chat", kind: "chat" },
  ] }).mockResolvedValueOnce({ team: { ...team, id: "renamed", archived: true } })
    .mockResolvedValueOnce({ team: { ...team, id: "other" } })
    .mockRejectedValueOnce(new Error("私有路径")).mockResolvedValueOnce({ team: { ...team, id: "ok" } });
  const result = await run(ids.map(id => draft(id, { team_id: id })));
  expect(mock).toHaveBeenCalledTimes(5);
  expect(result.incomplete).toBe(true);
  expect(result.rows.slice(0, -1).every(row => !!row.problem)).toBe(true);
  expect(result.rows.at(-1)?.problem).toBeUndefined();
  expect(JSON.stringify(result)).not.toContain("私有路径");
});

it("isolates mismatched author sessions without dropping valid peers of the same team", async () => {
  const { event } = record("good");
  mock.mockResolvedValueOnce(directory("sales")).mockResolvedValueOnce({ team: { ...team, events: [event] } });
  const result = await run([draft("bad", { session_id: "old" }), draft("good")]);
  expect(result.rows[0].problem).toBeTruthy();
  expect(result.rows[1].reads).toHaveLength(1);
  expect(result.incomplete).toBe(true);
  expect(mock).toHaveBeenCalledTimes(2);
});

it("does not issue team requests after missing or cross-project directory responses", async () => {
  mock.mockResolvedValueOnce({ workspace: "other", ...directory("sales") }).mockResolvedValueOnce({})
    .mockRejectedValueOnce(new Error("internal"));
  for (let i = 0; i < 3; i++) {
    const result = await run([draft("a"), draft("b")]);
    expect(result.rows.every(row => row.problem && !row.reads.length)).toBe(true);
    expect(result.incomplete).toBe(true);
  }
  expect(mock.mock.calls.map(call => call[1])).toEqual(Array(3).fill("projects/history"));
});

it("bounds concurrent team reads and keeps the caller's order", async () => {
  const ids = ["d", "b", "c", "a"];
  let active = 0, peak = 0;
  mock.mockResolvedValueOnce(directory(...ids)).mockImplementation(async (_token, _method, params) => {
    peak = Math.max(peak, ++active);
    await Promise.resolve();
    active--;
    return { team: { ...team, id: (params as { id: string }).id } };
  });
  const result = await run(ids.map(id => draft(id, { team_id: id })));
  expect(peak).toBe(2);
  expect(result.incomplete).toBe(false);
  expect(result.rows.map(row => row.draft.id)).toEqual(ids);
  expect(mock).toHaveBeenCalledTimes(5);
});

it("aborts before the directory, before inspection or while requests are in flight", async () => {
  const ids = ["a", "b", "c"];
  const items = ids.map(id => draft(id, { team_id: id }));
  await expect(run(items, AbortSignal.abort())).rejects.toMatchObject({ name: "AbortError" });
  expect(mock).not.toHaveBeenCalled();
  const first = new AbortController();
  mock.mockResolvedValueOnce(directory(...ids));
  const pending = run(items, first.signal);
  first.abort();
  await expect(pending).rejects.toMatchObject({ name: "AbortError" });
  expect(mock).toHaveBeenCalledTimes(1);
  const second = new AbortController();
  mock.mockResolvedValueOnce(directory(...ids)).mockImplementation(async () => {
    await Promise.resolve();
    second.abort();
    return { team };
  });
  await expect(run(items, second.signal)).rejects.toMatchObject({ name: "AbortError" });
  expect(mock).toHaveBeenCalledTimes(4);
});
