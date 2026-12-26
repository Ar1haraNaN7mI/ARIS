import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useState } from "react";
import { ProjectSidebar } from "./ProjectSidebar";
import type { Bootstrap } from "./types";
import { rpc } from "./api";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const projects = ["D:/lab/KEI", "C:/dev/KEI"].map(path => ({
  path, name: "KEI", parent: path.slice(0, -4), available: true,
}));
const boot = { token: "first", workspace: projects[0].path } as Bootstrap;
const open = vi.fn().mockResolvedValue(undefined);
const select = vi.fn();
const fresh = vi.fn();

function Sidebar() {
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  return <ProjectSidebar data={boot} mode="chat" busy={false} onNew={fresh} onSelect={select}
    navigation={{ open, busy: false, expanded, setExpanded }}
    sessions={[{ id: "a", name: "独立讨论", state: null, archived: false, updated_at: null, event_count: 2, task_id: null }]} />;
}
function setup() {
  vi.mocked(rpc).mockImplementation(async (_token, method, params) => {
    if (method === "projects/list") return { projects };
    if (method === "projects/history") return { conversations: params?.path === projects[0].path ? [] : [
      { kind: "team", id: "b", name: "论文审阅", at: "2026-03-04T13:00:00Z" },
      { kind: "chat", id: "c", name: "第二轮", at: "2026-03-02T03:00:00Z" },
    ] };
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
