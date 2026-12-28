import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { marker, type ResultThread } from "./resultThreadModel";
import { confirmedRounds, revisionRounds } from "./revisionRounds";
import type { Dispatch } from "./revisionHistoryModel";
import type { ModelReceipt, SessionEvent } from "./types";

vi.mock("./api", () => ({ rpc: vi.fn() }));
afterEach(() => { vi.resetAllMocks(); });

const at = "2026-12-12T08:59:20Z";
const publisher = { team_id: "main", agent_id: "editor", session_id: "writer", team_name: "同名", agent_name: "主笔" };
const source = { result_id: "main.v1", published_turn: "publish" };
const original = { action: "read", result: { ...publisher, result_id: source.result_id, turn_id: source.published_turn,
  saved_at: at, files: [] }, files: [], text: "月报内容", references: [] };
function accepted(id: string): ResultThread {
  const reader = { ...publisher, team_id: id, session_id: "reader-" + id };
  const reader_turn = "asked-" + id;
  const props = { at, scientific_workflow: false };
  return { id, side: "publisher", binding: { ...source, reader, publisher, reader_turn }, messages: [
    { ...props, id: id + "-q", from: "reader", kind: "question", turn_id: reader_turn, text: "含续签吗？" },
    { ...props, id: id + "-a", from: "publisher", kind: "reply", turn_id: "reply", text: "含续签", reply_to: id + "-q" },
    { ...props, id: id + "-ok", from: "reader", kind: "accept", turn_id: "confirm", text: "采纳", reply_to: id + "-a" },
  ] };
}
const first = accepted("one"), second = accepted("two");
const items = [first, second].map(thread => ({ thread, note: "补充口径" }));
const plan = { ...source, current_id: "main.v2", current_turn: "new", session_id: publisher.session_id,
  instruction: "核对数据", items: items.map(({ thread, note }) => ({ tunnel_id: thread.id, note,
    question_id: thread.messages[0].id, reply_id: thread.messages[1].id, message_id: thread.messages[2].id,
    reader_turn: thread.binding.reader_turn })) };
const dispatch: Dispatch = { id: "req", at, sentAt: "2026-12-12T08:59:19Z",
  currentId: plan.current_id, currentTurn: plan.current_turn, items, instruction: plan.instruction,
  message: marker + "\n" + JSON.stringify(plan) + "\n按顺序处理。" };
const instruction = { id: dispatch.id, to: publisher.agent_id, source: "user", at: dispatch.sentAt, text: dispatch.message };
const packet = { type: "aris.brief", agent_id: publisher.agent_id, instructions: [instruction] };
const prompt = (body: unknown) => "Prior deliveries from other roles.\nUse this brief.\n" + JSON.stringify(body);
const transport: ModelReceipt = { stage: "worker", route: "primary", call_id: "local", status: "success", attempt: 1,
  elapsed_ms: 50, usage: { model: "mock", protocol: "responses" } };
const receipt = (thread: ResultThread) => ({ type: "aris.result_thread", role: "publisher", thread });
function pair(thread: ResultThread, id = "0", call_id = "call_0"): SessionEvent[] {
  const base = { at, name: "agent_tunnel", call_id };
  return [{ ...base, id: "c" + id, type: "tool_call", arguments: { action: "read_thread", tunnel_id: thread.id } },
    { ...base, id: "r" + id, type: "tool_result", ok: true, content: JSON.stringify(receipt(thread)) }];
}
function step(turn_id: string, tools: SessionEvent[], id = "start"): SessionEvent[] {
  return [{ type: "step_start", id, turn_id, at }, { type: "model_receipt", id: id + "-api", turn_id, at, receipt: transport },
    ...tools, { type: "step_end", id, turn_id, at }];
}
function round(id = "work", body = step(id, pair(first)), text = prompt(packet)): SessionEvent[] {
  return [{ type: "turn_start", id, at }, { type: "user_message", id: "user-" + id, at, text },
    ...body, { type: "turn_end", id, at }];
}
const reads = (tools: SessionEvent[]) => revisionRounds(dispatch, round("work", step("work", tools)));
const empty = [{ turn: "work", ended: true, read: [] }];
const valid = [{ turn: "work", ended: true, read: ["one"] }];
const answer = { type: "assistant_message", id: "final", at, text: "已补全续签口径。" };
const trace = { type: "memory_trace", id: "trace", at, turn_id: "work", assistant_id: answer.id,
  references: [{ id: "rule", updated_at: at, provided: true, searched: false, cited: true }] };

const locator = { workspace: "C:/reports", team_id: publisher.team_id, agent_id: publisher.agent_id,
  session_id: publisher.session_id, request_id: dispatch.id };
const index = { id: dispatch.id, encoding: "jsonl-utf8-parts", content_path: ".aris/evidence/main/abc.txt",
  size_bytes: 41200, part_count: 4, sha256: "b".repeat(64), read_with: "read_file" };
const paged = { ...packet, instructions: [index] };
const confirm = (events: SessionEvent[], signal = new AbortController().signal) =>
  confirmedRounds("local", locator.workspace, dispatch, events, signal);

it("confirms all indexed turns once without opening paths and preserves local order, answers and inline progress", async () => {
  const finished = [...step("work", pair(first)), ...step("work", [answer, trace], "finish")];
  const log = [...round("work", finished, prompt(paged)), ...round("inline"),
    ...round("unverified", undefined, prompt(paged)), ...round("later", step("later", pair(second)), prompt(paged)),
    ...round("live").slice(0, -1)];
  const inline = [{ turn: "inline", ended: true, read: ["one"] }, { turn: "live", ended: false, read: ["one"] }];
  expect(revisionRounds(dispatch, log)).toEqual(inline);
  vi.mocked(rpc).mockResolvedValue({ ...locator, turns: ["later", "absent", "work"] });
  const { signal } = new AbortController();
  expect(await confirm(log, signal)).toEqual([
    { ...valid[0], answer: { text: answer.text, references: trace.references } }, inline[0],
    { turn: "later", ended: true, read: ["two"] }, inline[1],
  ]);
  expect(rpc).toHaveBeenCalledTimes(1);
  expect(rpc).toHaveBeenCalledWith("local", "teams/revisionTurns", locator, signal);
});

it("skips lookup for unrelated, ambiguous, mixed, unfinished or cross-turn indexed instructions", async () => {
  for (const row of [{ ...index, id: "other" }, { ...index, encoding: "other" }, { ...index, content_path: "" },
    { ...index, ...instruction }, { ...index, to: "foreign" }])
    expect(await confirm(round("work", undefined, prompt({ ...packet, instructions: [row] })))).toEqual([]);
  const page = round("page", undefined, prompt(paged));
  const log = [...round(), ...round("wrong", undefined, prompt({ ...paged, agent_id: "foreign" })),
    ...round("double", undefined, prompt({ ...paged, instructions: [index, index] })),
    ...round("foreign-step", step("other", pair(first)), prompt(paged)),
    ...round("empty", [], prompt(paged)), ...round(dispatch.currentTurn, undefined, prompt(paged)),
    ...page, ...page, ...round("open", undefined, prompt(paged)).slice(0, -1)];
  expect(await confirm(log)).toEqual(valid);
  expect(rpc).not.toHaveBeenCalled();
});

it("drops unconfirmed pages, refuses mismatched lookup scopes and respects cancellation", async () => {
  const log = [...round("page", undefined, prompt(paged)), ...round()];
  vi.mocked(rpc).mockResolvedValueOnce({ ...locator, turns: ["work"] });
  expect(await confirm(log)).toEqual(valid);
  vi.mocked(rpc).mockResolvedValueOnce({ ...locator, session_id: "other", turns: ["page"] });
  await expect(confirm(log)).rejects.toThrow("回执不一致");
  const controller = new AbortController();
  vi.mocked(rpc).mockResolvedValueOnce({ ...locator, turns: ["page"] });
  const pending = confirm(log, controller.signal);
  controller.abort();
  await expect(pending).rejects.toMatchObject({ name: "AbortError" });
});

it("attaches only the final worker answer and its adjacent project memory to the completed round", () => {
  const body = [...step("work", pair(first)), ...step("work", [answer, trace], "finish")];
  expect(revisionRounds(dispatch, round("work", body))).toEqual([
    { ...valid[0], answer: { text: answer.text, references: trace.references } },
  ]);
  expect(revisionRounds(dispatch, round("work", body).slice(0, -1))).toEqual([{ ...valid[0], ended: false }]);
});

it("keeps the answer without borrowing a previous, detached or mismatched memory trace", () => {
  const earlier = step("work", [{ ...answer, id: "draft" }, { ...trace, id: "old", assistant_id: "draft" }]);
  for (const tail of [[], [{ ...trace, assistant_id: "draft" }], [{ type: "system_note", id: "gap", at }, trace]]) {
    const body = [...earlier, ...step("work", [answer, ...tail], "finish")];
    expect(revisionRounds(dispatch, round("work", body))).toEqual([
      { ...empty[0], answer: { text: answer.text, references: [] } },
    ]);
  }
});

it("omits partial, ambiguous or out-of-order answers and never reuses an answer from before the final tool step", () => {
  const late = step("work", [answer]);
  [late[1], late[2]] = [late[2], late[1]];
  const failed = step("work", [answer]);
  failed[1].receipt = { ...transport, status: "failed" };
  for (const body of [late, failed, step("work", [{ ...answer, text: " " }]),
    step("work", [answer, { ...answer, id: "duplicate" }])]) {
    expect(revisionRounds(dispatch, round("work", body))).toEqual(empty);
  }
  expect(reads([answer, ...pair(first)])).toEqual(valid);
  const toolsLast = [...step("work", [answer, trace]), ...step("work", pair(first), "last")];
  expect(revisionRounds(dispatch, round("work", toolsLast))).toEqual(valid);
});

it("binds the exact instruction and deduplicates selected receipts in each worker turn", () => {
  const tools = [...pair(first), ...pair(accepted("third"), "other", "other"), ...pair(second, "1", "call_1")];
  const repeated = step("first", pair(first, "repeated"), "repeat");
  const log = [...round("first", [...step("first", tools), ...repeated]),
    ...round("unrelated", undefined, "ordinary message"), ...round("live").slice(0, -2)];
  expect(revisionRounds(dispatch, log)).toEqual([
    { turn: "first", ended: true, read: ["one", "two"] }, { turn: "live", ended: false, read: ["one"] },
  ]);
  expect(revisionRounds(dispatch, round("work", undefined, prompt({ ...packet, goal: dispatch.message,
    instructions: [{ ...instruction, text: undefined, text_ref: "goal" }] })))).toEqual(valid);
});

it("never associates quoted content or a different, duplicated or partial dispatch", () => {
  for (const change of [{ id: "other" }, { source: "admin" }, { to: "other" }, { at: dispatch.at },
    { text: dispatch.message + "!" }, { text: undefined, text_ref: "unrelated" }]) {
    expect(revisionRounds(dispatch, round("work", undefined,
      prompt({ ...packet, instructions: [{ ...instruction, ...change }] })))).toEqual([]);
  }
  for (const text of [dispatch.message, "copy " + JSON.stringify(packet), prompt(packet) + "\ntrailing",
    prompt({ ...packet, agent_id: "other" }), prompt({ ...packet, instructions: [instruction, instruction] }),
    prompt({ ...packet, instructions: [{ content_path: "truncated" }] })]) {
    expect(revisionRounds(dispatch, round("work", undefined, text))).toEqual([]);
  }
  const altered = dispatch.message.replace('"writer"', '"another-session"');
  expect(revisionRounds({ ...dispatch, message: altered }, round("work", undefined,
    prompt({ ...packet, instructions: [{ ...instruction, text: altered }] })))).toEqual([]);
});

it("requires native worker transport and rejects ambiguous or foreign steps and turn boundaries", () => {
  const log = round();
  expect(revisionRounds(dispatch, [...log, ...log])).toEqual([]);
  expect(revisionRounds(dispatch, log.slice(1))).toEqual([]);
  expect(revisionRounds(dispatch, round("work", []))).toEqual([]);
  for (const [i, change] of [[1, { type: "assistant_message" }], [2, { turn_id: "other" }],
    [3, { receipt: { ...transport, stage: "chat" } }], [3, { turn_id: "other" }],
    [3, { turn_id: undefined }], [4, { turn_id: "other" }], [5, { id: log[4].id }],
    [6, { id: "other" }], [7, { id: "other" }]] as const) {
    const broken = log.map((row, index) => i === index ? { ...row, ...change } : row);
    expect(revisionRounds(dispatch, broken)).toEqual([]);
  }
});

it("isolates provider IDs by step and does not turn a failed or ambiguous call into a read", () => {
  const [call, result] = pair(first);
  expect(revisionRounds(dispatch, round("work", [...step("work", [call]), ...step("work", [result], "next")]))).toEqual(empty);
  expect(revisionRounds(dispatch, round("work", [...step("work", [call]), ...step("work", pair(first, "2"), "next")]))).toEqual(valid);
  for (const tools of [[result, call], [call, { ...result, ok: false }], [call, { ...result, call_id: "other" }],
    [{ ...call, name: "project_results" }, result], [call, { ...result, name: "read_file" }],
    [call, result, { ...result, id: "dup" }], [call, result, ...pair(second, "doble")],
    [{ ...call, arguments: { action: "read_thread", tunnel_id: second.id } }, result],
    [{ ...call, arguments: { action: "reply_thread", tunnel_id: first.id } }, result]]) {
    expect(reads(tools)).toEqual(empty);
  }
});

it("verifies all messages, roles, source read and acceptance before counting a thread", () => {
  const [call, result] = pair(first);
  const changed = accepted(first.id);
  changed.messages[1].text = "不含续签";
  for (const change of [{ role: "reader" }, { type: "aris.result_message" }, { truncated: true }, { thread: changed },
    { thread: { ...first, messages: first.messages.slice(0, -1) } },
    { thread: { ...first, messages: [...first.messages.slice(0, 2), { ...first.messages[2], id: "other" }] } },
    { thread: { ...first, binding: { ...first.binding, published_turn: "other" } } },
    { thread: { ...first, binding: { ...first.binding, reader: { ...first.binding.reader, session_id: "other" } } } },
    { thread: { ...first, binding: { ...first.binding, publisher: { ...publisher, agent_id: "other" } } } }]) {
    expect(reads([call, { ...result, content: JSON.stringify({ ...receipt(first), ...change }) }])).toEqual(empty);
  }
  expect(reads([call, { ...result, content: "[compact result truncated]" }])).toEqual(empty);
});

it("requires the complete original publication only for include_original", () => {
  const [call, result] = pair(first);
  call.arguments = { action: "read_thread", tunnel_id: first.id, include_original: true };
  const withOriginal = (doc: unknown) => reads([call, { ...result, content: JSON.stringify({ ...receipt(first), original: doc }) }]);
  expect(withOriginal(original)).toEqual(valid);
  for (const doc of [undefined, { ...original, truncated: true }, { ...original, text: "" },
    { ...original, result: { ...original.result, result_id: "main.v2" } },
    { ...original, result: { ...original.result, session_id: "someone-else" } },
    { ...original, result: { ...original.result, turn_id: "other" } }]) expect(withOriginal(doc)).toEqual(empty);
});
