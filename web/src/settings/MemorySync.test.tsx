import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemorySync, type SyncState } from "./MemorySync";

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

it("follows pending local work only until completion and never interrupts a draft", async () => {
  vi.useFakeTimers();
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
    click("放弃更改");
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    expect(screen.getByText("已复核")).toBeTruthy();
    await act(async () => { await vi.advanceTimersByTimeAsync(20000); });
    expect(methods()).toEqual(Array(3).fill("projectMemory/sync"));
  } finally {
    vi.useRealTimers();
  }
});
