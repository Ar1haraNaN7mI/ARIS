import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useContext } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { ProjectQueue, QueueContext } from "./RefreshQueue";
import type { Start } from "./queuePlan";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/release";
const current = { id: "terms", updated_at: "2026-12-01T00:00:00.000001Z" };
const previous = { ...current, updated_at: "2026-12-01T00:00:00.000000Z" };
const included = { team_id: "terms-team", revision: "confirmed" };
const unrelated = { team_id: "other", revision: "extra" };
const restore = { notes: [current, { ...current, id: "deadline" }], teams: [included] };
const plan = {
  inbox: true, memory_id: "", latest_updated_at: "", concurrency: 1, budget_usd: 1,
  revisions: [{ ...included, memories: [current] }],
};
function Confirm({ value }: { value: Start }) {
  const queue = useContext(QueueContext)!;
  return <button type="button" onClick={() => void queue.start(value)}>确认</button>;
}
function panel(value: Start) {
  return <ProjectQueue token="local" workspace={workspace} restore={restore}><Confirm value={value} /></ProjectQueue>;
}

it.each([
  { ...plan, revisions: [{ ...included, memories: [previous] }] },
  { ...plan, revisions: [{ ...included, memories: [current, { ...previous, id: "deadline" }] }] },
  { ...plan, revisions: [{ ...included, revision: "old", memories: [current] }] },
  { ...plan, revisions: [...plan.revisions, { ...unrelated, memories: [current] }] },
  { ...plan, resume_id: "other" },
  { ...plan, inbox: false },
])("never dispatches a quote outside the visible restore revisions", async value => {
  render(panel(value));
  fireEvent.click(screen.getByText("确认"));
  await screen.findByText(/估算依据与本次恢复的版本不符/);
  expect(rpc).not.toHaveBeenCalled();
});

it("requires a restored source in every team but retains the existing team's complete plan", async () => {
  vi.mocked(rpc).mockRejectedValueOnce(new Error("终止测试派发"));
  render(panel({ ...plan, revisions: [{ ...included, memories: [current, { ...current, id: "supporting" }] }] }));
  fireEvent.click(screen.getByText("确认"));
  await screen.findByText("终止测试派发");
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "teams/startInboxQueue", {
    revisions: [included], concurrency: 1, budget_usd: 1,
  }, expect.any(AbortSignal));
});

it("keeps a project-wide queue for other stamps out of this batch and never offers to resume it", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ queue: {
    ...plan, id: "other", workspace, status: "failed",
    items: [{ ...included, name: "其他批次", roles: 1, status: "failed", memories: [previous] }],
  } });
  render(panel(plan));
  fireEvent.click(screen.getByText("最近更新队列"));
  await screen.findByText(/最近队列涉及其他更新/);
  expect(screen.queryByText("其他批次")).toBeNull();
  expect(screen.queryByText("检查未完成任务")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});
