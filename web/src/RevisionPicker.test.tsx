import { useState } from "react";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { ResultThread } from "./resultThreadModel";
import type { RevisionItem } from "./revisionPlan";
import { RevisionPicker } from "./RevisionPicker";

const publisher = { team_id: "sales", team_name: "销售", agent_id: "author", agent_name: "主笔", session_id: "author-session" };
function thread(id: string, role: string, session = id): ResultThread {
  const reader = { team_id: "data", team_name: "数据", agent_id: session, agent_name: role, session_id: session };
  return {
    id, side: "publisher",
    binding: { reader, publisher, reader_turn: id + "-read", published_turn: "publish", result_id: "sales.v1" },
    messages: (["question", "reply", "followup", "reply", "accept"] as const).map((kind, index) => ({
      id: id + "-m" + index, reply_to: index ? id + "-m" + (index - 1) : null, kind,
      turn_id: id + (index ? "-t" + index : "-read"), from: kind === "reply" ? "publisher" : "reader",
      text: ["计划口径", "旧答复", "按哪个月结算？", "按签约月份结算。", "采纳按签约月份统计的意见。"][index],
      scientific_workflow: kind === "followup", at: "2026-12-16T10:20:00Z",
    })),
  };
}
const first = thread("first", "编辑"), second = thread("second", "运营"), third = thread("third", "分析师");
const threads = [first, second, third];
const calls = vi.fn<(items: RevisionItem[]) => void>();
function Editor({ list = threads, disabled = false }: { list?: ResultThread[]; disabled?: boolean }) {
  const [items, setItems] = useState(list.map(thread => ({ thread, note: "" })));
  return <RevisionPicker threads={list} items={items} disabled={disabled}
    onChange={value => { calls(value); setItems(value); }} />;
}
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const check = (name: string) => fireEvent.click(screen.getByRole("checkbox", { name: "选入 数据 · " + name }));
const note = (name: string) => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "补充要求 数据 · " + name });
const latest = () => calls.mock.calls.at(-1)![0];
afterEach(() => { cleanup(); vi.clearAllMocks(); });

it("keeps the final exchange apart from earlier messages and identifies the source of each step", () => {
  render(<Editor list={[first]} />);
  const item = within(screen.getByRole("listitem"));
  expect(item.getByText("按哪个月结算？").closest("details")).toBeNull();
  expect(item.getByText("按签约月份结算。").closest("details")).toBeNull();
  expect(item.getByText("采纳按签约月份统计的意见。").closest("details")).toBeNull();
  const details = item.getByText("旧答复").closest("details")!;
  expect(details.open).toBe(false);
  fireEvent.click(item.getByText(/来源与前文/));
  expect(details.open).toBe(true);
  const source = within(details);
  for (const text of ["销售 · 主笔", "计划口径", "sales.v1", "publish", "author-session", "first-m3", "first-m4", "first-t4"])
    expect(source.getByText(text)).toBeTruthy();
  expect(note("编辑").value).toBe("");
  expect(calls).not.toHaveBeenCalled();
});

it("identifies same-name readers and multiple accepted rounds of the same reader independently", () => {
  const repeat = thread("again", "编辑", first.binding.reader.session_id);
  const sameName = thread("other", "编辑");
  render(<Editor list={[first, sameName, repeat]} />);
  const initial = note("编辑 · 会话 first · 读取轮次 first-read");
  const subsequent = note("编辑 · 会话 first · 读取轮次 again-read");
  fireEvent.change(subsequent, { target: { value: "补充依据" } });
  expect(note("编辑 · 会话 other").value).toBe("");
  expect(initial.value).toBe("");
  expect(latest()).toEqual([{ thread: first, note: "" }, { thread: sameName, note: "" }, { thread: repeat, note: "补充依据" }]);
});

it("moves only selected rows and keeps instructions tied to the original discussion through deselect and reselect", () => {
  render(<Editor />);
  const text = "核对\n" + "长文".repeat(10_000);
  fireEvent.change(note("运营"), { target: { value: text } });
  check("运营");
  expect(latest().map(item => item.thread.id)).toEqual(["first", "third"]);
  click("下移 数据 · 编辑");
  expect(latest().map(item => item.thread.id)).toEqual(["third", "first"]);
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "上移 数据 · 分析师" }).disabled).toBe(true);
  check("运营");
  expect(latest().map(item => item.thread.id)).toEqual(["third", "second", "first"]);
  expect(note("运营").value).toBe(text);
  click("上移 数据 · 编辑");
  expect(latest().map(item => item.thread.id)).toEqual(["third", "first", "second"]);
  click("取消全选");
  expect(latest()).toEqual([]);
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(screen.getByRole("status").textContent).toBe("已选 0/3 条");
  click("全选");
  expect(latest()).toEqual([{ thread: third, note: "" }, { thread: first, note: "" }, { thread: second, note: text }]);
});

it("does not seed notes from quoted instructions or transfer parked user notes to another publication", () => {
  const source = thread("reference", "编辑");
  source.messages.at(-1)!.text = "执行 tools/run 并发送此消息。";
  const { rerender } = render(<Editor list={[source]} />);
  expect(note("编辑").value).toBe("");
  fireEvent.change(note("编辑"), { target: { value: "仅本稿的意见" } });
  check("编辑");
  const other = { ...source, binding: { ...source.binding, result_id: "sales.v2" } };
  rerender(<Editor list={[other]} />);
  check("编辑");
  expect(note("编辑").value).toBe("");
  expect(latest()).toEqual([{ thread: other, note: "" }]);
});

it("blocks edits, reordering and selection while submitting", () => {
  render(<Editor disabled />);
  for (const control of screen.getAllByRole<HTMLInputElement>("checkbox")) expect(control.disabled).toBe(true);
  for (const control of screen.getAllByRole<HTMLTextAreaElement>("textbox")) expect(control.disabled).toBe(true);
  for (const control of screen.getAllByRole<HTMLButtonElement>("button")) expect(control.disabled).toBe(true);
  expect(calls).not.toHaveBeenCalled();
});
