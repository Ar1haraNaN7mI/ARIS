import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { ReviewFixes } from "./ReviewFixes";
import { loadFixes, sendFixes, type FixPreview, type ReviewFix } from "./reviewFixModel";

vi.mock("./api", () => ({ rpc: vi.fn(), errorText: (e: Error) => e.message }));
const call = vi.mocked(rpc);
const props = { token: "local", workspace: "/alpha", teamId: "team", reviewId: "prior", disabled: false };
const scope = { workspace: props.workspace, team_id: props.teamId, review_id: props.reviewId };
const first: ReviewFix = {
  id: "a", kind: "revision", agent_id: "editor", agent_name: "主笔", session_id: "writer",
  profile_id: "profile-a", model: "gpt", title: "第 2 条修订缺少引文", detail: "请补上第 2 条对应的原文。",
  status: "open", reason: null, request_id: null, batch_id: null, turn_id: null,
};
const other: ReviewFix = {
  ...first, id: "b", kind: "figure", agent_id: "analyst", agent_name: "研究员", session_id: "research",
  profile_id: "profile-b", model: "gemini", title: "表格金额不同", detail: "逐项核对预算表。",
};
const followup: ReviewFix = {
  ...first, id: "c", kind: "discussion", title: "交稿日期待回复", detail: "请向研究员确认交稿日期。",
};
const done: ReviewFix = {
  ...first, id: "prior", status: "delivered", title: "旧稿引文", detail: "补充出处。",
  model: "older-model", batch_id: "prior-batch", request_id: "q1", turn_id: "delivered-1",
};
const recheck = {
  state: "resolved", reason: "改动中找到了对应引文。", path: "资料/原表.md", line: 7, quote: "本季度收入 38 万元。",
  turn_id: done.turn_id, request_id: done.request_id, batch_id: done.batch_id,
};
const preview: FixPreview = {
  ...scope, preview_id: "preview", blocked: null,
  items: [first, other, followup, done, { ...other, id: "d", status: "blocked", title: "归档数据", reason: "档案已停用" }],
};
const reply = { ...scope, preview_id: "preview", batch_id: "batch", items: ["b", "a"] };
const open = () => fireEvent.click(screen.getByText("请原作者跟进"));
const button = (name: string) => screen.getByRole("button", { name }) as HTMLButtonElement;
const box = (name: string) => screen.getByRole("checkbox", { name }) as HTMLInputElement;
afterEach(() => { cleanup(); vi.useRealTimers(); call.mockReset(); });

it("loads on expansion, groups authors by model and dispatches the checked subset once", async () => {
  call.mockResolvedValueOnce(preview).mockResolvedValueOnce(reply);
  render(<ReviewFixes {...props} />);
  expect(call).not.toHaveBeenCalled();
  open();
  await screen.findByText("旧稿引文");
  expect(call).toHaveBeenCalledWith("local", "teams/reviewFixes", scope, expect.any(AbortSignal));
  const writer = screen.getAllByRole("region", { name: "主笔" });
  expect(writer).toHaveLength(2);
  expect(within(writer[0]).getByText("gpt")).toBeTruthy();
  expect(within(writer[0]).getByText(followup.detail)).toBeTruthy();
  expect(within(writer[1]).getByText("older-model")).toBeTruthy();
  expect(screen.getByText("档案已停用")).toBeTruthy();
  expect(screen.getAllByRole("checkbox")).toHaveLength(3);
  expect(button("确认派发").disabled).toBe(true);
  fireEvent.click(button("全选可派项"));
  expect(screen.getByText(/调用 2 位原作者的模型，处理选中的 3 项/)).toBeTruthy();
  fireEvent.click(button("清空选择"));
  fireEvent.click(box(other.title));
  fireEvent.click(box(first.title));
  expect(box(followup.title).checked).toBe(false);
  expect(screen.getByText(/仅派给勾选的角色/)).toBeTruthy();
  expect(call).toHaveBeenCalledTimes(1);
  const submit = button("确认派发");
  fireEvent.click(submit);
  fireEvent.click(submit);
  expect(await screen.findByText(/已向 2 位原作者派发 2 项/)).toBeTruthy();
  expect(call).toHaveBeenCalledTimes(2);
  expect(call).toHaveBeenLastCalledWith("local", "teams/applyReviewFixes", {
    ...scope, preview_id: "preview", items: ["a", "b"],
  }, expect.any(AbortSignal));
  expect(screen.getByText("协商 · 本次未选")).toBeTruthy();
  expect(screen.queryByRole("checkbox")).toBeNull();
});

it("lets a read-only historical review follow progress and open a complete original receipt", async () => {
  const onReceipt = vi.fn();
  call.mockResolvedValueOnce({ ...preview, blocked: "团队正在执行", preview_id: null,
    items: [first, { ...other, status: "running" }, { ...followup, status: "waiting" }] })
    .mockResolvedValueOnce({ ...preview, preview_id: null, items: [done, { ...done, id: "old-b", title: "同批核对" },
      { ...other, status: "delivered", turn_id: "incomplete" }, { ...followup, status: "interrupted" }] });
  render(<ReviewFixes {...props} disabled onReceipt={onReceipt} label="本轮修订进度" />);
  fireEvent.click(screen.getByText("本轮修订进度"));
  await screen.findByText("团队正在执行");
  expect(screen.getByText("数字差异 · 处理中")).toBeTruthy();
  expect(screen.getByText("协商 · 等待中")).toBeTruthy();
  expect(box(first.title).disabled).toBe(true);
  fireEvent.click(button("刷新进度"));
  await screen.findByText("协商 · 执行中断");
  expect(screen.queryByText("确认派发")).toBeNull();
  expect(screen.getByText("同批核对")).toBeTruthy();
  fireEvent.click(button("查看回执"));
  expect(onReceipt.mock.calls).toEqual([["editor", "writer", "delivered-1"]]);
  expect(call.mock.calls.map(([, method]) => method)).toEqual(["teams/reviewFixes", "teams/reviewFixes"]);
});

it("forgets a timed-out dispatch and requires a fresh read, selection and confirmation", async () => {
  let resolve!: (result: unknown) => void;
  call.mockResolvedValueOnce(preview).mockImplementationOnce(() => new Promise(r => { resolve = r; }))
    .mockResolvedValueOnce(preview);
  render(<ReviewFixes {...props} />);
  open();
  await screen.findByText(first.title);
  vi.useFakeTimers();
  fireEvent.click(box(first.title));
  fireEvent.click(button("确认派发"));
  await act(() => vi.advanceTimersByTimeAsync(60_001));
  expect(call.mock.calls[1][3]?.aborted).toBe(true);
  expect(screen.getByRole("alert").textContent).toContain("超时");
  expect(screen.queryByText("确认派发")).toBeNull();
  expect(call).toHaveBeenCalledTimes(2);
  vi.useRealTimers();
  fireEvent.click(button("刷新进度"));
  await screen.findByText(first.title);
  await act(async () => resolve({ ...reply, items: ["a"] }));
  expect(box(first.title).checked).toBe(false);
  expect(button("确认派发").disabled).toBe(true);
  expect(call.mock.calls.filter(([, method]) => method === "teams/applyReviewFixes")).toHaveLength(1);
});

it("drops a delayed read on project and review switches even when the transport ignores cancellation", async () => {
  let finish!: (data: unknown) => void;
  call.mockImplementationOnce(() => new Promise(r => { finish = r; }))
    .mockResolvedValueOnce({ ...preview, workspace: "/beta", review_id: "next", items: [other] });
  const view = render(<ReviewFixes {...props} />);
  open();
  await waitFor(() => expect(call).toHaveBeenCalledTimes(1));
  view.rerender(<ReviewFixes {...props} workspace="/beta" reviewId="next" />);
  expect(call.mock.calls[0][3]?.aborted).toBe(true);
  open();
  await screen.findByText(other.title);
  await act(async () => finish(preview));
  expect(screen.queryByText(first.title)).toBeNull();
  expect(box(other.title).checked).toBe(false);
});

it("rejects mismatched projects, authors, stale previews and incorrect batch membership", async () => {
  const signal = new AbortController().signal;
  const wrongScope = [{ workspace: "/beta" }, { team_id: "other" }, { review_id: "later" }];
  for (const bad of [
    ...wrongScope, { items: [first, first] }, { items: [first, { ...other, session_id: first.session_id }] },
    { items: [done, { ...done, id: "different", turn_id: "swapped" }] },
    { items: [first, { ...followup, session_id: "someone-else" }] }, { items: [{ ...other, kind: "__proto__" }] },
    { items: [{ ...first, request_id: "sent" }] }, { items: [{ ...other, status: "unknown" }] },
  ]) {
    call.mockResolvedValueOnce({ ...preview, ...bad });
    await expect(loadFixes("local", scope, signal)).rejects.toThrow(/不一致/);
  }
  for (const wrong of [
    ...wrongScope, { preview_id: "changed" }, { batch_id: "" }, { items: ["a"] },
    { items: ["a", "a"] }, { items: ["a", "c"] }, { items: ["a", "b", "c"] },
  ]) {
    call.mockResolvedValueOnce({ ...reply, ...wrong });
    await expect(sendFixes("local", scope, preview, new Set(["a", "b"]), signal)).rejects.toThrow(/不一致/);
  }
  call.mockClear();
  for (const ids of [[], ["prior"], ["d"], ["a", "unknown"]])
    await expect(sendFixes("local", scope, preview, new Set(ids), signal)).rejects.toThrow();
  expect(call).not.toHaveBeenCalled();
});

it("counts only verified checks, keeps original work and opens the shared receipt once", async () => {
  const onReceipt = vi.fn();
  call.mockResolvedValueOnce({ ...preview, preview_id: null, items: [
    { ...done, recheck: { ...recheck, side: "before" } },
    { ...done, id: "item2", title: "核对价格", recheck: {
      ...recheck, state: "partial", reason: "还有一处价格差异。", quote: null, line: 20, path: null, side: "after",
    } },
    { ...done, id: "item3", title: "答复协商", recheck: {
      ...recheck, state: "pending", reason: "仍缺交稿日期。", quote: null, line: null, path: null,
    } },
    { ...done, id: "item4", title: "历史项目", recheck: null },
  ] });
  render(<ReviewFixes {...props} onReceipt={onReceipt} />);
  open();
  const summary = within(await screen.findByLabelText("交回复查"));
  for (const label of ["已复查 3/4 项", "已解决 1 项", "部分解决 1 项", "仍待处理 1 项"])
    expect(summary.getByText(label)).toBeTruthy();
  expect(summary.getByText(/原始来源/)).toBeTruthy();
  expect(screen.getByText(done.title)).toBeTruthy();
  expect(screen.getAllByText("修订 · 已交回")).toHaveLength(4);
  for (const text of [recheck.reason, "原稿 · 资料/原表.md · 第 7 行", recheck.quote, "交付稿 · 正文 · 第 20 行", "仍缺交稿日期。"])
    expect(screen.getByText(text)).toBeTruthy();
  fireEvent.click(button("查看回执"));
  expect(onReceipt.mock.calls).toEqual([[done.agent_id, done.session_id, done.turn_id]]);
});

it("drops malformed and unrelated rechecks without discarding the original delivery", async () => {
  const raw = [
    undefined, null, {}, [], "bad",
    ...[{ turn_id: "wrong" }, { request_id: "wrong" }, { batch_id: "wrong" }, { state: "__proto__" },
      { reason: " " }, { path: {} }, { line: 0 }, { line: 1.2 }, { line: "7" }, { quote: [] }, { side: "bad" },
      { quote: undefined }, { path: undefined }, { line: undefined }].map(change => ({ ...recheck, ...change })),
  ];
  const items = raw.map((value, i) => ({ ...done, id: `malformed-${i}`, recheck: value }));
  call.mockResolvedValueOnce({ ...preview, items: [
    ...items,
    { ...done, id: "missing", request_id: null, recheck: { ...recheck, request_id: null } },
    { ...done, id: "waiting", request_id: "q2", status: "running", recheck: { ...recheck, request_id: "q2" } },
    { ...first, recheck },
  ] });
  const current = await loadFixes("local", scope, new AbortController().signal);
  expect(current.items.filter(item => item.status === "delivered")).toHaveLength(raw.length + 1);
  expect(current.items.some(row => row.recheck)).toBe(false);
});

it("refreshes only expanded reviews, supersedes a stale read and keeps unchanged selections", async () => {
  let finish!: (result: unknown) => void;
  call.mockResolvedValueOnce(preview).mockImplementationOnce(() => new Promise(r => { finish = r; }))
    .mockResolvedValueOnce({ ...preview, preview_id: "next", items: [first, { ...other, model: "new-model" }, { ...done, recheck }] });
  const panel = (key: string) => <ReviewFixes {...props} refreshKey={key} />;
  const view = render(panel("queued"));
  view.rerender(panel("ready"));
  expect(call).not.toHaveBeenCalled();
  open();
  await screen.findByText(first.title);
  fireEvent.click(box(first.title));
  fireEvent.click(box(other.title));
  view.rerender(panel("running"));
  expect(call).toHaveBeenCalledTimes(2);
  view.rerender(panel("complete"));
  await screen.findByText(recheck.reason);
  expect(call.mock.calls[1][3]?.aborted).toBe(true);
  await act(async () => finish(preview));
  expect(box(first.title).checked).toBe(true);
  expect(box(other.title).checked).toBe(false);
  expect(screen.getByText("new-model")).toBeTruthy();
  expect(screen.getByText("资料/原表.md · 第 7 行")).toBeTruthy();
  view.rerender(panel("complete"));
  expect(call.mock.calls.map(([, method]) => method)).toEqual(Array(3).fill("teams/reviewFixes"));
});

it("coalesces refreshes behind one in-flight dispatch without cancelling or resubmitting it", async () => {
  let finish!: (result: unknown) => void;
  call.mockResolvedValueOnce(preview).mockImplementationOnce(() => new Promise(r => { finish = r; }))
    .mockResolvedValueOnce({ ...preview, items: [{ ...done, recheck }, other] });
  const view = render(<ReviewFixes {...props} refreshKey="before" />);
  open();
  await screen.findByText(first.title);
  fireEvent.click(box(first.title));
  fireEvent.click(button("确认派发"));
  view.rerender(<ReviewFixes {...props} refreshKey="running" />);
  view.rerender(<ReviewFixes {...props} refreshKey="complete" />);
  expect(call).toHaveBeenCalledTimes(2);
  expect(call.mock.calls[1][3]?.aborted).toBe(false);
  await act(async () => finish({ ...reply, items: ["a"] }));
  await screen.findByText(recheck.reason);
  expect(button("确认派发").disabled).toBe(true);
  expect(call.mock.calls.map(([, method]) => method)).toEqual([
    "teams/reviewFixes", "teams/applyReviewFixes", "teams/reviewFixes",
  ]);
});

it("opens the provided update plan only after delivery and without a second fetch", async () => {
  const plan = { revision: "e".repeat(64), additional: 0,
    lanes: [{ agent_id: "summary", session_id: "final", name: "汇总人", final_assembly: true }] };
  const onFollowups = vi.fn();
  call.mockResolvedValueOnce({ ...preview, items: [first], followups: plan })
    .mockResolvedValueOnce({ ...preview, items: [done], followups: plan });
  render(<ReviewFixes {...props} onFollowups={onFollowups} />);
  open();
  await screen.findByText(first.title);
  expect(screen.queryByText("查看更新计划")).toBeNull();
  fireEvent.click(button("刷新进度"));
  await screen.findByText(done.title);
  expect(onFollowups).not.toHaveBeenCalled();
  fireEvent.click(button("查看更新计划"));
  expect(onFollowups).toHaveBeenCalledWith(plan);
  expect(call.mock.calls.map(([, method]) => method)).toEqual(["teams/reviewFixes", "teams/reviewFixes"]);
});

it("keeps independently verified work available when a legacy figure cannot be attributed", async () => {
  call.mockResolvedValueOnce({ ...preview, skipped_figures: 2, items: [followup] })
    .mockResolvedValueOnce({ ...preview, skipped_figures: 1, items: [], preview_id: null });
  render(<ReviewFixes {...props} />);
  open();
  await screen.findByText(/有 2 项旧数字差异/);
  fireEvent.click(box(followup.title));
  expect(button("确认派发").disabled).toBe(false);
  fireEvent.click(button("刷新进度"));
  await screen.findByText(/有 1 项旧数字差异/);
  expect(screen.queryByText(/没有需要原作者跟进/)).toBeNull();
  expect(screen.queryByText("确认派发")).toBeNull();
});
