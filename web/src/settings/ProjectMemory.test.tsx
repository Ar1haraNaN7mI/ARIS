import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useState, type ComponentProps } from "react";
import { ProjectMemory } from "./ProjectMemory";
import { SettingsCenter } from "../SettingsCenter";
import { rpc } from "../api";
import { openAttention, watchAttentionChanges } from "../projectAttention";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const row = { id: "record", title: "数据口径", content: "所有报表均以 UTC 统计", source: "agent", updated_at: "2026-12-07T12:31:00Z" };
const initial = { entries: [row], workspace: "C:\\dev\\研究", inject: false, generate: false };
const panel = <ProjectMemory token="project-a" workspace={initial.workspace} />;
const manual = { ...row, id: "user", title: "报表时区", content: "报表统一 UTC+8", source: "user" };
const copy = { ...row, id: "copy", title: "时区副本", content: manual.content };
const conflict = { id: "dispute", kind: "conflict", entry_id: row.id, related_id: manual.id, reason: "两条记录的时区不同" };
const merged = { id: "fold", kind: "merged", entry_id: copy.id, related_id: manual.id, reason: "报表时区相同" };
const reviewed = { ...initial, entries: [row, manual, copy], review: { reviewed_at: row.updated_at, issues: [conflict, merged] } };

function mountSettings() {
  const harness = {
    data: { token: "project-a", workspace: initial.workspace, profile: { username: "用户", badge_id: "test" },
      model: { backend: "local", name: "stub", ready: false, local: true } },
    setData: vi.fn(),
  } as unknown as ComponentProps<typeof SettingsCenter>["harness"];
  function Settings() {
    const [open, setOpen] = useState(false);
    return <SettingsCenter harness={harness} open={open} onOpenChange={setOpen} />;
  }
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "projectMemory/list") return initial;
    if (method === "projectMemory/inbox") return {
      workspace: initial.workspace, generated_at: row.updated_at, notes: [], issues: [], proposals: [], teams: [], warnings: [],
    };
    if (method === "sessions/list") return { sessions: [] };
    if (method === "memory/list") return { memories: [], total: 0, feedback: [], feedback_total: 0 };
    if (method === "settings/get" || method === "settings/update") return {
      settings: { memory_inject: false, memory_generate: false, personality: "precise" },
      effective: { memory_inject: method === "settings/update", memory_generate: false, memory_available: true },
    };
    throw new Error(method);
  });
  render(<Settings />);
}

it("opens from the project action and saves memory controls separately from personalization", async () => {
  mountSettings();
  act(() => { window.dispatchEvent(new Event("aris-open-project-memory")); });
  expect(await screen.findByText(row.title)).toBeTruthy();
  fireEvent.click(screen.getByRole("switch", { name: "在任务中使用项目记忆" }));
  fireEvent.click(screen.getByText("保存更改"));
  expect(await screen.findByText(/任务可读取记忆/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledWith("project-a", "settings/update", {
    patch: { memory_inject: true, memory_generate: false },
  });
});

it("only opens reminders for a closed, matching workspace and forgets them on navigation and close", async () => {
  const changed = vi.fn();
  const stop = watchAttentionChanges(changed);
  try {
    const workspace = initial.workspace;
    mountSettings();
    act(() => openAttention({ workspace: "/other", page: "proposals" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(rpc).not.toHaveBeenCalled();
    act(() => openAttention({ workspace, page: "proposals" }));
    expect((await screen.findByRole("button", { name: "备选方案 0" })).getAttribute("aria-pressed")).toBe("true");
    expect(vi.mocked(rpc).mock.calls.filter(([, method]) => method.startsWith("projectMemory/")).map(c => c[1]))
      .toEqual(["projectMemory/inbox"]);
    fireEvent.click(screen.getByRole("button", { name: "通用" }));
    expect(changed.mock.calls).toEqual([[workspace, "settings"]]);
    act(() => openAttention({ workspace, page: "issues" }));
    expect(screen.getByLabelText("默认模型")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "项目记忆" }));
    await screen.findByText(row.title);
    fireEvent.click(screen.getByRole("button", { name: "添加记忆" }));
    const content = screen.getByLabelText<HTMLTextAreaElement>("内容");
    fireEvent.change(content, { target: { value: "尚未保存的时区" } });
    act(() => openAttention({ workspace, page: "issues" }));
    expect(screen.getByLabelText<HTMLTextAreaElement>("内容").value).toBe("尚未保存的时区");
    fireEvent.click(screen.getByRole("button", { name: "关闭设置" }));
    expect(changed.mock.calls).toEqual([[workspace, "settings"], [workspace, "settings"]]);
    act(() => openAttention({ workspace, page: "issues" }));
    expect((await screen.findByRole("button", { name: "整理提醒 0" })).getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(screen.getByRole("button", { name: "关闭设置" }));
    act(() => { window.dispatchEvent(new Event("aris-open-project-memory")); });
    expect(await screen.findByText(row.title)).toBeTruthy();
  } finally { stop(); }
});

it("searches full content and allows adding a manual memory with both automation options off", async () => {
  const created = { ...row, id: "second", title: "简称", content: "中文用天青\n英文用 Cyan", source: "user" };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ entry: created });
  render(panel);
  expect(await screen.findByText("数据口径")).toBeTruthy();
  expect(screen.getByText(initial.workspace)).toBeTruthy();
  expect(screen.getByText(/智能体 ·/)).toBeTruthy();
  expect(screen.getByText(/任务读取已关闭.*自动保存已关闭/)).toBeTruthy();
  const input = screen.getByLabelText("搜索项目记忆");
  fireEvent.change(input, { target: { value: "UTC" } });
  expect(screen.getByText("数据口径")).toBeTruthy();
  fireEvent.change(input, { target: { value: "未知" } });
  expect(screen.queryByText("数据口径")).toBeNull();
  fireEvent.click(screen.getByText("添加记忆"));
  fireEvent.change(screen.getByLabelText("记忆标题"), { target: { value: created.title } });
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: created.content } });
  fireEvent.click(screen.getByText("保存记忆"));
  expect(await screen.findByText("简称")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("project-a", "projectMemory/save",
    { title: created.title, content: created.content }, expect.any(AbortSignal));
});

it("edits and deletes against the exact revision shown in this project", async () => {
  const edited = { ...row, content: "北京时间", updated_at: "2026-12-08T10:00:00Z" };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ entry: edited })
    .mockResolvedValueOnce({ workspace: initial.workspace, id: edited.id, latest_version: 2,
      latest_updated_at: edited.updated_at, incomplete: false, deleted: false, teams: [] })
    .mockResolvedValueOnce({ ok: true });
  render(panel);
  fireEvent.click(await screen.findByText(row.title));
  fireEvent.click(screen.getByText("编辑"));
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: edited.content } });
  fireEvent.click(screen.getByText("保存记忆"));
  expect(await screen.findByText(edited.content)).toBeTruthy();
  expect(rpc).toHaveBeenNthCalledWith(2, "project-a", "projectMemory/save", {
    id: row.id, updated_at: row.updated_at, title: row.title, content: edited.content,
  }, expect.any(AbortSignal));
  expect(await screen.findByText("当前交付中未发现需要核对的差异。")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("project-a", "projectMemory/deliveries", { id: edited.id }, expect.any(AbortSignal));
  fireEvent.click(screen.getByText("删除"));
  expect(rpc).toHaveBeenCalledTimes(3);
  fireEvent.click(screen.getByText("确认删除"));
  expect(await screen.findByText("已删除这条项目记忆")).toBeTruthy();
  expect(screen.queryByText(row.title)).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith("project-a", "projectMemory/delete",
    { id: row.id, updated_at: edited.updated_at }, expect.any(AbortSignal));
});

it("preserves a conflicting draft and requires reviewing the new revision before retrying", async () => {
  const next = { ...row, content: "报表统一 UTC+8", updated_at: "2026-12-08T02:00:00Z" };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockRejectedValueOnce(new Error("内容已变化"))
    .mockResolvedValueOnce({ ...initial, entries: [next] });
  render(panel);
  fireEvent.click(await screen.findByText(row.title));
  fireEvent.click(screen.getByText("编辑"));
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: "UTC+8，附时区" } });
  fireEvent.click(screen.getByText("保存记忆"));
  fireEvent.click(await screen.findByText("刷新列表"));
  expect(await screen.findByText(next.content)).toBeTruthy();
  expect(screen.getByDisplayValue("UTC+8，附时区")).toBeTruthy();
  expect((screen.getByText("保存记忆") as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByText("已核对，继续编辑草稿"));
  expect((screen.getByText("保存记忆") as HTMLButtonElement).disabled).toBe(false);
});

it("ignores late reads from a previous project and drops unsaved data when switching", async () => {
  let finish!: (snapshot: unknown) => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...initial, workspace: "D:/other", entries: [] })
    .mockResolvedValueOnce(initial);
  const { rerender } = render(panel);
  rerender(<ProjectMemory token="project-b" workspace="D:/other" />);
  await act(async () => finish(initial));
  expect(screen.queryByText(row.title)).toBeNull();
  fireEvent.click(await screen.findByText("添加记忆"));
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: "这是 B 项目" } });
  rerender(panel);
  expect(await screen.findByText(row.title)).toBeTruthy();
  expect(screen.queryByDisplayValue("这是 B 项目")).toBeNull();
});

it("cross-references a conflict on both records and dismisses it without editing either", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(reviewed)
    .mockResolvedValueOnce({ ...reviewed, review: { issues: [merged] } });
  render(panel);
  fireEvent.click(await screen.findByRole("button", { name: /待确认 2/ }));
  expect(screen.queryByText(copy.title)).toBeNull();
  fireEvent.click(screen.getByText(row.title));
  expect(screen.getByText(conflict.reason)).toBeTruthy();
  expect(screen.getByText(manual.content)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /报表时区/ }));
  expect(screen.getByText(row.content)).toBeTruthy();
  expect(screen.getByText(/由你设置/)).toBeTruthy();
  fireEvent.click(screen.getByText("忽略提醒"));
  expect(await screen.findByText("暂无待确认的记忆")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith("project-a", "projectMemory/dismiss", { id: conflict.id }, expect.any(AbortSignal));
  fireEvent.click(screen.getByRole("button", { name: /全部 3/ }));
  expect(screen.getByText(manual.content)).toBeTruthy();
  expect(screen.queryByText(conflict.reason)).toBeNull();
});

it("shows merged copies with their retained original and restores a copy from a fresh project snapshot", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(reviewed)
    .mockResolvedValueOnce({ ...reviewed, review: { issues: [conflict] } });
  render(panel);
  expect(await screen.findByText(/上次整理/)).toBeTruthy();
  const filters = within(screen.getByRole("group", { name: "按整理结果筛选记忆" }));
  fireEvent.click(filters.getByRole("button", { name: /已合并 1/ }));
  expect(screen.queryByText(manual.title)).toBeNull();
  fireEvent.click(screen.getByText(copy.title));
  expect(screen.getByText(merged.reason)).toBeTruthy();
  expect(screen.getByText(manual.title)).toBeTruthy();
  expect(screen.getAllByText(manual.content)).toHaveLength(2);
  fireEvent.click(screen.getByText("撤销合并"));
  expect(await screen.findByText("暂无已合并的记忆")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("project-a", "projectMemory/dismiss", { id: merged.id }, expect.any(AbortSignal));
  fireEvent.click(filters.getByRole("button", { name: /全部 3/ }));
  expect(screen.getByText(copy.title)).toBeTruthy();
  expect(screen.queryByText("撤销合并")).toBeNull();
});

it("invalidates only the affected review decisions on editing and deleting notes", async () => {
  const expired = { id: "stale", kind: "expired", entry_id: row.id, reason: "约定的期限已到" };
  const duplicate = { ...merged, kind: "duplicate" };
  const edited = { ...manual, content: "改为小时报表", updated_at: "2026-12-10T12:31:00Z" };
  vi.mocked(rpc).mockResolvedValueOnce({ ...reviewed, review: { issues: [duplicate, conflict, expired] } })
    .mockResolvedValueOnce({ entry: edited })
    .mockResolvedValueOnce({ workspace: initial.workspace, id: edited.id, latest_version: 2,
      latest_updated_at: edited.updated_at, incomplete: false, deleted: false, teams: [] })
    .mockResolvedValueOnce({ ok: true });
  render(panel);
  fireEvent.click(await screen.findByText(manual.title));
  expect(screen.getByText(duplicate.reason)).toBeTruthy();
  expect(screen.queryByText("撤销合并")).toBeNull();
  fireEvent.click(screen.getByText("编辑"));
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: edited.content } });
  fireEvent.click(screen.getByText("保存记忆"));
  expect(await screen.findByText(edited.content)).toBeTruthy();
  expect(screen.queryByText("内容冲突")).toBeNull();
  expect(screen.queryByText("疑似重复")).toBeNull();
  fireEvent.click(screen.getByText(row.title));
  expect(screen.getByText(expired.reason)).toBeTruthy();
  fireEvent.click(screen.getByText("删除"));
  fireEvent.click(screen.getByText("确认删除"));
  expect(await screen.findByRole("button", { name: /待确认 0/ })).toBeTruthy();
});
