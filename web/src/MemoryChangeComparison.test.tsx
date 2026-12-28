import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { Transcript } from "./chat/ChatTranscript";
import { MemoryUpdate } from "./MemoryReferences";
import type { MemoryUpdateEvent } from "./memoryTrace";
import { TeamTimeline } from "./TeamConversation";
import type { Team } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "D:/product";
const project = { token: "local", workspace };
const at = "2026-11-01T01:00:00.000000007Z";
const previous = { id: "brief", updated_at: "2026-11-01T01:00:00.000000001Z" };
const middle = { id: previous.id, updated_at: "2026-11-01T01:00:00.000000002Z" };
const current = { id: previous.id, updated_at: "2026-11-01T01:00:00.000000003Z" };
const intro = "沿用章节\r\n";
const end = "\n" + "保留条款。".repeat(1000) + "  ";
const first = { ...previous, version: 1, title: "旧日期标准", content: intro + "自然日 月末\n" + end, current: false };
const next = { ...current, version: 3, title: "新日期标准", content: intro + "工作日 \n时区" + end,
  current: false, needs_confirmation: true };
const pair = { previous, current };
const segments = [
  { current: intro }, { current: "工作日", previous: "自然日", part: 1 }, { current: " " },
  { current: "", previous: "月末", part: 2 }, { current: "\n" },
  { current: "时区", previous: "", part: 3 }, { current: end },
];
const compared = { ...pair, segments };
const response = { workspace, references: [next, first], comparisons: [compared] };
const event: MemoryUpdateEvent = { id: "u", at, type: "memory_update", stage: "late", turn_id: "turn",
  changes: [{ kind: "updated", ...pair }] };
const open = () => fireEvent.click(screen.getByRole("button", { name: /记忆变更 ·/ }));
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const panel = <MemoryUpdate {...project} event={event} />;
const actor = { kind: "agent", via: "chat", agent_name: "作者" };
const history = { workspace, versions: [
  { entry: next, actor, version: 3, action: "edited" },
  { entry: { ...first, ...middle, content: "中途记录" }, actor, version: 2, action: "edited" },
  { entry: first, actor, version: 1, action: "created" },
] };

it("shows verified changes in chat, searches unchanged context, and drafts only with titles", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(response);
  const onPrepareReview = vi.fn();
  render(<Transcript {...project} events={[event]} running={false} onPrepareReview={onPrepareReview} />);
  expect(rpc).not.toHaveBeenCalled();
  open();
  await screen.findByText("对比 v1 → v3");
  expect(screen.getAllByRole("listitem")).toHaveLength(1);
  expect(screen.queryByText(/沿用章节|保留条款/)).toBeNull();
  for (const label of ["标题变更", first.title, next.title, "第 1 处 · 修改", "自然日", "工作日",
    "第 2 处 · 删除", "月末", "第 3 处 · 新增", "时区", "此后已更新", "当前待确认"])
    expect(screen.getByText(label)).toBeTruthy();
  click("展开两版原文");
  expect(screen.getByText("版本历史 · v1").closest(".mr-change-text")?.querySelector("p")?.textContent).toBe(first.content);
  expect(screen.getByText("版本历史 · v3").closest(".mr-change-text")?.querySelector("p")?.textContent).toBe(next.content);
  click("只看改动");
  const search = screen.getByLabelText("搜索变更记录");
  fireEvent.change(search, { target: { value: "沿用章节" } });
  expect(screen.getAllByText(/沿用章节/)).toHaveLength(2);
  click("只看改动");
  expect(screen.queryByText(/沿用章节/)).toBeNull();
  expect(screen.getByText("在原文中匹配")).toBeTruthy();
  fireEvent.change(search, { target: { value: "无关记录" } });
  expect(screen.getByText("没有匹配的记忆")).toBeTruthy();
  fireEvent.change(search, { target: { value: "月末" } });
  expect(screen.queryByText(/沿用章节/)).toBeNull();
  click("起草复核消息");
  const draft = onPrepareReview.mock.calls[0][0];
  expect(draft).toContain(first.title);
  expect(draft).toContain(next.title);
  expect(draft).not.toMatch(/沿用章节|自然日|工作日|时区|brief/);
  expect(rpc).toHaveBeenCalledExactlyOnceWith(project.token, "projectMemory/resolveReferences", {
    workspace, references: [previous, current], comparisons: [pair],
  }, expect.any(AbortSignal));
});

it("jumps straight to the original before and after versions across intermediate edits, read-only", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(response).mockResolvedValueOnce(history);
  render(panel);
  open();
  fireEvent.click(await screen.findByText("对比 v1 → v3"));
  const dialog = within(await screen.findByRole("dialog"));
  await dialog.findByText("逐次查看 v1 → v3", {}, { timeout: 5000 });
  expect(dialog.getByLabelText<HTMLSelectElement>("选择对比版本").value).toBe("1");
  expect(dialog.getByText("变更记录中的版本")).toBeTruthy();
  expect(dialog.queryByText(/回滚到|永久清除|局部回滚/)).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith(project.token, "projectMemory/history",
    { id: previous.id, references_only: true }, expect.any(AbortSignal));
  click("返回变更记录");
  expect(screen.getByText("第 1 处 · 修改")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("clears the comparison and both texts if the baseline disappears before opening history", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(response).mockResolvedValueOnce({ workspace, versions: history.versions.slice(0, 2) });
  render(panel);
  open();
  fireEvent.click(await screen.findByText("对比 v1 → v3"));
  await screen.findByRole("alert", {}, { timeout: 5000 });
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByText(/自然日|工作日|时区|日期标准|对比 v1/)).toBeNull();
});

it("keeps a lane's ordered change chain, distinguishing a new copy and a title-only edit", async () => {
  const team: Team = {
    id: "market", name: "市场", goal: "检查日期", created_at: at, status: "completed",
    agents: [{ id: "writer", name: "主笔", role: "writer", profile_id: "model", prompt: "", depends_on: [],
      files: [], session_id: "notes", status: "completed" }],
    files: [], handoffs: [], checkpoints: [], events: [],
  };
  const one = { previous, current: middle }, two = { previous: middle, current };
  const single = [{ current: first.content }];
  const update: MemoryUpdateEvent = { ...event, stage: "refreshed",
    changes: [{ kind: "updated", ...one }, { kind: "updated", ...two }] };
  const sessions = { writer: { session: { id: "notes", name: null, events: [update] }, task_id: null, state: "completed" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace,
    references: [first, { ...next, content: first.content }, { ...first, ...middle, version: 2 }],
    comparisons: [{ ...two, segments: single }, { ...one, segments: single }],
  });
  render(<TeamTimeline {...project} team={team} sessions={sessions} onSelectAgent={vi.fn()} />);
  fireEvent.click(screen.getByRole("tab", { name: "流程" }));
  open();
  await screen.findByText("对比 v2 → v3");
  const items = screen.getAllByText(/\d\. 版本已更新/).map(el => within(el.closest("li")!));
  expect(items).toHaveLength(2);
  expect(items[0].getByText(/另存为新版本/)).toBeTruthy();
  expect(items[0].getByText("对比 v1 → v2")).toBeTruthy();
  expect(items[1].getByText("标题变更")).toBeTruthy();
  expect(items[1].getByText("正文未变")).toBeTruthy();
  expect(screen.queryByText(/沿用章节/)).toBeNull();
  expect(rpc).toHaveBeenCalledExactlyOnceWith(project.token, "projectMemory/resolveReferences",
    { workspace, references: [previous, middle, current], comparisons: [one, two] }, expect.any(AbortSignal));
});

it.each([
  undefined, [], [compared, compared], [{ ...compared, previous: middle }],
  [{ ...compared, previous: current, current: previous }],
  [{ ...compared, segments: [{ current: "伪造内容" }] }],
  [{ ...compared, segments: [{ current: intro.trim() }, ...segments.slice(1)] }],
  [{ ...compared, segments: [...segments.slice(0, 1), { ...segments[1], previous: "伪造内容" }, ...segments.slice(2)] }],
  [{ ...compared, segments: [...segments.slice(0, 3), { ...segments[3], part: 3 }, ...segments.slice(4)] }],
  [{ ...compared, segments: segments.slice(0, -1) }],
].map(comparisons => ({ comparisons })))("falls back to resolved records when a comparison is missing or malformed %#", async patch => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...response, ...patch });
  render(panel);
  open();
  await screen.findByText("版本历史 · v1");
  expect(screen.getAllByRole("listitem")).toHaveLength(2);
  expect(screen.getByText("版本历史 · v3")).toBeTruthy();
  expect(screen.queryByText(/对比 v|伪造内容|展开两版原文/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each([
  { references: [first, { ...next, version: 1 }] },
  { references: [first, { ...next, version: 0 }] },
  { references: [first, { ...next, version: 1.5 }] },
  { references: [first, { ...next, unavailable: true }] },
  { references: [first, { ...next, deleted: true }] },
  { references: [first, next, next] },
  { references: [first] },
])("never substitutes a missing or non-increasing version in the diff %#", async patch => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...response, ...patch });
  render(panel);
  open();
  await screen.findByText(first.title);
  expect(screen.queryByText(/对比 v|展开两版原文/)).toBeNull();
  if (!patch.references[1] || patch.references.length > 2 || "unavailable" in patch.references[1] || "deleted" in patch.references[1])
    expect(screen.queryByText(/新日期标准|工作日/)).toBeNull();
});

it("does not let a missing deleted pair hide a valid change or surface deleted body text", async () => {
  const removed = { previous: { ...previous, id: "d" }, current: { ...current, id: "d" } };
  vi.mocked(rpc).mockResolvedValueOnce({ ...response, references: [
    ...response.references, { ...removed.previous, deleted: true, title: "已删除标题", content: "已删除正文", version: 1 },
  ], comparisons: [compared, { ...removed, segments: [{ current: "已删除正文" }] }] });
  render(<MemoryUpdate {...project} event={{ ...event, changes: [
    { kind: "updated", ...removed }, { kind: "updated", ...pair },
  ] }} />);
  open();
  await screen.findByText("对比 v1 → v3");
  expect(screen.getByText("记忆已删除")).toBeTruthy();
  expect(screen.getByText("原版本不可用")).toBeTruthy();
  expect(screen.queryByText(/已删除标题|已删除正文/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("keeps ambiguous, reversed, status-only and cross-note changes out of the comparison request", async () => {
  const other = { ...current, id: "other" };
  vi.mocked(rpc).mockResolvedValueOnce({ ...response, references: [
    ...response.references, { ...first, ...middle, version: 2 }, { ...next, ...other },
  ] });
  render(<MemoryUpdate {...project} event={{ ...event, changes: [
    { kind: "updated", ...pair }, { kind: "updated", previous, current: middle },
    { kind: "updated", previous: current, current: previous },
    { kind: "flagged", previous: middle, current }, { kind: "updated", previous: middle, current: other },
  ] }} />);
  open();
  await screen.findByText("1. 版本已更新 · 变更前");
  expect(rpc).toHaveBeenCalledExactlyOnceWith(project.token, "projectMemory/resolveReferences",
    { references: [previous, current, middle, other] }, expect.any(AbortSignal));
  expect(screen.queryByText(/对比 v|展开两版原文/)).toBeNull();
  expect(screen.getAllByRole("listitem")).toHaveLength(10);
});

it("labels isolated whitespace edits and retains the original line endings", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace,
    references: [{ ...first, content: "行\r\n尾" }, { ...next, title: first.title, content: "行\n尾" }],
    comparisons: [{ ...pair, segments: [
      { current: "行" }, { current: "\n", previous: "\r\n", part: 1 }, { current: "尾" },
    ] }],
  });
  render(panel);
  open();
  expect((await screen.findByText("变更前 · 1 次换行 (CRLF)")).nextSibling?.textContent).toBe("\r\n");
  expect(screen.getByText("变更后 · 1 次换行 (LF)").nextSibling?.textContent).toBe("\n");
});

it("drops late reads on a workspace change without issuing another request", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise(done => { finish = done; }));
  const view = render(panel);
  open();
  const signal = vi.mocked(rpc).mock.lastCall?.[3];
  view.rerender(<MemoryUpdate {...project} workspace="/other" event={event} />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(response));
  expect(screen.queryByText(/工作日|展开两版原文/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});
