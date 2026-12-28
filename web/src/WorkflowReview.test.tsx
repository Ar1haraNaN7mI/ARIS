import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { WorkflowReview } from "./WorkflowReview";
import { ChatWorkspace } from "./ChatWorkspace";
import { watchAttentionOpen } from "./projectAttention";

vi.mock("./api", () => ({ rpc: vi.fn(), errorText: (error: Error) => error.message }));
const harness = vi.hoisted(() => vi.fn());
vi.mock("./useHarness", () => ({ useHarness: harness }));
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => null }));
const read = vi.mocked(rpc);
const current = {
  id: "r2", status: "completed", model: "review-model", summary: "收尾流程稳定，更新了并发调度规则。",
  findings: [{ evidence: "两个就绪任务等了同一把锁", lesson: "独立任务可以同时开始" }],
  changes: [{ target: "scheduler", description: "优先调度已就绪的独立任务", status: "applied", baseline: "2 次等待", candidate: "1 次等待", version: 2 }],
};
afterEach(() => { cleanup(); vi.resetAllMocks(); vi.useRealTimers(); });

it("keeps the frozen recheck counts attached to the right round without loading live author data", async () => {
  const origin = { ...current, id:"origin" };
  const row = { review_id:origin.id, request_id:"sent", turn_id:"answer", agent_id:"editor", batch_id:"batch" };
  const closed = { ...current, id:"closed", fix_rechecks:[
    { ...row, state:"resolved", item_id:"a" }, { ...row, state:"partial", item_id:"b" },
    { ...row, state:"pending", item_id:"c" },
  ] };
  const latest = { ...current, fix_rechecks:[closed.fix_rechecks[0], closed.fix_rechecks[0]] };
  read.mockResolvedValue({review:latest,history:[latest,closed,origin]});
  render(<WorkflowReview token="token" workspace="A" subject="team_id" id="team" />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  expect(screen.queryByText(/修订复查通过/)).toBeNull();
  fireEvent.change(screen.getByRole("combobox"), {target:{value:"closed"}});
  expect(screen.getByText(/修订复查通过 1\/3/)).toBeTruthy();
  expect(screen.getByText(/已解决 1 项，部分解决 1 项，仍待处理 1 项/)).toBeTruthy();
  expect(screen.getByText("查看第 1 次复盘的修订清单")).toBeTruthy();
  fireEvent.change(screen.getByRole("combobox"), {target:{value:"origin"}});
  expect(screen.queryByText(/修订复查通过/)).toBeNull();
  expect(read).toHaveBeenCalledTimes(1);
});

it("shows the preceding dispatch beside a clean new review and scopes receipt navigation to the selected project", async () => {
  const row = { id: "f", agent_id: "worker", agent_name: "作者", session_id: "s", turn_id: "real-turn",
    request_id: "request", batch_id: "batch", model: "fixed", profile_id: "native",
    kind: "figure", title: "核对订单数", detail: "复核数字", status: "delivered", reason: null };
  const scope = { workspace: "A", team_id: "team", review_id: "r1" };
  read.mockResolvedValueOnce({ review: current, history: [current, { ...current, id: "r1" }] })
    .mockResolvedValueOnce({ ...scope, items: [row], blocked: null, preview_id: null });
  const onFixReceipt = vi.fn();
  render(<WorkflowReview token="token" workspace="A" subject="team_id" id="team"
    fixReview="r1" onFixReceipt={onFixReceipt} />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  expect(read).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByText("最近一批修订进度"));
  fireEvent.click(await screen.findByText("查看回执"));
  expect(read).toHaveBeenLastCalledWith("token", "teams/reviewFixes", scope, expect.any(AbortSignal));
  expect(onFixReceipt).toHaveBeenCalledWith("worker", "s", "real-turn");
  expect(read).toHaveBeenCalledTimes(2);
});

it("keeps each delivery check with its selected review and navigates by the original author turn", async () => {
  const revision = { agent_id: "a", session_id: "session", request_id: "r", result_id: "source",
    delivered_turn: "delivered", published_turn: "original", state: "checked", entries: [{ number: 1, state: "missing" }] };
  const latest = { ...current, evidence: { roster: [{ id: "a", name: "月报编辑" }] },
    delivery_audit: { version: 1, documents: 2, skipped_files: 0, figures: [], discussions: [], revisions: [revision] } };
  read.mockResolvedValue({ review: latest, history: [latest, { ...current, id: "old" }] });
  const onReceipt = vi.fn(), onRevision = vi.fn();
  render(<WorkflowReview token="token" workspace="A" subject="team_id" id="team"
    onReceipt={onReceipt} onRevision={onRevision} />);
  expect(await screen.findByText(/1 项交付待核对/)).toBeTruthy();
  fireEvent.click(screen.getByText("工作流复盘"));
  fireEvent.click(screen.getByText("交付核对"));
  expect(screen.getByText("月报编辑")).toBeTruthy();
  fireEvent.click(screen.getByText("查看本稿协商"));
  fireEvent.click(screen.getByText("查看修订回执"));
  expect(onRevision).toHaveBeenCalledWith(revision);
  expect(onReceipt).toHaveBeenCalledWith(revision);
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "old" } });
  expect(screen.queryByText("交付核对")).toBeNull();
  expect(screen.queryByText(/项交付待核对/)).toBeNull();
  expect(read).toHaveBeenCalledTimes(1);
});

it("follows a completed task from its queued review to a graded change without user input", async () => {
  vi.useFakeTimers();
  const queued = { ...current, status: "queued", changes: [] };
  const running = { ...queued, status: "running" };
  read.mockResolvedValueOnce({ review: queued }).mockResolvedValueOnce({ review: running }).mockResolvedValue({ review: current });
  render(<WorkflowReview token="token" subject="team_id" id="team-a" />);
  await act(() => Promise.resolve());
  expect(screen.getByText("等待复盘")).toBeTruthy();
  await act(() => vi.advanceTimersByTimeAsync(1500));
  expect(screen.getByText("正在复盘")).toBeTruthy();
  await act(() => vi.advanceTimersByTimeAsync(1500));
  expect(screen.getByText("已完成 · 1 项改进已生效")).toBeTruthy();
  fireEvent.click(screen.getByText("工作流复盘"));
  expect(screen.getByText("独立任务可以同时开始")).toBeTruthy();
  expect(screen.getByText("两个就绪任务等了同一把锁")).toBeTruthy();
  expect(screen.getByLabelText("工作流回放").textContent).toContain("候选回放1 次等待");
  expect(screen.getByText("后续适用任务采用 · v2")).toBeTruthy();
  await act(() => vi.advanceTimersByTimeAsync(20_000));
  expect(read).toHaveBeenCalledTimes(3);
  expect(read.mock.calls.every(([, method, params]) => method === "reviewer/get" && params?.team_id === "team-a")).toBe(true);
});

it("keeps past decisions and failed reviews readable in a regular chat", async () => {
  const previous = { ...current, id: "r1", status: "failed", error: "模型返回无效的评测结果", summary: "", findings: [], changes: [] };
  read.mockResolvedValue({ review: current, history: [current, previous] });
  render(<WorkflowReview token="token" subject="session_id" id="session-a" />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  fireEvent.change(screen.getByLabelText("复盘记录"), { target: { value: previous.id } });
  expect(screen.getByText(previous.error)).toBeTruthy();
  expect(screen.queryByText("后续适用任务采用 · v2")).toBeNull();
  expect(read).toHaveBeenCalledWith("token", "reviewer/get", { session_id: "session-a" }, expect.any(AbortSignal));
});

it("opens project memory from the review without counting memory cleanup as a scheduling change", async () => {
  const cleanup = { target: "project_memory", status: "applied", description: "合并 1 条，2 条需确认" };
  read.mockResolvedValue({ review: { ...current, changes: [cleanup] } });
  render(<WorkflowReview token="token" subject="session_id" id="session-a" />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  expect(screen.getByText(cleanup.description)).toBeTruthy();
  expect(screen.queryByText(/项改进已生效/)).toBeNull();
  expect(screen.queryByText("优化评测")).toBeNull();
  const open = vi.fn();
  window.addEventListener("aris-open-project-memory", open, { once: true });
  fireEvent.click(screen.getByRole("button", { name: "查看项目记忆" }));
  expect(open).toHaveBeenCalledTimes(1);
});

it("reveals the native execution evidence cited by the reviewer", async () => {
  const review = { ...current, evidence: { turn: { tool_outcomes: { "read_file/ok": 1 } } },
    findings: [{ evidence: "turn", lesson: "渠道记录读取成功" }] };
  read.mockResolvedValue({ review });
  render(<WorkflowReview token="token" subject="team_id" id="example" />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  fireEvent.click(screen.getByText("查看执行证据 · turn"));
  expect(await screen.findByText(/read_file\/ok/)).toBeTruthy();
});

it("distinguishes observed tool outcomes from scheduler replay when a rule is retired", async () => {
  const change = { target: "recovery_rule", status: "retired", description: "跨任务反例使规则停用", baseline: "上次执行成功", candidate: "本次相同操作连续失败", version: 3 };
  read.mockResolvedValue({ review: { ...current, changes: [change] } });
  render(<WorkflowReview token="token" subject="team_id" id="example" />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  expect(screen.getByText("已停用 · v3")).toBeTruthy();
  expect(screen.getByLabelText("执行记录对比").textContent).toContain("验证记录本次相同操作连续失败");
  expect(screen.queryByLabelText("工作流回放")).toBeNull();
});

it("does not attach an older task's delayed review to the newly selected task", async () => {
  let resolve!: (value: unknown) => void;
  read.mockImplementationOnce(() => new Promise((done) => { resolve = done; }))
    .mockResolvedValue({ review: null, history: [] });
  const view = render(<WorkflowReview token="token" subject="task_id" id="old" />);
  const signal = read.mock.calls[0][3];
  view.rerender(<WorkflowReview token="token" subject="task_id" id="new" />);
  await act(async () => { resolve({ review: current }); });
  expect(signal?.aborted).toBe(true);
  await waitFor(() => expect(read).toHaveBeenCalledWith("token", "reviewer/get", { task_id: "new" }, expect.any(AbortSignal)));
  expect(screen.queryByText("工作流复盘")).toBeNull();
});

it("reconciles when the previous report reaches the UI before the new review is queued", async () => {
  vi.useFakeTimers();
  const previous = { ...current, id: "r1", completed_at: "2026-11-01T11:00:00Z" };
  read.mockResolvedValueOnce({ review: previous, history: [previous] }).mockResolvedValue({ review: { ...current, completed_at: "2026-11-01T12:01:00Z" } });
  render(<WorkflowReview token="token" subject="session_id" id="same" startedAt="2026-11-01T12:00:00Z" />);
  await act(() => Promise.resolve());
  expect(screen.queryByText("工作流复盘")).toBeNull();
  await act(() => vi.advanceTimersByTimeAsync(2000));
  expect(screen.getByText("工作流复盘")).toBeTruthy();
  expect(read).toHaveBeenCalledTimes(2);
});

it("finds a review after a large workflow finishes collecting its evidence", async () => {
  vi.useFakeTimers();
  read.mockResolvedValue({ review: null });
  render(<WorkflowReview token="token" subject="team_id" id="team" />);
  await act(() => vi.advanceTimersByTimeAsync(60_000));
  expect(read.mock.calls.length).toBeGreaterThan(4);
  read.mockResolvedValue({ review: current });
  await act(() => vi.advanceTimersByTimeAsync(60_000));
  expect(screen.getByText("工作流复盘")).toBeTruthy();
});

it("attaches the session review to the completed answer in independent chat", async () => {
  const suggestion = { id: "sample", review_id: current.id, name: "答复引用", count: 2,
    kind: "citation", created_at: "2026-11-01T12:00:02Z", reason: "答复引用了两条项目记忆。" };
  read.mockResolvedValue({ review: { ...current, subject_kind: "task", subject_id: "task", session_id: "chat",
    milestone_suggestion: suggestion } });
  harness.mockReturnValue({
    data: { token: "token", workspace: "/workspace", model: { name: "KEI", ready: true }, profile: { username: "审阅", badge_id: "AR" }, skills: [], plugins: [] },
    sessions: [], approvals: [], notices: [], currentId: "chat",
    snapshot: { task_id: "task", state: "completed", session: { id: "chat", events: [
      { type: "assistant_message", text: "任务已完成", id: "m", at: "2026-11-01T12:00:00Z" },
      { type: "turn_end", id: "turn", at: "2026-11-01T12:00:01Z" },
    ] } },
  });
  render(<ChatWorkspace onTeams={vi.fn()} />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  expect(screen.getByText("任务已完成")).toBeTruthy();
  expect(read).toHaveBeenCalledWith("token", "reviewer/get", { session_id: "chat" }, expect.any(AbortSignal));
  const navigate = vi.fn().mockReturnValue(true);
  const stop = watchAttentionOpen(navigate);
  try {
    fireEvent.click(screen.getByText("查看快照建议"));
    expect(navigate).toHaveBeenCalledExactlyOnceWith({
      workspace: "/workspace", page: "milestones", suggestion: { id: "sample", review_id: current.id },
    });
  } finally { stop(); }
});
