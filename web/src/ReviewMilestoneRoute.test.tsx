import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState, type ComponentProps } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { SettingsCenter } from "./SettingsCenter";
import { WorkflowReview } from "./WorkflowReview";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:\\科研";
const stamp = "2026-12-20T12:00:00.123Z";
const row = { id: "m1", title: "纳入标准", content: "使用相同的评价指标", source: "user", updated_at: stamp };
const suggestion = { id: "s1", review_id: "r1", name: "批量修改前", created_at: stamp, count: 1,
  reason: "调整了纳入标准，建议保留原版。", kind: "before_batch" };
const review = { id: "r1", subject_kind: "team", subject_id: "a", session_id: "c1", status: "completed",
  findings: [], changes: [{ target: "project_memory_snapshot", status: "proposed", description: suggestion.reason }],
  milestone_suggestion: suggestion };
const later = { ...review, id: "r2", changes: [], milestone_suggestion: null };
const preview = { milestone: suggestion, restorable: false, guard: "preview", items: [
  { version: 1, status: "unchanged", current: row, target: row, current_version: 1 },
] };
const read = vi.mocked(rpc);
const methods = () => read.mock.calls.map(([, method]) => method).filter(method => method.startsWith("projectMemory/"));

function setup(reports: unknown, suggestions: unknown[] = [suggestion]) {
  read.mockImplementation(async (_token, method) => {
    if (method === "reviewer/get") return reports;
    if (method === "settings/get") return { settings: { personality: "precise" }, effective: { memory_available: true } };
    if (method === "sessions/list") return { sessions: [] };
    if (method === "memory/list") return { memories: [], feedback: [], total: 0, feedback_total: 0 };
    if (method === "projectMemory/list") return { workspace, entries: [row], inject: false, generate: false };
    if (method === "projectMemory/milestones") return { workspace, milestones: [], suggestions };
    if (method === "projectMemory/previewSuggestion") return { workspace, preview };
    throw new Error(method);
  });
}

function App({ path = workspace }: { path?: string }) {
  const [open, setOpen] = useState(false);
  const harness = {
    data: { token: "local", workspace: path, profile: { username: "用户", badge_id: "test" },
      model: { backend: "local", name: "test", ready: false, local: true } },
    setData: vi.fn(),
  } as unknown as ComponentProps<typeof SettingsCenter>["harness"];
  return <>
    <WorkflowReview token="local" workspace={workspace} subject="team_id" id="a" />
    <SettingsCenter harness={harness} open={open} onOpenChange={setOpen} />
  </>;
}

it("opens a previous review's exact pending suggestion through settings without duplicating the change or replaying the route", async () => {
  setup({ review: later, history: [later, review] }, [{ ...suggestion, id: "s2", review_id: "r2" }, suggestion]);
  render(<App />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  expect(screen.queryByText("查看快照建议")).toBeNull();
  fireEvent.change(screen.getByLabelText("复盘记录"), { target: { value: "r1" } });
  expect(screen.getAllByText(suggestion.reason)).toHaveLength(1);
  expect(screen.queryByText("优化评测")).toBeNull();
  expect(methods()).toEqual([]);
  fireEvent.click(screen.getByText("查看快照建议"));
  // Wait for the real code-split settings page, including the first Vite
  // transform. The assertions below still check every read and navigation.
  await act(async () => { await vi.dynamicImportSettled(); });
  expect((await screen.findByLabelText<HTMLInputElement>("快照名称")).value).toBe(suggestion.name);
  expect(read).toHaveBeenCalledWith("local", "projectMemory/previewSuggestion", { workspace, id: "s1" }, expect.any(AbortSignal));
  expect(methods()).toEqual(["projectMemory/list", "projectMemory/milestones", "projectMemory/previewSuggestion"]);
  fireEvent.click(screen.getByLabelText("返回快照列表"));
  fireEvent.click(screen.getByLabelText("返回项目记忆"));
  fireEvent.click(await screen.findByText("项目快照"));
  await screen.findByText("Reviewer 建议");
  expect(screen.queryByLabelText("快照名称")).toBeNull();
  expect(methods().filter(m => m === "projectMemory/previewSuggestion")).toHaveLength(1);
});

it("reports a closed suggestion instead of resolving a different review's similarly named record", async () => {
  setup({ review }, [{ ...suggestion, review_id: "other-review" }]);
  render(<App />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  fireEvent.click(screen.getByText("查看快照建议"));
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(await screen.findByText(/建议可能已保存、已忽略或已过期/)).toBeTruthy();
  expect(methods()).toEqual(["projectMemory/list", "projectMemory/milestones"]);
});

it("does not open settings against a different project", async () => {
  setup({ review });
  render(<App path="D:\\other" />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  fireEvent.click(screen.getByText("查看快照建议"));
  expect(screen.getByText(/项目快照暂时无法打开/)).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(methods()).toEqual([]);
});

it("rejects a mismatched session and a mismatched review without exposing another conversation's suggestion", async () => {
  setup({ review, history: [review, { ...review, id: "r3", session_id: "other" }] });
  render(<WorkflowReview workspace={workspace} token="local" subject="session_id" id="other" />);
  fireEvent.click(await screen.findByText("工作流复盘"));
  expect(screen.getByText(/无法核对建议所属的项目或会话/)).toBeTruthy();
  fireEvent.change(screen.getByLabelText("复盘记录"), { target: { value: "r3" } });
  expect(screen.getByText(/快照建议记录不完整/)).toBeTruthy();
  expect(screen.queryByText(suggestion.reason)).toBeNull();
  expect(screen.queryByText("查看快照建议")).toBeNull();
  expect(methods()).toEqual([]);
});
