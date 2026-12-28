import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import type { Summary } from "./ConversationBreakdown";
import type { ConversationReport } from "./ConversationUsage";
import { EditionUsage } from "./EditionUsage";
import { GroupedTurnUsage } from "./GroupedTurnUsage";
import { checkedUsage, combinedUsage, editionTurns } from "./editionUsageModel";
import type { ResultThread } from "./resultThreadModel";

vi.mock("./api", async load => ({ ...await load<typeof import("./api")>(), rpc: vi.fn() }));
const mock = vi.mocked(rpc);
const token = "test";
const workspace = "/project";
const at = "2026-12-01T10:20:00Z";
const publisher = { team_id: "t", agent_id: "a", team_name: "研究", agent_name: "编审", session_id: "author" };
function thread(id: string): ResultThread {
  const reader = { ...publisher, team_id: "t" + id, team_name: "运营" + id, session_id: id };
  return { id, side: "publisher", binding: { publisher, reader, result_id: "t.1", reader_turn: "same", published_turn: "publish" },
    messages: [
      { from: "reader", kind: "question", id: "ask" + id, turn_id: "same", text: "外部提问", at, scientific_workflow: true },
      { from: "publisher", kind: "reply", id: "reply" + id, reply_to: "ask" + id, turn_id: "same", text: "答复", at, scientific_workflow: true },
    ] };
}
const props = { workspace, token, threads: [thread("one"), thread("two")], incomplete: false };
function report({ session_id, turn_id, with_billing }: Record<string, unknown> = {}, patch: Partial<Summary> = {}): ConversationReport {
  const totals: Summary = { turns: 1, calls: 1, attempts: 2, input_tokens: 100, output_tokens: 30, cache_read_tokens: 10,
    incomplete: false, priced_attempts: 2, low_usd: .15, high_usd: .15, billing: with_billing ? "matched" : "off",
    matched_attempts: with_billing ? 2 : 0, billed_usd: with_billing ? .12 : null, ...patch };
  return { session_id: String(session_id), turn_id: String(turn_id), workspace, team_id: null,
    with_billing: !!with_billing, prices_at: at, price_refresh_failed: false, totals,
    lanes: [{ stage: session_id === "author" ? "worker" : "chat", session_id: String(session_id),
      agent_id: null, name: "会话", models: [session_id === "author" ? "codex" : "gemini"], totals: { ...totals } }] };
}
const toggle = () => fireEvent.click(screen.getByRole("button", { name: "本稿协商用量" }));
const panel = () => within(screen.getByRole("region", { name: "本稿协商用量明细" }));
const check = () => fireEvent.click(panel().getByRole("button", { name: /^用 KEI Key/ }));
afterEach(() => { cleanup(); mock.mockReset(); vi.useRealTimers(); });

it("opens locally on demand, shares an author turn across threads and keeps equal reader turn IDs separate", async () => {
  mock.mockImplementation(async (_, __, p) => report(p));
  const first = thread("one");
  first.messages.push({ ...first.messages[1], id: "done", kind: "close", turn_id: "publish", reply_to: "replyone" });
  render(<StrictMode><EditionUsage {...props} threads={[first, thread("two")]} /></StrictMode>);
  expect(mock).not.toHaveBeenCalled();
  toggle();
  await panel().findByText("完整回执 3/3 轮");
  expect(mock.mock.calls.map(([key, method, params]) => [key, method, params])).toEqual(["one", "author", "two"].map(session_id =>
    [token, "usage/conversation", { workspace, session_id, turn_id: "same" }]));
  panel().getByText("3 轮 · 3 次调用 · 6 次请求 · 3 次重试");
  panel().getByText("Token · 输入 300 · 输出 90 · 缓存读取 30");
  panel().getByText("请求模型 · gemini、codex");
  const author = panel().getByText("作者 · 研究 · 编审 · 答复 × 2").closest("details")!;
  fireEvent.click(author.querySelector("summary")!);
  within(author).getByText("请求模型 · codex");
  within(author).getByText("会话 author · 轮次 same");
  expect(panel().queryByText(/KEI 额度折算/)).toBeNull();
  check();
  await panel().findByText("KEI 额度折算 $0.36");
  expect(mock.mock.calls.slice(3).map(call => call[2])).toEqual(["one", "author", "two"].map(session_id =>
    ({ workspace, session_id, turn_id: "same", with_billing: true })));
  expect(panel().queryByRole("button", { name: /^用 KEI Key/ })).toBeNull();
});

it("re-reads only missing receipts, does not authenticate them on local retry, and suppresses partial charges", async () => {
  mock.mockImplementation(async (_, __, p) => {
    const value = report(p);
    if (p?.session_id === "two") {
      value.lanes[0].session_id = "foreign";
      value.lanes[0].models = ["foreign-model"];
    }
    return value;
  });
  render(<EditionUsage {...props} />);
  toggle();
  await panel().findByText("完整回执 2/3 轮");
  expect(panel().queryByText(/foreign-model/)).toBeNull();
  check();
  await panel().findByText("费用未完整核对");
  expect(mock).toHaveBeenCalledTimes(5);
  expect(panel().queryByText("KEI 额度折算 $0.24")).toBeNull();
  mock.mockImplementation(async (_, __, p) => report(p));
  fireEvent.click(panel().getByRole("button", { name: /重读缺失回执/ }));
  await panel().findByText("完整回执 3/3 轮");
  expect(mock.mock.calls.slice(5).map(call => call[2])).toEqual([{ workspace, session_id: "two", turn_id: "same" }]);
  check();
  await panel().findByText("KEI 额度折算 $0.36");
  expect(mock).toHaveBeenCalledTimes(7);
  expect(mock.mock.calls[6][2]).toEqual({ workspace, session_id: "two", turn_id: "same", with_billing: true });
});

it("preserves local receipts on billing errors and only retries unverified turns", async () => {
  mock.mockImplementation(async (_, __, p) => {
    if (p?.with_billing && p.session_id === "one") throw new Error("private detail");
    if (p?.with_billing && p.session_id === "two") return report(p, { billing: "partial", matched_attempts: 1, billed_usd: null });
    return report(p);
  });
  render(<EditionUsage {...props} />);
  toggle();
  await panel().findByText("完整回执 3/3 轮");
  check();
  await panel().findByText("已匹配 3/6 次请求");
  expect(panel().queryByText(/private detail/)).toBeNull();
  panel().getByText("Token · 输入 300 · 输出 90 · 缓存读取 30");
  mock.mockImplementation(async (_, __, p) => report(p));
  check();
  await panel().findByText("KEI 额度折算 $0.36");
  expect(mock.mock.calls.slice(6).map(call => call[2]?.session_id)).toEqual(["one", "two"]);
});

it("caps local reads and billing independently and cancels the queue on close, change of project or edition, and unmount", async () => {
  const threads = ["a", "b", "c", "d", "e"].map(thread);
  const blocked = () => new Promise<never>(() => {});
  mock.mockImplementation(blocked);
  const { rerender, unmount } = render(<EditionUsage {...props} threads={threads} />);
  toggle();
  expect(mock).toHaveBeenCalledTimes(3);
  toggle();
  expect(mock.mock.calls.every(call => call[3]?.aborted)).toBe(true);
  mock.mockReset().mockImplementation(async (_, __, p) => report(p));
  toggle();
  await panel().findByText("完整回执 6/6 轮");
  mock.mockReset().mockImplementation(blocked);
  check();
  expect(mock).toHaveBeenCalledTimes(2);
  rerender(<EditionUsage {...props} threads={threads} workspace="/other" />);
  expect(mock.mock.calls.every(call => call[3]?.aborted)).toBe(true);
  expect(screen.queryByRole("region")).toBeNull();
  toggle();
  rerender(<EditionUsage {...props} workspace="/other" threads={threads.map(t =>
    ({ ...t, binding: { ...t.binding, result_id: "t.2" } }))} />);
  expect(mock).toHaveBeenCalledTimes(5);
  expect(mock.mock.calls.every(call => call[3]?.aborted)).toBe(true);
  toggle();
  unmount();
  expect(mock).toHaveBeenCalledTimes(8);
  expect(mock.mock.calls.every(call => call[3]?.aborted)).toBe(true);
});

it("ignores a late billing result after reopening, even when the transport ignores cancellation", async () => {
  const release: (() => void)[] = [];
  mock.mockImplementation(async (_, __, p) => {
    if (p?.with_billing) await new Promise<void>(resolve => release.push(resolve));
    return report(p);
  });
  render(<EditionUsage {...props} />);
  toggle();
  await panel().findByText("完整回执 3/3 轮");
  check();
  expect(release).toHaveLength(2);
  toggle();
  toggle();
  await panel().findByText("完整回执 3/3 轮");
  await act(async () => { release.forEach(finish => finish()); });
  expect(mock).toHaveBeenCalledTimes(8);
  expect(panel().queryByText(/KEI 额度折算/)).toBeNull();
  panel().getByRole("button", { name: "用 KEI Key 核对费用（3 轮）" });
});

it("allows retry after a per-turn timeout without replaying successful calls", async () => {
  vi.useFakeTimers();
  mock.mockImplementation(async (_, __, p, signal) => p?.session_id === "one"
    ? new Promise((_, reject) => signal?.addEventListener("abort", () => reject(new Error()), { once: true })) : report(p));
  render(<EditionUsage {...props} />);
  toggle();
  await act(async () => vi.advanceTimersByTimeAsync(30_000));
  panel().getByText("本轮读取超时。");
  mock.mockImplementation(async (_, __, p) => report(p));
  await act(async () => { fireEvent.click(panel().getByRole("button", { name: /重读缺失回执/ })); });
  panel().getByText("完整回执 3/3 轮");
  expect(mock).toHaveBeenCalledTimes(4);
});

it("rejects ambiguous owners, invalid turn receipts and inconsistent lane totals, and propagates unknown tokens", () => {
  const other = thread("two");
  other.binding.reader.session_id = "one";
  expect(editionTurns([thread("one"), other])).toBeUndefined();
  const turn = editionTurns(props.threads)![0];
  const value = report({ ...turn, with_billing: true }, { input_tokens: null });
  const reading = checkedUsage(value, workspace, turn, true)!;
  expect(checkedUsage(value, "/other", turn, true)).toBeUndefined();
  expect(checkedUsage(value, workspace, turn, false)).toBeUndefined();
  expect(checkedUsage({ ...value, turn_id: "foreign" }, workspace, turn, true)).toBeUndefined();
  expect(checkedUsage(report({ ...turn, with_billing: true }, { attempts: 0 }), workspace, turn, true)).toBeUndefined();
  expect(checkedUsage({ ...value, lanes: [] }, workspace, turn, true)).toBeUndefined();
  expect(checkedUsage({ ...value, totals: { ...value.totals, output_tokens: 999 } }, workspace, turn, true)).toBeUndefined();
  expect(combinedUsage([reading], true)?.totals).toMatchObject({ input_tokens: null, billed_usd: null, incomplete: true });
  expect(combinedUsage([reading], false)?.totals).toMatchObject({ input_tokens: null, billed_usd: .12, incomplete: false });
});

const turns = ["one", "one", "two"].map((session_id, index) => ({
  session_id, turn_id: "turn-" + index, key: "read-" + index, messages: 1,
  who: "研究 · 编审", actions: new Set(["第 " + (index + 1) + " 稿"]),
}));
const shared = { workspace, token, turns, incomplete: false, label: "方案用量", description: "每轮计算一次。", groupBySpeaker: true };

it("groups identical names by session and keeps a mixed-model turn under one combination without querying again", async () => {
  mock.mockImplementation(async (_, __, p) => {
    const data = report(p);
    if (p?.session_id === "one") data.lanes[0].models = p.turn_id === "turn-0" ? ["codex", "gemini"] : ["gemini", "codex"];
    return data;
  });
  render(<GroupedTurnUsage {...shared} />);
  expect(mock).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: shared.label }));
  const ui = within(screen.getByRole("region", { name: "方案用量明细" }));
  await ui.findByText("完整回执 3/3 轮");
  ui.getByText(shared.description);
  fireEvent.click(ui.getByText("按会话"));
  ui.getByText("会话 one · 2 轮 · 4 次请求");
  ui.getByText("会话 two · 1 轮 · 2 次请求");
  fireEvent.click(ui.getByText("按请求模型"));
  const group = ui.getByText("codex + gemini").closest("details")!;
  fireEvent.click(group.querySelector("summary")!);
  within(group).getByText("2 轮 · 2 次调用 · 4 次请求 · 2 次重试");
  expect(within(group).queryByText("会话 two · 轮次 turn-2")).toBeNull();
  ui.getByText("3 轮 · 3 次调用 · 6 次请求 · 3 次重试");
  expect(mock).toHaveBeenCalledTimes(3);
  fireEvent.click(ui.getByRole("button", { name: /^用 KEI Key/ }));
  await ui.findByText("KEI 额度折算 $0.36");
  within(group).getByText("KEI 额度折算 $0.24");
  fireEvent.click(ui.getByText("逐轮"));
  expect(ui.queryByText("codex + gemini")).toBeNull();
  expect(mock).toHaveBeenCalledTimes(6);
});

it.each([
  { calls: 2 }, { attempts: 3, matched_attempts: 3 }, { input_tokens: 101 }, { cache_read_tokens: null },
  { output_tokens: 31 }, { models: ["another-model"] },
])("quarantines an altered receipt on billing and requires a new local read before retrying #%#", async patch => {
  mock.mockImplementation(async (_, __, p) => {
    if (!p?.with_billing || p.session_id !== "one") return report(p);
    const data = report(p, "models" in patch ? {} : patch);
    if ("models" in patch) data.lanes[0].models = patch.models!;
    return data;
  });
  render(<EditionUsage {...props} />);
  toggle();
  await panel().findByText("完整回执 3/3 轮");
  check();
  await panel().findByText("完整回执 2/3 轮");
  panel().getByText(/核对时部分轮次的回执有变化/);
  expect(panel().queryByText("KEI 额度折算 $0.36")).toBeNull();
  expect(panel().queryByText(/another-model/)).toBeNull();
  expect(panel().queryByRole("button", { name: /^用 KEI Key/ })).toBeNull();
  mock.mockImplementation(async (_, __, p) => report(p));
  fireEvent.click(panel().getByRole("button", { name: /重读缺失回执/ }));
  await panel().findByText("完整回执 3/3 轮");
  expect(mock.mock.calls[6][2]).toEqual({ workspace, session_id: "one", turn_id: "same" });
  check();
  await panel().findByText("KEI 额度折算 $0.36");
  expect(mock).toHaveBeenCalledTimes(8);
});

it("resets and cancels for changes to speaker, role actions, count, scope, credentials or disabled state", () => {
  mock.mockImplementation(() => new Promise<never>(() => {}));
  const { rerender } = render(<GroupedTurnUsage {...shared} />);
  for (const next of [
    { ...shared, turns: turns.map(t => ({ ...t, who: "新名称" })) },
    { ...shared, turns: turns.map(t => ({ ...t, who: "新名称", actions: new Set(["审阅"]) })) },
    { ...shared, turns: turns.map(t => ({ ...t, who: "新名称", actions: new Set(["审阅"]), messages: 2 })) },
    shared, { ...shared, token: "next" }, { ...shared, token: "next", incomplete: true },
    { ...shared, token: "next", incomplete: true, disabled: true },
  ]) {
    fireEvent.click(screen.getByRole("button", { name: shared.label }));
    const signal = mock.mock.calls.at(-1)![3]!;
    expect(signal.aborted).toBe(false);
    rerender(<GroupedTurnUsage {...next} />);
    expect(signal.aborted).toBe(true);
    expect(screen.queryByRole("region")).toBeNull();
  }
});

it("never dispatches duplicate or unsafe turn locators", () => {
  const { rerender } = render(<GroupedTurnUsage {...shared} turns={[...turns, { ...turns[0], key: "different" }]} />);
  screen.getByText(/轮次编号无效或重复/);
  rerender(<GroupedTurnUsage {...shared} turns={[{ ...turns[0], turn_id: "../elsewhere" }]} />);
  screen.getByText(/轮次编号无效或重复/);
  expect(screen.queryByRole("button")).toBeNull();
  expect(mock).not.toHaveBeenCalled();
});
