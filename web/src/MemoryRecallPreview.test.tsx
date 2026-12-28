import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { ChatWorkspace } from "./ChatWorkspace";
import { MemoryRecallPreview } from "./MemoryRecallPreview";
import { ProjectMemory } from "./settings/ProjectMemory";

const harness = vi.hoisted(() => vi.fn());
vi.mock("./useHarness", () => ({ useHarness: harness }));
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => null }));
vi.mock("./WorkflowReview", () => ({ WorkflowReview: () => null }));
vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); localStorage.clear(); vi.resetAllMocks(); });

const workspace = "D:/reports";
const context = { workspace, token: "local" };
const query = "  统计报表  ";
const current = { ...context, query, disabled: false };
const item = { id: "clock", updated_at: "2026-09-01T10:30:00.001000123Z", title: "日期口径",
  version: 1, reasons: ["title", "concept", "project_alias"], needs_confirmation: true };
const result = { workspace, enabled: true, total: 3, items: [item] };
const entry = { id: item.id, title: item.title, updated_at: item.updated_at, content: "采用 UTC", source: "agent" };
const actor = { kind: "agent", via: "chat", session_id: "source", session_name: "统计标准", agent_name: "分析师" };
const version = { version: 1, action: "created", entry, actor };
const trigger = () => screen.getByRole<HTMLButtonElement>("button", { name: "记忆预览" });
const open = () => fireEvent.click(trigger());
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));

it.each([undefined, "chat"])("previews a chat draft on demand without sending or changing it (session %s)", async session => {
  const send = vi.fn();
  const model = { name: "KEI", ready: true };
  const data = { ...context, model, profile: { username: "读者", badge_id: "AR" }, skills: [], plugins: [] };
  const state = { data, currentId: session, sessions: [], approvals: [], notices: [], send,
    snapshot: session && { state: "completed", session: { id: session, cwd: workspace, events: [] } } };
  harness.mockReturnValue(state);
  vi.mocked(rpc).mockResolvedValue({ ...result, session_id: session ?? null });
  const page = render(<ChatWorkspace onTeams={vi.fn()} />);
  expect(trigger().disabled).toBe(true);
  const input = screen.getByLabelText<HTMLTextAreaElement>("任务内容");
  fireEvent.change(input, { target: { value: query } });
  expect(rpc).not.toHaveBeenCalled();
  open();
  await screen.findByText("预计提供 1 条 · 项目可用 3 条");
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "projectMemory/previewRecall", {
    workspace, query: query.trim(), ...(session ? { session_id: session } : {}),
  }, expect.any(AbortSignal));
  click("关闭记忆预览");
  expect(input.value).toBe(query);
  expect(send).not.toHaveBeenCalled();
  harness.mockReturnValue({ ...state, live: { running: true, entries: [] } });
  page.rerender(<ChatWorkspace onTeams={vi.fn()} />);
  expect(trigger().disabled).toBe(true);
  if (session) {
    harness.mockReturnValue({ ...state, snapshot: { state: "waiting_event", task_id: "task",
      session: { id: session, events: [], pending_mcp: { task_id: "task", question: "补充仓库名" } } } });
    page.rerender(<ChatWorkspace onTeams={vi.fn()} />);
    expect(screen.getByText("补充仓库名")).toBeTruthy();
    expect(trigger().disabled).toBe(true);
  }
});

it("keeps settings text search local and previews the whole project only on request", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, inject: true, generate: false, entries: [entry] })
    .mockResolvedValueOnce(result);
  render(<ProjectMemory {...context} />);
  const input = await screen.findByLabelText<HTMLInputElement>("搜索项目记忆");
  expect(trigger().disabled).toBe(true);
  fireEvent.change(input, { target: { value: query } });
  expect(screen.getByText("没有匹配的记忆")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
  open();
  await screen.findByText(item.title);
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/previewRecall", {
    workspace, query: query.trim(),
  }, expect.any(AbortSignal));
  click("关闭记忆预览");
  expect(input.value).toBe(query);
  expect(screen.getByText("没有匹配的记忆")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("shows pins and direct hits on faded memories separately", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...result, items: [
    { ...item, reasons: ["pinned"] },
    { ...item, id: "older", title: "较早的统计要求", reasons: ["concept", "recalled"] },
  ] });
  render(<MemoryRecallPreview {...current} />);
  open();
  await screen.findByText("当前版本常驻");
  expect(screen.getByText("已淡出，本轮直接命中")).toBeTruthy();
  expect(screen.getByText("同义或跨语言匹配")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("shows matching reasons and only loads a read-only version when asked", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(result).mockResolvedValueOnce({ workspace, versions: [version] });
  render(<MemoryRecallPreview {...current} />);
  open();
  await screen.findByText(item.title);
  for (const label of ["标题匹配", "同义或跨语言匹配", "项目缩写", "待确认"]) expect(screen.getByText(label)).toBeTruthy();
  expect(screen.queryByText(entry.content)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
  click("版本历史 · v1");
  await screen.findByText("预览时的版本", {}, { timeout: 5000 });
  expect(screen.getByText(entry.content)).toBeTruthy();
  expect(screen.queryByText(/回答时的版本|回滚到|永久清除/)).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/history",
    { id: item.id, references_only: true }, expect.any(AbortSignal));
  click("返回记忆预览");
  expect(screen.queryByText(entry.content)).toBeNull();
  expect(screen.getByText(item.title)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it.each([{ updated_at: "2026-09-01T10:30:00.001000124Z" }, { title: "另一条记录" }])(
  "rejects changed source metadata %o, then allows refresh", async changed => {
  vi.mocked(rpc).mockResolvedValueOnce(result).mockResolvedValueOnce({ workspace, versions: [
    { ...version, entry: { ...entry, ...changed } },
  ] }).mockResolvedValueOnce({ workspace, enabled: false, total: 0, items: [] });
  render(<MemoryRecallPreview {...current} />);
  open();
  fireEvent.click(await screen.findByText("版本历史 · v1"));
  await screen.findByText(/预览时的记忆版本已不可用/, {}, { timeout: 5000 });
  expect(screen.queryByText(item.title)).toBeNull();
  expect(screen.queryByText(entry.content)).toBeNull();
  click("重新预览");
  await screen.findByText("项目记忆读取已关闭。");
});

it("compares the two previewed versions, including intervening edits, without exposing dropped titles", async () => {
  const middle = { version: 2, action: "edited", actor: { ...actor, agent_name: "复核员" },
    entry: { ...entry, updated_at: "2026-09-02T10:30:00Z", content: "使用北京时间" } };
  const latest = { ...item, title: "新日期口径", version: 3, updated_at: "2026-09-03T10:30:00Z", needs_confirmation: false };
  vi.mocked(rpc).mockResolvedValueOnce({ ...result, items: [item, { ...item, id: "removed", title: "旧标题" }] })
    .mockResolvedValueOnce({ ...result, items: [latest, { ...item, id: "added", title: "结算日" }] })
    .mockResolvedValueOnce({ workspace, versions: [
      { version: 3, action: "edited", actor, entry: { ...entry, title: latest.title, updated_at: latest.updated_at } },
      middle, version,
    ] });
  render(<MemoryRecallPreview {...current} />);
  open();
  await screen.findByText("旧标题");
  click("重新预览");
  await screen.findByText("上次预览中的 1 条记忆本次未选中。");
  expect(screen.queryByText("旧标题")).toBeNull();
  expect(screen.getByText("本次新增")).toBeTruthy();
  expect(screen.getByText("待确认标记已解除")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
  click("对比 v1 → v3");
  await screen.findByText("逐次查看 v1 → v3", {}, { timeout: 5000 });
  expect(screen.getByLabelText<HTMLSelectElement>("选择对比版本").value).toBe("1");
  expect(screen.queryByRole("button", { name: /回滚到/ })).toBeNull();
  click("返回记忆预览");
  expect(screen.getByText(latest.title)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("rejects a changed baseline instead of comparing the wrong revisions", async () => {
  const latest = { ...item, version: 2, updated_at: "2026-09-02T10:30:00Z" };
  vi.mocked(rpc).mockResolvedValueOnce(result).mockResolvedValueOnce({ ...result, items: [latest] })
    .mockResolvedValueOnce({ workspace, versions: [
      { ...version, version: 2, action: "edited", entry: { ...entry, updated_at: latest.updated_at } },
      { ...version, entry: { ...entry, updated_at: "2026-09-01T10:30:00.001000124Z" } },
    ] });
  render(<MemoryRecallPreview {...current} />);
  open();
  await screen.findByText("版本历史 · v1");
  click("重新预览");
  fireEvent.click(await screen.findByText("对比 v1 → v2"));
  await screen.findByText(/上次预览的版本已不可用/, {}, { timeout: 5000 });
  expect(screen.queryByText(entry.content)).toBeNull();
});

it("cancels pending reads and discards late data on close, change of draft, recipient or scope", async () => {
  const props = { ...current, teamId: "t", agentId: "writer", sessionId: "chat" };
  const page = render(<MemoryRecallPreview {...props} />);
  for (const change of [null, { query: query.trim() }, { agentId: "reader" }, { teamId: "other" },
    { sessionId: "other" }, { token: "other" }, { workspace: "/other" }, { disabled: true }]) {
    let resolve!: (value: unknown) => void;
    vi.mocked(rpc).mockReturnValueOnce(new Promise(done => { resolve = done; }));
    open();
    const signal = vi.mocked(rpc).mock.lastCall?.[3];
    expect(signal?.aborted).toBe(false);
    if (change) page.rerender(<MemoryRecallPreview {...props} {...change} />);
    else click("关闭记忆预览");
    expect(signal?.aborted).toBe(true);
    await act(async () => resolve({ ...result, team_id: "t", agent_id: "writer", session_id: "chat" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    page.rerender(<MemoryRecallPreview {...props} />);
  }
  expect(rpc).toHaveBeenCalledTimes(8);
});

it("discards mismatched scopes and invalid versions before displaying any metadata", async () => {
  render(<MemoryRecallPreview {...current} />);
  for (const patch of [{ workspace: "/other" }, { team_id: "other" }, { agent_id: "other" }, { session_id: "chat" },
    { enabled: false }, { total: 0 }, { items: [item, item] }, { items: [{ ...item, version: 0 }] },
    { items: [{ ...item, reasons: [] }] }, { items: [{ ...item, reasons: ["toString"] }] },
    { items: [{ ...item, updated_at: "2026-02-30T00:00:00Z" }] }]) {
    vi.mocked(rpc).mockResolvedValueOnce({ ...result, ...patch });
    open();
    await screen.findByRole("alert");
    expect(screen.queryByText(item.title)).toBeNull();
    click("关闭记忆预览");
  }
});
