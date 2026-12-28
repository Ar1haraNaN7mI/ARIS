import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import type { Team } from "../teamTypes";
import {
  branchHeader, branchIntro, branchPeer, readBranchPlan, readBranchProgress, useBranchProgress,
} from "./branchTask";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
const request = vi.mocked(rpc);
const workspace = "/reports";
const stamp = "2026-09-03T09:00:00.0000005+08:00";
const first = { id: "q", title: "月报 / \"实际\"\n" + branchHeader, updated_at: stamp };
const second = { id: "p", title: "周报", updated_at: "2026-12-01T12:51:00Z" };
const legacy = { branch: "Quarter A", notes: [first, second] };
const plan = { ...legacy, peer: true };
const body = (value: unknown) =>
  [branchIntro, "修改目标：试行以下口径", "保留原单位", branchHeader, JSON.stringify(value)].join("\r\n");
const goal = body(plan);
const team = { id: "team", status: "running", created_at: stamp, goal, agents: [], events: [] } as unknown as Team;
const actor = { kind: "agent", via: "team", team_id: team.id, agent_id: "worker", session_id: "session" };
const v1 = { actor, version: 1, updated_at: first.updated_at };
const draft = { id: "draft", name: "本周安排", base_version: 1, versions: [v1] };
const q = { id: first.id, state: "current", drafts: [draft], current_version: 1 };
const p = { id: second.id, state: "current", drafts: [], current_version: 1 };
const data = { workspace, team_id: team.id, branch: plan.branch, other_drafts: 1, notes: [p, q] };
const args = { token: "local", workspace, team, plan, paused: false };
const hook = () => renderHook(
  (p: typeof args) => useBranchProgress(p.token, p.workspace, p.team, p.plan, p.paused),
  { initialProps: args });
const tick = (ms = 0) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
let hidden = false;
function visibility(value: boolean) {
  hidden = value;
  act(() => { document.dispatchEvent(new Event("visibilitychange")); });
}
beforeEach(() => {
  vi.useFakeTimers();
  hidden = false;
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
  request.mockReset().mockResolvedValue(data);
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.useRealTimers(); });

it("restores exact pointers from the sent brief, including legacy explicit review instructions", () => {
  expect(readBranchPlan(goal)).toEqual(plan);
  expect(readBranchPlan(body(legacy) + "\n" + branchPeer)).toEqual(plan);
  expect(readBranchPlan(body(legacy) + "\n请检查 review_draft")).toEqual({ ...plan, peer: false });
  expect(readBranchPlan(body(legacy).replace("保留原单位", branchPeer))?.peer).toBe(false);
  expect(readBranchPlan(body({ ...legacy, peer: false }) + "\n" + branchPeer)?.peer).toBe(false);
});

it.each([
  JSON.stringify(plan), "普通消息\n" + goal, goal.replace(branchIntro, branchIntro + "!"),
  goal.replace(branchHeader, "其他 JSON"), goal + "\n" + branchHeader, goal + "!",
  body({ ...plan, branch: " " }), body({ ...plan, branch: "A\nB" }), body({ ...plan, peer: "false" }),
  body({ ...plan, team_id: "other" }), body({ ...plan, notes: [] }), body({ ...plan, notes: [first, first] }),
  ...[{ title: " " }, { id: "" }, { content: "unexpected" }, { updated_at: "2026-02-30T12:01:00Z" },
    { updated_at: "2026-02-02" }, { updated_at: "2026-02-02T12:01:00" }].map(change =>
    body({ ...plan, notes: [{ ...first, ...change }] })),
])("rejects unrelated or ambiguous briefs %#", goal => {
  expect(readBranchPlan(goal)).toBeUndefined();
});

it("checks only the selected pointers and keeps user edits, withdrawn and published drafts distinct", async () => {
  const user = { ...v1, version: 2, actor: { kind: "user", via: "panel" } };
  const published = { ...draft, merged_version: 3, branch_batch: "batch", versions: [user, v1] };
  const reply = { ...data, notes: [{ ...p, state: "withdrawn" }, { ...q, state: "changed", current_version: 4,
    drafts: [published] }] };
  request.mockResolvedValueOnce(reply);
  const signal = new AbortController().signal;
  expect(await readBranchProgress("local", workspace, team, plan, signal)).toEqual(reply);
  expect(request).toHaveBeenCalledWith("local", "projectMemory/branchProgress",
    { workspace, team_id: team.id, branch: plan.branch, notes: plan.notes }, signal);
});

it.each([
  { workspace: "/other" }, { team_id: "elsewhere" }, { branch: "quarter a" }, { other_drafts: -1 },
  { notes: [q] }, { notes: [q, q] }, { notes: [q, { ...p, id: "outside" }] }, { notes: [{ ...q, state: "withdrawn" }, p] },
  { notes: [q, { ...p, current_version: undefined }] }, { notes: [{ ...q, state: "unavailable" }, p] },
  { notes: [{ ...q, drafts: [{ ...draft, merged_version: 5 }] }, p] },
  { notes: [{ ...q, drafts: [draft, draft] }, p] }, { notes: [{ ...q, drafts: null }, p] },
  ...[{ ...v1, version: 2 }, { ...v1, actor: { ...actor, team_id: "foreign" } },
    { ...v1, actor: { kind: "user", via: "panel" } }].map(version => ({
    notes: [{ ...q, drafts: [{ ...draft, versions: [version] }] }, p],
  })),
])("fails closed on a mismatched local receipt %#", async change => {
  request.mockResolvedValueOnce({ ...data, ...change });
  await expect(readBranchProgress("local", workspace, team, plan, new AbortController().signal)).rejects.toThrow(/核对/);
});

it("coalesces reads, updates after completion, and only refreshes idle tasks on request", async () => {
  let complete!: (reply: unknown) => void;
  request.mockReturnValueOnce(new Promise(resolve => { complete = resolve; }));
  const { result, rerender } = hook();
  expect(result.current.busy).toBe(true);
  await tick(9000);
  expect(await result.current.refresh()).toBeUndefined();
  rerender({ ...args, plan: { ...plan }, team: { ...team, events: [{ at: stamp, kind: "worker", message: "ok" }] } });
  expect(request).toHaveBeenCalledTimes(1);
  await act(async () => complete(data));
  expect(result.current.data).toEqual(data);
  await tick(5001);
  expect(request).toHaveBeenCalledTimes(2);
  rerender({ ...args, team: { ...team, status: "completed" } });
  await tick(30000);
  expect(request).toHaveBeenCalledTimes(3);
  request.mockRejectedValueOnce(new Error("暂时无法核对"));
  await act(async () => { expect(await result.current.refresh()).toBeUndefined(); });
  expect(result.current.data).toBeUndefined();
  expect(result.current.error).toBe("暂时无法核对");
  await act(async () => { expect(await result.current.refresh()).toEqual(data); });
  expect(result.current.error).toBe("");
});

it("stops reads in hidden, paused or archived views and drops late results", async () => {
  let complete!: (reply: unknown) => void;
  request.mockReturnValueOnce(new Promise(resolve => { complete = resolve; }));
  hidden = true;
  const { result, rerender } = hook();
  expect(request).not.toHaveBeenCalled();
  visibility(false);
  visibility(true);
  expect(request.mock.calls[0][3]?.aborted).toBe(true);
  await act(async () => complete(data));
  await tick(30000);
  expect(request).toHaveBeenCalledTimes(1);
  expect(result.current.data).toBeUndefined();
  visibility(false);
  await tick();
  expect(result.current.data).toEqual(data);
  rerender({ ...args, paused: true });
  expect(result.current.data).toBeUndefined();
  await tick(30000);
  rerender({ ...args, team: { ...team, archived: true } });
  await tick(30000);
  expect(request).toHaveBeenCalledTimes(2);
  rerender(args);
  await tick();
  expect(request).toHaveBeenCalledTimes(3);
});

it.each([{ token: "other" }, { workspace: "/other" }, { team: { ...team, id: "other" } },
  { plan: { ...plan, branch: "other" } }])("clears old results across scope changes %#", async change => {
  let complete!: (reply: unknown) => void;
  const { result, rerender } = hook();
  await tick();
  expect(result.current.data).toEqual(data);
  request.mockReturnValueOnce(new Promise(resolve => { complete = resolve; }))
    .mockRejectedValueOnce(new Error("新范围暂时无法读取"));
  const refresh = result.current.refresh;
  act(() => { void refresh(); });
  const pending = request.mock.calls.at(-1)?.[3];
  rerender({ ...args, ...change });
  expect(result.current.data).toBeUndefined();
  expect(pending?.aborted).toBe(true);
  await act(async () => complete(data));
  expect(result.current.error).toMatch(/新范围/);
  expect(result.current.data).toBeUndefined();
  expect(await refresh()).toBeUndefined();
  expect(request).toHaveBeenCalledTimes(3);
});
