import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { branchHeader, branchIntro } from "./settings/branchTask";
import type { BranchProgress, BranchSubmission } from "./settings/branchProgressModel";
import { TeamWorkspace } from "./TeamWorkspace";
import { composerDraftKey, readDraft, saveDraft } from "./workspaceConversations";
import type { Team } from "./teamTypes";
import type { SessionResult } from "./types";

const api = vi.hoisted(() => ({ teams: vi.fn(), activity: vi.fn(), admin: vi.fn(), message: vi.fn(), schedule: vi.fn() }));
vi.mock("./useTeams", () => ({ useTeams: api.teams }));
vi.mock("./useTeamActivity", () => ({ useTeamActivity: api.activity }));
vi.mock("./useHarness", () => ({ useHarness: () => ({ data: { token: "local", workspace: "/work" } }) }));
vi.mock("./api", () => ({ rpc: vi.fn(), errorText: String }));
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => null }));
vi.mock("./WorkspaceTrajectory", () => ({ WorkspaceTrajectory: () => null }));
vi.mock("./WorkflowReview", () => ({ WorkflowReview: () => null }));

const at = "2026-12-10T10:00:00.123456789Z";
const branch = "十二月";
const notes = ["口径", "单位"].map((title, i) => ({ id: "memo" + i, title, updated_at: at }));
const goal = [branchIntro, "修改目标：核对月报", branchHeader, JSON.stringify({ branch, notes, peer: true })].join("\n");
const team: Team = { id: "saved", name: "改过名的会话", goal, status: "completed", created_at: at,
  admin: { session_id: "main", profile_id: "p", family: "gpt", model_id: "model", phase: "delegated", response: "已派工" },
  agents: [{ id: "editor", name: "主笔", profile_id: "p", files: [], role: "撰稿", prompt: "",
    depends_on: [], session_id: "s", status: "completed" }],
  files: [], handoffs: [], checkpoints: [], events: [] };
const draft: BranchSubmission = { id: "p1", name: "方案一", base_version: 1, versions: [
  { version: 1, updated_at: at, actor: { kind: "agent", via: "team", team_id: "saved",
    agent_id: "editor", session_id: "s", turn_id: "w1", model: "assigned" } },
] };
const original = composerDraftKey("/work", team.id);
const worker = composerDraftKey("/work", team.id, "editor");
const session: SessionResult = { state: "completed", task_id: null, session: {
  id: "s", cwd: "/work", name: null, events: [
    { type: "turn_start", id: "w1", at },
    { type: "model_receipt", id: "receipt", at, turn_id: "w1", receipt: {
      stage: "worker", assigned_model: "assigned", call_id: "req", route: "primary", status: "success",
      attempt: 1, elapsed_ms: 51, kei_gateway: true, kei_request_id: "gw01", usage: {
        model: "asked", requested_model: "asked", reported_model: "returned", request_id: "gw01", protocol: "responses" } } },
    { type: "tool_result", id: "sent", at, name: "project_memory_propose", ok: true, turn_id: "w1",
      content: JSON.stringify({ status: "pending_user_review", id: "memo0", proposal_id: "p1", version: 1, official_changed: false }) },
  ],
} };
let report: BranchProgress;
let lookup: () => Promise<BranchProgress>;
const queries = () => vi.mocked(rpc).mock.calls.filter(([, method]) => method === "projectMemory/branchProgress");
beforeAll(async () => { await Promise.all([import("./BranchProgress"), import("./BranchFollowupComposer"),
  import("./ProcessChat"), import("./ReceiptDetails")]); });
beforeEach(() => {
  saveDraft(original, "保留团队原稿");
  saveDraft(worker, "保留主笔原稿");
  report = { workspace: "/work", team_id: "saved", branch, other_drafts: 0, notes: [
    { id: "memo0", current_version: 1, state: "current", drafts: [draft] },
    { id: "memo1", current_version: 1, state: "current", drafts: [] },
  ] };
  lookup = async () => report;
  vi.mocked(rpc).mockImplementation(async (_, method) => method === "projectMemory/branchProgress" ? lookup() : { templates: [] });
  api.admin.mockResolvedValue(team);
});
afterEach(() => { cleanup(); localStorage.clear(); vi.resetAllMocks(); });

function page(current: Team = team, log = session) {
  api.teams.mockReturnValue({ team: current, teams: [current], select: vi.fn(), loading: false, busy: false,
    config: { configured: true, profiles: [{ id: "p", name: "KEI", family: "gpt", model: "assigned" }] },
    admin: api.admin, message: api.message, scheduleBranch: api.schedule });
  api.activity.mockReturnValue({ approvals: [], sessions: { editor: log } });
  return render(<TeamWorkspace initialTeam={team.id} onChat={vi.fn()} />);
}
const board = () => within(screen.getByRole("region", { name: "分支投稿进度" }));
async function expand() {
  fireEvent.click(await screen.findByText("已交 1/2"));
}
async function prepare() {
  await expand();
  fireEvent.click(board().getByText("准备补交 1 条"));
  return screen.findByLabelText<HTMLTextAreaElement>("发送给原起草团队");
}
const submit = () => fireEvent.click(screen.getByLabelText("发送并继续执行"));

it("restores the board from the final goal, targets Admin instead of a worker and leaves both existing drafts intact", async () => {
  page();
  await expand();
  fireEvent.click(board().getByLabelText("查看角色 · 主笔"));
  expect((await screen.findByLabelText<HTMLTextAreaElement>("发送给 主笔")).value).toBe("保留主笔原稿");
  const input = await prepare();
  expect(input.value).toContain("memo1");
  expect(input.value).not.toMatch(/memo0|保留主笔原稿|保留团队原稿|方案一/);
  expect(api.admin).not.toHaveBeenCalled();
  expect(queries()).toHaveLength(2);
  const updated = input.value + "\n请核对单位";
  fireEvent.change(input, { target: { value: updated } });
  submit();
  await waitFor(() => expect(api.admin).toHaveBeenCalledWith(updated, "saved", undefined));
  expect(api.message).not.toHaveBeenCalled();
  expect(queries()).toHaveLength(3);
  expect(readDraft(original)).toBe("保留团队原稿");
  expect(readDraft(worker)).toBe("保留主笔原稿");
  expect((await screen.findByLabelText<HTMLTextAreaElement>("发送给ARIS")).value).toBe("保留团队原稿");
});

it("sends only selected schedule positions to Admin while writing in a worker chat", async () => {
  const guard = "c".repeat(64);
  api.schedule.mockResolvedValue(team);
  vi.mocked(rpc).mockImplementation(async (_, method) => {
    if (method === "projectMemory/branchProgress") return lookup();
    if (method === "projectMemory/branchSchedule") return { team_id: team.id, workspace: "/work", branch, guard, steps: [
      { id: "memo0", kind: "review", version: 1, official_updated_at: at, updated_at: at, author_id: "editor",
        proposal_id: "p1", opinions: [] },
      { id: "memo1", kind: "draft", official_updated_at: at, opinions: [],
        seat: { agent_id: "editor", profile_id: "p", active_key: 0, active_model: 0 } },
    ] };
    return { templates: [] };
  });
  page();
  await expand();
  fireEvent.click(board().getByLabelText("查看角色 · 主笔"));
  const input = await screen.findByLabelText<HTMLTextAreaElement>("发送给 主笔");
  await expand();
  fireEvent.click(board().getByText("续办分工"));
  const send = await board().findByText("交给 Admin");
  expect(board().getByText("KEI · assigned")).toBeTruthy();
  expect(api.schedule).not.toHaveBeenCalled();
  fireEvent.click(send);
  await waitFor(() => expect(api.schedule).toHaveBeenCalledExactlyOnceWith("saved", {
    workspace: "/work", guard, steps: [1],
  }, undefined));
  expect(api.message).not.toHaveBeenCalled();
  expect(api.admin).not.toHaveBeenCalled();
  expect(input.value).toBe("保留主笔原稿");
  expect(readDraft(original)).toBe("保留团队原稿");
  expect(readDraft(worker)).toBe("保留主笔原稿");
});

it("holds a changed or withdrawn item at actual send time and preserves the earlier composer on cancel", async () => {
  page();
  const input = await prepare();
  report = { ...report, notes: [report.notes[0], { ...report.notes[1], state: "withdrawn" }] };
  submit();
  expect(await screen.findByText(/本次未发送/)).toBeTruthy();
  expect(api.admin).not.toHaveBeenCalled();
  expect(input.value).toContain("memo1");
  fireEvent.click(screen.getByText("返回团队草稿"));
  expect(screen.getByDisplayValue("保留团队原稿")).toBeTruthy();
});

it("drops a stale send guard after leaving the team", async () => {
  const ui = page();
  await prepare();
  let release!: (value: BranchProgress) => void;
  lookup = () => new Promise(resolve => { release = resolve; });
  submit();
  expect(queries()).toHaveLength(3);
  ui.unmount();
  await act(async () => release(report));
  expect(api.admin).not.toHaveBeenCalled();
  expect(readDraft(original)).toBe("保留团队原稿");
});

it("shows the exact submission turn's KEI receipt and can jump to this proposal in its own lane", async () => {
  page();
  await expand();
  const list = board();
  fireEvent.click(list.getByText("模型回执"));
  expect(await list.findByText("returned")).toBeTruthy();
  const log = list.getByText(/查看 KEI 日志/).closest("a");
  expect(log?.href).toContain("requestId=gw01");
  fireEvent.click(list.getByText("定位第 1 稿投稿记录"));
  expect(await screen.findByText(/方案提交位置 · 第 1 稿/)).toBeTruthy();
});

it("hides receipts from a reused role in another project and leaves ordinary tasks untouched", async () => {
  const ui = page(team, { ...session, session: { ...session.session, cwd: "/other" } });
  await expand();
  expect(board().queryByText("模型回执")).toBeNull();
  ui.unmount();
  page({ ...team, goal: "一般任务\n" + JSON.stringify({ branch, notes }) });
  await screen.findByDisplayValue("保留团队原稿");
  expect(queries()).toHaveLength(1);
  expect(screen.queryByRole("region", { name: "分支投稿进度" })).toBeNull();
});
