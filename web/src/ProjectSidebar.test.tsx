import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useState } from "react";
import { ProjectSidebar } from "./ProjectSidebar";
import type { Bootstrap, SessionSummary } from "./types";
import { rpc } from "./api";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const projects = ["D:/lab/KEI", "C:/dev/KEI"].map(path => ({
  path, name: "KEI", parent: path.slice(0, -4), available: true,
}));
const boot = { token: "first", workspace: projects[0].path } as Bootstrap;
const open = vi.fn().mockResolvedValue(undefined);
const select = vi.fn();
const fresh = vi.fn();
const changes = vi.fn();

function Sidebar() {
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [sessions, setSessions] = useState<SessionSummary[]>([
    { id: "a", name: "独立讨论", state: null, archived: false, updated_at: "2026-02-01T12:00:00Z", event_count: 2, task_id: null },
    { id: "d", name: "正在执行", state: "running", archived: false, updated_at: "2026-02-02T12:00:00Z", event_count: 2, task_id: "task" },
  ]);
  return <ProjectSidebar data={boot} mode="chat" busy={false} onNew={fresh} onSelect={select} selected="a"
    navigation={{ open, busy: false, expanded, setExpanded }}
    onChange={(kind, id, change) => {
      changes(kind, id, change);
      setSessions(previous => previous.map(item => item.id === id ? { ...item, ...change } : item));
    }}
    sessions={sessions} />;
}
function setup() {
  vi.mocked(rpc).mockImplementation(async (_token, method, params) => {
    if (method === "projects/list") return { projects };
    if (method === "projects/history") return { conversations: params?.path === projects[0].path ? (params?.all ? [
      { kind: "chat", id: "a", name: "独立讨论", archived: true },
    ] : []) : [
      { kind: "team", id: "b", name: "论文审阅", at: "2026-03-04T13:00:00Z" },
      { kind: "chat", id: "c", name: "第二轮", at: "2026-03-02T03:00:00Z" },
    ] };
    if (method === "projects/updateConversation") return { ok: true };
    if (method === "projects/pickFolder") return { path: null };
    throw new Error(method);
  });
  render(<Sidebar />);
}

afterEach(() => { cleanup(); vi.clearAllMocks(); });

it("distinguishes same-name folders and resumes either kind of conversation by path and id", async () => {
  setup();
  const folder = await screen.findByTitle(projects[1].path);
  expect(screen.getByText("C:/dev")).toBeTruthy();
  expect(screen.queryByText("第二轮")).toBeNull();
  fireEvent.click(folder);
  fireEvent.click(await screen.findByText("论文审阅"));
  expect(open).toHaveBeenCalledWith("first", projects[1].path, { kind: "team", id: "b" });
  fireEvent.click(screen.getByText("第二轮"));
  expect(open).toHaveBeenCalledWith("first", projects[1].path, { kind: "chat", id: "c" });
  fireEvent.click(screen.getByText("独立讨论"));
  expect(select).toHaveBeenCalledWith("a");
  fireEvent.click(screen.getByLabelText("新建会话"));
  expect(fresh).toHaveBeenCalledOnce();
  fireEvent.click(screen.getAllByLabelText("在 KEI 新建会话")[1]);
  expect(open).toHaveBeenLastCalledWith("first", projects[1].path, { kind: "chat", id: null });
});

it("searches collapsed groups without changing the active project and cancels folder selection", async () => {
  setup();
  await screen.findByTitle(projects[1].path);
  const search = screen.getByLabelText("搜索项目和会话");
  fireEvent.change(search, { target: { value: "论文" } });
  await screen.findByText("论文审阅");
  expect(screen.queryByText("独立讨论")).toBeNull();
  fireEvent.change(search, { target: { value: "" } });
  expect(screen.queryByText("论文审阅")).toBeNull();
  fireEvent.click(screen.getByText("打开文件夹"));
  await screen.findByText("打开文件夹");
  expect(open).not.toHaveBeenCalled();
});

it("passes the chosen parent and new name separately and preserves the form on collision", async () => {
  setup();
  await screen.findByTitle(projects[1].path);
  open.mockRejectedValueOnce(new Error("已有同名文件夹"));
  fireEvent.click(screen.getByText("新建项目"));
  fireEvent.change(screen.getByLabelText("项目名称"), { target: { value: "报告" } });
  fireEvent.click(screen.getByRole("button", { name: "创建项目" }));
  await waitFor(() => expect(open).toHaveBeenCalledWith("first", "D:/lab", { kind: "chat", id: null }, "报告"));
  expect(await screen.findByText("已有同名文件夹")).toBeTruthy();
  expect((screen.getByLabelText("项目名称") as HTMLInputElement).value).toBe("报告");
});

it("pins ahead of newer rows and unpins without changing the selection", async () => {
  setup();
  const selected = await screen.findByTitle("独立讨论");
  const titles = () => Array.from(document.querySelectorAll(".pr-entry span")).map(row => row.textContent);
  expect(titles()).toEqual(["正在执行", "独立讨论"]);
  fireEvent.contextMenu(selected);
  fireEvent.click(screen.getByRole("button", { name: "置顶" }));
  await waitFor(() => expect(titles()).toEqual(["独立讨论", "正在执行"]));
  expect(selected.getAttribute("aria-current")).toBe("page");
  expect(rpc).toHaveBeenCalledWith("first", "projects/updateConversation", {
    kind: "chat", path: projects[0].path, id: "a", pinned: true,
  });
  fireEvent.click(screen.getByLabelText("管理会话 独立讨论"));
  fireEvent.click(screen.getByRole("button", { name: "取消置顶" }));
  await waitFor(() => expect(titles()).toEqual(["正在执行", "独立讨论"]));
  expect(select).not.toHaveBeenCalled();
  expect(fresh).not.toHaveBeenCalled();
});

it("renames an inactive team's conversation without opening its project", async () => {
  setup();
  fireEvent.click(await screen.findByTitle(projects[1].path));
  fireEvent.click(await screen.findByLabelText("管理会话 论文审阅"));
  fireEvent.click(screen.getByText("重命名"));
  const name = screen.getByLabelText("会话名称");
  fireEvent.change(name, { target: { value: "  " } });
  expect((screen.getByText("保存") as HTMLButtonElement).disabled).toBe(true);
  fireEvent.change(name, { target: { value: " 双盲审稿 " } });
  fireEvent.click(screen.getByText("保存"));
  await screen.findByTitle("双盲审稿");
  expect(rpc).toHaveBeenCalledWith("first", "projects/updateConversation", {
    kind: "team", path: projects[1].path, id: "b", name: "双盲审稿",
  });
  expect(changes).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
});

it("archives only after acknowledgement and restores in the original project", async () => {
  setup();
  fireEvent.click(await screen.findByLabelText("管理会话 独立讨论"));
  vi.mocked(rpc).mockRejectedValueOnce(new Error("保存失败"));
  fireEvent.click(screen.getByText("归档"));
  await screen.findByText("保存失败");
  expect(changes).not.toHaveBeenCalled();
  expect(fresh).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText("归档"));
  await waitFor(() => expect(screen.queryByTitle("独立讨论")).toBeNull());
  expect(fresh).toHaveBeenCalledOnce();
  expect(changes).toHaveBeenCalledWith("chat", "a", { archived: true });
  fireEvent.click(screen.getAllByLabelText("查看 KEI 的归档")[0]);
  fireEvent.click(await screen.findByLabelText("恢复 独立讨论"));
  await screen.findByLabelText("管理会话 独立讨论");
  expect(rpc).toHaveBeenCalledWith("first", "projects/updateConversation", {
    path: projects[0].path, kind: "chat", id: "a", archived: false,
  });
});

it("prevents archiving a live session and opens memory only from the active project", async () => {
  setup();
  await screen.findByTitle(projects[1].path);
  const memory = vi.fn();
  window.addEventListener("aris-open-project-memory", memory, { once: true });
  fireEvent.click(screen.getByLabelText("项目记忆"));
  expect(memory).toHaveBeenCalledOnce();
  const usage = vi.fn();
  window.addEventListener("aris-open-project-usage", usage, { once: true });
  fireEvent.click(screen.getByLabelText("项目用量"));
  expect(usage).toHaveBeenCalledOnce();
  fireEvent.click(screen.getByLabelText("管理会话 正在执行"));
  expect((screen.getByText("归档") as HTMLButtonElement).disabled).toBe(true);
});
