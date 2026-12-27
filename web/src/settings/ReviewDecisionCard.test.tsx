import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemorySync, type SyncState } from "./MemorySync";
import { MemoryUpdates } from "./MemoryUpdates";
import type { DecisionEvent, DecisionLog } from "./reviewDecision";
import type { ReviewCheck } from "./reviewCheck";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); vi.useRealTimers(); });

const workspace = "/accounts";
const stamp = { id: "month", version: 3, updated_at: "2026-12-01T14:30:07.000001Z" };
const reviewed_at = "2026-12-01T14:35:00.000003Z";
const check: ReviewCheck = {
  id: "A1", kind: "answer", conversation: "财务", role: "主笔", relation: "cited", agent_id: "author",
  versions: [1], files: [], reason: "月报使用旧日期。", action: "核对本月签收日。",
};
const second: ReviewCheck = { ...check, id: "D1", kind: "delivery", relation: "direct", files: ["report.md"] };
const pointer = { ...stamp, check_id: check.id, reviewed_at };
const first: DecisionEvent = { status: "accepted", note: "已确认", via: "panel", sequence: 1, at: "2026-12-01T14:36:01Z" };
const done: DecisionEvent = { status: "completed", note: "已修订", via: "cli", sequence: 2, at: "2026-12-01T14:37:02Z" };
const log = (...events: DecisionEvent[]): DecisionLog =>
  ({ ...stamp, reviewed_at, check, model: "review", returned_model: "actual", events });
const snapshot = (decisions: DecisionLog[] = []): SyncState => ({
  workspace, day: "2026-12-01", revision: "v1", can_review: true, scheduler_enabled: true, paused: false,
  profiles: [{ id: "p", name: "KEI", model: "review", ready: true, priced: true }],
  profile_id: "p", model: "review", budget_usd: 0.5, spent_usd: 0.02,
  notes: [{ ...stamp, title: "月报日期", enabled: true, after_version: 2, status: "complete",
    result: { at: reviewed_at, model: "review", returned_model: "actual", version: 3, estimated_usd: 0.02,
      reserved: false, checks: [check, second], decisions } }],
});
const panel = (path = workspace) => <MemorySync workspace={path} token="local" busy={false} selectedNote=""
  onHistory={vi.fn()} onReceipts={vi.fn()} />;
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const choice = () => screen.getByRole<HTMLSelectElement>("combobox", { name: "处理方式 · A1" });
const comment = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "处理备注 · A1" });
const select = (value: string) => fireEvent.change(choice(), { target: { value } });
const type = (value: string) => fireEvent.change(comment(), { target: { value } });
const methods = () => vi.mocked(rpc).mock.calls.map(c => c[1]);
async function show(state = snapshot()) {
  vi.mocked(rpc).mockResolvedValueOnce(state);
  const view = render(panel());
  click("自动复核项目记忆");
  fireEvent.click(await screen.findByText(/最近复核 · v3/));
  return view;
}

it("records a decision only after submit and appends a new note without replaying an identical decision", async () => {
  await show();
  click("处理建议 · A1 · 待处理");
  expect(button("保存决定").disabled).toBe(true);
  expect(within(choice()).queryByText("重新打开")).toBeNull();
  expect(button("刷新复核状态").disabled).toBe(false);
  select("accepted");
  type(" 已确认 ");
  for (const name of ["自动复核项目记忆", "刷新复核状态", "版本历史 · 月报日期", "查看回执 · 月报日期",
    "对比 v1 与 v3 · A1", "对比 v1 与 v3 · D1"]) expect(button(name).disabled).toBe(true);
  expect(methods()).toEqual(["projectMemory/sync"]);
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, decision: log(first) });
  click("保存决定");
  await screen.findByText("处理记录已保存。");
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/decideReview", {
    pointer, expected_sequence: 0, status: "accepted", note: first.note,
  }, expect.any(AbortSignal));
  expect(comment().value).toBe("");
  expect(button("处理建议 · A1 · 已采纳")).toBeTruthy();
  expect(button("处理建议 · D1 · 待处理")).toBeTruthy();
  expect(screen.getByText(/待跟进 2/)).toBeTruthy();
  expect(button("保存决定").disabled).toBe(true);
  type("已确认");
  expect(button("保存决定").disabled).toBe(true);
  type("由财务核对");
  const update = { ...done, status: first.status, note: "由财务核对", via: first.via };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, decision: log(first, update) });
  click("保存决定");
  await screen.findByText("由财务核对");
  expect(vi.mocked(rpc).mock.calls[2][2]).toEqual({ pointer, expected_sequence: 1, status: "accepted", note: update.note });
  expect(methods()).toEqual(["projectMemory/sync", "projectMemory/decideReview", "projectMemory/decideReview"]);
});

it("displays panel and CLI history and permits reopening a completed item", async () => {
  await show(snapshot([log(first, done)]));
  expect(screen.getByText(/待跟进 1/)).toBeTruthy();
  click("处理建议 · A1 · 已完成");
  const items = within(screen.getByRole("list", { name: "处理记录 · A1" })).getAllByRole("listitem");
  expect(items[0].textContent).toContain("用户（命令行）");
  expect(items[0].querySelector("time")?.dateTime).toBe(done.at);
  expect(items[1].textContent).toContain("用户（面板）");
  select("reopened");
  const reopen: DecisionEvent = { ...first, sequence: 3, at: "2026-12-01T14:38:00Z", status: "reopened", note: undefined };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, decision: log(first, done, reopen) });
  click("保存决定");
  await screen.findByText("处理记录已保存。");
  expect(vi.mocked(rpc).mock.calls[1][2]).toEqual({ pointer, expected_sequence: 2, status: "reopened" });
  expect(button("处理建议 · A1 · 重新打开")).toBeTruthy();
  expect(screen.getByText(/待跟进 2/)).toBeTruthy();
  fireEvent.click(screen.getByRole("switch", { name: "自动复核 · 月报日期" }));
  expect(screen.getByText(/永久清除这条记忆的复核建议、处理记录和备注.*暂停自动复核可以保留/)).toBeTruthy();
  expect(choice().disabled).toBe(true);
});

it.each([false, true])("follows a CLI completion when retrying a note-only draft (reverted selection %s)", async reverted => {
  await show(snapshot([log(first)]));
  click("处理建议 · A1 · 已采纳");
  type("已在附件中标记");
  if (reverted) {
    select("deferred");
    select("accepted");
  }
  vi.mocked(rpc).mockRejectedValueOnce(new Error("其他人已更新。")).mockResolvedValueOnce(snapshot([log(first, done)]));
  click("保存决定");
  await screen.findByRole("alert");
  expect(vi.mocked(rpc).mock.calls.at(-1)?.[2]).toEqual({
    pointer, expected_sequence: 1, status: "accepted", note: "已在附件中标记",
  });
  click("核对最新记录");
  await screen.findByText("已修订");
  expect(choice().value).toBe("completed");
  expect(comment().value).toBe("已在附件中标记");
  expect(methods()).toEqual(["projectMemory/sync", "projectMemory/decideReview", "projectMemory/sync"]);
  const appended: DecisionEvent = { ...done, sequence: 3, via: "panel", at: "2026-12-01T14:38:00Z", note: "已在附件中标记" };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, decision: log(first, done, appended) });
  click("保存决定");
  await screen.findByText("处理记录已保存。");
  expect(vi.mocked(rpc).mock.calls.at(-1)?.[2]).toEqual({
    pointer, expected_sequence: 2, status: "completed", note: appended.note,
  });
});

it("requires a deliberate retry after another user saves and preserves the selected status and note", async () => {
  await show(snapshot([log(first)]));
  click("处理建议 · A1 · 已采纳");
  select("deferred");
  type("还要核对退款");
  vi.mocked(rpc).mockRejectedValueOnce(new Error("其他人已更新。")).mockResolvedValueOnce(snapshot([log(first, done)]));
  click("保存决定");
  await screen.findByRole("alert");
  click("核对最新记录");
  await screen.findByText("已修订");
  expect(choice().value).toBe("deferred");
  expect(comment().value).toBe("还要核对退款");
  expect(methods()).toEqual(["projectMemory/sync", "projectMemory/decideReview", "projectMemory/sync"]);
  const newEvent: DecisionEvent = { ...first, sequence: 3, at: "2026-12-01T14:38:00Z", status: "deferred", note: "还要核对退款" };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, decision: log(first, done, newEvent) });
  click("保存决定");
  await screen.findByText("处理记录已保存。");
  expect(vi.mocked(rpc).mock.calls.at(-1)?.[2]).toEqual({
    pointer, expected_sequence: 2, status: "deferred", note: "还要核对退款",
  });
});

it("stops polling during a draft and rejects a fresh result from another workspace", async () => {
  const state = snapshot();
  state.notes.push({ ...state.notes[0], id: "queued", title: "队列", status: "pending", result: undefined });
  await show(state);
  vi.useFakeTimers();
  click("处理建议 · A1 · 待处理");
  select("dismissed");
  type("旧统计日仍然适用");
  await act(async () => { await vi.advanceTimersByTimeAsync(20000); });
  expect(methods()).toEqual(["projectMemory/sync"]);
  vi.useRealTimers();
  vi.mocked(rpc).mockRejectedValueOnce(new Error("保存失败"))
    .mockResolvedValueOnce({ ...snapshot([log(first)]), workspace: "/elsewhere" });
  click("保存决定");
  await screen.findByRole("alert");
  click("核对最新记录");
  await screen.findByText(/建议或记忆版本已变化/);
  expect(comment().value).toBe("旧统计日仍然适用");
  expect(screen.queryByText("已确认")).toBeNull();
  click("取消编辑");
  expect(comment().value).toBe("");
  expect(button("刷新复核状态").disabled).toBe(false);
});

it("aborts on project switch, ignores late writes and prevents duplicate submissions", async () => {
  const view = await show();
  click("处理建议 · A1 · 待处理");
  select("accepted");
  type("已确认");
  let finish!: (v: unknown) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const submit = button("保存决定");
  fireEvent.click(submit);
  fireEvent.click(submit);
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(comment().disabled).toBe(true);
  view.rerender(panel("/b"));
  expect(vi.mocked(rpc).mock.calls[1][3]?.aborted).toBe(true);
  await act(async () => { finish({ workspace, decision: log(first) }); });
  expect(screen.queryByText("已确认")).toBeNull();
  expect(screen.queryByText("处理记录已保存。")).toBeNull();
});

it("keeps decision notes out of a different review even when the short check id matches", async () => {
  await show(snapshot([{ ...log(first), reviewed_at: "2026-12-01T14:35:00.000002Z" }]));
  expect((await screen.findByRole("alert")).textContent).toContain("处理记录和建议不匹配");
  expect(screen.queryByText("已确认")).toBeNull();
  expect(screen.queryByRole("button", { name: /处理建议/ })).toBeNull();
});

it("keeps the update center usable while reading and guards drafts from navigation that would discard them", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, notes: [], readers: [], teams: [], warnings: [] })
    .mockResolvedValueOnce(snapshot());
  render(<MemoryUpdates workspace={workspace} token="local" search={{ filter: "all", note: "", query: "" }}
    onSearch={vi.fn()} onHistory={vi.fn()} onBack={vi.fn()} />);
  await waitFor(() => expect(button("自动复核项目记忆").disabled).toBe(false));
  click("自动复核项目记忆");
  fireEvent.click(await screen.findByText(/最近复核 · v3/));
  click("处理建议 · A1 · 待处理");
  expect(button("返回项目记忆").disabled).toBe(false);
  type("处理中");
  expect(button("返回项目记忆").disabled).toBe(true);
  expect(button("刷新更新中心").disabled).toBe(true);
  expect(screen.getByRole<HTMLSelectElement>("combobox", { name: "按项目记忆筛选" }).disabled).toBe(true);
  click("取消编辑");
  expect(button("返回项目记忆").disabled).toBe(false);
  expect(methods()).toEqual(["projectMemory/updates", "projectMemory/sync"]);
});
