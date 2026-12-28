import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { EditionReview } from "./EditionReview";
import type { ResultThread } from "./resultThreadModel";

const calls = vi.hoisted(() => ({ source: vi.fn(), meter: vi.fn(), open: vi.fn() }));
vi.mock("./EditionUsage", () => ({ EditionUsage(props: object) {
  calls.meter(props);
  return <span>本稿协商用量</span>;
} }));
vi.mock("./ResultThreadSource", () => ({ ResultThreadSource(props: object) {
  calls.source(props);
  return <span>已核对提问依据</span>;
} }));

const publisher = { team_id: "author", team_name: "财务", agent_id: "owner", agent_name: "主笔", session_id: "source" };
type Message = ResultThread["messages"][number];
function conversation(id: string, team: string, teamName: string, text: [Message["kind"], string][]): ResultThread {
  const binding = {
    publisher, published_turn: "publish", result_id: "author.v1", reader_turn: id + "-0",
    reader: { team_id: team, team_name: teamName, agent_id: id, agent_name: "编辑", session_id: "reader-" + id },
  };
  return {
    id, binding, side: "publisher", messages: text.map(([kind, content], i) => ({
      id: id + "-m" + i, turn_id: id + "-" + i, from: kind === "reply" ? "publisher" : "reader",
      kind, text: content, at: "2026-11-26T10:2" + i + ":00Z", scientific_workflow: kind === "followup",
      reply_to: i > 0 ? id + "-m" + (i - 1) : null,
    })),
  };
}
const pending = conversation("op", "operations", "运营", [
  ["question", "月报样本来自哪个渠道？"], ["reply", "由入口 Beta 汇总。"], ["followup", "统计包含续签吗？"],
]);
const waiting = conversation("sales", "sales", "销售", [
  ["question", "退款多少？"], ["reply", "共退款两笔。"],
]);
const accepted = conversation("data", "data", "运营", [
  ["question", "订单在哪下载？"], ["reply", "报表中心。"], ["followup", "哪里看明细？"],
  ["reply", "进入订单明细。"], ["accept", "采纳明细口径。"],
]);
const closed = conversation("closed", "sales", "销售", [["question", "预算是否调整？"], ["close", "预算已冻结。"]]);
const threads = [pending, waiting, accepted, closed];
const props = { token: "local", workspace: "/reports", threads, incomplete: false, onOpen: calls.open, disabled: false };
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const query = (value: string) => fireEvent.change(screen.getByRole("searchbox"), { target: { value } });
afterEach(() => { cleanup(); vi.clearAllMocks(); });

it("shows the current direct exchange and decision for each channel, counts readers by team ID and keeps same-name roles distinct", () => {
  render(<EditionReview {...props} />);
  expect(screen.getByText("财务 · 主笔")).toBeTruthy();
  expect(screen.getByText("稿次 v1")).toBeTruthy();
  expect(screen.getByText("3 个读者团队 · 4 条协商 · 12 条消息")).toBeTruthy();
  expect(screen.getAllByRole("article")).toHaveLength(4);
  expect(screen.getByText("reader-op")).toBeTruthy();
  expect(screen.getByText("reader-data")).toBeTruthy();
  expect(screen.getByText("统计包含续签吗？")).toBeTruthy();
  expect(screen.queryByText("由入口 Beta 汇总。")).toBeNull();
  expect(screen.getByText("哪里看明细？")).toBeTruthy();
  expect(screen.getByText("进入订单明细。")).toBeTruthy();
  expect(screen.getByText("采纳明细口径。")).toBeTruthy();
  expect(screen.getByText("预算已冻结。")).toBeTruthy();
  expect(screen.queryByText("报表中心。")).toBeNull();
  expect(screen.getAllByText("科研工作流")).toHaveLength(2);
  const row = within(screen.getAllByRole("article")[0]);
  fireEvent.click(row.getByRole("button", { name: "查看前 2 条消息" }));
  expect(row.getAllByRole("listitem").map(li => li.querySelector("p")?.textContent)).toEqual(pending.messages.map(m => m.text));
  expect(Array.from(row.getByRole("list").querySelectorAll("svg")).map(svg => svg.getAttribute("data-action-icon")))
    .toEqual(["ask_author", "reply_thread", "followup_thread"]);
  fireEvent.click(row.getByRole("button", { name: "收起前文" }));
  expect(row.getAllByRole("listitem")).toHaveLength(1);
  expect(calls.open).not.toHaveBeenCalled();
  expect(calls.source).not.toHaveBeenCalled();
});

it("reveals earlier text matched by search and keeps metering scoped to the entire edition, even with no matches", () => {
  render(<EditionReview {...props} incomplete />);
  expect(screen.getByText(/部分协商无法核对/)).toBeTruthy();
  query("  ｂｅＴＡ  ");
  expect(screen.getAllByRole("article")).toHaveLength(1);
  expect(screen.getByText("月报样本来自哪个渠道？")).toBeTruthy();
  expect(screen.getByText("由入口 Beta 汇总。")).toBeTruthy();
  expect(screen.getByText("收起前文")).toBeTruthy();
  click("待确认 1");
  expect(screen.queryByRole("article")).toBeNull();
  expect(screen.getByText("没有匹配的协商。")).toBeTruthy();
  expect(calls.meter).toHaveBeenLastCalledWith({ token: props.token, workspace: props.workspace, threads, incomplete: true, disabled: false });
  click("清除筛选");
  query("销售");
  expect(screen.getAllByRole("article")).toHaveLength(2);
  click("已结束 1");
  expect(screen.getAllByRole("article")).toHaveLength(1);
  expect(screen.getByText("预算已冻结。")).toBeTruthy();
  expect(calls.open).not.toHaveBeenCalled();
  expect(calls.source).not.toHaveBeenCalled();
});

it("links each state only to its own verified conversation and blocks jumps while refreshing", () => {
  const view = render(<EditionReview {...props} />);
  for (const [status, action] of [["待答复", "去答复"], ["待确认", "去确认"], ["已采纳", "查看原协商"], ["已结束", "查看原协商"]]) {
    click(status + " 1");
    click(action);
  }
  expect(calls.open.mock.calls).toEqual(threads.map(thread => [thread]));
  view.rerender(<EditionReview {...props} disabled />);
  click("查看原协商");
  click("提问时的稿件与记忆");
  expect(calls.open).toHaveBeenCalledTimes(4);
  expect(calls.source).not.toHaveBeenCalled();
});

it("distinguishes new and previously closed discussions by the same reader in one session", async () => {
  const previous = { ...closed, binding: { ...closed.binding, reader: waiting.binding.reader } };
  render(<EditionReview {...props} threads={[waiting, previous]} />);
  expect(screen.getByText(waiting.binding.reader_turn)).toBeTruthy();
  expect(screen.getByText(previous.binding.reader_turn)).toBeTruthy();
  query(previous.binding.reader_turn);
  expect(screen.getAllByRole("article")).toHaveLength(1);
  click("提问时的稿件与记忆");
  await screen.findByText("已核对提问依据");
  expect(calls.source).toHaveBeenLastCalledWith({ binding: previous.binding, token: props.token, workspace: props.workspace });
  click("查看原协商");
  expect(calls.open).toHaveBeenCalledWith(previous);
});

it("opens the original evidence on demand and drops it on a new head, project or edition", async () => {
  const view = render(<EditionReview {...props} threads={[waiting]} />);
  click("提问时的稿件与记忆");
  await screen.findByText("已核对提问依据");
  expect(calls.source).toHaveBeenLastCalledWith({ binding: waiting.binding, token: props.token, workspace: props.workspace });
  click("待确认 1");
  const updated = { ...waiting, messages: waiting.messages.map(m => ({ ...m, id: "new-" + m.id,
    reply_to: m.reply_to && "new-" + m.reply_to })) };
  view.rerender(<EditionReview {...props} threads={[updated]} />);
  expect(screen.queryByText("已核对提问依据")).toBeNull();
  click("提问时的稿件与记忆");
  await screen.findByText("已核对提问依据");
  query("退款");
  view.rerender(<EditionReview {...props} workspace="/other" threads={[waiting]} />);
  expect(screen.queryByText("已核对提问依据")).toBeNull();
  expect((screen.getByRole("searchbox") as HTMLInputElement).value).toBe("");
  expect(screen.getByRole("button", { name: "全部 1" }).getAttribute("aria-pressed")).toBe("true");
  click("提问时的稿件与记忆");
  await screen.findByText("已核对提问依据");
  view.rerender(<EditionReview {...props} workspace="/other" threads={[{ ...waiting,
    binding: { ...waiting.binding, result_id: "author.v2" } }]} />);
  expect(screen.queryByText("已核对提问依据")).toBeNull();
  expect(screen.getByText("稿次 v2")).toBeTruthy();
});

it("keeps blank closures explicit and renders incoming markup as plain text", () => {
  const thread = conversation("x", "test", "外部", [["question", "<script>alert(1)</script>"], ["close", ""]]);
  const view = render(<EditionReview {...props} threads={[thread]} />);
  expect(screen.getByText("协商已结束。")).toBeTruthy();
  expect(screen.getByText("<script>alert(1)</script>")).toBeTruthy();
  expect(view.container.querySelector("script")).toBeNull();
  view.rerender(<EditionReview {...props} threads={[]} incomplete />);
  expect(screen.getByText("本稿暂无可核对的协商。")).toBeTruthy();
  expect(screen.queryByText("本稿协商用量")).toBeNull();
});
