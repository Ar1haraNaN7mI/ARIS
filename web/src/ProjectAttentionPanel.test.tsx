import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import {
  AttentionContext, watchAttentionChanges, watchAttentionOpen, type AttentionState, type AttentionSummary,
} from "./projectAttention";
import { ProjectSidebar } from "./ProjectSidebar";
import type { Bootstrap, SessionSummary } from "./types";
import type { Team } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const workspace = "D:/lab/KEI", other = "C:/dev/KEI";
const projects = [workspace, other].map(path => ({ path, name: "KEI", parent: path.slice(0, -4), available: true }));
const empty: AttentionSummary = { workspace, revision: "1", has_history: true, proposals: 0, issues: 0, suggestions: 0,
  accepted: 0, reviewing: 0, blocked: 0, incomplete: false, warnings: [], conversations: [] };
const summary: AttentionSummary = { ...empty, proposals: 2, issues: 4, suggestions: 3, accepted: 2, reviewing: 1, blocked: 1,
  conversations: [{ kind: "team", id: "same", pending: 4, delivery: 2 }, { kind: "chat", id: "same", pending: 1, delivery: 0 }] };
const team: Team = { id: "same", name: "调研", goal: "整理", created_at: "2026-07-01T00:00:00Z", status: "completed",
  events: [], files: [], checkpoints: [], handoffs: [], agents: [] };
const chat: SessionSummary = { id: "same", name: "调研", event_count: 2, task_id: null, archived: false, updated_at: null, state: null };
const refresh = vi.fn(), select = vi.fn(), open = vi.fn(), change = vi.fn(), route = vi.fn(), invalidate = vi.fn();
const state = { loading: false, error: "", refresh, summary };
const subscriptions: (() => void)[] = [];
beforeEach(() => {
  subscriptions.push(watchAttentionOpen(route), watchAttentionChanges(invalidate));
  vi.mocked(rpc).mockImplementation(async (_, method, params) => {
    if (method === "projects/list") return { projects };
    if (method === "projects/history") return { conversations: [
      { kind: "chat", id: "same", name: params?.all ? "已存档" : "调研", archived: !!params?.all },
    ] };
    if (method === "projects/updateConversation") return { ok: true };
    throw new Error(method);
  });
});
afterEach(() => {
  cleanup();
  subscriptions.splice(0).forEach(stop => stop());
  vi.clearAllMocks();
});

function sidebar(value: AttentionState, path = workspace, navigation = false, busy = false) {
  return <AttentionContext.Provider value={{ workspace, subscribe: () => () => {}, snapshot: () => value }}>
    <ProjectSidebar data={{ workspace: path, token: "local" } as Bootstrap} mode="team" busy={busy}
      onSelect={select} onNew={vi.fn()} onChange={change} teams={[team]} sessions={[chat, { ...chat, id: "unaffected" }]}
      navigation={navigation ? { open, busy: false, expanded: { [other]: true }, setExpanded: vi.fn() } : undefined} />
  </AttentionContext.Provider>;
}

it("keeps the original memory button accessible without creating an empty or transient reminder", () => {
  const view = render(sidebar({ ...state, loading: true, summary: undefined }));
  expect(screen.queryByText("项目提醒")).toBeNull();
  view.rerender(sidebar({ ...state, summary: empty }));
  expect(screen.queryByText("项目提醒")).toBeNull();
  const memory = vi.fn();
  window.addEventListener("aris-open-project-memory", memory, { once: true });
  fireEvent.click(screen.getByRole("button", { name: "项目记忆" }));
  expect(memory).toHaveBeenCalledOnce();
  expect(route).not.toHaveBeenCalled();
});

it("opens each category from a collapsed summary and keeps accepted suggestions nested in the total", () => {
  render(sidebar(state));
  const toggle = screen.getByRole("button", { name: /^项目提醒/ });
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  fireEvent.click(toggle);
  const buttons = [
    [/自动复核需处理 1 项/, "sync"], [/待核对会话 2 个/, "updates"], [/备选方案 2 份/, "proposals"],
    [/记忆整理提醒 4 项/, "issues"], [/KEI 待跟进建议 3 条/, "reviews"], [/其中已采纳 2 条/, "accepted"],
    [/排队或复核中 1 项/, "sync"],
  ] as const;
  for (const [name, page] of buttons) {
    fireEvent.click(screen.getByRole("button", { name }));
    expect(route).toHaveBeenLastCalledWith({ workspace, page });
  }
  fireEvent.click(screen.getByRole("button", { name: "刷新项目提醒" }));
  expect(refresh).toHaveBeenCalledOnce();
  fireEvent.click(toggle);
  expect(screen.queryByText("其中已采纳")).toBeNull();
  expect(select).not.toHaveBeenCalled();
});

it("distinguishes equal names, overlapping team and chat IDs and other workspaces without selecting a conversation", async () => {
  const view = render(sidebar(state, workspace, true));
  const inactive = within(await screen.findByRole("region", { name: other }));
  await inactive.findByText("调研");
  expect(inactive.queryByText("项目提醒")).toBeNull();
  expect(inactive.queryByLabelText(/记忆记录待核对/)).toBeNull();
  expect(screen.getAllByLabelText(/记忆记录待核对/)).toHaveLength(2);
  const button = screen.getByRole("button", { name: /协作会话「调研」有 4 条记忆记录待核对，其中 2 条涉及交付/ });
  button.focus();
  expect(document.activeElement).toBe(button);
  fireEvent.click(button);
  expect(route).toHaveBeenLastCalledWith({ workspace, page: "updates", conversation: { kind: "team", id: "same" } });
  fireEvent.click(screen.getByRole("button", { name: /独立聊天「调研」有 1 条记忆记录待核对/ }));
  expect(route).toHaveBeenLastCalledWith({ workspace, page: "updates", conversation: { kind: "chat", id: "same" } });
  expect(select).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
  view.rerender(sidebar(state, other));
  expect(screen.queryByLabelText(/记忆记录待核对/)).toBeNull();
  expect(screen.queryByText("项目提醒")).toBeNull();
  view.rerender(sidebar({ ...state, summary: { ...summary, workspace: other } }));
  expect(screen.queryByText("项目提醒")).toBeNull();
});

it("keeps partial and failed lookups distinct from empty results and allows a retry", () => {
  const partial = { ...empty, incomplete: true, warnings: ["部分团队读取失败"], conversations: undefined };
  const view = render(sidebar({ ...state, summary: partial }));
  fireEvent.click(screen.getByText("项目提醒"));
  expect(screen.getByText("部分团队读取失败")).toBeTruthy();
  expect(screen.queryByText(/没有待处理|待核对会话/)).toBeNull();
  fireEvent.click(screen.getByText("会话影响尚未核对"));
  expect(route).toHaveBeenLastCalledWith({ workspace, page: "updates" });
  view.rerender(sidebar({ ...state, summary: undefined, error: "读取超时" }));
  expect(screen.getByRole("alert").textContent).toBe("读取超时");
  fireEvent.click(screen.getByLabelText("刷新项目提醒"));
  expect(refresh).toHaveBeenCalledOnce();
  view.rerender(sidebar({ ...state, loading: true }));
  expect((screen.getByLabelText("刷新项目提醒") as HTMLButtonElement).disabled).toBe(true);
  view.rerender(sidebar({ ...state, summary: empty }));
  expect(screen.getByText("当前没有待处理的提醒。")).toBeTruthy();
  fireEvent.click(screen.getByText("项目提醒"));
  expect(screen.queryByText("项目提醒")).toBeNull();
});

it("keeps counters readable while blocking navigation and refresh during a workspace operation", () => {
  render(sidebar(state, workspace, false, true));
  fireEvent.click(screen.getByText("项目提醒"));
  const controls = [screen.getByText("待核对会话").closest("button"), screen.getByLabelText("刷新项目提醒"),
    ...screen.getAllByLabelText(/记忆记录待核对/)];
  for (const control of controls) expect((control as HTMLButtonElement).disabled).toBe(true);
});

it("invalidates only after the active project acknowledges archive and restore", async () => {
  render(sidebar(state, workspace, true));
  const current = within(screen.getByRole("region", { name: workspace }));
  const inactive = within(await screen.findByRole("region", { name: other }));
  fireEvent.click(await inactive.findByLabelText("管理会话 调研"));
  fireEvent.click(screen.getByText("归档"));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(invalidate).not.toHaveBeenCalled();
  fireEvent.click(current.getAllByLabelText("管理会话 调研")[0]);
  vi.mocked(rpc).mockRejectedValueOnce(new Error("操作失败"));
  fireEvent.click(screen.getByText("归档"));
  await screen.findByText("操作失败");
  expect(invalidate).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText("归档"));
  await waitFor(() => expect(invalidate).toHaveBeenCalledTimes(1));
  expect(invalidate).toHaveBeenLastCalledWith(workspace, "activity");
  fireEvent.click(current.getByLabelText("查看 KEI 的归档"));
  const restore = await current.findByLabelText("恢复 已存档");
  expect(current.queryByLabelText(/记忆记录待核对/)).toBeNull();
  fireEvent.click(restore);
  await waitFor(() => expect(invalidate).toHaveBeenCalledTimes(2));
  expect(invalidate).toHaveBeenLastCalledWith(workspace, "activity");
});
