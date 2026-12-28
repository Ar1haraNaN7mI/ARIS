import { expect, it } from "vitest";
import type { WriteFocus } from "../memoryWriteFocus";
import { receiptGroups } from "../receiptSummary";
import type { SessionEvent } from "../types";
import { memoryWriteReceipt } from "./memoryWriteReceipt";

const at = "2026-12-25T14:15:16.400100Z";
const write = { turn: "t", id: "note", updatedAt: at };
const proposal = { id: "option", version: 2 };
const event = (type: string, id: string): SessionEvent => ({ type, id, at });
const step = (type: string, id: string): SessionEvent => ({ type, id, at, turn_id: "t" });
function request(id: string, attempt = 1): SessionEvent {
  return { ...step("model_receipt", id), receipt: {
    call_id: "transport", stage: "worker", attempt, status: "success", elapsed_ms: 40, route: "primary",
    assigned_model: "assigned",
    usage: { model: "model", requested_model: "model", protocol: "responses" },
  } };
}

function log(draft = false): SessionEvent[] {
  const tool = { name: draft ? "project_memory_propose" : "project_memory_save", call_id: "op" };
  const stamp = draft ? { proposal_id: proposal.id, version: proposal.version, official_changed: false,
    status: "pending_user_review" } : { saved: true, updated_at: at };
  return [
    event("turn_start", "t"), step("step_start", "s"), request("r"), event("assistant_message", "m"),
    { ...event("tool_call", "c"), ...tool }, { ...event("tool_result", "ok"), ...tool, ok: true,
      content: JSON.stringify({ id: "note", ...stamp }) },
    step("step_end", "s"), event("turn_end", "t"),
  ];
}

const resolve = (events: SessionEvent[], focus: WriteFocus = write, stage: "chat" | "worker" = "worker") =>
  memoryWriteReceipt(events, receiptGroups(events).get("t") ?? [], focus, stage, "assigned");

it("matches an official write or one specific draft even when timestamps tie", () => {
  const events = log();
  expect(resolve(events)).toBe(events[2]);
  expect(resolve(events, { ...write, updatedAt: "2026-12-25T14:15:16.400Z" })).toBeUndefined();
  const draft = log(true);
  const focus = { ...write, proposal };
  expect(resolve(draft, focus)).toBe(draft[2]);
  expect(resolve(draft)).toBeUndefined();
  expect(resolve(events, focus)).toBeUndefined();
  expect(resolve(draft, { ...focus, proposal: { ...proposal, version: 1 } })).toBeUndefined();
});

it("identifies a retry before a batch, with a reused tool ID in a different step", () => {
  const events = log();
  const failed = request("failed");
  failed.receipt!.status = "timeout";
  const winner = events[2];
  winner.receipt!.attempt = 2;
  winner.receipt!.route = "fallback";
  events.splice(2, 0, failed);
  const other = request("later");
  other.receipt!.call_id = "different";
  events.splice(-1, 0, step("step_start", "next"), other, event("assistant_message", "m2"),
    { ...event("tool_call", "c2"), name: "read_file", call_id: "op" },
    { ...event("tool_result", "ok2"), name: "read_file", call_id: "op", ok: true }, step("step_end", "next"));
  expect(resolve(events)).toBe(winner);
});

it("leaves attribution open on incomplete, cross-stage or ambiguous logs", () => {
  const edits: ((e: SessionEvent[]) => void)[] = [
    e => { e[1].turn_id = "other"; },
    e => { e[6].id = "other"; },
    e => { e.splice(6, 1); },
    e => { e.splice(3, 1); },
    e => { e[2].receipt!.assigned_model = "other"; },
    e => { e[2].receipt!.stage = "chat"; },
    e => { e[2].receipt!.status = "failed"; },
    e => { e[2].receipt!.attempt = 2; },
    e => { e[2].receipt!.usage.requested_model = null; },
    e => { e[4].call_id = "other"; },
    e => { e[4].name = "read_file"; },
    e => { e[5].ok = false; },
    e => { e.splice(5, 0, { ...e[4], id: "c2" }); },
    e => { e.splice(6, 0, { ...e[5], id: "ok2" }); },
    e => { e.splice(6, 0, request("another")); },
    e => { e.splice(3, 0, { ...e[2] }); },
    e => { e.push(event("turn_start", "t")); },
  ];
  for (const edit of edits) {
    const events = log();
    edit(events);
    expect(resolve(events), String(edit)).toBeUndefined();
  }
});
