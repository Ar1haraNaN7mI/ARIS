import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { watchAttentionChanges } from "../projectAttention";
import { MemoryNavigation } from "./MemoryNavigation";
import { MemorySync, type SyncState } from "./MemorySync";
import type { ReviewCheck } from "./reviewCheck";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const at = "2026-12-01T14:30:07Z";
const profile = { id: "kei", name: "工作", model: "review", ready: true, priced: true };
const note = { id: "month", title: "月报口径", version: 3, updated_at: at,
  enabled: false, after_version: null, status: "notify" as const };
const initial: SyncState = { workspace: "/a", revision: "r1", profiles: [profile], notes: [note], can_review: true,
  scheduler_enabled: true, paused: false, model: null, profile_id: null, day: "2026-12-01", budget_usd: null, spent_usd: 0 };
const bound = { profile_id: profile.id, model: profile.model, budget_usd: 0.03 };
const watched: SyncState = { ...initial, ...bound, revision: "r2",
  notes: [{ ...note, enabled: true, after_version: 3, status: "watching" }] };
const onHistory = vi.fn();
const onReceipts = vi.fn();
const panel = (workspace = "/a", selectedNote = "") => <MemorySync token="token" workspace={workspace} busy={false}
  selectedNote={selectedNote} onHistory={onHistory} onReceipts={onReceipts} />;
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const toggle = () => screen.getByRole("switch", { name: "自动复核 · 月报口径" });
const budget = (value: string) => fireEvent.change(screen.getByRole("spinbutton"), { target: { value } });
const choose = () => fireEvent.change(screen.getByRole("combobox"), {
  target: { value: screen.getByRole<HTMLOptionElement>("option", { name: "工作 · review" }).value },
});
const methods = () => vi.mocked(rpc).mock.calls.map(call => call[1]);
async function show(data: SyncState, selected = "") {
  vi.mocked(rpc).mockResolvedValueOnce(data);
  const view = render(panel("/a", selected));
  expect(rpc).not.toHaveBeenCalled();
  click("自动复核项目记忆");
  await screen.findByRole("spinbutton");
  return view;
}

it("starts with reminders and requires opt-in, a bound model and a positive daily limit before saving", async () => {
  await show(initial);
  expect(toggle().getAttribute("aria-checked")).toBe("false");
  fireEvent.click(toggle());
  const save = "保存并启用复核";
  expect(button(save).disabled).toBe(true);
  choose();
  for (const invalid of ["0", "-1", ""]) {
    budget(invalid);
    expect(button(save).disabled).toBe(true);
  }
  budget("0.03");
  expect(methods()).toEqual(["projectMemory/sync"]);
  vi.mocked(rpc).mockResolvedValueOnce(watched);
  click(save);
  await screen.findByText("等待新版");
  expect(rpc).toHaveBeenLastCalledWith("token", "projectMemory/setSync",
    { revision: "r1", ...bound, paused: false, note_ids: [note.id] }, expect.any(AbortSignal));
  expect(button("保存复核设置").disabled).toBe(true);
});

it("refreshes public prices only on request, preserving the draft without dispatching a review", async () => {
  await show({ ...initial, profiles: [{ ...profile, priced: false }] });
  fireEvent.click(toggle());
  budget("0.5");
  expect(screen.getByRole<HTMLOptionElement>("option", { name: /缺公开价/ }).disabled).toBe(true);
  vi.mocked(rpc).mockResolvedValueOnce({}).mockResolvedValueOnce(initial);
  click("刷新 KEI 公开价");
  await screen.findByText("KEI 公开价已刷新。");
  choose();
  expect(button("保存并启用复核").disabled).toBe(false);
  expect(methods()).toEqual(["projectMemory/sync", "kei/routing/prices", "projectMemory/sync"]);
});

it("pauses the persisted selection even with a dirty limit and a missing binding, then permits withdrawal", async () => {
  const unavailable = { ...watched, profiles: [], can_review: false, scheduler_enabled: false };
  await show(unavailable);
  expect(screen.getByText(/后台调度已关闭/)).toBeTruthy();
  budget("2");
  expect(button("保存复核设置").disabled).toBe(true);
  vi.mocked(rpc).mockResolvedValueOnce({ ...unavailable, revision: "r3", paused: true });
  click("暂停自动复核");
  await screen.findByText("已暂停后续复核。");
  expect(rpc).toHaveBeenLastCalledWith("token", "projectMemory/setSync",
    { revision: "r2", ...bound, paused: true, note_ids: [note.id] }, expect.any(AbortSignal));
  expect(screen.getByRole<HTMLInputElement>("spinbutton").value).toBe("2");
  expect(button("保存并恢复复核").disabled).toBe(true);
  fireEvent.click(toggle());
  vi.mocked(rpc).mockResolvedValueOnce(initial);
  click("保存为只提醒");
  await screen.findByText("复核设置已保存。");
  expect(rpc).toHaveBeenLastCalledWith("token", "projectMemory/setSync",
    { revision: "r3", paused: false, model: null, profile_id: null, budget_usd: null, note_ids: [] }, expect.any(AbortSignal));
});

it.each([true, false])("withdraws one of two watches without KEI and preserves the saved pause flag (%s)", async paused => {
  const keep = { ...watched.notes[0], id: "price", title: "价格" };
  const unavailable = { ...watched, profiles: [], can_review: false, paused, notes: [watched.notes[0], keep] };
  await show(unavailable);
  fireEvent.click(toggle());
  expect(button("保存复核设置").disabled).toBe(false);
  budget("1");
  expect(button(paused ? "保存并恢复复核" : "保存复核设置").disabled).toBe(true);
  budget("0.03");
  vi.mocked(rpc).mockResolvedValueOnce({ ...unavailable, revision: "r3", notes: [note, keep] });
  click("保存复核设置");
  await screen.findByText("复核设置已保存。");
  expect(rpc).toHaveBeenLastCalledWith("token", "projectMemory/setSync",
    { revision: "r2", ...bound, paused, note_ids: ["price"] }, expect.any(AbortSignal));
  expect(toggle().getAttribute("aria-checked")).toBe("false");
  expect(screen.getByRole("switch", { name: "自动复核 · 价格" }).getAttribute("aria-checked")).toBe("true");
});

it("keeps the selected note first, distinguishes names, shows usage and routes history and receipts by id", async () => {
  const result = { version: 4, at: "2026-12-01T14:32:00Z", model: "review", returned_model: "actual", report: "更新表 2 的基准。",
    input_tokens: 114, output_tokens: 28, estimated_usd: 0.005, reserved: true };
  await show({ ...watched, spent_usd: 0.005, notes: [
    { ...watched.notes[0], status: "pending" },
    { ...watched.notes[0], id: "other", version: 4, status: "complete", result },
    { ...watched.notes[0], id: "price", title: "价格", status: "blocked", reason: "预算不足" },
  ] }, "other");
  expect(screen.getAllByRole("switch")[0].getAttribute("aria-label")).toBe("自动复核 · 月报口径 · other");
  expect(screen.getByText("待复核")).toBeTruthy();
  expect(screen.getByText("预算不足")).toBeTruthy();
  expect(screen.getByRole<HTMLProgressElement>("progressbar").value).toBe(0.005);
  fireEvent.click(screen.getByText(/最近复核 · v4/));
  expect(screen.getByText("更新表 2 的基准。")).toBeTruthy();
  expect(screen.getByText(/回执 actual · 输入 114 tokens · 输出 28 tokens/)).toBeTruthy();
  expect(screen.getByText(/用量未确认/)).toBeTruthy();
  click("版本历史 · 月报口径 · month");
  expect(onHistory).toHaveBeenCalledWith("month");
  click("版本历史 · 月报口径 · other");
  expect(onHistory).toHaveBeenLastCalledWith("other", { review: { id: "other", version: 4, updated_at: at } });
  click("查看回执 · 月报口径 · other");
  expect(onReceipts).toHaveBeenCalledWith("other");
  expect(button("自动复核项目记忆").getAttribute("aria-expanded")).toBe("false");
  expect(methods()).toEqual(["projectMemory/sync"]);
});

it("prevents an implicit model substitution and requires a fresh selection after another writer updates the project", async () => {
  await show(watched);
  budget("1");
  vi.mocked(rpc).mockResolvedValueOnce({ ...watched, profiles: [{ ...profile, model: "replacement" }] });
  click("刷新复核状态");
  await screen.findByText(/原绑定不可用/);
  expect(button("保存复核设置").disabled).toBe(true);
  vi.mocked(rpc).mockResolvedValueOnce({ ...watched, revision: "r3" });
  click("刷新复核状态");
  await screen.findByRole("alert");
  expect(button("保存复核设置").disabled).toBe(true);
  click("放弃更改");
  expect(screen.getByRole<HTMLInputElement>("spinbutton").value).toBe("0.03");
  expect(methods()).toEqual(Array(3).fill("projectMemory/sync"));
});

it("retires in-flight reads on a project change and rejects a response from the wrong workspace", async () => {
  let finish!: (value: SyncState) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise<SyncState>(resolve => { finish = resolve; }));
  const view = render(panel());
  click("自动复核项目记忆");
  view.rerender(panel("/b"));
  expect(vi.mocked(rpc).mock.calls[0][3]?.aborted).toBe(true);
  await act(async () => { finish(watched); });
  vi.mocked(rpc).mockResolvedValueOnce(watched);
  click("自动复核项目记忆");
  await screen.findByText(/项目已切换/);
  expect(screen.queryByRole("switch")).toBeNull();
});

it("does not report finished work when a pending review is paused", async () => {
  const changed = vi.fn();
  const stop = watchAttentionChanges(changed);
  try {
    await show({ ...watched, notes: [{ ...watched.notes[0], status: "pending" }] });
    vi.mocked(rpc).mockResolvedValueOnce({ ...watched, paused: true, notes: [{ ...watched.notes[0], status: "paused" }] });
    click("暂停自动复核");
    await screen.findByText("已暂停后续复核。");
    expect(changed).not.toHaveBeenCalled();
  } finally { stop(); }
});

it("follows pending local work only until completion and never interrupts a draft", async () => {
  vi.useFakeTimers();
  const changed = vi.fn();
  const stop = watchAttentionChanges(changed);
  try {
    const state = (status: "pending" | "reviewing" | "complete") => ({
      ...watched, notes: [{ ...watched.notes[0], status, version: 4 }],
    });
    vi.mocked(rpc).mockResolvedValueOnce(state("pending")).mockResolvedValueOnce(state("reviewing"))
      .mockResolvedValueOnce(state("complete"));
    render(panel());
    await act(async () => { click("自动复核项目记忆"); });
    expect(screen.getByText("待复核")).toBeTruthy();
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    expect(screen.getByText("复核中")).toBeTruthy();
    budget("1.5");
    await act(async () => { await vi.advanceTimersByTimeAsync(20000); });
    expect(rpc).toHaveBeenCalledTimes(2);
    expect(changed).not.toHaveBeenCalled();
    click("放弃更改");
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    expect(screen.getByText("已复核")).toBeTruthy();
    await act(async () => { await vi.advanceTimersByTimeAsync(20000); });
    expect(methods()).toEqual(Array(3).fill("projectMemory/sync"));
    expect(changed.mock.calls).toEqual([["/a", "activity"]]);
  } finally {
    stop();
    vi.useRealTimers();
  }
});

const stamp = { id: note.id, version: 4, updated_at: at };
const reviewed_at = "2026-12-01T14:35:00Z";
const answerCheck: ReviewCheck = { id: "A1", kind: "answer", role: "分析师", conversation: "报表", agent_id: "analyst",
  relation: "cited", versions: [3], files: [], reason: "仍引用第三版。", action: "核实新口径下的营收。" };
const deliveryCheck: ReviewCheck = { id: "D1", kind: "delivery", role: "主编", conversation: "报表", agent_id: "editor",
  relation: "downstream", versions: [1, 3], files: ["report.md"], reason: "摘要沿用了旧口径。", action: "重算摘要数据。" };
const requestFor = (check_id: string) => ({ ...stamp, reviewed_at, check_id });
const role = { session_id: "worker", agent_id: answerCheck.agent_id };
const answer = { ...role, kind: "team", id: "report", name: "报表", archived: false, assistant_id: "message",
  turn_id: "turn", version: 3, at: "2026-12-01T12:00:00Z", active: false, searched: false, cited: true,
  provided: false, delivery: false };
const resolved = { workspace: "/a", ...requestFor("A1"), check: answerCheck, answer };
const directory = { conversations: [{ id: "report", kind: "team", archived: false }] };
const answerLabel = "回到原回答准备复核 · A1 · 报表 · 分析师";
const deliveryLabel = "查看交付依赖 · D1 · 报表 · 主编";
const open = vi.fn();
const reviewPanel = (path = "/a") => <MemoryNavigation.Provider value={{ open, busy: false }}>
  {panel(path)}</MemoryNavigation.Provider>;
async function review(first = answerCheck, second = deliveryCheck) {
  const completed: SyncState = { ...watched, notes: [{ ...watched.notes[0], ...stamp, status: "complete",
    result: { at: reviewed_at, version: 4, model: "review", summary: "两处需核对。", report: "旧格式备份",
      estimated_usd: 0.01, reserved: false, checks: [first, second] } }] };
  vi.mocked(rpc).mockResolvedValueOnce(completed);
  const view = render(reviewPanel());
  click("自动复核项目记忆");
  fireEvent.click(await screen.findByText(/最近复核 · v4 · 2 条建议/));
  return view;
}

it("keeps the budget draft but retires the last review after a failed manual refresh", async () => {
  await review();
  budget("0.2");
  vi.mocked(rpc).mockRejectedValueOnce(new Error("读取中断")).mockResolvedValueOnce(watched);
  click("刷新复核状态");
  await screen.findByText(/读取中断/);
  expect(screen.queryByText("两处需核对。")).toBeNull();
  expect(screen.queryByRole("button", { name: /查看建议清单/ })).toBeNull();
  click("重试读取");
  const limit = await screen.findByRole<HTMLInputElement>("spinbutton");
  expect(limit.value).toBe("0.2");
  expect(button("保存复核设置").disabled).toBe(false);
  expect(screen.queryByRole("article")).toBeNull();
  expect(methods()).toEqual(Array(3).fill("projectMemory/sync"));
});

it("shows separate KEI checks and passes only the selected pointer to the verified answer", async () => {
  await review();
  expect(screen.getByText("两处需核对。")).toBeTruthy();
  expect(screen.queryByText("旧格式备份")).toBeNull();
  expect(screen.getByText("仍引用第三版。")).toBeTruthy();
  expect(screen.getByText("重算摘要数据。")).toBeTruthy();
  expect(screen.getByText("连带影响 · v1、v3 → v4")).toBeTruthy();
  expect(screen.getByText("report.md")).toBeTruthy();
  budget("0.08");
  expect(button(answerLabel).disabled && button(deliveryLabel).disabled).toBe(true);
  expect(methods()).toEqual(["projectMemory/sync"]);
  click("放弃更改");
  vi.mocked(rpc).mockResolvedValueOnce(resolved).mockResolvedValueOnce(directory);
  click(answerLabel);
  await waitFor(() => expect(open).toHaveBeenCalledWith("token", "/a", {
    kind: "team", id: "report", origin: { agent: "analyst", session: "worker", assistant: "message",
      memoryCheck: { ...stamp, turn_id: "turn", seenVersion: 3, review: { reviewed_at, check_id: "A1" } } },
  }, undefined, expect.any(AbortSignal)));
  expect(vi.mocked(rpc).mock.calls[1][2]).toEqual(requestFor("A1"));
  expect(methods()).toEqual(["projectMemory/sync", "projectMemory/reviewCheck", "projects/history"]);
});

it.each(["chat", "team"])("keeps a %s answer without a named worker in its own session", async kind => {
  const check = { ...answerCheck, role: kind === "team" ? "Admin" : "助手", agent_id: undefined };
  const id = kind === "team" ? "report" : "solo";
  const row = { ...answer, kind, id, session_id: "solo", agent_id: undefined };
  await review(check);
  vi.mocked(rpc).mockResolvedValueOnce({ ...resolved, check, answer: row })
    .mockResolvedValueOnce({ conversations: [{ id, kind, archived: false }] });
  click("回到原回答准备复核 · A1 · 报表 · " + check.role);
  await waitFor(() => expect(open).toHaveBeenCalledWith("token", "/a", {
    kind, id, origin: { session: "solo", agent: undefined, assistant: "message",
      memoryCheck: { ...stamp, turn_id: "turn", seenVersion: 3, review: { reviewed_at, check_id: "A1" } } },
  }, undefined, expect.any(AbortSignal)));
});

it("checks the delivery revision before opening the exact role and its dependencies", async () => {
  await review();
  const editor = { session_id: "author", agent_id: "editor" };
  const lane = { ...editor, name: "主编", files: ["report.md"], status: "affected",
    memories: [{ id: note.id, relation: "downstream", change: "downstream" }] };
  const impact = { workspace: "/a", team_id: "report", revision: "rev4", lanes: [role, editor] };
  const delivery = { team_id: "report", name: "报表", archived: false, revision: "rev4", lanes: [lane], plan: [] };
  const response = { workspace: "/a", ...requestFor("D1"), check: deliveryCheck, delivery };
  vi.mocked(rpc).mockResolvedValueOnce(response).mockResolvedValueOnce(directory)
    .mockResolvedValueOnce({ impact: { ...impact, revision: "newer" } })
    .mockResolvedValueOnce(response).mockResolvedValueOnce(directory).mockResolvedValueOnce({ impact });
  click(deliveryLabel);
  await screen.findByText(/团队交付版本已变化/);
  expect(open).not.toHaveBeenCalled();
  click(deliveryLabel);
  await waitFor(() => expect(open).toHaveBeenCalledWith("token", "/a", {
    kind: "team", id: "report", origin: { agent: "editor", session: "author",
      dependencies: { workspace: "/a", roles: [editor], revision: "rev4" } },
  }, undefined, expect.any(AbortSignal)));
  expect(vi.mocked(rpc).mock.calls[1][2]).toEqual(requestFor("D1"));
  expect(methods()).toEqual(["projectMemory/sync", "projectMemory/reviewCheck", "projects/history", "teams/impact",
    "projectMemory/reviewCheck", "projects/history", "teams/impact"]);
});

it("requires the exact recorded version before opening a directly affected publication", async () => {
  const check = { ...deliveryCheck, relation: "direct", versions: [3] };
  await review(answerCheck, check);
  const lane = { session_id: "author", agent_id: "editor", name: "主编", files: ["report.md"], status: "affected",
    memories: [{ id: note.id, version: 2, relation: "cited", change: "memory_updated" }] };
  const delivery = { team_id: "report", name: "报表", archived: false, revision: "rev4", lanes: [lane], plan: [] };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace: "/a", ...requestFor("D1"), check, delivery });
  click(deliveryLabel);
  await screen.findByRole("alert");
  expect(open).not.toHaveBeenCalled();
  expect(methods()).toEqual(["projectMemory/sync", "projectMemory/reviewCheck"]);
});

it("rejects changed advice, archived sources and unmounted review requests without opening another session", async () => {
  const view = await review();
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce({ ...resolved, check: { ...answerCheck, action: "另一条建议" } })
    .mockResolvedValueOnce(resolved).mockResolvedValueOnce({ conversations: [{ ...directory.conversations[0], archived: true }] })
    .mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  click(answerLabel);
  await screen.findByText(/复核记录已变化/);
  click(answerLabel);
  await screen.findByText(/来源会话已归档/);
  click(answerLabel);
  expect(button(deliveryLabel).disabled).toBe(true);
  expect(button("刷新复核状态").disabled).toBe(true);
  view.rerender(reviewPanel("/b"));
  expect(vi.mocked(rpc).mock.calls.at(-1)?.[3]?.aborted).toBe(true);
  await act(async () => { finish(resolved); });
  expect(open).not.toHaveBeenCalled();
  expect(methods().at(-1)).toBe("projectMemory/reviewCheck");
});
