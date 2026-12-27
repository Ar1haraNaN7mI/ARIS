import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { SessionTimeline, sessionTimeline } from "./AgentTranscript";
import { Transcript } from "./chat/ChatTranscript";
import { ModelReceipts } from "./ModelReceipts";
import { ProcessChat } from "./ProcessChat";
import { TeamTimeline } from "./TeamConversation";
import { ADMIN_VIEW } from "./teamConversationModel";
import { receiptGroups, receiptSummary } from "./receiptSummary";
import { mergeSession } from "./sessionCache";
import type { Team } from "./teamTypes";
import type { ModelReceipt, SessionEvent, SessionResult } from "./types";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const at = "2026-11-19T00:00:00Z";
const event = (id: string, type: string, args: Partial<SessionEvent> = {}): SessionEvent =>
  ({ id, type, at, ...args });
function attempt(id: string, changes: Partial<ModelReceipt> = {}, turn_id = "t") {
  return event(id, "model_receipt", {
    turn_id, receipt: {
      stage: "chat", assigned_model: "gpt-a", call_id: "call", attempt: 1, status: "success",
      route: "primary", elapsed_ms: 250, http_status: 200,
      usage: { model: "gpt-a", protocol: "responses", requested_model: "gpt-a", reported_model: "gpt-a" },
      ...changes,
    },
  });
}
const first = attempt("reject", {
  status: "failed", http_status: 404,
  usage: { model: "effective-name", protocol: "responses", requested_model: "gpt-a", request_id: "first" },
});
const retry = attempt("retry", {
  route: "protocol_retry", attempt: 2, elapsed_ms: 849,
  usage: { model: "reply", protocol: "chat_completions", requested_model: "gpt-a", reported_model: "gpt-b",
    input_tokens: 1056, cache_read_tokens: 0, cache_write_tokens: null, output_tokens: 15,
    request_id: "second", gateway_request_id: "gw", upstream_request_id: "up", response_id: "res" },
});
const fallback = attempt("fallback", {
  route: "fallback", call_id: "other-call", elapsed_ms: 0,
  usage: { model: "x", protocol: "responses", requested_model: "gpt-c", reported_model: "gpt-d" },
});
const session = (id: string, events: SessionEvent[]): SessionResult => ({
  session: { id, events, name: null }, task_id: null, state: null,
});
const begin = event("t", "turn_start", { model_id: "assigned-at-turn" });
const question = event("q", "user_message", { text: "请核对" });
const answer = event("a", "assistant_message", { text: "核对完成" });
const end = event("t", "turn_end");

it("keeps one receipt per physical request in log order, including compacted and interrupted turns", () => {
  const next = attempt("interrupted", { status: "timeout" }, "other");
  const groups = receiptGroups([
    first, retry, { ...retry }, fallback, { ...first, id: "no-turn", turn_id: undefined },
    next, event("invalid", "model_receipt"), event("tool", "tool_call", { receipt: first.receipt }),
  ]);
  expect([...groups.keys()]).toEqual(["t", "other"]);
  expect(groups.get("t")![0]).toBe(first);
  expect(groups.get("t")![1]).toBe(retry);
  expect(receiptSummary(groups.get("t")!)).toEqual({
    total: 3, elapsedMs: 1099, mismatched: 2, unknown: 1, failed: 1, truncated: 0, cancelled: 0, fallbacks: 1, skipped: 0,
  });
  expect(receiptSummary([next, attempt("cancelled", { status: "cancelled" }), attempt("truncated", { status: "truncated" })]))
    .toMatchObject({ total: 3, failed: 1, cancelled: 1, truncated: 1 });
  expect(sessionTimeline([first, begin, next, end]).filter(item => item.kind === "receipts")).toHaveLength(2);
});

it("explains cooldown skips from the recorded time without creating phantom requests or missing-attempt warnings", async () => {
  const switched = attempt("next", {
    route: "fallback", usage: { model: "current", requested_model: "current", protocol: "responses" },
    skipped_routes: [
      { model: "assigned", reason: "rate_limit", state: "cooldown", failures: 2, http_status: 429, retry_after_secs: 47, last_failure_at_ms: 1 },
      { model: "other", reason: "connection", state: "probing", failures: 1, retry_after_secs: 0, last_failure_at_ms: 2 },
    ],
  });
  expect(receiptSummary([switched])).toMatchObject({ total: 1, failed: 0, fallbacks: 1, elapsedMs: 250, skipped: 2 });
  render(<ModelReceipts events={[switched]} expanded />);
  expect(screen.getByText("跳过 2 条线路")).toBeTruthy();
  await screen.findByText("提前跳过 · assigned");
  expect(screen.getByText("HTTP 429 · 请求限流 · 冷却剩余 47 秒")).toBeTruthy();
  expect(screen.getByText("连接失败 · 正在验证恢复情况")).toBeTruthy();
  expect(screen.getByText("切换备用 · assigned → current")).toBeTruthy();
  expect(screen.queryByText("上次尝试未记录")).toBeNull();
  expect(screen.getAllByRole("listitem")).toHaveLength(1);
});

it("attributes each switch to the preceding attempt in the same call and keeps the reason when filtering", async () => {
  const limited = attempt("limited", { status: "failed", http_status: 429 });
  const other = attempt("other", { call_id: "other", status: "failed", http_status: 500 });
  const timeout = attempt("slow", { route: "fallback", attempt: 2, status: "timeout", http_status: null,
    usage: { model: "b", protocol: "responses", requested_model: "b" } });
  const success = attempt("reply", { route: "fallback", attempt: 3,
    usage: { model: "c", protocol: "chat_completions", requested_model: "c", reported_model: "c" } });
  const gap = attempt("missing", { route: "fallback", attempt: 5 });
  render(<ModelReceipts events={[limited, other, timeout, success, gap]} expanded />);
  expect(screen.getByText("3 次切换备用")).toBeTruthy();
  fireEvent.change(await screen.findByLabelText("筛选模型回执"), { target: { value: "fallback" } });
  expect(screen.getByText("3 / 5")).toBeTruthy();
  expect(screen.getByText("切换备用 · gpt-a → b")).toBeTruthy();
  expect(screen.getByText("HTTP 429 · 请求限流")).toBeTruthy();
  expect(screen.getByText("切换备用 · b → c")).toBeTruthy();
  expect(screen.getByText("请求超时")).toBeTruthy();
  expect(screen.getByText("上次尝试未记录")).toBeTruthy();
  expect(screen.queryByText(/HTTP 500/)).toBeNull();
});

it.each([[503, "HTTP 503 · 服务异常"], [408, "HTTP 408 · 请求超时"], [null, "首包前连接失败"]] as const)(
  "shows the preceding failure for HTTP %s", async (code, label) => {
    render(<ModelReceipts events={[attempt("prev", { status: "failed", http_status: code }),
      attempt("next", { route: "fallback", attempt: 2 })]} expanded />);
    expect(await screen.findByText(label)).toBeTruthy();
  });

it("does not infer a gateway model from an effective name or a changed profile", async () => {
  render(<ModelReceipts events={[first]} expanded />);
  expect(await screen.findByText("未回传")).toBeTruthy();
  expect(screen.queryByText("effective-name")).toBeNull();
  expect(screen.queryByText(/有差异/)).toBeNull();
  expect(screen.getByText("失败 · HTTP 404")).toBeTruthy();
  expect(screen.getByText("1 次未回传模型名")).toBeTruthy();
});

it("uses the official KEI log filter for an explicit OneAPI ID without sending messages or other IDs", async () => {
  const id = "202612270815KEIid";
  const official = attempt("primary", {
    kei_gateway: true, kei_request_id: id, elapsed_ms: 1688,
    usage: { ...retry.receipt!.usage, request_id: id },
  });
  const view = render(<ModelReceipts events={[official]} expanded />);
  const link = await screen.findByRole<HTMLAnchorElement>("link", { name: "查看 KEI 日志" });
  const url = new URL(link.href);
  expect(url.origin + url.pathname).toBe("https://kei-code.com/usage-logs/common");
  expect(Object.fromEntries(url.searchParams)).toEqual({
    requestId: id,
    startTime: String(Date.parse(at) - 600_000 - 1688),
    endTime: String(Date.parse(at) + 600_000),
  });
  expect(link.referrerPolicy || link.getAttribute("referrerpolicy")).toBe("no-referrer");
  expect(link.target).toBe("_blank");
  for (const patch of [
    { kei_gateway: false }, { kei_request_id: undefined }, { kei_request_id: "wrong" },
    { kei_request_id: "https://other.invalid", usage: { ...official.receipt!.usage, request_id: "https://other.invalid" } },
  ]) {
    view.rerender(<ModelReceipts events={[attempt("test", { ...official.receipt, ...patch })]} expanded />);
    expect(screen.queryByRole("link", { name: "查看 KEI 日志" })).toBeNull();
  }
});

it("shows per-request protocol, routing, exact durations and missing counters. Filtering preserves original call numbers", async () => {
  render(<ModelReceipts events={[first, retry, fallback]} />);
  const button = screen.getByRole("button", { name: /模型回执/ });
  expect(button.textContent).toContain("3 次请求 · 累计 1.099 s");
  expect(button.textContent).toContain("2 次模型名有差异");
  expect(screen.queryByText("second")).toBeNull();
  fireEvent.click(button);
  expect(await screen.findByText("切换协议重试")).toBeTruthy();
  expect(screen.getByText("备用线路")).toBeTruthy();
  expect(screen.getByText("缓存读取 0")).toBeTruthy();
  expect(screen.getAllByText("缓存写入 未回传")).toHaveLength(3);
  expect(screen.getByText("0 ms")).toBeTruthy();
  expect(screen.getByText("Chat Completions")).toBeTruthy();
  expect(screen.getByText("与指派不同")).toBeTruthy();
  expect(screen.getAllByText("与请求不同")).toHaveLength(2);
  fireEvent.change(screen.getByLabelText("筛选模型回执"), { target: { value: "mismatch" } });
  expect(screen.queryByText("first")).toBeNull();
  expect(screen.getByText("调用 1 · 第 2 次尝试")).toBeTruthy();
  expect(screen.getByText("调用 2 · 第 1 次尝试")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("筛选模型回执"), { target: { value: "unknown" } });
  expect(screen.getByText("first")).toBeTruthy();
  expect(screen.queryByText("second")).toBeNull();
});

it("copies the selected request ID only and offers manual copying on failure", async () => {
  const writeText = vi.fn().mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error("denied"));
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  render(<ModelReceipts events={[retry]} expanded />);
  fireEvent.click(await screen.findByRole("button", { name: "复制网关编号" }));
  expect(await screen.findByText("已复制")).toBeTruthy();
  expect(writeText).toHaveBeenNthCalledWith(1, "gw");
  fireEvent.click(screen.getByRole("button", { name: "复制上游请求编号" }));
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(writeText).toHaveBeenNthCalledWith(2, "up");
  expect(screen.getByText("up")).toBeTruthy();
});

it("keeps an open receipt disclosure across session deltas, tool calls and an automatic continuation", async () => {
  const previous = session("ordinary", [begin, question, first]);
  const view = render(<Transcript events={previous.session.events} running />);
  const toggle = screen.getByRole("button", { name: /模型回执/ });
  fireEvent.click(toggle);
  await screen.findByText("first");
  const added = [retry, event("c", "tool_call", { call_id: "same", name: "read_file" }),
    event("r", "tool_result", { call_id: "same", ok: true }), fallback, answer, end,
    event("t2", "turn_start"), attempt("more", { status: "cancelled" }, "t2")];
  const merged = mergeSession(previous, { ...session("ordinary", added), sync: {
    reset: false, cursor: "new", event_count: added.length + previous.session.events.length,
  } });
  view.rerender(<Transcript events={merged.session.events} running={false} />);
  const buttons = screen.getAllByRole("button", { name: /模型回执/ });
  expect(buttons).toHaveLength(2);
  expect(buttons[0]).toBe(toggle);
  expect(buttons[0].getAttribute("aria-expanded")).toBe("true");
  expect(buttons[1].textContent).toContain("1 次取消");
  expect(screen.getByText("second")).toBeTruthy();
  expect(screen.getByText("核对完成")).toBeTruthy();
  expect(screen.getAllByRole("listitem")).toHaveLength(3);
});

it("preserves receipt-only sessions without generating a placeholder message", async () => {
  const view = render(<SessionTimeline agentName="写手" events={[first]} />);
  fireEvent.click(screen.getByRole("button", { name: /模型回执/ }));
  expect(await screen.findByText("first")).toBeTruthy();
  expect(screen.queryByRole("article")).toBeNull();
  view.rerender(<SessionTimeline agentName="写手" events={[begin, answer, end]} />);
  expect(screen.queryByText("模型回执")).toBeNull();
});

it("opens a local single-turn report from the saved chat and rejects mixed-turn groups", () => {
  const send = vi.fn((_url: string, _options: RequestInit) => new Promise<Response>(() => {}));
  vi.stubGlobal("fetch", send);
  const source = { token: "test", workspace: "project", sessionId: "chat" };
  const view = render(<Transcript {...source} running={false} events={[begin, first, retry, end]} />);
  fireEvent.click(screen.getByRole("button", { name: /模型回执/ }));
  expect(send).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "本轮用量" }));
  expect(JSON.parse(String(send.mock.calls[0][1].body))).toEqual({
    method: "usage/conversation", params: { workspace: "project", session_id: "chat", turn_id: "t" },
  });
  view.rerender(<ModelReceipts {...source} events={[first, attempt("other", {}, "second")]} expanded />);
  expect(send.mock.calls[0][1].signal?.aborted).toBe(true);
  expect(screen.queryByRole("button", { name: "本轮用量" })).toBeNull();
});

it("isolates chat, admin and worker receipts even when two sessions share event and turn IDs", async () => {
  const team: Team = {
    id: "team", name: "报告", status: "completed", goal: "初始任务", created_at: at,
    admin: { session_id: "lead", profile_id: "new", model_id: "new-model", family: "gpt", phase: "delegated", response: "" },
    agents: [{ id: "writer", name: "撰稿", role: "writer", profile_id: "new", prompt: "", session_id: "work",
      depends_on: [], files: [], status: "completed" }],
    files: [], handoffs: [], messages: [], checkpoints: [], events: [],
  };
  const sessions = {
    [ADMIN_VIEW]: session("lead", [begin, first, event("dispatch", "tool_call", { name: "create_sub_agents" }), end]),
    writer: session("work", [begin, { ...retry, id: first.id }, answer, end]),
  };
  const send = vi.fn((_url: string, _options: RequestInit) => new Promise<Response>(() => {}));
  vi.stubGlobal("fetch", send);
  const props = { team, sessions, profiles: [], onSelectAgent: vi.fn(), token: "test", workspace: "project" };
  const view = render(<ProcessChat {...props} />);
  const admin = screen.getByRole("button", { name: /模型回执.*ARIS/ });
  const writer = screen.getByRole("button", { name: /模型回执.*撰稿/ });
  expect(admin.closest("[data-anchor-key]")?.getAttribute("data-anchor-key")).toBe("message:team:" + ADMIN_VIEW + ":reject");
  fireEvent.click(writer);
  expect(await screen.findByText("second")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "本轮用量" }));
  expect(JSON.parse(String(send.mock.calls[0][1].body)).params).toEqual({
    workspace: "project", session_id: "work", turn_id: "t",
  });
  expect(screen.queryByText("first")).toBeNull();
  expect(screen.queryByText("new-model")).toBeNull();
  view.rerender(<TeamTimeline {...props} />);
  fireEvent.click(screen.getByRole("tab", { name: "回执" }));
  const rows = screen.getAllByRole("listitem");
  expect(rows).toHaveLength(2);
  const owner = rows.find(row => within(row).queryByRole("button", { name: "ARIS" }))!;
  fireEvent.click(within(owner).getByRole("button", { name: /模型回执/ }));
  expect(await within(owner).findByText("first")).toBeTruthy();
  fireEvent.click(within(owner).getByRole("button", { name: "本轮用量" }));
  expect(JSON.parse(String(send.mock.calls[1][1].body)).params).toEqual({
    workspace: "project", session_id: "lead", turn_id: "t",
  });
  const replaced = { ...sessions, writer: sessions[ADMIN_VIEW] };
  view.rerender(<TeamTimeline {...props} sessions={replaced} />);
  expect(screen.getAllByRole("button", { name: /模型回执/ })).toHaveLength(1);
  view.rerender(<ProcessChat {...props} sessions={replaced} agentId="writer" />);
  expect(screen.queryByText("模型回执")).toBeNull();
});
