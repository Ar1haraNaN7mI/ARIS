import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { memoryUpdates, type MemoryUpdateEvent } from "./memoryTrace";
import { MemoryUpdate } from "./MemoryReferences";
import type { ModelReceipt, SessionEvent } from "./types";

afterEach(cleanup);
const at = "2026-11-01T01:00:00Z";
const turn_id = "turn";
const previous = { id: "policy", updated_at: at };
const current = { ...previous, updated_at: "2026-11-02T01:00:00Z" };
const sync: MemoryUpdateEvent = { type: "memory_update", stage: "refreshed", at, turn_id, id: "sync",
  model_call_id: "transport", changes: [{ kind: "updated", previous, current }] };
function row(id: string, fields: Partial<ModelReceipt> = {}): SessionEvent {
  return { type: "model_receipt", at, id, turn_id, receipt: {
    call_id: "transport", attempt: 1, stage: "worker", route: "primary", status: "success", elapsed_ms: 123,
    assigned_model: "planned", kei_gateway: true, kei_request_id: id,
    usage: { model: "routed", requested_model: "planned", reported_model: "routed",
      request_id: id, protocol: "responses" }, ...fields,
  } };
}
const retry = row("kei-first", { status: "timeout" });
const ok = row("kei-retry", { route: "fallback", attempt: 2 });
const other = row("kei-unrelated", { call_id: "other" });

it("opens only the exact sync request and retries and links to KEI without another lookup", async () => {
  const log = [retry, other, ok, sync, row("later", { call_id: "after" })];
  const event = memoryUpdates(log).get(3)!;
  expect(event.delivery?.confirmed).toBe(ok);
  expect(sync.delivery).toBeUndefined();
  render(<MemoryUpdate event={event} />);
  fireEvent.click(screen.getByText(/记忆变更 · 已同步/));
  const section = within(screen.getByRole("region", { name: "同步请求回执" }));
  expect(section.getByText("routed")).toBeTruthy();
  expect(section.getByText("第 2 次尝试成功")).toBeTruthy();
  expect(section.getByText("模型名有差异")).toBeTruthy();
  fireEvent.click(section.getByRole("button", { name: /同步请求回执/ }));
  await section.findByText("接收变更");
  expect(section.getAllByRole("listitem")).toHaveLength(2);
  const links = section.getAllByRole("link", { name: "查看 KEI 日志" });
  expect(links.map(link => new URL((link as HTMLAnchorElement).href).searchParams.get("requestId")))
    .toEqual(["kei-first", "kei-retry"]);
  expect(section.queryByText("kei-unrelated")).toBeNull();
  fireEvent.change(section.getByLabelText("筛选模型回执"), { target: { value: "all" } });
  expect(section.getAllByRole("listitem")).toHaveLength(4);
});

it("never assigns a late or legacy update to a nearby successful model", async () => {
  const log = [other, row("success"), { ...sync, stage: "late" as const }];
  const event = memoryUpdates(log).get(2)!;
  render(<MemoryUpdate event={event} />);
  fireEvent.click(screen.getByText(/记忆变更 · 待核对/));
  fireEvent.click(screen.getByText("同轮请求回执"));
  expect(screen.getByText(/本轮输出后才发现变化/)).toBeTruthy();
  expect((await screen.findByRole("list", { name: "模型请求明细" })).children.length).toBe(2);
  expect(screen.queryByText("接收变更")).toBeNull();
  expect(memoryUpdates([row("ok"), { ...sync, model_call_id: undefined }]).get(1)?.delivery?.confirmed).toBeUndefined();
});

it("rejects incomplete, duplicated, conflicting, cross-turn, or out-of-order transport evidence", () => {
  const direct = row("win");
  for (const events of [
    [ok, sync], [direct, direct, sync], [direct, sync, { ...sync, id: "other" }], [retry, sync],
    [direct, sync, row("reused", { attempt: 2 })], [retry, { ...ok, turn_id: "other" }, sync],
    [direct, ok, sync], [row("old", { status: "cancelled" }), ok, sync],
    [row("prev", { stage: "admin", status: "failed" }), ok, sync], [other, sync, direct],
  ]) {
    const delivery = memoryUpdates(events).get(events.indexOf(sync))?.delivery;
    expect(delivery?.requests.length).toBeGreaterThan(0);
    expect(delivery?.confirmed).toBeUndefined();
  }
  for (const stage of ["chat", "admin", "worker"] as const) {
    const receipt = row("ok", { stage });
    expect(memoryUpdates([receipt, sync]).get(1)?.delivery?.confirmed).toBe(receipt);
  }
});
