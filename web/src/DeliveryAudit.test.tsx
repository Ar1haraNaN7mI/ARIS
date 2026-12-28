import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { DeliveryAudit, deliveryAudit } from "./DeliveryAudit";

afterEach(cleanup);

const snapshot = { version: 1, documents: 3, skipped_files: 2, figures: [], discussions: [], revisions: [] };
const places = [
  { path: "正文", line: 12, value: "8.50%" },
  { path: "调研员 · 资料/原表.md", line: 92, value: "8.25%" },
];
const question = {
  tunnel_id: "t1", message_id: "q1", kind: "question", from: "reader", to: "author",
  sent_at: "2026-12-14T12:34:56+08:00", state: "awaiting_reply",
};
const work = {
  ...question, tunnel_id: "t2", message_id: "work-id", kind: "cowork_invite",
  from: "author", to: "helper", state: "awaiting_work",
};
const checked = {
  agent_id: "author", session_id: "author-session", request_id: "request-1",
  delivered_turn: "new", result_id: "team.publication", published_turn: "published", state: "checked",
  entries: [
    { number: 1, state: "located", side: "before", line: 17 },
    { number: 2, state: "retained", side: "after", path: "资料/原表.md", line: 18 },
    ...["unchanged", "multiple", "missing", "path", "pending", "unknown"].map((state, i) => ({ state, number: 3 + i })),
  ],
};
const mixed = {
  ...snapshot, count: 1000,
  figures: [{ label: "上月转化率", occurrences: places }],
  discussions: [question, work],
  revisions: [
    checked,
    { ...checked, request_id: "request-2", state: "unavailable", result_id: null, entries: [] },
    { ...checked, request_id: "request-3", state: "undelivered", published_turn: null, delivered_turn: null, entries: [] },
  ],
};
const names = { author: "作者", reader: "审稿人" };

it("counts unresolved entries and whole unavailable orders once, keeping skipped files separate", () => {
  expect(deliveryAudit(mixed)?.count).toBe(11);
  expect(deliveryAudit({ ...snapshot, discussions: [question, { ...question, tunnel_id: "t2" }] })?.count).toBe(2);
  expect(deliveryAudit({ ...snapshot, revisions: [{ ...checked, entries: checked.entries.slice(0, 2) }] })?.count).toBe(0);
  render(<DeliveryAudit audit={deliveryAudit(snapshot)!} names={names} />);
  expect(screen.getByText("待核对 0 项")).toBeTruthy();
  expect(screen.getByText("未检查 2 个文件")).toBeTruthy();
  expect(screen.queryByText(/全部通过|已落实|已解决/)).toBeNull();
});

it("keeps original values, authors, one-based lines and draft sides visible in a collapsed review", () => {
  render(<DeliveryAudit audit={deliveryAudit(mixed)!} names={names} />);
  const title = screen.getByText("交付核对");
  expect(title.closest("details")?.open).toBe(false);
  fireEvent.click(title);
  const figures = within(screen.getByLabelText("数字差异"));
  expect(figures.getByText("上月转化率")).toBeTruthy();
  for (const { path, line, value } of places) {
    expect(figures.getByText(value).parentElement?.textContent).toContain(`${path} · 第 ${line} 行`);
  }
  const revisions = within(screen.getByLabelText("修订依据"));
  expect(revisions.getAllByText("作者")).toHaveLength(3);
  expect(revisions.getByText("底稿 · 正文 · 第 17 行")).toBeTruthy();
  expect(revisions.getByText("交付稿 · 资料/原表.md · 第 18 行")).toBeTruthy();
  expect(revisions.getByText("第 8 条 · 需手动核对")).toBeTruthy();
  expect(revisions.getByText("8 条意见 · 待核对 6 条")).toBeTruthy();
  expect(revisions.getByText("核对资料不足")).toBeTruthy();
  expect(revisions.getByText("作者尚未交付")).toBeTruthy();
  expect(screen.queryByRole("button")).toBeNull();
});

it("opens only the selected message or a revision with both publication identifiers", () => {
  const onOpenTunnel = vi.fn(), onRevision = vi.fn();
  render(<DeliveryAudit audit={deliveryAudit(mixed)!} names={names} onOpenTunnel={onOpenTunnel} onRevision={onRevision} />);
  fireEvent.click(screen.getByText("交付核对"));
  expect(onOpenTunnel).not.toHaveBeenCalled();
  expect(onRevision).not.toHaveBeenCalled();
  const discussions = within(screen.getByLabelText("未收尾的协商"));
  expect(discussions.getByText("审稿人")).toBeTruthy();
  expect(discussions.getByText("helper")).toBeTruthy();
  expect(discussions.getByText("提问 · 待回复")).toBeTruthy();
  expect(discussions.getByText("协作邀请 · 待交回")).toBeTruthy();
  const messages = discussions.getAllByRole("button", { name: "查看原消息" });
  fireEvent.click(messages[1]);
  fireEvent.click(messages[0]);
  expect(onOpenTunnel.mock.calls).toEqual([["t2", "work-id"], ["t1", "q1"]]);
  fireEvent.click(screen.getByRole("button", { name: "查看本稿协商" }));
  expect(onRevision.mock.calls).toEqual([[checked]]);
});

it("rejects legacy, partial and malformed snapshots without turning them into zero findings", () => {
  for (const raw of [
    undefined, null, {}, [], { ...snapshot, version: 2 }, { ...snapshot, documents: -1 },
    { ...snapshot, skipped_files: 1.5 }, { ...snapshot, discussions: null },
    { ...snapshot, discussions: [question, question] }, { ...snapshot, revisions: [checked, checked] },
    { ...snapshot, figures: [{ label: "人数", occurrences: [{ ...places[0], line: 0 }, places[1]] }] },
    ...[{ kind: "constructor" }, { message_id: " " }, { state: "awaiting_work" }, { sent_at: "invalid" },
      { from: question.to }].map(fields => ({ ...snapshot, discussions: [{ ...question, ...fields }] })),
    ...[{ state: "error" }, { agent_id: "" }, { session_id: 123 }, { result_id: {} }, { entries: [] },
      { entries: [checked.entries[0], checked.entries[0]] },
      ...[{ number: -1 }, { state: "__proto__" }, { side: "other" }, { line: 1.5 }].map(fields =>
        ({ entries: [{ ...checked.entries[0], ...fields }] })),
    ].map(fields => ({ ...snapshot, revisions: [{ ...checked, ...fields }] })),
  ]) expect(deliveryAudit(raw)).toBeUndefined();
});
