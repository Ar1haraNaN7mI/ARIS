import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import type { SessionEvent } from "../types";
import { MemoryTurnReceipts } from "./MemoryTurnReceipts";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });
const props = {
  token: "local", workspace: "/reports", memoryId: "weekly", sessionId: "analyst",
  turnId: "round", assistantId: "answer", disabled: false,
};
const at = "2026-12-25T14:15:16.400Z";
const receipt = (id: string, turn_id = props.turnId): SessionEvent => ({
  id, at, type: "model_receipt", turn_id, receipt: {
    stage: "worker", call_id: id, attempt: 1, route: "primary", status: "success",
    elapsed_ms: 80, kei_gateway: true, kei_request_id: id, assigned_model: "gpt-original",
    usage: { model: "gpt-reply", requested_model: "gpt-original", reported_model: "gpt-reply",
      protocol: "responses", request_id: id },
  },
});
const answer: SessionEvent = { id: props.assistantId, at, type: "assistant_message", text: "已出报告。" };
const trace: SessionEvent = { id: "trace", at, type: "memory_trace", assistant_id: answer.id, turn_id: props.turnId,
  references: [{ id: props.memoryId, updated_at: at, provided: true, searched: false, cited: false }] };
const session = { id: props.sessionId, cwd: props.workspace, events: [
  receipt("different", "previous"), { id: props.turnId, type: "turn_start", at }, receipt("KEI7"),
  receipt("KEI7"), answer, trace, receipt("KEI8"),
] };
const click = () => fireEvent.click(screen.getByRole("button", { name: "本轮模型回执" }));

it("shows only the consulted source metadata for a verified revision and clears it on version changes", async () => {
  const target = { kind: "team" as const, id: "pilot" };
  const source = { source_id: "ab".repeat(32), owner_id: "analyst-2", kind: "web", observed_at: at,
    url: "https://example.org/trials", tool: "web_fetch" };
  const data = { ...session, events: [
    { type: "turn_start", id: props.turnId, at }, receipt("KEI7"),
    { type: "tool_call", id: "c1", call_id: "found", name: "agent_tunnel", at,
      arguments: { action: "read_source", source_id: source.source_id } },
    { type: "tool_result", id: "r1", call_id: "found", name: "agent_tunnel", ok: true, at,
      content: JSON.stringify({ type: "aris.source", source, content: { text: "FULL_PAGE", url: source.url, status: 200 } }) },
    { type: "tool_call", id: "ask", call_id: "review", name: "agent_tunnel", at,
      arguments: { action: "review_source", source_id: source.source_id, text: "请核对统计口径。" } },
    { type: "tool_result", id: "asked", call_id: "review", name: "agent_tunnel", ok: true, at,
      content: JSON.stringify({ type: "aris.cross_review", source_id: source.source_id, duplicate: false, blocking: false,
        tunnel_id: "room", message_id: "q", tunnel: { id: "room", messages: [{id: "q", kind: "question"}] } }) },
    { type: "tool_call", id: "c2", call_id: "save", name: "project_memory_save", at,
      arguments: { title: "激活口径", content: "分母为登记人数。" } },
    { type: "tool_result", id: "r2", call_id: "save", name: "project_memory_save", ok: true, at,
      content: JSON.stringify({ id: props.memoryId, saved: true, updated_at: at }) },
  ] };
  for (let i = 0; i < 2; i++) vi.mocked(rpc).mockResolvedValueOnce({ conversations: [target] }).mockResolvedValueOnce({ session: data });
  const onSource = vi.fn();
  const timeline = (updatedAt: string) => <MemoryTurnReceipts {...props} assistantId={undefined} updatedAt={updatedAt} writing={{ target }} onSource={onSource} />;
  const view = render(timeline(at));
  const open = () => fireEvent.click(screen.getByRole("button", { name: "写入当轮模型回执" }));
  open();
  fireEvent.click(await screen.findByText("写入前查阅的协作资料 · 1 份"));
  expect(screen.getByText("来源角色 · analyst-2")).toBeTruthy();
  expect(screen.getByText(/example.org\/trials/)).toBeTruthy();
  expect(view.container.textContent).not.toContain("FULL_PAGE");
  fireEvent.click(screen.getByRole("button", {name:"查看审阅问答"}));
  expect(onSource).toHaveBeenCalledWith({ ...target, origin: { session: props.sessionId, tunnel: "room", message: "q",
    review: { turn: props.turnId, source } } });
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual(["projects/history", "sessions/get"]);
  view.rerender(timeline("2026-12-25T14:15:16.401Z"));
  open();
  await screen.findByText("KEI7");
  expect(screen.queryByText(/写入前查阅/)).toBeNull();
});

it("opens local usage for the exact writing turn only after the source and session checks", async () => {
  const target = { kind: "chat" as const, id: props.sessionId };
  const totals = { turns: 1, calls: 2, attempts: 2, input_tokens: 2500, output_tokens: 100, cache_read_tokens: 20,
    incomplete: false, priced_attempts: 0, low_usd: null, high_usd: null, billing: "off", matched_attempts: 0, billed_usd: null };
  const usage = { workspace: props.workspace, team_id: null, session_id: props.sessionId, turn_id: props.turnId,
    with_billing: false, totals, lanes: [], prices_at: null, price_refresh_failed: false };
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [target] }).mockResolvedValueOnce({ session })
    .mockResolvedValueOnce({ ...usage, turn_id: "previous" }).mockResolvedValueOnce(usage);
  render(<MemoryTurnReceipts {...props} assistantId={undefined} writing={{ target }} />);
  expect(screen.queryByRole("button", { name: "本轮用量" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "写入当轮模型回执" }));
  const detail = await screen.findByRole("button", { name: "本轮用量" });
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(detail);
  await screen.findByText(/用量与当前项目或会话不一致/);
  fireEvent.click(screen.getByRole("button", { name: "重新读取" }));
  await screen.findByText(/输入 2,500 · 输出 100/);
  expect(screen.getByText(/单次记忆写入的成本未单独统计/)).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith(props.token, "usage/conversation", {
    workspace: props.workspace, session_id: props.sessionId, turn_id: props.turnId,
  }, expect.any(AbortSignal));
});

it("checks chat ownership and archive state before every write receipt read", async () => {
  const target = { kind: "chat" as const, id: props.sessionId };
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [{ ...target, kind: "team" }] })
    .mockResolvedValueOnce({ conversations: [{ ...target, archived: true }] })
    .mockResolvedValueOnce({ conversations: [target] }).mockResolvedValueOnce({ session: { ...session, archived: true } })
    .mockResolvedValueOnce({ conversations: [target] }).mockResolvedValueOnce({ session });
  render(<MemoryTurnReceipts {...props} assistantId={undefined} writing={{ target }} />);
  fireEvent.click(screen.getByRole("button", { name: "写入当轮模型回执" }));
  await screen.findByText(/当前项目中找不到来源会话/);
  const refresh = () => fireEvent.click(screen.getByLabelText("刷新本轮回执"));
  refresh();
  await screen.findByText(/来源会话已归档/);
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual(["projects/history", "projects/history"]);
  refresh();
  await screen.findByText(/来源会话已归档/);
  expect(screen.queryByText("KEI7")).toBeNull();
  refresh();
  expect(await screen.findByText("KEI7")).toBeTruthy();
  expect(screen.getByText(/开工指派模型/).textContent).toContain("未记录");
  expect(rpc).toHaveBeenCalledTimes(6);
});

it("opens the save call with its failed primary, then allows inspection of the rest of the turn", async () => {
  const target = { kind: "chat" as const, id: props.sessionId };
  const first = receipt("KEI-P"), fallback = receipt("KEI-F"), final = receipt("KEI-END");
  for (const e of [first, fallback, final]) e.receipt!.stage = "chat";
  first.receipt!.status = "timeout";
  fallback.receipt!.call_id = first.receipt!.call_id;
  fallback.receipt!.attempt = 2;
  fallback.receipt!.route = "fallback";
  fallback.receipt!.usage.requested_model = "requested-fallback";
  fallback.receipt!.usage.reported_model = "returned-alias";
  const step = (type: string, id: string) => ({ at, id, type, turn_id: props.turnId });
  const data = { ...session, events: [
    { id: props.turnId, type: "turn_start", at }, step("step_start", "s1"), first, fallback,
    { type: "assistant_message", id: "step-answer", at, text: "" },
    { type: "tool_call", id: "c", call_id: "save", name: "project_memory_save", at },
    { type: "tool_result", id: "r", call_id: "save", name: "project_memory_save", ok: true, at,
      content: JSON.stringify({ id: props.memoryId, saved: true, updated_at: at }) },
    step("step_end", "s1"), step("step_start", "s2"), final, answer, step("step_end", "s2"),
    { id: props.turnId, type: "turn_end", at },
  ] };
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [target] }).mockResolvedValueOnce({ session: data });
  render(<MemoryTurnReceipts {...props} assistantId={undefined} updatedAt={at}
    writing={{ target, model: "gpt-original" }} />);
  fireEvent.click(screen.getByRole("button", { name: "写入当轮模型回执" }));
  const row = await screen.findByRole("group", { name: "写入此版的模型请求" });
  expect(row.textContent).toContain("请求 requested-fallback");
  expect(row.textContent).toContain("回执 returned-alias");
  expect(row.textContent).toContain("切换备用");
  const filter = await screen.findByRole<HTMLSelectElement>("combobox", { name: "筛选模型回执" });
  expect(filter.selectedOptions[0].textContent).toEqual("写入此版的请求及重试");
  expect(screen.getByText(/整轮共 3 次请求/)).toBeTruthy();
  const ids = () => screen.getAllByRole<HTMLAnchorElement>("link", { name: "查看 KEI 日志" })
    .map(a => new URL(a.href).searchParams.get("requestId"));
  expect(ids()).toEqual(["KEI-P", "KEI-F"]);
  expect(screen.queryByText("KEI-END")).toBeNull();
  fireEvent.change(filter, { target: { value: "all" } });
  expect(ids()).toEqual(["KEI-P", "KEI-F", "KEI-END"]);
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("loads only the chosen session on demand, linking all attempts in the exact turn to KEI logs", async () => {
  vi.mocked(rpc).mockResolvedValue({ session });
  render(<MemoryTurnReceipts {...props} />);
  expect(rpc).not.toHaveBeenCalled();
  click();
  expect(await screen.findByText(/整轮共 2 次请求 · 累计 160 ms/)).toBeTruthy();
  expect(await screen.findByText(/2 次模型名有差异/)).toBeTruthy();
  const links = await screen.findAllByRole<HTMLAnchorElement>("link", { name: "查看 KEI 日志" });
  expect(links.map(a => new URL(a.href).searchParams.get("requestId"))).toEqual(["KEI7", "KEI8"]);
  expect(screen.queryByText("different")).toBeNull();
  expect(screen.queryByText(answer.text!)).toBeNull();
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "sessions/get", { id: "analyst" }, expect.any(AbortSignal));
  click();
  expect(screen.queryByText("KEI7")).toBeNull();
});

it.each([
  { ...session, id: "other" },
  { ...session, cwd: "/another" },
  { ...session, events: [receipt("KEI7"), answer, { ...trace, turn_id: "past" }] },
  { ...session, events: [receipt("KEI7"), answer, { ...trace, assistant_id: "other" }] },
  { ...session, events: [receipt("KEI7"), answer, { ...trace, references: [{ ...trace.references![0], id: "other" }] }] },
  { ...session, events: [receipt("KEI7"), { id: "past", type: "turn_start", at }, answer, trace] },
  { ...session, events: [receipt("KEI7")] },
])("rejects mismatched project, session, turn, trace or answer %#", async invalid => {
  vi.mocked(rpc).mockResolvedValue({ session: invalid });
  render(<MemoryTurnReceipts {...props} />);
  click();
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByText("KEI7")).toBeNull();
});

it("refreshes active or detached records without an answer anchor or a surviving turn start", async () => {
  vi.mocked(rpc).mockRejectedValueOnce(new Error("读取失败"))
    .mockResolvedValueOnce({ session: { ...session, events: [receipt("older", "older")] } })
    .mockResolvedValueOnce({ session: { ...session, events: [receipt("KEI9")] } });
  render(<MemoryTurnReceipts {...props} assistantId={undefined} />);
  click();
  expect(await screen.findByText("读取失败")).toBeTruthy();
  fireEvent.click(screen.getByLabelText("刷新本轮回执"));
  expect(await screen.findByText("这轮会话暂无可查的模型回执。")).toBeTruthy();
  fireEvent.click(screen.getByLabelText("刷新本轮回执"));
  expect(await screen.findByText("KEI9")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("aborts reads when collapsed or moved to another project, even if the old result arrives later", async () => {
  const pending: ((value: unknown) => void)[] = [];
  vi.mocked(rpc).mockImplementation(() => new Promise(resolve => pending.push(resolve)));
  const view = render(<MemoryTurnReceipts {...props} disabled />);
  click();
  expect(rpc).not.toHaveBeenCalled();
  view.rerender(<MemoryTurnReceipts {...props} />);
  click();
  click();
  expect(vi.mocked(rpc).mock.calls[0][3]?.aborted).toBe(true);
  click();
  view.rerender(<MemoryTurnReceipts {...props} workspace="/next" />);
  expect(vi.mocked(rpc).mock.calls[1][3]?.aborted).toBe(true);
  click();
  await act(async () => pending[2]({ session: { ...session, cwd: "/next", events: [receipt("KEI10"), answer, trace] } }));
  await act(async () => { pending[0]({ session }); pending[1]({ session }); });
  expect(await screen.findByText("KEI10")).toBeTruthy();
  expect(screen.queryByText("KEI7")).toBeNull();
});
