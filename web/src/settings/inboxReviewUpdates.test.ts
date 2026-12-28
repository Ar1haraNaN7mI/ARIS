import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { notifyAuthorResults } from "../teamChange";
import type { Team } from "../teamTypes";
import type { Inbox, InboxAuthorReview } from "./inboxItems";
import { useInboxReviewUpdates } from "./inboxReviewUpdates";

vi.mock("../api", () => ({ rpc: vi.fn(), errorText: () => "记录已变" }));
beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { cleanup(); vi.useRealTimers(); vi.resetAllMocks(); vi.restoreAllMocks(); });

const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const workspace = "/sales";
const report: Inbox = { workspace, proposals: [], issues: [], notes: [], teams: [], generated_at: "now", warnings: [], incomplete: false };
const rows: InboxAuthorReview[] = [{
  team_id: "t", author_id: "a", author_session_id: "s", dispatch_id: "d", status: "pending", archived: false,
  attempts: 1, message_id: "m", version: 1, at: "now", reviewer_id: "r", reviewer_name: "reviewer",
  author_name: "writer", team_name: "report", official_updated_at: "now", updated_at: "now", tunnel_id: "ch", verdict: "question",
}];
const team = { id: "t", events: [{ kind: "proposal_retention_finished", agent_id: "a",
  message: JSON.stringify({ team_id: "t", session_id: "s", message_id: "d", status: "cancelled" }) }] } as Team;
const directory = (status: string) => ({ workspace, conversations: [{ kind: "team", id: "t", status }] });
const methods = () => vi.mocked(rpc).mock.calls.map(c => c[1]);

function mount(standalone: boolean, busy = false) {
  const accept = vi.fn();
  return { accept, ...renderHook(({ busy, current }) =>
    useInboxReviewUpdates("p", workspace, standalone, report, current, busy, accept),
    { initialProps: { busy, current: rows } }) };
}

it("checks only directory metadata in standalone chat, stopping when the receipt arrives", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(directory("running")).mockResolvedValueOnce(directory("completed"))
    .mockResolvedValueOnce(report);
  const { accept } = mount(true);
  await advance(5999);
  expect(methods()).toEqual([]);
  await advance(1);
  expect(rpc).toHaveBeenCalledWith("p", "projects/history", { path: workspace, all: true }, expect.any(AbortSignal));
  expect(accept).not.toHaveBeenCalled();
  await advance(12000);
  expect(accept).toHaveBeenCalledWith(report);
  await advance(120000);
  expect(methods()).toEqual(["projects/history", "projects/history", "projectMemory/inbox"]);
});

it("pauses when hidden, ignores a foreign terminal state, and cancels on close", async () => {
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  vi.mocked(rpc).mockResolvedValueOnce({ ...directory("completed"), workspace: "/other" })
    .mockReturnValueOnce(new Promise(() => {}));
  const { unmount, accept } = mount(true);
  await advance(120000);
  expect(methods()).toEqual([]);
  hidden.mockReturnValue(false);
  document.dispatchEvent(new Event("visibilitychange"));
  await advance(12000);
  expect(methods()).toEqual(["projects/history", "projects/history"]);
  unmount();
  expect(vi.mocked(rpc).mock.calls.at(-1)?.[3]?.aborted).toBe(true);
  expect(accept).not.toHaveBeenCalled();
});

it("keeps terminal events received during foreground reads and refuses late foreign snapshots", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...report, workspace: "/other" });
  const { accept, rerender, result } = mount(false, true);
  act(() => notifyAuthorResults("p", [team]));
  await advance(120000);
  expect(methods()).toEqual([]);
  rerender({ busy: false, current: rows });
  await advance(1);
  expect(methods()).toEqual(["projectMemory/inbox"]);
  expect(accept).not.toHaveBeenCalled();
  expect(result.current).toContain("请手动刷新");
});

it("does not probe completed reviews or start separate polling in the team workspace", async () => {
  const chat = mount(true);
  chat.rerender({ busy: false, current: [{ ...rows[0], status: "completed" }] });
  mount(false);
  await advance(120000);
  expect(methods()).toEqual([]);
});
