import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryTimeline } from "./MemoryTimeline";
import type { Revision } from "./memoryOrigins";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:\\project";
const props = { workspace, token: "local", onBack: vi.fn() };
const initial: Revision = {
  version: 1, action: "created",
  actor: { kind: "agent", via: "team", team_name: "发布会", team_id: "launch", agent_name: "主笔", agent_id: "writer" },
  entry: { id: "date", source: "agent", title: "发布日期", content: "周二发布", updated_at: "2026-10-01T09:00:00Z" },
};
const edit: Revision = {
  version: 2, action: "edited",
  actor: { kind: "agent", via: "team", team_name: "排期会", team_id: "plan", agent_name: "运营", agent_id: "ops" },
  entry: { ...initial.entry, content: "周五发布", updated_at: "2026-10-02T09:00:00Z" },
};
const rename: Revision = {
  version: 3, action: "edited", actor: { kind: "user", via: "panel" },
  entry: { ...edit.entry, source: "user", title: "上线日期", updated_at: "2026-10-03T09:00:00Z" },
};
const restore: Revision = {
  version: 4, action: "rollback", restored_from: 1, actor: { kind: "user", via: "cli" },
  entry: { ...initial.entry, source: "user", updated_at: "2026-10-04T09:00:00Z" },
};

async function openRange() {
  const summary = await screen.findByText("逐次查看 v1 → v4");
  fireEvent.click(summary);
  const range = summary.closest("details")!;
  const toggle = await within(range).findByRole("button", { name: "查看 v1 → v2 的改动" });
  return { range, toggle };
}

it("recovers intervening edits from the full history of one note when filters hide them and a rollback undoes them", async () => {
  const unrelated = { ...edit, entry: { ...edit.entry, id: "other", content: "其他记忆" },
    actor: { ...edit.actor, agent_name: "旁观者" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restore, rename, unrelated, edit, initial] });
  render(<MemoryTimeline {...props} onUpdate={vi.fn()} />);
  const filter = await screen.findByLabelText<HTMLSelectElement>("按操作筛选历史");
  fireEvent.change(filter, { target: { value: "rollback" } });
  fireEvent.click(screen.getByText("回滚至 v1"));
  const select = screen.getByLabelText("选择对比版本");
  expect(screen.queryByText(/逐次查看/)).toBeNull();
  fireEvent.change(select, { target: { value: "1" } });
  expect(screen.getByText("v1 和 v4 的标题与正文相同。")).toBeTruthy();
  expect(screen.getByText("v1 由智能体维护，v4 由用户维护。")).toBeTruthy();
  const { range, toggle } = await openRange();
  expect(range.textContent).toMatch(/主笔.*发布会.*运营.*排期会.*项目记忆面板.*命令行/s);
  expect(range.textContent).not.toContain("旁观者");
  expect(range.querySelector("mark")).toBeNull();
  fireEvent.click(toggle);
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  expect(Array.from(range.querySelectorAll("mark"), node => node.textContent)).toEqual(["二", "五"]);
  fireEvent.click(toggle);
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  expect(range.querySelector("mark")).toBeNull();
  fireEvent.click(within(range).getByRole("button", { name: "查看 v2 → v3 的改动" }));
  expect(Array.from(range.querySelectorAll("mark"), node => node.textContent)).toEqual(["发布", "上线"]);
  fireEvent.change(select, { target: { value: "3" } });
  expect(screen.queryByText(/逐次查看/)).toBeNull();
  expect(screen.queryByText(/由智能体维护/)).toBeNull();
  expect(filter.value).toBe("rollback");
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("compares a read-only answer reference to the current version without enabling edits or fetching more data", async () => {
  const { id, updated_at } = initial.entry;
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restore, rename, edit, initial] });
  render(<MemoryTimeline {...props} id={id} reference={{ version: 1, updated_at, onUnavailable: vi.fn() }} />);
  fireEvent.click(await screen.findByRole("button", { name: "与当前版本 v4 对比" }));
  const { range, toggle } = await openRange();
  fireEvent.click(toggle);
  expect(range.textContent).toContain("周五发布");
  expect(screen.queryByRole("button", { name: /回滚到|永久清除|打开来源会话/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "返回 v1 详情" }));
  expect(screen.queryByText(/逐次查看/)).toBeNull();
  expect(screen.getByText("回答时的版本")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
  expect(rpc).toHaveBeenCalledWith("local", "projectMemory/history", { id, references_only: true }, expect.any(AbortSignal));
});

it("attributes deletion and restoration to the operator while preserving the original writer", async () => {
  const deleted: Revision = { ...rename, action: "deleted", entry: { ...edit.entry, updated_at: rename.entry.updated_at } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restore, deleted, edit, initial] });
  render(<MemoryTimeline {...props} id={initial.entry.id} onUpdate={vi.fn()} />);
  fireEvent.change(await screen.findByLabelText("选择对比版本"), { target: { value: "1" } });
  const { range } = await openRange();
  const steps = within(range);
  const remove = steps.getByRole("button", { name: "查看 v2 → v3 的改动" });
  fireEvent.click(remove);
  expect(steps.getByText("删除前的内容 · 发布日期").nextElementSibling?.textContent).toBe("周五发布");
  fireEvent.click(steps.getByRole("button", { name: "查看 v3 → v4 的改动" }));
  expect(remove.getAttribute("aria-expanded")).toBe("false");
  expect(steps.getByText("恢复后的内容 · 发布日期").nextElementSibling?.textContent).toBe("周二发布");
  expect(steps.getByText(/原文来自 v1 · 主笔/)).toBeTruthy();
  expect(steps.getByText("用户 · 命令行")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("avoids attributing changes across a gap to the next known author", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restore, initial] });
  render(<MemoryTimeline {...props} id={initial.entry.id} onUpdate={vi.fn()} />);
  fireEvent.click(await screen.findByText("逐次查看 v1 → v4"));
  expect(await screen.findByText(/中间版本记录不完整/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: /查看 v1 → v4 的改动/ })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});
