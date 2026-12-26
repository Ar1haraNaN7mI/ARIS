import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useState, type ComponentProps } from "react";
import { ProjectMemory } from "./ProjectMemory";
import { SettingsCenter } from "../SettingsCenter";
import { rpc } from "../api";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const row = { id: "record", title: "数据口径", content: "所有报表均以 UTC 统计", source: "agent", updated_at: "2026-12-07T12:31:00Z" };
const initial = { entries: [row], workspace: "C:\\dev\\研究", inject: false, generate: false };
const panel = <ProjectMemory token="project-a" workspace={initial.workspace} />;

it("opens from the project action and saves memory controls separately from personalization", async () => {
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
    if (method === "sessions/list") return { sessions: [] };
    if (method === "memory/list") return { memories: [], total: 0, feedback: [], feedback_total: 0 };
    if (method === "settings/get" || method === "settings/update") return {
      settings: { memory_inject: false, memory_generate: false, personality: "precise" },
      effective: { memory_inject: method === "settings/update", memory_generate: false, memory_available: true },
    };
    throw new Error(method);
  });
  render(<Settings />);
  act(() => { window.dispatchEvent(new Event("aris-open-project-memory")); });
  expect(await screen.findByText(row.title)).toBeTruthy();
  fireEvent.click(screen.getByRole("switch", { name: "在任务中使用项目记忆" }));
  fireEvent.click(screen.getByText("保存更改"));
  expect(await screen.findByText(/任务可读取记忆/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledWith("project-a", "settings/update", {
    patch: { memory_inject: true, memory_generate: false },
  });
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
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ entry: edited }).mockResolvedValueOnce({ ok: true });
  render(panel);
  fireEvent.click(await screen.findByText(row.title));
  fireEvent.click(screen.getByText("编辑"));
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: edited.content } });
  fireEvent.click(screen.getByText("保存记忆"));
  expect(await screen.findByText(edited.content)).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("project-a", "projectMemory/save", {
    id: row.id, updated_at: row.updated_at, title: row.title, content: edited.content,
  }, expect.any(AbortSignal));
  fireEvent.click(screen.getByText("删除"));
  expect(rpc).toHaveBeenCalledTimes(2);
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
