import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { ConversationUsage, type ConversationReport } from "./ConversationUsage";
import { chatReceipt, meter, readingText, roleMeter, teamMeter } from "./liveUsage";
import type { Team, TeamAgent } from "./teamTypes";
import type { Envelope, SessionEvent, SessionResult } from "./types";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const scope = { workspace: "/reports", token: "local" };
const at = "2026-12-17T13:01:20Z";
const id = "chat-session";
const stamp: Envelope = {
  event_id: "ev", event_type: "model.usage", occurred_at: at, turn_id: "turn", sequence: 10,
  payload: { session_id: id, workspace: scope.workspace, stage: "chat",
    transport: { call_id: "main", attempt: 1, route: "primary", status: "success", elapsed_ms: 8 },
    usage: { protocol: "responses", model: "test", input_tokens: 900, output_tokens: 310, cache_read_tokens: 200 } },
};
const first = chatReceipt(stamp, scope.workspace)!;
const retry = { ...first, id: "retry", receipt: { ...first.receipt!, attempt: 2 } };
const text = { id: "answer", at, type: "assistant_message", text: "Hello" };
const totals: ConversationReport["totals"] = {
  turns: 1, calls: 1, attempts: 1, input_tokens: 900, output_tokens: 310, cache_read_tokens: 200,
  incomplete: false, priced_attempts: 0, low_usd: null, high_usd: null, matched_attempts: 0, billed_usd: null, billing: "off",
};
const report: ConversationReport = {
  workspace: scope.workspace, team_id: null, session_id: id, turn_id: null, with_billing: false,
  prices_at: null, price_refresh_failed: false, totals,
  lanes: [{ session_id: id, name: "研发", agent_id: null, stage: "chat", models: ["test"], totals }],
};
const paid = { ...report, with_billing: true, totals: { ...totals, matched_attempts: 1, billing: "matched", billed_usd: 0.17 } };
const local = "会话用量", billing = "用 KEI Key 核对费用", prices = "刷新 KEI 公开价";
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const base = { workspace: scope.workspace, session_id: id };
function chat(events: SessionEvent[] = [first], workspace = scope.workspace, session_id = id) {
  return <ConversationUsage {...scope} workspace={workspace} target={{ session_id }} reading={meter(events)} />;
}

it("deduplicates event replays and attempts across live and durable snapshots, and excludes background or foreign receipts", () => {
  const { payload } = stamp;
  expect(chatReceipt({ ...stamp, payload: { ...payload, workspace: "/foreign" } }, scope.workspace)).toBeUndefined();
  expect(chatReceipt({ ...stamp, payload: { ...payload, stage: "review" } }, scope.workspace)).toBeUndefined();
  expect(chatReceipt({ ...stamp, event_type: "model.attempt",
    payload: { ...payload, workspace: "\\\\?\\C:\\reports" } }, "C:\\reports")).toEqual(first);
  const sample = meter([first, first, text, { ...first, id: "another-id" }, retry]);
  expect(sample).toMatchObject({ attempts: 2, tokens: 2420 });
  expect(sample.revision).toBe(meter([retry, first]).revision);
  expect(meter([retry])).toMatchObject({ attempts: 1, tokens: null });
  const unknown = { ...retry, receipt: { ...retry.receipt, usage: { ...retry.receipt.usage, input_tokens: null } } };
  expect(readingText(meter([first, unknown]))).toBe("2 次请求 · Token 记录不全");
});

it("shows a local badge without loading, reads only when expanded and never repeats network actions for new receipts", async () => {
  const quote = { ...report, prices_at: at, price_refresh_failed: true,
    totals: { ...totals, priced_attempts: 1, low_usd: 0.1, high_usd: 0.2 } };
  const next = { ...report, totals: { ...totals, attempts: 2 } };
  vi.mocked(rpc).mockResolvedValueOnce(report).mockResolvedValueOnce(quote).mockResolvedValueOnce(paid).mockResolvedValueOnce(next);
  const page = render(chat());
  expect(screen.getByText("1 次请求 · 1.2K Token")).toBeTruthy();
  expect(rpc).not.toHaveBeenCalled();
  click(local);
  await screen.findByText(/输入 900 · 输出 310 · 缓存读取 200/);
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "usage/conversation", base, expect.any(AbortSignal));
  click(prices);
  await screen.findByText("公开参考价 $0.10 – $0.20");
  expect(screen.getByRole("alert").textContent).toContain("仍使用有效缓存");
  click(billing);
  await screen.findByText("KEI 额度折算 $0.17");
  expect(screen.queryByRole("button", { name: billing })).toBeNull();
  page.rerender(chat([text, first, { ...first, id: "same-attempt" }]));
  expect(rpc).toHaveBeenCalledTimes(3);
  page.rerender(chat([first, text, retry]));
  await screen.findByText(/2 次请求 · 1 次重试/);
  expect(screen.queryByText(/折算 \$0.17/)).toBeNull();
  expect(vi.mocked(rpc).mock.calls.map(([, , params]) => params)).toEqual([
    base, { ...base, refresh_prices: true }, { ...base, with_billing: true }, base,
  ]);
  click(local);
  page.rerender(chat([first, text, retry, { ...first, id: "late", turn_id: "two" }]));
  expect(rpc).toHaveBeenCalledTimes(4);
});

it("reloads a follow-up on dispatch and close without waiting for another receipt or replaying a price refresh", async () => {
  const agent: TeamAgent = { id: "w", name: "主笔", status: "running", session_id: "s", profile_id: "p",
    role: "writer", prompt: "", files: [], depends_on: [] };
  const team: Team = { id: "team", name: "简讯", status: "running", goal: "修订", created_at: at,
    agents: [agent], files: [], handoffs: [], events: [], checkpoints: [] };
  const plan = { id: "p", admin_session: "a", admin_turn: "dispatch",
    roles: [{ agent_id: "w", session_id: "s", selected: true, turns: ["edit"] },
      { agent_id: "source", session_id: "source-s", selected: false, turns: [] }] };
  const view = (data: Team, events: SessionEvent[]) => {
    const w: SessionResult = { task_id: null, state: null, session: { id: "s", name: null, cwd: scope.workspace, events } };
    return <ConversationUsage {...scope} target={{ team_id: team.id }} reading={teamMeter(data, { w }, scope.workspace)} />;
  };
  const localReport = { ...report, team_id: team.id, session_id: null };
  vi.mocked(rpc).mockResolvedValue(localReport);
  const page = render(view(team, [first]));
  click("团队用量");
  fireEvent.click(await screen.findByRole("button", { name: prices }));
  await act(async () => {});
  const planned = { ...team, followups: [plan] };
  page.rerender(view(planned, [first]));
  await screen.findByText("最近续办派工 1/2");
  page.rerender(view(planned, [first, text]));
  expect(rpc).toHaveBeenCalledTimes(3);
  page.rerender(view(planned, [first, text, { type: "turn_end", id: "edit", at }]));
  await act(async () => {});
  const body = { workspace: scope.workspace, team_id: team.id };
  expect(vi.mocked(rpc).mock.calls.map(call => call[2])).toEqual([
    body, { ...body, refresh_prices: true }, body, body,
  ]);
});

it("summarizes distinct team sessions, including an admin who is also listed as a role, and opens per-role usage locally", async () => {
  const admin: Team["admin"] = { session_id: "a", profile_id: "p", model_id: "test", family: "gpt", phase: "delegated", response: "已派工" };
  const user: TeamAgent = { id: "w", name: "研究", status: "completed", session_id: "s", profile_id: "p",
    role: "research", prompt: "", files: [], depends_on: [] };
  const team: Team = { id: "team", name: "项目", admin, created_at: at, status: "completed", goal: "goal",
    agents: [{ ...user, id: "admin", session_id: "a" }, user], files: [], handoffs: [], events: [], checkpoints: [] };
  const session = (id: string): SessionResult => ({ task_id: null, state: null, session: {
    id, name: null, cwd: scope.workspace, events: [first],
  } });
  const sessions = { admin: session("a"), w: session("s") };
  const reading = teamMeter(team, sessions, scope.workspace);
  expect(reading).toMatchObject({ attempts: 2, tokens: 2420 });
  expect(roleMeter(sessions.w, "other", scope.workspace).attempts).toBe(0);
  expect(roleMeter(sessions.admin, "a", "/other").attempts).toBe(0);
  const result = { ...report, team_id: team.id, session_id: null,
    totals: { ...totals, attempts: 2, calls: 2, turns: 2 },
    lanes: [{ ...report.lanes[0], name: "ARIS", agent_id: "admin", session_id: "a", stage: "admin" },
      { ...report.lanes[0], name: "研究", agent_id: "w", session_id: "s", stage: "worker" }] };
  vi.mocked(rpc).mockResolvedValueOnce(result);
  render(<ConversationUsage {...scope} target={{ team_id: team.id }} reading={reading} selected="s" />);
  click("团队用量");
  await screen.findByText("ARIS · 管理员");
  fireEvent.click(screen.getByText("研究"));
  expect(screen.getByText("研究").closest("details")?.open).toBe(true);
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "usage/conversation",
    { workspace: scope.workspace, team_id: team.id }, expect.any(AbortSignal));
});

it("never claims prices or billed costs for incomplete attribution", async () => {
  const broken = { ...totals, incomplete: true, input_tokens: null, attempts: 2, matched_attempts: 1,
    billing: "partial", billed_usd: 0.5, priced_attempts: 1, low_usd: 0.1, high_usd: 0.4 };
  vi.mocked(rpc).mockResolvedValueOnce(report).mockResolvedValueOnce({ ...paid, totals: broken });
  render(chat());
  click(local);
  await screen.findByRole("button", { name: billing });
  click(billing);
  await screen.findByText("费用未完整核对");
  expect(screen.getByText("已匹配 1/2 次请求")).toBeTruthy();
  expect(screen.getByText(/输入 未记录/)).toBeTruthy();
  expect(screen.queryByText(/\$/)).toBeNull();
});

it.each(["session", "workspace", "receipt", "collapse"])("aborts an older billing reply on %s change", async change => {
  let resolve!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(report).mockReturnValueOnce(new Promise(done => { resolve = done; }))
    .mockResolvedValueOnce(report);
  const page = render(chat());
  click(local);
  await screen.findByRole("button", { name: billing });
  click(billing);
  const signal = vi.mocked(rpc).mock.calls[1][3];
  if (change === "collapse") click(local);
  else if (change === "workspace") page.rerender(chat([first], "/other"));
  else if (change === "session") page.rerender(chat([first], scope.workspace, "other"));
  else page.rerender(chat([first, retry]));
  expect(signal?.aborted).toBe(true);
  await act(async () => resolve(paid));
  expect(screen.queryByText(/折算 \$/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(change === "receipt" ? 3 : 2);
});

it.each([{ workspace: "/other" }, { session_id: "other" }, { turn_id: "unknown" }, { with_billing: true }])(
  "rejects a mismatched scope %# and allows a local retry", async mismatch => {
    vi.mocked(rpc).mockResolvedValueOnce({ ...report, ...mismatch }).mockResolvedValueOnce(report);
    render(chat());
    click(local);
    await screen.findByRole("alert");
    expect(screen.queryByRole("button", { name: billing })).toBeNull();
    click("重新读取");
    await screen.findByRole("button", { name: billing });
  });
