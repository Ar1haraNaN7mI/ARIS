import { StrictMode } from "react";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { MemoryReferences } from "./MemoryReferences";
import type { ResultSource } from "./types";
import { MemoryNavigation } from "./settings/MemoryNavigation";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:\\ARIS";
const pointer = { id: "palette", updated_at: "2026-10-01T13:00:00.001Z" };
const later = { id: pointer.id, updated_at: "2026-10-01T13:00:00.002Z" };
const provided = { ...pointer, provided: true, searched: false, cited: false };
const cited = { ...later, provided: false, searched: true, cited: true };
const props = { workspace, token: "local", references: [provided] };
const entry = { ...pointer, title: "默认色", content: "采用天青色", source: "agent" };
const updated = { ...entry, ...later, title: "品牌色", content: "采用浅蓝色" };
const row = { ...entry, version: 1, current: false };
const result = { workspace, references: [row] };
const actor = { kind: "agent", via: "chat", session_id: "chat-1", session_name: "设计评审", agent_name: "设计师" };
const versions = [
  { version: 2, action: "edited", entry: updated, actor: { kind: "user", via: "panel" } },
  { version: 1, action: "created", entry, actor },
];
const toggle = () => fireEvent.click(screen.getByRole("button", { name: /^项目记忆/ }));

const via: ResultSource = {
  team_name: "品牌组", agent_name: "设计师", result_id: "report-01", relation: "cited",
  team_id: "brand", agent_id: "art", session_id: "source-session", turn_id: "source-turn",
  files: ["Guidelines.md"], saved_at: pointer.updated_at,
};

it("distinguishes original publication evidence from direct references and searches across multiple sources", async () => {
  const other: ResultSource = { ...via, relation: "result", agent_name: "文案", agent_id: "copy",
    result_id: "report-02", session_id: "copy-session", files: [] };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, references: [row, { ...updated, version: 2 }] });
  render(<MemoryReferences {...props} references={[
    { ...provided, provided: false, via_results: [via, other] }, { ...cited, via_results: [] },
  ]} />);
  expect(screen.getByText("项目记忆 · 明确引用 1/2")).toBeTruthy();
  expect(screen.getByText(/经项目成果 1 条/)).toBeTruthy();
  toggle();
  const summary = await screen.findByText("经项目成果 · 2 份");
  const indirect = within(summary.closest("li")!);
  expect(indirect.getByText(entry.title)).toBeTruthy();
  expect(indirect.queryByText("明确引用")).toBeNull();
  expect(indirect.queryByText("检索命中")).toBeNull();
  fireEvent.click(summary);
  expect(indirect.getByText("品牌组 · 设计师")).toBeTruthy();
  expect(indirect.getByText(/原团队明确引用/)).toBeTruthy();
  expect(indirect.getByText(/原团队也读取了相关成果/)).toBeTruthy();
  fireEvent.click(indirect.getAllByText("来源编号")[0]);
  expect(indirect.getByText("report-01")).toBeTruthy();
  expect(indirect.getByText("source-session")).toBeTruthy();
  const search = screen.getByLabelText("搜索本次回答的记忆");
  for (const value of ["guidelines", "品牌组", "设计师", "report-02"]) {
    fireEvent.change(search, { target: { value } });
    expect(screen.getByText(entry.title)).toBeTruthy();
    expect(screen.queryByText(updated.title)).toBeNull();
  }
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "projectMemory/resolveReferences",
    { references: [pointer, later] }, expect.any(AbortSignal));
});

it("keeps source names and files hidden when the historical version is unavailable", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, references: [{ ...row, deleted: true }] });
  render(<MemoryReferences {...props} references={[{ ...provided, via_results: [via] }]} />);
  toggle();
  await screen.findByText("记忆已删除");
  expect(screen.queryByText(/品牌组|Guidelines.md|report-01/)).toBeNull();
});

it("only resolves pointers on demand and distinguishes citation, search and provision for the same note", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, references: [
    { ...updated, version: 2, current: true, needs_confirmation: true }, row,
  ] });
  const references = [{ ...provided, needs_confirmation: true }, cited];
  const { rerender } = render(<MemoryReferences {...props} references={[]} />);
  expect(screen.queryByRole("button")).toBeNull();
  rerender(<StrictMode><MemoryReferences {...props} references={references} /></StrictMode>);
  expect(screen.getByText("项目记忆 · 明确引用 1/2")).toBeTruthy();
  expect(rpc).not.toHaveBeenCalled();
  toggle();
  await screen.findByText(entry.content);
  expect(rpc).toHaveBeenCalledWith("local", "projectMemory/resolveReferences", { references: [pointer, later] }, expect.any(AbortSignal));
  const [first, second] = screen.getAllByRole("listitem").map(element => within(element));
  expect(first.getByText("明确引用")).toBeTruthy();
  expect(first.getByText("检索命中")).toBeTruthy();
  expect(first.getByText(updated.content)).toBeTruthy();
  expect(first.getByText("当前待确认")).toBeTruthy();
  expect(first.queryByText("系统提供")).toBeNull();
  expect(second.getByText("系统提供")).toBeTruthy();
  expect(second.getByText("此后已更新")).toBeTruthy();
  expect(second.getByText("回答时待确认")).toBeTruthy();
  expect(second.getByText(entry.content)).toBeTruthy();
  expect(second.queryByText("明确引用")).toBeNull();
  rerender(<StrictMode><MemoryReferences {...props} references={references.map(ref => ({ ...ref }))} /></StrictMode>);
  expect(screen.getByText(entry.content)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("searches a large response locally by historical title or text without extra requests", async () => {
  const references = Array.from({ length: 9 }, (_, index) => ({ ...provided, id: "entry-" + index }));
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, references: references.map((ref, i) => ({
    ...ref, title: "规则 " + i, content: i === 7 ? "保留 UTF-8" : "沿用默认值",
  })) });
  render(<MemoryReferences {...props} references={references} />);
  toggle();
  const input = await screen.findByLabelText("搜索本次回答的记忆");
  fireEvent.change(input, { target: { value: "utf-8" } });
  expect(screen.getAllByRole("listitem")).toHaveLength(1);
  expect(screen.getByText("规则 7")).toBeTruthy();
  fireEvent.change(input, { target: { value: "规则 2" } });
  expect(screen.getByText("规则 2")).toBeTruthy();
  fireEvent.change(input, { target: { value: "unknown" } });
  expect(screen.getByText("没有匹配的记忆")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("opens the exact read-only timeline version without leaving the reply or mutating memory", async () => {
  const open = vi.fn();
  vi.mocked(rpc).mockResolvedValueOnce(result).mockResolvedValueOnce({ workspace, versions });
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>
    <MemoryReferences {...props} />
  </MemoryNavigation.Provider>);
  expect(screen.getByText("项目记忆 · 1 条")).toBeTruthy();
  toggle();
  fireEvent.click(await screen.findByText("版本历史 · v1"));
  const dialog = within(await screen.findByRole("dialog"));
  // The first open also imports the timeline and its dependency graph.
  await dialog.findByText("回答时的版本", {}, { timeout: 5000 });
  expect(dialog.getByText(entry.content)).toBeTruthy();
  expect(dialog.getByText("v1").closest("button")?.getAttribute("aria-expanded")).toBe("true");
  expect(dialog.getByText("v2").closest("button")?.getAttribute("aria-expanded")).toBe("false");
  expect(dialog.queryByText(/回滚到|永久清除|打开来源会话/)).toBeNull();
  fireEvent.click(dialog.getByText("v2"));
  expect(dialog.getByText("内容 · 修改前")).toBeTruthy();
  fireEvent.click(dialog.getByRole("button", { name: "返回回答" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByText(entry.content)).toBeTruthy();
  expect(open).not.toHaveBeenCalled();
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/history", { id: pointer.id, references_only: true }, expect.any(AbortSignal));
});

it("distinguishes a reader's supplied version from the creation and latest edits without writing anything", async () => {
  const newest = { ...updated, content: "统一为天青色", updated_at: "2026-11-01T00:00:00Z" };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, references: [{ ...updated, version: 2, current: false }] })
    .mockResolvedValueOnce({ workspace, versions: [{ ...versions[0], version: 3, entry: newest }, ...versions] });
  render(<MemoryReferences {...props} references={[{ ...provided, ...later, via_results: [via] }]} fromThread />);
  toggle();
  fireEvent.click(await screen.findByText("版本历史 · v2"));
  const panel = within(await screen.findByRole("dialog", { name: "提问时随稿传递的记忆 · v2" }));
  await panel.findByText("提问时的随稿版本", {}, { timeout: 5000 });
  for (const [title, version] of [["查看创建记录", "v1"], ["查看最新记录", "v3"], ["回到随稿版本 v2", "v2"]]) {
    fireEvent.click(panel.getByRole("button", { name: title }));
    expect(panel.getByText(version).closest("button")?.getAttribute("aria-expanded")).toBe("true");
    expect(panel.queryByText(/回滚到|永久清除/)).toBeNull();
  }
  fireEvent.click(panel.getByRole("button", { name: "返回稿件协商" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/history", { id: pointer.id, references_only: true }, expect.any(AbortSignal));
});

it("does not render deleted, unavailable or mismatched versions and allows refreshing", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, references: [{ ...row, deleted: true }] })
    .mockResolvedValueOnce({ workspace, references: [{ ...row, unavailable: true }] })
    .mockResolvedValueOnce({ workspace, references: [updated] })
    .mockResolvedValueOnce(result);
  render(<MemoryReferences {...props} />);
  toggle();
  expect(await screen.findByText("记忆已删除")).toBeTruthy();
  for (let i = 0; i < 3; i++) {
    expect(screen.queryByText(/采用|默认色|品牌色|版本历史/)).toBeNull();
    fireEvent.click(screen.getByText("刷新来源"));
    if (i < 2) await screen.findByText("原版本不可用");
  }
  expect(await screen.findByText(entry.content)).toBeTruthy();
});

it.each([
  ["deleted", [{ ...versions[0], action: "deleted" }, versions[1]]],
  ["replaced", [versions[0], { ...versions[1], entry: updated }]],
])("clears stale text if the referenced version is %s between opening and inspecting history", async (_, history) => {
  vi.mocked(rpc).mockResolvedValueOnce(result).mockResolvedValueOnce({ workspace, versions: history });
  render(<MemoryReferences {...props} />);
  toggle();
  fireEvent.click(await screen.findByText("版本历史 · v1"));
  await screen.findByRole("alert");
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByText(/采用|默认色|品牌色|版本历史/)).toBeNull();
  expect(screen.getByText("重试")).toBeTruthy();
});

it("rejects a response from another project and retries only on explicit action", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...result, workspace: "D:\\other" })
    .mockRejectedValueOnce(new Error("读取失败")).mockResolvedValueOnce(result);
  render(<MemoryReferences {...props} />);
  toggle();
  await screen.findByText(/当前项目已变化/);
  expect(screen.queryByText(entry.content)).toBeNull();
  fireEvent.click(screen.getByText("重试"));
  await screen.findByText("读取失败");
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(screen.getByText("重试"));
  expect(await screen.findByText(entry.content)).toBeTruthy();
});

it("aborts hidden requests, drops late results and resets on project, token or pointer changes", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValue(result);
  const { rerender } = render(<MemoryReferences {...props} />);
  toggle();
  const signal = vi.mocked(rpc).mock.calls[0][3];
  toggle();
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(result));
  expect(screen.queryByText(entry.content)).toBeNull();
  for (const change of [{ workspace: "D:\\other" }, { token: "new" }, { references: [cited] }]) {
    rerender(<MemoryReferences {...props} />);
    toggle();
    await screen.findByText(entry.content);
    rerender(<MemoryReferences {...props} {...change} />);
    expect(screen.queryByText(entry.content)).toBeNull();
  }
  expect(rpc).toHaveBeenCalledTimes(4);
});

it("keeps a source label without querying when the project is unavailable", () => {
  render(<MemoryReferences references={[provided]} />);
  toggle();
  expect(screen.getByText("系统提供")).toBeTruthy();
  expect(screen.getByText("重新打开项目可查看原文")).toBeTruthy();
  expect(rpc).not.toHaveBeenCalled();
});
