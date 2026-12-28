import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { ResultInbox } from "./ResultInbox";
import { checkedInbox, inboxTarget, type InboxItem, type ResultInboxSummary } from "./resultInboxModel";

const workspace = "C:/work/reports";
const reader = { team_id: "ops", agent_id: "编辑", session_id: "recipient", team_name: "运营", agent_name: "编辑" };
const publisher = { team_id: "finance", agent_id: "编辑", session_id: "author", team_name: "财务", agent_name: "编辑" };
function pending(kind: InboxItem["kind"], sequence: number): InboxItem {
  return { kind, reader, publisher, at: "2026-12-28T03:20:02.123456789Z", result_id: "finance.edition-" + sequence,
    tunnel_id: "thread-" + sequence, message_id: "message-" + sequence, published_turn: "posted-" + sequence,
    reader_turn: "read-" + sequence };
}
const question = pending("question", 1), followup = pending("followup", 2), reply = pending("reply", 3);
const summary: ResultInboxSummary = { workspace, enabled: true, incomplete: false, items: [question, followup, reply] };
const onOpen = vi.fn(), refresh = vi.fn();
const props = { summary, locked: false, loading: false, onOpen, refresh };
const toggle = () => screen.getByRole("button", { name: /^协商收件箱/ });
const row = (name: RegExp) => screen.getByRole<HTMLButtonElement>("button", { name });
afterEach(() => { cleanup(); vi.clearAllMocks(); });

it("rebuilds only inbox fields and resolves namesakes by the intended session", () => {
  const payload = { ...summary, body: "不保留", items: summary.items.map(item => ({
    ...item, text: "对话内容", transcript: ["用户指令"], reader: { ...reader, plugin: "secret" },
    publisher: { ...publisher, profile_id: "private", files: ["contract.pdf"] },
  })) };
  const result = checkedInbox(payload, workspace);
  expect(result).toEqual(summary);
  expect(result.items.map(inboxTarget)).toEqual([publisher, publisher, reader]);
  expect(checkedInbox({ ...payload, enabled: false }, workspace).items).toEqual([]);
  for (const bad of [null, { ...summary, workspace: "C:/a" }, { ...summary, enabled: "true" },
    { ...summary, incomplete: null }, { ...summary, items: null }]) {
    expect(() => checkedInbox(bad, workspace)).toThrow(/当前项目/);
  }
});

it("quarantines malformed, closed and unaddressable items without hiding a valid one", () => {
  const malformed = [
    { reader: null }, { publisher: { ...publisher, team_id: reader.team_id } },
    { publisher: { ...publisher, session_id: reader.session_id } }, { reader: { ...reader, agent_id: "" } },
    { reader: { ...reader, session_id: "other/path" } }, { result_id: "finance." }, { result_id: "other.edition" },
    { at: "unknown" }, { kind: "close" }, { kind: "accept" }, { message_id: "ask\nagain" },
    { published_turn: "" }, { reader_turn: "../" }, { tunnel_id: " " },
  ];
  for (const change of malformed) {
    const result = checkedInbox({ ...summary, items: [reply, { ...question, ...change }] }, workspace);
    expect(result.items).toEqual([reply]);
    expect(result.incomplete).toBe(true);
  }
});

it("excludes both sides of a duplicate key, even after a rename", () => {
  for (const change of [{ tunnel_id: question.tunnel_id }, { message_id: question.message_id },
    { published_turn: question.published_turn, reader: { ...reader, team_name: "新运营" } }]) {
    const result = checkedInbox({ ...summary, items: [question, reply, { ...followup, ...change }] }, workspace);
    expect(result).toEqual({ ...summary, incomplete: true, items: [reply] });
  }
});

it("shows both directions, dates and editions and passes only the selected pending item to navigation", () => {
  render(<ResultInbox {...props} />);
  expect(toggle().textContent).toMatch(/待答复 2.*待确认 1/);
  expect(toggle().getAttribute("aria-expanded")).toBe("false");
  expect(screen.queryByRole("list")).toBeNull();
  fireEvent.click(toggle());
  const actions = [...screen.getByRole("list").querySelectorAll("[data-action-icon]")].map(icon => icon.getAttribute("data-action-icon"));
  expect(actions).toEqual(["ask_author", "followup_thread", "reply_thread"]);
  expect(row(/^打开财务 · 编辑的待答复协商，来自运营 · 编辑的提问/).querySelector("time")?.dateTime).toBe(question.at);
  fireEvent.click(screen.getByRole("button", { name: "待答复" }));
  expect(screen.getAllByRole("listitem")).toHaveLength(2);
  const target = row(/^打开财务 · 编辑的待答复协商，来自运营 · 编辑的追问/);
  expect(within(target).getByText("稿次 edition-2")).toBeTruthy();
  expect(onOpen).not.toHaveBeenCalled();
  expect(refresh).not.toHaveBeenCalled();
  fireEvent.click(target);
  fireEvent.click(screen.getByRole("button", { name: "待确认" }));
  expect(screen.getAllByRole("listitem")).toHaveLength(1);
  fireEvent.click(row(/^打开运营 · 编辑的待确认协商，来自财务 · 编辑的答复/));
  expect(onOpen.mock.calls).toEqual([[followup], [reply]]);
  fireEvent.click(screen.getByRole("button", { name: "刷新协商收件箱" }));
  expect(refresh).toHaveBeenCalledOnce();
});

it("preserves open filters within one project and resets them on a switch", () => {
  const view = render(<ResultInbox {...props} />);
  fireEvent.click(toggle());
  fireEvent.click(screen.getByRole("button", { name: "待确认" }));
  view.rerender(<ResultInbox {...props} summary={{ ...summary, items: [question] }} />);
  expect(screen.getByRole("status").textContent).toBe("暂无待确认的协商。");
  view.rerender(<ResultInbox {...props} summary={{ ...summary, workspace: "D:/other" }} />);
  expect(toggle().getAttribute("aria-expanded")).toBe("false");
  fireEvent.click(toggle());
  expect(screen.getAllByRole("listitem")).toHaveLength(3);
  view.rerender(<ResultInbox {...props} summary={{ ...summary, workspace: "D:/other", items: [] }} />);
  expect(screen.getByRole("status").textContent).toBe("当前没有待处理的协商。");
  fireEvent.click(toggle());
  expect(screen.queryByText("协商收件箱")).toBeNull();
});

it("keeps incomplete reads visible and never dispatches a stale selection while busy", () => {
  const view = render(<ResultInbox {...props} summary={{ ...summary, incomplete: true, items: [] }} />);
  fireEvent.click(toggle());
  expect(screen.getByRole("status").textContent).toMatch(/部分协商无法核对/);
  for (const state of [{ locked: true }, { loading: true }]) {
    view.rerender(<ResultInbox {...props} {...state} />);
    fireEvent.click(row(/^打开运营/));
    fireEvent.click(row(/^刷新协商收件箱/));
  }
  expect(refresh).not.toHaveBeenCalled();
  expect(onOpen).not.toHaveBeenCalled();
  view.rerender(<ResultInbox {...props} summary={{ ...summary, enabled: false }} />);
  expect(screen.queryByText("协商收件箱")).toBeNull();
});
