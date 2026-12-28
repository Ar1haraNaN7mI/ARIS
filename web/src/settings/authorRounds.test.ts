import { expect, it } from "vitest";
import type { ModelReceipt, SessionEvent } from "../types";
import { authorMessage, type AuthorInput, type TeamMessage } from "./authorRequest";
import { authorRounds } from "./authorRounds";
import { hasSavedWorkerReply } from "../workerRounds";
import type { ProposalVersion } from "./memoryOrigins";

// Deliberately use identical event timestamps throughout. Only IDs, the
// actual payloads, and turn/step boundaries establish the association.
const at = "2026-12-05T10:00:00Z";
const stamp = "2026-12-05T09:00:00.000000001Z";
const actor = { kind: "agent", via: "team", team_id: "t", agent_id: "author", session_id: "s" } as const;
const first: ProposalVersion = { version: 1, title: "月报", content: "回款额", updated_at: "2026-12-05T09:00:00.000000002Z",
  actor: { ...actor, turn_id: "original" } };
const next: ProposalVersion = { ...first, version: 2, updated_at: at, content: "到账额扣除退款", actor: { ...actor, turn_id: "work" } };
const target = { id: "note", proposal_id: "draft", version: 1, updated_at: first.updated_at,
  author_id: actor.agent_id, author_session_id: actor.session_id };
const review = { tunnelId: "channel", messageId: "opinion", text: "明确退款口径", verdict: "revise", at } as const;
const input: AuthorInput = { workspace: "/sales", teamId: actor.team_id, stamp, target,
  draft: { id: target.proposal_id, name: "收入", versions: [first] },
  read: { actorId: "peer", sessionId: "reader", turnId: "review", at, review } };
const dispatch: TeamMessage = { id: "request", at, agent_id: actor.agent_id, source: "user",
  queued: false, cascade: false, text: authorMessage(input) };
const instruction = { id: dispatch.id, source: "user", to: actor.agent_id, text: dispatch.text, at };
const packet = { type: "aris.brief", agent_id: actor.agent_id, instructions: [instruction] };
const prompt = (brief: unknown) => "Follow this assignment.\n" + JSON.stringify(brief);
const transport: ModelReceipt = { stage: "worker", route: "primary", attempt: 1, call_id: "api",
  elapsed_ms: 10, status: "success", usage: { model: "mock", protocol: "responses" } };
const data = { type: "aris.proposal_review", id: target.id, proposal_id: target.proposal_id, version: 1,
  updated_at: first.updated_at, verdict: review.verdict };
const message = { id: review.messageId, from: "peer", to: actor.agent_id, text: review.text, kind: "notice", data };
const channel = { id: review.tunnelId, status: "closed", participants: ["peer", actor.agent_id], messages: [message] };
const readArgs = { action: "read", tunnel_id: review.tunnelId };
const readResult = { blocking: false, tunnels: [channel] };
const writeArgs = { id: target.id, proposal_id: target.proposal_id, version: 1, name: input.draft.name,
  title: next.title, content: next.content, updated_at: stamp };
const saved = { id: target.id, proposal_id: target.proposal_id, name: input.draft.name, updated_at: stamp,
  version: 2, base_version: 1, official_changed: false, status: "pending_user_review" };
const answer = { type: "assistant_message", id: "answer", text: "第二稿已明确退款口径。", at };
function pair(name: string, args: unknown, result: unknown, call_id = "0"): SessionEvent[] {
  return [{ type: "tool_call", id: name + "-call", name, arguments: args, call_id, at },
    { type: "tool_result", id: name + "-result", name, ok: true, content: JSON.stringify(result), call_id, at }];
}
const read = pair("agent_tunnel", readArgs, readResult);
const write = pair("project_memory_propose", writeArgs, saved);
function step(id: string, body: SessionEvent[]): SessionEvent[] {
  const base = { at, turn_id: "work" };
  return [{ ...base, type: "step_start", id }, { ...base, type: "model_receipt", id: id + "-api", receipt: transport },
    ...body, { ...base, type: "step_end", id }];
}
const body = [...step("fetch", read), ...step("save", write), ...step("answer", [answer])];
function turn(events = body, text = prompt(packet), id = "work"): SessionEvent[] {
  return [{ type: "turn_start", id, at }, { type: "user_message", id: "prompt", text, at },
    ...events.map(e => e.turn_id ? { ...e, turn_id: id } : e), { type: "turn_end", id, at }];
}
const run = (events = turn(), versions = [next, first], request = dispatch) => authorRounds(input, request, events, versions);
const unread = { turn: "work", ended: true, read: false };
const fetched = { ...unread, read: true };
const replied = { ...fetched, answer: answer.text };
const confirmed = { ...replied, version: 2 };

it("protects a saved final message even before the last step or turn closes, without claiming a verified reply", () => {
  const token = { id: dispatch.id, sentAt: dispatch.at, message: dispatch.text };
  const check = (events: SessionEvent[]) => hasSavedWorkerReply(token, actor.agent_id, events);
  expect(check(turn().slice(0, -2))).toBe(true);
  expect(run(turn().slice(0, -2))[0].answer).toBeUndefined();
  expect(check(turn(step("tool", [answer, ...read])))).toBe(false);
  expect(check(turn(step("no-answer", read)))).toBe(false);
  expect(check(turn(body, prompt({ ...packet, instructions: [{ ...instruction, id: "different" }] })))).toBe(false);
});

it("links a closed notice and the original author's exact next draft even after further edits", () => {
  expect(run()).toEqual([confirmed]);
  expect(run(turn(), [{ ...next, version: 3 }, next, first])).toEqual([confirmed]);
  const ref = { ...instruction, text: undefined, text_ref: "assignment" };
  expect(run(turn(body, prompt({ ...packet, assignment: dispatch.text, instructions: [{ id: "old" }, ref] })))).toEqual([confirmed]);
  expect(run(turn().slice(0, -1))).toEqual([{ ...fetched, version: 2, ended: false }]);
  expect(run(turn([...step("read", read), ...step("answer", [answer])]), [first])).toEqual([replied]);
});

it("never attributes a reappearing instruction or a superseded request to a later author turn", () => {
  const later = turn(body, prompt(packet), "another");
  expect(run([...turn(step("answer", [answer])), ...later])).toEqual([unread]);
  expect(run([...turn([]), ...later])).toEqual([]);
  expect(run([...turn(), ...turn(), ...later])).toEqual([]);
  for (const instructions of [[instruction, { id: "new" }], [instruction, instruction],
    [{ ...instruction, source: "admin" }], [{ ...instruction, to: "other" }], [{ ...instruction, at: stamp }],
    [{ id: dispatch.id, encoding: "jsonl-utf8-parts", content_path: "index" }]]) {
    expect(run([...turn(body, prompt({ ...packet, instructions })), ...later])).toEqual([]);
  }
  for (const change of [{ source: "admin" as const }, { queued: true }, { cascade: true }, { agent_id: "other" }])
    expect(run(turn(), [], { ...dispatch, ...change })).toEqual([]);
  const text = dispatch.text.replace(review.messageId, "wrong");
  expect(run(turn(body, prompt({ ...packet, instructions: [{ ...instruction, text }] })), [], { ...dispatch, text })).toEqual([]);
  expect(run(turn(body, dispatch.text))).toEqual([]);
});

it("requires the exact notice, complete result and an unambiguous successful read from this step", () => {
  const check = (tools: SessionEvent[]) => run(turn([...step("fetch", tools), ...step("save", write), ...step("answer", [answer])]));
  const [call, result] = read;
  for (const pair of [[result, call], [call, { ...result, ok: false }], [call, result, { ...result, id: "copy" }],
    [call, { ...result, call_id: "different" }], [call, { ...result, content: "truncated" }],
    [{ ...call, arguments: { action: "read" } }, result]]) expect(check(pair)).toEqual([unread]);
  for (const changes of [{ id: "another" }, { text: "其他意见" }, { kind: "question" }, { from: "other" },
    { to: "other" }, { data: { ...data, updated_at: stamp } }, { data: { ...data, verdict: "approve" } },
    { data: { ...data, proposal_id: "other" } }, { data: { ...data, version: 2 } }]) {
    const tunnels = [{ ...channel, messages: [{ ...message, ...changes }] }];
    expect(check(pair("agent_tunnel", readArgs, { ...readResult, tunnels }))).toEqual([unread]);
  }
  for (const forged of [{ ...readResult, truncated: true }, { ...readResult, tunnels: [channel, channel] },
    { ...readResult, tunnels: [{ ...channel, messages: [message, message] }] },
    { ...readResult, tunnels: [{ ...channel, participants: ["peer", "other"] }] }])
    expect(check(pair("agent_tunnel", readArgs, forged))).toEqual([unread]);
  expect(run(turn([...step("one", [call]), ...step("two", [result]), ...step("reply", [answer])]))).toEqual([unread]);
});

it("requires a later write and a matching version, never a no-op, a preplanned batch or another author's edit", () => {
  const same = [...read, ...pair("project_memory_propose", writeArgs, saved, "1")];
  expect(run(turn([...step("both", same), ...step("reply", [answer])]))).toEqual([replied]);
  expect(run(turn([...step("save", write), ...step("read", read), ...step("reply", [answer])]))).toEqual([replied]);
  const check = (args: unknown, result: unknown) => run(turn([...step("read", read),
    ...step("save", pair("project_memory_propose", args, result)), ...step("reply", [answer])]));
  for (const change of [{ version: 1 }, { version: 3 }, { truncated: true }, { official_changed: true },
    { updated_at: first.updated_at }, { proposal_id: "other" }, { id: "other" }])
    expect(check(writeArgs, { ...saved, ...change })).toEqual([replied]);
  for (const change of [{ version: 2 }, { updated_at: first.updated_at }, { title: "另一稿" }, { content: first.content }])
    expect(check({ ...writeArgs, ...change }, saved)).toEqual([replied]);
  for (const change of [{ team_id: "other" }, { agent_id: "other" }, { session_id: "other" }, { turn_id: "another" }])
    expect(run(turn(), [{ ...next, actor: { ...next.actor, ...change } }, first])).toEqual([replied]);
  for (const versions of [[first], [next], [next, next, first], [next, { ...first, updated_at: stamp }]])
    expect(run(turn(), versions)).toEqual([replied]);
});

it("does not borrow intermediate prose, a failed answer or a reply from another turn", () => {
  const failed = step("answer", [answer]);
  failed[1].receipt = { ...transport, status: "failed" };
  for (const tail of [failed, step("ambiguous", [answer, { ...answer, id: "copy" }])])
    expect(run(turn([...step("read", read), ...tail]))).toEqual([fetched]);
  expect(run(turn(step("read", [answer, ...read])))).toEqual([fetched]);
  expect(run([...turn(step("read", read)), ...turn(step("answer", [answer]), "another", "later")])).toEqual([fetched]);
});
