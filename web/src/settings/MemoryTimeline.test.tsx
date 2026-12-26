import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { ProjectMemory } from "./ProjectMemory";
import { MemoryNavigation } from "./MemoryNavigation";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:\\project";
const panel = <ProjectMemory token="current" workspace={workspace} />;
const agent = { kind: "agent", via: "team", agent_name: "视觉设计", agent_id: "art-4", team_name: "品牌升级", team_id: "team-7",
  session_id: "chat-2", session_name: "视觉规范", model: "example-model" };
const user = { kind: "user", via: "panel" };
const created = { version: 1, action: "created", actor: agent, entry: { id: "colour", source: "agent", title: "主题色",
  content: "默认天青色\n用于按钮", updated_at: "2026-10-08T07:20:05.000001Z" } };
const edited = { version: 2, action: "edited", actor: user, entry: { ...created.entry, title: "品牌色", source: "user",
  content: "默认墨蓝色\n用于按钮", updated_at: "2026-10-08T07:20:05.000002Z" } };
const deleted = { version: 3, action: "deleted", actor: user, entry: { ...edited.entry, updated_at: "2026-10-08T07:20:05.000003Z" } };
const legacy = { version: 1, action: "legacy", actor: { kind: "unknown", via: "legacy" },
  entry: { ...created.entry, title: "旧项目约定", id: "previous", content: "保留旧版原文" } };
const initial = { workspace, entries: [edited.entry], inject: true, generate: true };
const empty = { ...initial, entries: [] };

it("opens the exact team and worker after verifying current project ownership, only once", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  let resolve!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [edited, created] })
    .mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText("品牌色"));
  fireEvent.click(screen.getByText("版本历史"));
  fireEvent.click(await screen.findByText("创建"));
  const link = screen.getByRole("button", { name: "打开来源会话" });
  fireEvent.click(link);
  fireEvent.click(link);
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith("current", "projects/history", { path: workspace, all: true }, expect.any(AbortSignal));
  expect(open).not.toHaveBeenCalled();
  await act(async () => resolve({ conversations: [{ kind: "team", id: agent.team_id }] }));
  expect(open).toHaveBeenCalledTimes(1);
  expect(open).toHaveBeenCalledWith("current", workspace, {
    kind: "team", id: agent.team_id, origin: { session: agent.session_id, agent: agent.agent_id },
  }, undefined, expect.any(AbortSignal));
  fireEvent.click(screen.getByText("修改标题、内容、归属"));
  expect(screen.queryByText("打开来源会话")).toBeNull();
});

it("keeps the timeline open for archived or missing chats and can retry after restoration", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  const chat = { ...created, actor: { kind: "user", via: "chat", session_id: "s1" } };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [chat] })
    .mockResolvedValueOnce({ conversations: [{ id: "s1", kind: "team" }] })
    .mockResolvedValueOnce({ conversations: [{ id: "s1", kind: "chat", archived: true }] })
    .mockResolvedValueOnce({ conversations: [{ id: "s1", kind: "chat" }] });
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText("时间线"));
  fireEvent.click(await screen.findByText("创建"));
  const link = screen.getByText("打开来源会话");
  fireEvent.click(link);
  expect(await screen.findByText(/找不到来源会话/)).toBeTruthy();
  fireEvent.click(link);
  expect(await screen.findByText(/来源会话已归档/)).toBeTruthy();
  expect(open).not.toHaveBeenCalled();
  fireEvent.click(link);
  await waitFor(() => expect(open).toHaveBeenCalledWith("current", workspace,
    expect.objectContaining({ kind: "chat", id: "s1" }), undefined, expect.any(AbortSignal)));
});

it("shows who changed the title and content, rolls back in one click and keeps all later versions", async () => {
  const restored = { version: 3, action: "rollback", actor: user, restored_from: 1,
    entry: { ...created.entry, source: "user", updated_at: "2026-10-08T07:20:05.000004Z" } };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [edited, created] })
    .mockResolvedValueOnce({ ...initial, entry: restored.entry, entries: [restored.entry] })
    .mockResolvedValueOnce({ workspace, versions: [restored, edited, created] });
  render(panel);
  fireEvent.click(await screen.findByText("品牌色"));
  fireEvent.click(screen.getByText("版本历史"));
  expect(await screen.findByText("修改标题、内容、归属")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("current", "projectMemory/history", { id: created.entry.id }, expect.any(AbortSignal));
  expect(screen.getByText(/创建于/).textContent).toContain("视觉设计 · 协作会话 · 品牌升级 · example-model");
  expect(screen.getByText("用户 · 项目记忆面板")).toBeTruthy();
  const items = screen.getAllByRole("listitem");
  expect(within(items[0]).getByText("当前版本")).toBeTruthy();
  const changes = items[0].querySelectorAll(".mt-difference p");
  expect(Array.from(changes, element => element.textContent)).toEqual([
    created.entry.title, edited.entry.title, created.entry.content, edited.entry.content,
  ]);
  expect(changes[2].querySelector("mark")?.textContent).toBe("天青");
  fireEvent.click(within(items[1]).getByText("创建"));
  expect(screen.getByText("chat-2")).toBeTruthy();
  expect(screen.getByText("team-7")).toBeTruthy();
  expect(screen.getByText("art-4")).toBeTruthy();
  fireEvent.click(screen.getByText("回滚到 v1"));
  expect(await screen.findByText("回滚至 v1")).toBeTruthy();
  expect(screen.getByText("回滚到 v2")).toBeTruthy();
  expect(screen.getAllByRole("listitem")).toHaveLength(3);
  expect(rpc).toHaveBeenNthCalledWith(3, "current", "projectMemory/rollback", {
    id: created.entry.id, version: 1, updated_at: edited.entry.updated_at,
  }, expect.any(AbortSignal));
  fireEvent.click(screen.getByRole("button", { name: "返回项目记忆" }));
  expect(screen.getByText("主题色")).toBeTruthy();
  expect(screen.queryByText("品牌色")).toBeNull();
});

it("searches the full feed, attributes user followups and guards a filtered rollback by the latest deletion", async () => {
  const manual = { ...created, actor: { ...agent, kind: "user", model: undefined },
    entry: { ...created.entry, id: "guidelines", title: "工作标准", source: "user" } };
  vi.mocked(rpc).mockResolvedValueOnce(empty)
    .mockResolvedValueOnce({ workspace, versions: [deleted, edited, manual, created, legacy] })
    .mockRejectedValueOnce(new Error("该记忆已由其他会话更新"))
    .mockResolvedValueOnce({ workspace, versions: [deleted, edited, created] });
  render(panel);
  fireEvent.click(await screen.findByText("时间线"));
  expect(await screen.findByText("已删除")).toBeTruthy();
  expect(screen.getByText("用户 · 协作会话 · 品牌升级 · 发给 视觉设计")).toBeTruthy();
  expect(screen.getByText("旧版未记录创建会话和智能体")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("current", "projectMemory/history", {}, expect.any(AbortSignal));
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: "视觉设计" } });
  expect(screen.getAllByRole("listitem")).toHaveLength(2);
  expect(screen.queryByText("已删除")).toBeNull();
  fireEvent.click(screen.getByText("回滚到 v1"));
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("current", "projectMemory/rollback", {
    id: created.entry.id, version: 1, updated_at: deleted.entry.updated_at,
  }, expect.any(AbortSignal));
  expect((screen.getByText("回滚到 v1") as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByText("刷新历史"));
  await act(async () => {});
  expect(screen.queryByRole("alert")).toBeNull();
});

it("restores a deleted note with the selected version, leaving the deletion in the feed", async () => {
  const restored = { version: 4, action: "rollback", restored_from: 2, actor: user,
    entry: { ...edited.entry, updated_at: "2026-10-09T07:20:05Z" } };
  vi.mocked(rpc).mockResolvedValueOnce(empty).mockResolvedValueOnce({ workspace, versions: [deleted, edited, created] })
    .mockResolvedValueOnce({ ...initial, entry: restored.entry, entries: [restored.entry] })
    .mockResolvedValueOnce({ workspace, versions: [restored, deleted, edited, created] });
  render(panel);
  fireEvent.click(await screen.findByText("时间线"));
  fireEvent.click(await screen.findByText("回滚到 v2"));
  expect(await screen.findByText("回滚至 v2")).toBeTruthy();
  expect(screen.getByText("删除")).toBeTruthy();
  expect(screen.queryByText("永久清除")).toBeNull();
  expect(screen.queryByText("回滚到 v3")).toBeNull();
  fireEvent.click(screen.getByLabelText("返回项目记忆"));
  expect(screen.getByText(edited.entry.title)).toBeTruthy();
});

it("requires explicit confirmation to permanently purge only a currently deleted note", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(empty).mockResolvedValueOnce({ workspace, versions: [deleted, edited, created] })
    .mockResolvedValueOnce(empty).mockResolvedValueOnce({ workspace, versions: [] });
  render(panel);
  fireEvent.click(await screen.findByText("时间线"));
  fireEvent.click(await screen.findByText("永久清除"));
  expect(screen.getByText(/清除后无法再恢复/)).toBeTruthy();
  fireEvent.click(screen.getByText("取消"));
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(screen.getByText("永久清除"));
  fireEvent.click(screen.getByText("确认永久清除"));
  expect(await screen.findByText("暂无记忆历史")).toBeTruthy();
  expect(rpc).toHaveBeenNthCalledWith(3, "current", "projectMemory/purge", {
    id: created.entry.id, updated_at: deleted.entry.updated_at, confirm: true,
  }, expect.any(AbortSignal));
});

it("discards history from a different workspace and aborts requests on project switch", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace: "D:\\other", versions: [legacy] })
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...empty, workspace: "D:\\other" });
  const { rerender } = render(panel);
  fireEvent.click(await screen.findByText("时间线"));
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByText(legacy.entry.title)).toBeNull();
  fireEvent.click(screen.getByText("刷新历史"));
  const signal = vi.mocked(rpc).mock.calls[2][3];
  rerender(<ProjectMemory token="other" workspace="D:\other" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish({ workspace, versions: [edited] }));
  expect(await screen.findByText("添加记忆")).toBeTruthy();
  expect(screen.queryByText(edited.entry.title)).toBeNull();
});
