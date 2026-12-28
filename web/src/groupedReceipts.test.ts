import { expect, it } from "vitest";
import type { Reading, Turn } from "./editionUsageModel";
import { verifiedReceipts } from "./groupedReceipts";
import type { ModelReceipt } from "./types";

const workspace = "/project";
const turn: Turn = { key: "key", session_id: "writer", turn_id: "write", who: "主笔", messages: 2,
  actions: new Set(["提交", "审阅"]) };
const reading: Reading = { billing: false, cached: false, models: ["backup", "codex"], totals: {
  calls: 2, attempts: 3, turns: 1, input_tokens: 90, output_tokens: 30, cache_read_tokens: 0,
  priced_attempts: 0, low_usd: null, high_usd: null, incomplete: false,
  billing: "off", matched_attempts: 0, billed_usd: null,
} };
const at = "2026-12-01T10:20:00Z";
function event(id: string, call: string, patch: Partial<ModelReceipt> = {}) {
  const receipt: ModelReceipt = {
    stage: "worker", call_id: call, attempt: 1, assigned_model: "codex", status: "success", elapsed_ms: 8,
    route: "primary", usage: { protocol: "responses", model: "returned", requested_model: "codex",
      reported_model: "returned", request_id: id, input_tokens: 30, output_tokens: 10, cache_read_tokens: 0 },
    kei_request_id: id, kei_gateway: true, ...patch,
  };
  return { id, at, type: "model_receipt", turn_id: turn.turn_id, receipt };
}
const first = event("first", "A", { status: "failed", http_status: 429 });
const other = event("second", "B", { stage: "admin" });
const last = event("last", "A", { attempt: 2, route: "fallback", usage: {
  ...first.receipt.usage, request_id: "last", requested_model: "backup" } });
const rows = [first, other, last];
const session = { id: turn.session_id, cwd: workspace, archived: false, events: rows };
const check = (events: unknown[], expected = reading) =>
  verifiedReceipts({ session: { ...session, events } }, workspace, turn, expected);

it("returns only this turn's physical attempts, including failed calls and interleaved retries, with no extra payload", () => {
  const hidden = "hidden context";
  const copy = { ...first, reasoning: hidden, receipt: { ...first.receipt, extra: hidden,
    usage: { ...first.receipt.usage, prompt: hidden } } };
  const skipped = { model: "primary", state: "cooldown", retry_after_secs: 2, failures: 1, last_failure_at_ms: 0,
    reason: "rate_limit", extra: hidden };
  const results = check([
    { ...event("foreign", "A"), turn_id: "another", text: hidden },
    { type: "user_message", text: hidden }, { type: "tool_result", content: hidden },
    copy, first, { ...first, id: "duplicate-copy" }, other,
    { ...event("background", "C"), receipt: { ...other.receipt, stage: "reviewer" } },
    { ...last, receipt: { ...last.receipt, skipped_routes: [skipped] } },
  ]);
  expect(results?.map(e => e.id)).toEqual(["first", "second", "last"]);
  expect(results?.[0].receipt).not.toBe(copy.receipt);
  expect(results?.[0].receipt.usage).not.toBe(copy.receipt.usage);
  expect(results?.[0].receipt.kei_request_id).toBe("first");
  expect(results?.[2].receipt.skipped_routes?.[0].model).toBe("primary");
  expect(JSON.stringify(results)).not.toContain(hidden);
  expect(JSON.stringify(results)).not.toContain("foreign");
});

it("uses requested or assigned model instead of the response alias and propagates unknown counters independently", () => {
  const failed = { ...first, receipt: { ...first.receipt, usage: { ...first.receipt.usage,
    requested_model: undefined, input_tokens: null, cache_read_tokens: 0 } } };
  const missing = { ...reading, totals: { ...reading.totals, input_tokens: null } };
  expect(check([failed, other, last], missing)).toHaveLength(3);
  expect(check([failed, other, last])).toBeUndefined();
  const over = { ...other, receipt: { ...other.receipt, usage: { ...other.receipt.usage, cache_read_tokens: 31 } } };
  expect(check([first, over, last])).toBeUndefined();
  expect(check([first, over, last], { ...reading, totals: { ...reading.totals, cache_read_tokens: null } })
    ?.[1].receipt.usage.cache_read_tokens).toBeNull();
  expect(check(rows, { ...reading, models: ["codex", "returned"] })).toBeUndefined();
  expect(check(rows, { ...reading, models: ["codex", "codex", "backup"] })).toBeUndefined();
});

it("rejects conflicting event, attempt and KEI IDs and gaps within a call", () => {
  for (const more of [
    { ...other, id: "first" },
    { ...other, receipt: { ...other.receipt, call_id: "A" } },
    { ...other, receipt: { ...other.receipt, kei_request_id: "first", usage: first.receipt.usage } },
    { ...first, turn_id: "other" }, { ...first, id: "outside", turn_id: "other" },
    { ...first, receipt: { ...first.receipt, elapsed_ms: 12 } },
  ]) expect(check([...rows, more])).toBeUndefined();
  expect(check([first, other, { ...last, receipt: { ...last.receipt, attempt: 3 } }])).toBeUndefined();
  expect(check([first, { ...other, receipt: { ...other.receipt, kei_request_id: "wrong" } }, last])).toBeUndefined();
});

it("requires a whole snapshot in the original, unarchived project and session", () => {
  const sync = { reset: true, event_count: rows.length };
  expect(verifiedReceipts({ session, sync }, workspace, turn, reading)).toHaveLength(3);
  for (const value of [
    null, [], { error: "missing", session }, { session, workspace: "/another" },
    { session, sync: { ...sync, reset: false } }, { session, sync: { ...sync, event_count: 4 } },
    ...[{ archived: true }, { id: "different" }, { cwd: "/elsewhere" }, { cwd: undefined },
      { events: null }, { compacted_attempts: { write: 1 } }].map(patch => ({ session: { ...session, ...patch } })),
  ]) expect(verifiedReceipts(value, workspace, turn, reading)).toBeUndefined();
  expect(check(rows.slice(1))).toBeUndefined();
  expect(verifiedReceipts({ session }, workspace, { ...turn, turn_id: "next" }, reading)).toBeUndefined();
});

it("withholds all detail if the local usage changed, was incomplete or the payload is malformed", () => {
  for (const patch of [
    { turns: 2 }, { calls: 3 }, { attempts: 4 }, { incomplete: true }, { input_tokens: 91 },
    { output_tokens: 29 }, { cache_read_tokens: 1 }, { output_tokens: null },
  ]) expect(check(rows, { ...reading, totals: { ...reading.totals, ...patch } })).toBeUndefined();
  for (const patch of [
    { stage: undefined }, { call_id: " " }, { elapsed_ms: -1 }, { route: "missing" }, { status: "unknown" },
    { skipped_routes: [null] }, { usage: null }, { usage: { ...first.receipt.usage, reported_model: {} } },
    { usage: { ...first.receipt.usage, input_tokens: -1 } }, { usage: { ...first.receipt.usage, output_tokens: 1.5 } },
  ]) expect(check([{ ...first, receipt: { ...first.receipt, ...patch } }, other, last])).toBeUndefined();
});
