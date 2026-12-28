import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryMilestones } from "./MemoryMilestones";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const token = "local", workspace = "C:\\notes";
const a = { id: "a", title: "主题色", content: "天青色", source: "agent", updated_at: "2026-01-02T10:20:00.000001Z" };
const b = { ...a, id: "b", title: "字号", content: "12px" };
const c = { ...a, id: "c", title: "间距", content: "16px" };
const current = { ...a, title: "主色", content: "深蓝色", updated_at: "2026-01-02T10:20:00.000002Z" };
const extra = { ...b, id: "d", title: "后续新增" };
const entries = [current, c, extra];
const milestone = { id: "release", name: "发布前", created_at: "2026-01-02T10:20:00.000001Z", count: 3 };
const list = { workspace, milestones: [milestone] };
const preview = { milestone, guard: "original-guard", restorable: true, items: [
  { status: "changed", target: a, version: 1, current, current_version: 2 },
  { status: "deleted", target: b, version: 1, current_version: 2 },
  { status: "unchanged", target: c, version: 1, current: c, current_version: 1 },
] };
const restored = [a, b].map(entry => ({ ...entry, source: "user", updated_at: "2026-01-03T00:00:00Z" }));
const snapshot = { workspace, entries: [...restored, c, extra], inject: false, generate: true };
const reply = { ...snapshot, restored };
const props = { token, workspace, entries, onBack: vi.fn(), onRefresh: vi.fn(), onUpdate: vi.fn() };
const click = (text: string) => fireEvent.click(screen.getByText(text));
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const input = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
const type = (name: string, value: string) => fireEvent.change(input(name), { target: { value } });
const mock = vi.mocked(rpc);

async function open(plan: unknown = preview) {
  mock.mockResolvedValueOnce(list).mockResolvedValueOnce({ workspace, preview: plan });
  const view = render(<MemoryMilestones {...props} />);
  fireEvent.click(await screen.findByText(milestone.name));
  await waitFor(() => expect(screen.getByLabelText("项目快照").getAttribute("aria-busy")).toBe("false"));
  return view;
}

it("opens a saved snapshot's pinned revision, not the latest head, and returns to the same comparison", async () => {
  await open();
  click(a.title);
  const actor = { kind: "agent", via: "team", session_id: "origin", agent_name: "设计" };
  mock.mockResolvedValueOnce({ workspace, versions: [
    { version: 2, action: "edited", actor, entry: current },
    { version: 1, action: "created", actor, entry: a },
  ] });
  fireEvent.click(button("查看 v1 的来源和修改记录"));
  expect((await screen.findByText("快照中的版本")).closest("button")?.textContent).toContain("v1");
  expect(screen.queryByRole("button", { name: /恢复 2 条记忆/ })).toBeNull();
  fireEvent.click(button("返回快照预览"));
  expect(button("查看 v1 的来源和修改记录")).toBeTruthy();
  expect(mock).toHaveBeenCalledTimes(3);
});

it("saves exactly the selected timestamps across a search and hidden choices, retaining neither body nor title in the request", async () => {
  const created = { ...milestone, count: 2 };
  mock.mockResolvedValueOnce({ workspace, milestones: [] }).mockResolvedValueOnce({ workspace, milestone: created });
  render(<MemoryMilestones {...props} />);
  await screen.findByText(/暂无快照/);
  expect(rpc).toHaveBeenCalledWith(token, "projectMemory/milestones", { workspace }, expect.any(AbortSignal));
  click("新建快照");
  type("快照名称", "  发布前  ");
  expect(button("保存快照").disabled).toBe(true);
  fireEvent.click(input(current.title));
  type("筛选待保存的记忆", c.content);
  click("全选匹配项");
  expect(screen.getByText("已选 2 条，含筛选外 1 条")).toBeTruthy();
  click("保存快照");
  await screen.findByText(/已保存「发布前」/);
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/createMilestone", { workspace, name: milestone.name,
    entries: [{ id: a.id, updated_at: current.updated_at }, { id: c.id, updated_at: c.updated_at }],
  }, expect.any(AbortSignal));
  expect(screen.getByText(milestone.name)).toBeTruthy();
  expect(props.onUpdate).not.toHaveBeenCalled();
});

it("preserves the name on refresh and requires reselecting changed notes", async () => {
  mock.mockResolvedValueOnce(list);
  const view = render(<MemoryMilestones {...props} />);
  await screen.findByText(milestone.name);
  click("新建快照");
  type("快照名称", "已审");
  click("全选");
  props.onRefresh.mockImplementationOnce(async () => {
    view.rerender(<MemoryMilestones {...props} entries={[a, c]} />);
  });
  fireEvent.click(button("刷新待选记忆"));
  await screen.findByText(/2 条已选记忆已更新或移除/);
  expect(input("快照名称").value).toBe("已审");
  expect(button("保存快照").disabled).toBe(true);
  click("移除失效选择");
  expect(input(a.title).checked).toBe(false);
  expect(input(c.title).checked).toBe(true);
  expect(screen.getByText("已选 1 条")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("compares titles and content, then restores changed and deleted members in a single guarded call", async () => {
  await open();
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/previewMilestone",
    { workspace, id: milestone.id }, expect.any(AbortSignal));
  expect(screen.getByText("修改 1 条 · 恢复已删除 1 条 · 无变化 1 条")).toBeTruthy();
  click(a.title);
  fireEvent.click(input("隐藏无变化项"));
  expect(screen.queryByText(c.title)).toBeNull();
  expect(screen.getByText("标题 · 当前 v2")).toBeTruthy();
  expect(screen.getByText("正文 · 快照 v1")).toBeTruthy();
  expect(document.querySelectorAll(".mt-difference mark").length).toBeGreaterThan(1);
  click(b.title);
  expect(screen.getByText(b.content)).toBeTruthy();
  click("恢复 2 条记忆");
  click("取消");
  click("恢复 2 条记忆");
  expect(rpc).toHaveBeenCalledTimes(2);
  let finish!: (value: unknown) => void;
  mock.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const confirm = button("确认恢复 2 条");
  fireEvent.click(confirm);
  fireEvent.click(confirm);
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/restoreMilestone",
    { workspace, id: milestone.id, guard: preview.guard }, expect.any(AbortSignal));
  await act(async () => finish(reply));
  expect(props.onUpdate).toHaveBeenCalledExactlyOnceWith(snapshot);
  expect(screen.getByText(/已恢复「发布前」中的 2 条记忆/)).toBeTruthy();
  expect(screen.queryByText("查看本次恢复")).toBeNull();
});

it("passes only this restore receipt to the timeline on demand and clears the shortcut on refresh", async () => {
  const history = vi.fn();
  mock.mockResolvedValueOnce(list).mockResolvedValueOnce({ workspace, preview }).mockResolvedValueOnce(reply)
    .mockResolvedValueOnce(list);
  render(<MemoryMilestones {...props} onHistory={history} />);
  fireEvent.click(await screen.findByText(milestone.name));
  fireEvent.click(await screen.findByText("恢复 2 条记忆"));
  click("确认恢复 2 条");
  const link = await screen.findByText("查看本次恢复");
  expect(history).not.toHaveBeenCalled();
  expect(props.onUpdate).toHaveBeenCalledExactlyOnceWith(snapshot);
  fireEvent.click(link);
  expect(history).toHaveBeenCalledExactlyOnceWith(milestone.id, restored);
  expect(rpc).toHaveBeenCalledTimes(3);
  fireEvent.click(button("刷新快照列表"));
  await waitFor(() => expect(button("刷新快照列表").disabled).toBe(false));
  expect(screen.queryByText("查看本次恢复")).toBeNull();
  expect(screen.queryByText(/已恢复「发布前」/)).toBeNull();
});

it("filters milestones by name without resolving stored versions until the user selects one", async () => {
  mock.mockResolvedValueOnce({ workspace, milestones: [milestone, { ...milestone, id: "old", name: "春季版" }] });
  render(<MemoryMilestones {...props} />);
  await screen.findByText("春季版");
  fireEvent.click(button("删除快照 发布前"));
  type("搜索快照名称", "春季");
  expect(screen.queryByText("发布前")).toBeNull();
  expect(screen.getByText("春季版")).toBeTruthy();
  type("搜索快照名称", "");
  expect(screen.getByText("发布前")).toBeTruthy();
  expect(screen.queryByText("确认删除快照")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("blocks an incomplete set and shows the reason without attempting a partial restore", async () => {
  await open({ ...preview, items: [preview.items[0],
    { ...preview.items[1], status: "conflict", reason: "标题已被占用" },
    { status: "unavailable", version: 1, reason: "原记忆已永久清除或缺失。" }] });
  expect(screen.getByText(/2 条记忆有冲突或不可用/)).toBeTruthy();
  expect(screen.getByText("标题已被占用")).toBeTruthy();
  expect(screen.getByText("原记忆已永久清除或缺失。")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^恢复 / })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("skips all-identical versions and does not offer a restore", async () => {
  await open({ ...preview, items: [a, b, c].map(current => ({
    status: "unchanged", target: current, current, version: 1, current_version: 1,
  })) });
  expect(screen.getByText(/所有记忆都与快照一致/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^恢复 / })).toBeNull();
});

it("requires another preview and confirmation after a stale write, passing the new guard", async () => {
  await open();
  mock.mockRejectedValueOnce(new Error("记忆已变化")).mockResolvedValueOnce({
    workspace, preview: { ...preview, guard: "latest" },
  }).mockResolvedValueOnce(reply);
  click("恢复 2 条记忆");
  click("确认恢复 2 条");
  await screen.findByText("记忆已变化");
  expect(screen.queryByText("确认恢复 2 条")).toBeNull();
  expect(props.onUpdate).not.toHaveBeenCalled();
  fireEvent.click(button("刷新预览"));
  fireEvent.click(await screen.findByText("恢复 2 条记忆"));
  expect(rpc).toHaveBeenCalledTimes(4);
  click("确认恢复 2 条");
  await screen.findByText(/已恢复「发布前」/);
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/restoreMilestone",
    { workspace, id: milestone.id, guard: "latest" }, expect.any(AbortSignal));
});

it.each([
  ["other snapshot", { ...preview, milestone: { ...milestone, id: "different" } }],
  ["hidden diff", { ...preview, items: [{ ...preview.items[0], status: "unchanged" }, ...preview.items.slice(1)] }],
  ["duplicate", { ...preview, items: [preview.items[0], preview.items[0], preview.items[2]] }],
  ["truncated", { ...preview, items: [preview.items[0]] }],
])("rejects malformed previews (%s)", async (_, plan) => {
  await open(plan);
  expect(screen.getByRole("alert").textContent).toContain("不一致");
  expect(screen.queryByRole("button", { name: /^恢复 / })).toBeNull();
});

it.each([
  { ...reply, workspace: "/other" }, { ...reply, restored: [restored[0], restored[0]] },
  { ...reply, restored: [{ ...restored[0], updated_at: current.updated_at }, restored[1]] },
])("does not approve a mismatched receipt or retry automatically", async result => {
  await open();
  mock.mockResolvedValueOnce(result);
  click("恢复 2 条记忆");
  click("确认恢复 2 条");
  await screen.findByRole("alert");
  expect(props.onUpdate).not.toHaveBeenCalled();
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(screen.queryByText("确认恢复 2 条")).toBeNull();
});

it("aborts a late restore when switching workspaces", async () => {
  const view = await open();
  let finish!: (value: unknown) => void;
  mock.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ workspace: "/other", milestones: [] });
  click("恢复 2 条记忆");
  click("确认恢复 2 条");
  const signal = mock.mock.calls[2][3] as AbortSignal;
  view.rerender(<MemoryMilestones {...props} workspace="/other" />);
  await screen.findByText(/暂无快照/);
  expect(signal.aborted).toBe(true);
  await act(async () => finish(reply));
  expect(screen.queryByText(/发布前/)).toBeNull();
  expect(props.onUpdate).not.toHaveBeenCalled();
});

it("requires separate confirmation to delete the bookmark and leaves live notes alone", async () => {
  mock.mockResolvedValueOnce(list).mockResolvedValueOnce({ workspace, id: milestone.id });
  render(<MemoryMilestones {...props} />);
  fireEvent.click(await screen.findByRole("button", { name: "删除快照 发布前" }));
  expect(screen.getByText(/历史版本都会保留/)).toBeTruthy();
  click("取消");
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(button("删除快照 发布前"));
  click("确认删除快照");
  await screen.findByText(/已删除快照/);
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/removeMilestone",
    { workspace, id: milestone.id }, expect.any(AbortSignal));
  expect(props.onUpdate).not.toHaveBeenCalled();
});
