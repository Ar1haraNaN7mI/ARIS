import { useContext } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { App } from "./App";
import { rpc } from "./api";
import type { Destination, ProjectNavigation } from "./ProjectSidebar";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import { composerDraftKey, lastConversation, readDraft, rememberConversation, saveDraft } from "./workspaceConversations";
import type { Bootstrap } from "./types";

let open: ProjectNavigation["open"];
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => {
  open = useContext(MemoryNavigation)!.open;
  return null;
} }));
vi.mock("./api", async original => ({ ...await original<typeof import("./api")>(), rpc: vi.fn() }));
vi.mock("./WorkspaceTrajectory", () => ({ WorkspaceTrajectory: () => null }));
vi.mock("./useTeamActivity", () => ({ useTeamActivity: () => ({ approvals: [], sessions: {}, error: "" }) }));

const workspace = "/repo";
const boot: Bootstrap = { token: "local", workspace, profile: { username: "用户", badge_id: "test" },
  status: "ready", inventory_mode: "mounted", skills: [], plugins: [], latest_sequence: 0, sessions: [],
  model: { backend: "local", name: "stub", local: true, ready: true } };
const worker = { id: "editor", name: "编辑", role: "编辑", profile_id: "kei", session_id: "old-session",
  status: "completed", prompt: "", files: [], depends_on: [] };
const team = { id: "saved", name: "历史团队", goal: "之前的问题", created_at: "2026-12-15T10:00:00Z",
  status: "completed", files: [], handoffs: [], events: [], checkpoints: [], agents: [worker] };
const target = (text = "起草一组记忆\n等待用户确认", path = workspace): Destination => ({
  kind: "team", id: null, origin: { branchDraft: { workspace: path, text } },
});
const ordinary = composerDraftKey(workspace);
const history = composerDraftKey(workspace, team.id, worker.id);
const composer = () => screen.getByLabelText<HTMLTextAreaElement>("新消息");
const template = () => screen.getByLabelText<HTMLSelectElement>("选择工作流模板");
const dispatches = () => vi.mocked(rpc).mock.calls.filter(([, method]) =>
  ["teams/admin", "teams/create", "teams/plan", "teams/run", "teams/message", "teams/workflowPreview"].includes(method));
let fail = false;
beforeAll(async () => { await Promise.all([import("./ProcessChat"), import("./TeamComposer")]); });
beforeEach(() => {
  fail = false;
  saveDraft(ordinary, "普通草稿");
  saveDraft(history, "历史草稿");
  let teams = [team];
  vi.mocked(rpc).mockImplementation(async (_, method) => {
    switch (method) {
      case "templates/list": return { templates: [{ id: "audit", name: "检查模板", goal: "默认任务",
        builtin: false, category: "调研", description: "", files: [], agents: [worker] }] };
      case "teams/list": return { teams };
      case "projects/list": return { projects: [{ path: workspace, name: "当前项目", parent: "/", available: true }] };
      case "projects/history": return { conversations: teams.map(t => ({ kind: "team", id: t.id, name: t.name, at: t.created_at })) };
      case "kei/config": return { profiles: [{ id: "kei", model: "model", family: "gpt", name: "KEI" }], configured: true };
      case "teams/admin":
        if (fail) throw new Error("创建会话失败");
        teams = [{ ...team, id: "new", name: "分支起草" }, ...teams];
        return { team: teams[0] };
      default: return {};
    }
  });
});
afterEach(() => { cleanup(); localStorage.clear(); vi.resetAllMocks(); });

async function jump() {
  await act(async () => open(boot.token, workspace, target()));
  await screen.findByRole("option", { name: "检查模板" });
  expect(composer().value).toBe("起草一组记忆\n等待用户确认");
  expect(template().value).toBe("");
  expect(dispatches()).toEqual([]);
  expect(vi.mocked(rpc).mock.calls.some(([, method]) => method === "projects/open")).toBe(false);
}

it("keeps a branch prompt separate from both the selected worker and the ordinary composer", async () => {
  rememberConversation(workspace, team.id, worker.id);
  const view = render(<App initialData={boot} />);
  await screen.findByDisplayValue("历史草稿");
  await jump();
  expect(lastConversation(workspace)).toBeUndefined();
  fireEvent.change(composer(), { target: { value: "分支编辑稿" } });
  fireEvent.change(template(), { target: { value: "audit" } });
  view.rerender(<App initialData={boot} />);
  expect(composer().value).toBe("分支编辑稿");
  fireEvent.click(screen.getByText("自定义"));
  expect((await screen.findByLabelText<HTMLTextAreaElement>("团队目标")).value).toBe("分支编辑稿");
  fireEvent.click(screen.getByLabelText("关闭团队配置"));
  fireEvent.click(screen.getByRole("button", { name: "返回原草稿" }));
  expect(composer().value).toBe("普通草稿");
  expect(template().value).toBe("");
  expect(readDraft(history)).toBe("历史草稿");
  expect(dispatches()).toEqual([]);
  await jump();
  expect(readDraft(ordinary)).toBe("普通草稿");
});

it("keeps edits and the selected template when choosing a recent KEI model", async () => {
  const view = render(<App initialData={boot} />);
  await jump();
  fireEvent.change(composer(), { target: { value: "只改模型" } });
  fireEvent.change(template(), { target: { value: "audit" } });
  fireEvent.click(view.container.querySelector<HTMLButtonElement>(".lp-footer button")!);
  expect(composer().value).toBe("只改模型");
  expect(template().value).toBe("audit");
  expect(screen.getByLabelText<HTMLSelectElement>("当前模型").value).toBe("kei");
  await act(async () => {
    await expect(open(boot.token, workspace, target("替换内容"))).rejects.toThrow(/已有分支草稿/);
  });
  expect(composer().value).toBe("只改模型");
  expect(readDraft(ordinary)).toBe("普通草稿");
  expect(dispatches()).toEqual([]);
});

it("submits only the edited branch by explicit send, retains it on failure and restores the old draft on success", async () => {
  render(<App initialData={boot} />);
  await jump();
  fireEvent.change(composer(), { target: { value: "只发送这个任务" } });
  fail = true;
  fireEvent.click(screen.getByLabelText("发送并继续执行"));
  await screen.findByText("创建会话失败");
  expect(composer().value).toBe("只发送这个任务");
  expect(readDraft(ordinary)).toBe("普通草稿");
  fail = false;
  fireEvent.click(screen.getByLabelText("发送并继续执行"));
  await waitFor(() => expect(lastConversation(workspace)?.team).toBe("new"));
  expect(dispatches()).toHaveLength(2);
  for (const [token, method, params] of dispatches()) {
    expect([token, method, params]).toEqual([boot.token, "teams/admin", { message: "只发送这个任务" }]);
  }
  fireEvent.click(document.querySelector<HTMLButtonElement>(".aw-brand")!);
  expect(composer().value).toBe("普通草稿");
  expect(screen.queryByText("返回原草稿")).toBeNull();
  expect(readDraft(history)).toBe("历史草稿");
});

it("does not fall back to the ordinary draft after clearing the prompt or reopening model settings", async () => {
  render(<App initialData={boot} />);
  await jump();
  fireEvent.change(composer(), { target: { value: "" } });
  fireEvent.click(screen.getByText("自定义"));
  expect((await screen.findByLabelText<HTMLTextAreaElement>("团队目标")).value).toBe("");
  fireEvent.click(screen.getByLabelText("关闭团队配置"));
  fireEvent.click(screen.getByRole("button", { name: "KEI API" }));
  fireEvent.click(screen.getByText("返回聊天"));
  expect(composer().value).toBe("");
  expect(readDraft(ordinary)).toBe("普通草稿");
  expect(dispatches()).toEqual([]);
});

it("rejects mismatched, mixed, historical and stale destinations without switching or sending", async () => {
  render(<App initialData={boot} />);
  await screen.findByDisplayValue("普通草稿");
  const stale = open;
  const invalid: [string, string, Destination, string?][] = [
    ["other", workspace, target()], [boot.token, "/other", target("text", "/other")],
    [boot.token, workspace, target("text", "/other")], [boot.token, workspace, target(), "create"],
    [boot.token, workspace, { ...target(), kind: "chat" }],
    [boot.token, workspace, { ...target(), id: undefined }], [boot.token, workspace, { ...target(), id: team.id }],
    [boot.token, workspace, { ...target(), origin: { ...target().origin, agent: worker.id } }],
    [boot.token, workspace, target(" \n ")],
  ];
  await act(async () => {
    for (const args of invalid) await expect(open(...args)).rejects.toThrow(/当前项目的新会话/);
    await open(boot.token, workspace, target(), undefined, AbortSignal.abort());
  });
  expect(composer().value).toBe("普通草稿");
  await jump();
  fireEvent.change(composer(), { target: { value: "目前的修改" } });
  await act(async () => { await expect(stale(boot.token, workspace, target())).rejects.toThrow(/当前项目的新会话/); });
  expect(composer().value).toBe("目前的修改");
  expect(dispatches()).toEqual([]);
});
