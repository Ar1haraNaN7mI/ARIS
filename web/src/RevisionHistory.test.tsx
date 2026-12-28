import { StrictMode } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { RevisionHistory } from "./RevisionHistory";
import { RevisionDesk } from "./RevisionDesk";
import { revisionHistory } from "./revisionHistoryModel";
import type { ResultThread } from "./resultThreadModel";

vi.mock("./api", async original => ({ ...await original<typeof import("./api")>(), rpc: vi.fn() }));
const mock = vi.mocked(rpc);
afterEach(() => { cleanup(); vi.resetAllMocks(); localStorage.clear(); sessionStorage.clear(); });
const token = "local", workspace = "C:/figures", at = "2026-12-10T08:02:04Z";
const publisher = { team_id: "sales", agent_id: "lead", team_name: "销售", agent_name: "主笔", session_id: "original" };
const published_turn = "publish", result_id = "sales.v1";
function accepted(id: string): ResultThread {
  const reader = { ...publisher, team_name: "运营", team_id: "group-" + id, session_id: "reader-" + id };
  const messages = (["question", "reply", "followup", "reply", "accept"] as const).map((kind, i) => ({
    kind, id: id + i, turn_id: id + "-turn" + i, reply_to: i > 0 ? id + (i - 1) : null,
    at, scientific_workflow: false, text: "意见 " + id + i, from: kind === "reply" ? "publisher" as const : "reader" as const,
  }));
  return { id, messages, binding: { reader, publisher, reader_turn: messages[0].turn_id, published_turn, result_id }, side: "publisher" };
}
const threads = [accepted("a"), accepted("b"), accepted("c")];
const source = { token, workspace, threads, disabled: false };
const edition = { ...publisher, workspace, published_turn, result_id, threads, last_at: at, incomplete: false,
  counts: { teams: 3, threads: 3, messages: 15, pending_replies: 0, pending_confirmations: 0, accepted: 3, closed: 0 } };
const selection = (id: string) => ({ tunnel_id: id, reader_turn: id + "-turn0", question_id: id + "2",
  reply_id: id + "3", message_id: id + "4", note: "保留脚注 " + id });
const plan = { result_id, published_turn, current_id: "sales.v2", current_turn: "publish2", session_id: publisher.session_id,
  instruction: "沿用当季口径", items: [selection("c"), selection("b")] };
const agent = { id: publisher.agent_id, subagent_id: "worker", session_id: publisher.session_id };
const text = (body: unknown) => "【按采纳意见修订】\n" + JSON.stringify(body) + "\n按意见核对。";
const event = { at: "2026-12-11T09:00:10Z", agent_id: agent.id, kind: "edition_revision", message: "req" };
const message = { id: event.message, agent_id: agent.id, text: text(plan), at: "2026-12-11T09:00:09Z",
  source: "user", queued: false, cascade: false };
const team = { id: publisher.team_id, agents: [agent], events: [event], messages: [message] };
const anchor = (id: string) => ({ session_id: "reader-" + id, turn_id: id + "-turn0", result_id });
const before = { result: { ...publisher, result_id, turn_id: published_turn, files: [], saved_at: at },
  action: "read", text: "当月 15 单。", references: [], files: [] };
const current = { ...before, text: "当月 18 单。", result: { ...before.result, result_id: "sales.v3",
  turn_id: "publish3", saved_at: "2026-12-12T09:00:09Z" } };
const pair = { ...anchor("b"), before, current, status: "changed", native_read: true, reread: null };
const link = { ...anchor("b"), publisher: current.result, workspace, run_id: "run3", current: false, reread: false };
const click = (name = "修订派工记录") => fireEvent.click(screen.getByRole("button", { name }));
const compare = "协商原稿与当前交付对比";
const inspectLabel = "按意见核对改动";
const stamped = { ...plan, review_heading: "## 修订说明 · 123456abcdef" };
const withNotes = { ...team, messages: [{ ...message, text: text(stamped) }] };
const args = { workspace, team_id: publisher.team_id, agent_id: publisher.agent_id, session_id: publisher.session_id, request_id: "req" };
const statement = "已修改 · 正文 · 「18 单」 · 补入未结订单";
const inspection = {
  ...args, delivered_turn: "publish3", plan: stamped,
  before: { ...before, result: { ...before.result, result_id: "sales.v2", turn_id: "publish2" },
    text: "## 当月\n当月 17 单。\n不动\n旧注释" },
  after: { ...current, text: "## 当月\n当月 18 单。\n不动\n新注释\n\n" + stamped.review_heading + "\n1. " + statement +
    "\n2. 待确认 · 第三方口径" },
  review: { before_header: null, after_header: 6, entries: [
    { number: 1, statement, state: "located", side: "after", quote: "18 单", status: "已修改", line: 2 },
    { number: 2, statement: "待确认 · 第三方口径", state: "pending" },
  ] },
};
const readChanges = async (turns = ["publish3"]) => {
  mock.mockResolvedValueOnce({ ...args, turns }).mockResolvedValueOnce(inspection);
  click(inspectLabel);
  await screen.findByText("在改动中找到引文", {}, { timeout: 4500 });
};
const show = (next = team) => {
  mock.mockResolvedValueOnce({ team: next }).mockResolvedValueOnce(edition);
  render(<StrictMode><RevisionHistory {...source} /></StrictMode>);
  expect(mock).not.toHaveBeenCalled();
  click();
};

it("opens only the dispatched pair, marks additional changes locally, and adds just the requested items to a draft", async () => {
  mock.mockResolvedValueOnce({ team: withNotes }).mockResolvedValueOnce(edition);
  const submitting = vi.fn();
  render(<StrictMode><RevisionDesk {...source} onOpen={vi.fn()} onSubmitting={submitting} /></StrictMode>);
  click();
  fireEvent.click((await screen.findByText("2 条意见")).closest("summary")!);
  expect(mock).toHaveBeenCalledTimes(2);
  await readChanges();
  expect(screen.getByText("2 处改动 · 引文定位 1/2 条")).toBeTruthy();
  expect(screen.getByRole("group", { name: "修改前原文" }).textContent).toContain("17 单");
  expect(screen.getByRole("group", { name: "修改后原文" }).querySelector("mark")?.textContent).toBe("18 单");
  click("2 · 待核对");
  expect(screen.getByText("作者待确认")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("查找改动"), { target: { value: "新注释" } });
  click("标记到第 2 条");
  expect(screen.getByText("2 · 已标记")).toBeTruthy();
  click(inspectLabel);
  await readChanges();
  click("2 · 已标记");
  expect(screen.getByRole("group", { name: "修改后原文" }).textContent).toBe("新注释");
  click("取消标记");
  click("将第 2 条加入修订草稿");
  expect(screen.getByDisplayValue("保留脚注 b")).toBeTruthy();
  expect(screen.getAllByLabelText(/^补充要求/)).toHaveLength(1);
  fireEvent.change(screen.getByDisplayValue("保留脚注 b"), { target: { value: "我新写的要求" } });
  fireEvent.change(screen.getByLabelText(/^整稿要求/), { target: { value: "保持整体结构" } });
  click("1 · 已定位");
  click("将第 1 条加入修订草稿");
  expect(screen.getByDisplayValue("保持整体结构")).toBeTruthy();
  expect(screen.getByDisplayValue("我新写的要求")).toBeTruthy();
  expect(screen.getByDisplayValue("保留脚注 c")).toBeTruthy();
  expect(screen.queryByText("发送给原作者")).toBeNull();
  expect(submitting).not.toHaveBeenCalled();
  expect(mock.mock.calls.slice(2).map(c => c[1])).toEqual(
    ["teams/revisionTurns", "teams/revisionChanges", "teams/revisionTurns", "teams/revisionChanges"]);
}, 15_000);

it("clears a previous comparison while changing turns and retries the selected delivery only", async () => {
  show(withNotes);
  fireEvent.click((await screen.findByText("2 条意见")).closest("summary")!);
  await readChanges(["interrupted", "publish3"]);
  mock.mockRejectedValueOnce(new Error("该轮尚未交付。"));
  fireEvent.change(screen.getByRole("combobox", { name: "执行轮次" }), { target: { value: "interrupted" } });
  expect(screen.queryByText("在改动中找到引文")).toBeNull();
  await screen.findByText("该轮尚未交付。");
  mock.mockResolvedValueOnce(inspection);
  click("重新读取");
  await screen.findByText(/项目、作者或修订派工与回执不一致/);
  expect(mock.mock.calls.slice(-2).map(c => c[2])).toEqual(Array(2).fill({ ...args, delivered_turn: "interrupted" }));
  expect(screen.queryByText("在改动中找到引文")).toBeNull();
});

it("opens receipts for the displayed delivery only, without querying KEI or including an earlier continuation", async () => {
  show(withNotes);
  fireEvent.click((await screen.findByText("2 条意见")).closest("summary")!);
  await readChanges(["interrupted", "publish3"]);
  const prompt = JSON.stringify({ type: "aris.brief", agent_id: agent.id, instructions: [
    { id: message.id, to: agent.id, at: message.at, source: "user", text: text(stamped) },
  ] });
  const events = ["interrupted", "publish3"].flatMap(id => [
    { type: "turn_start", id },
    { type: "user_message", id: id + "-brief", text: prompt },
    { type: "step_start", id: id + "-step", turn_id: id },
    { type: "model_receipt", id: id + "-paid", turn_id: id, receipt: { status: "success", stage: "worker",
      call_id: id + "-call", attempt: 1, elapsed_ms: 34, route: "primary", usage: { model: "local", protocol: "responses" } } },
    { type: "assistant_message", id: id + "-answer", text: id === "publish3" ? inspection.after.text : "上一轮待补参数" },
    { type: "step_end", id: id + "-step", turn_id: id },
    { type: "turn_end", id },
  ].map(e => ({ ...e, at })));
  const methods = mock.mock.calls.map(c => c[1]);
  mock.mockResolvedValueOnce({ session: { id: publisher.session_id, cwd: workspace, events } });
  click("本轮模型回执与项目记忆");
  await screen.findByText("模型回执");
  expect(screen.getAllByText("作者本轮答复")).toHaveLength(1);
  expect(screen.queryByText("上一轮待补参数")).toBeNull();
  expect(mock.mock.calls.map(c => c[1])).toEqual([...methods, "sessions/get"]);
});

it("lazily verifies real events, preserves source order, deduplicates coverage and uses dispatch time", async () => {
  const earlier = { ...plan, instruction: "首次修订", current_id: result_id, current_turn: published_turn, items: [selection("b")] };
  const prior = { ...event, message: "previous", at: "2026-12-11T08:00:00Z" };
  show({ ...team, events: [prior, event], messages: [{ ...message, id: "previous", text: text(earlier), at: prior.at }, message] });
  await screen.findByText("可核对 2 次派工，覆盖 2/3 条已采纳意见。");
  expect(mock.mock.calls.map(([, method]) => method)).toEqual(["teams/inspect", "teams/resultEditions"]);
  expect(mock.mock.calls[0][2]).toEqual({ workspace, id: publisher.team_id });
  const newest = screen.getByText("2 条意见").closest("summary")!;
  expect(newest.querySelector("time")?.dateTime).toBe(event.at);
  expect(newest.textContent).toContain("旧稿意见用于新版");
  fireEvent.click(newest);
  expect(screen.getByText(plan.instruction)).toBeTruthy();
  expect(within(newest.closest("details")!).getAllByRole("listitem").map(row => row.textContent))
    .toEqual([expect.stringContaining("保留脚注 c"), expect.stringContaining("保留脚注 b")]);
  expect(screen.queryByText("意见 a4")).toBeNull();
  expect(screen.getByText("意见 c2")).toBeTruthy();
  expect(screen.queryByText("意见 c0")).toBeNull();
  expect(mock).toHaveBeenCalledTimes(2);
});

it("never treats a pasted plan, ordinary event or other publication as a dispatch", async () => {
  show({ ...team, events: [{ ...event, kind: "user_message" }, { ...event, message: "other" }],
    messages: [message, { ...message, id: "other", text: text({ ...plan, result_id: "sales.earlier" }) }] });
  await screen.findByText("本稿暂无可核对的修订派工。");
  expect(screen.queryByText(plan.instruction)).toBeNull();
  expect(screen.queryByText(compare)).toBeNull();
});

it("connects a dispatch to the exact worker brief, tool receipt, list position and model round only on request", async () => {
  const stamp = "2026-12-11T09:00:12Z";
  const working = "round12";
  const worker = { type: "aris.brief", agent_id: publisher.agent_id, instructions: [
    { id: message.id, source: "user", text: message.text, to: publisher.agent_id, at: message.at },
  ] };
  const receipt = { stage: "worker", status: "success", route: "primary", call_id: "api", assigned_model: "model",
    attempt: 1, elapsed_ms: 10, usage: { model: "model", requested_model: "model", reported_model: "model", protocol: "responses" } };
  const tool = { name: "agent_tunnel", call_id: "tool1" };
  const pointer = { id: "definition", updated_at: stamp };
  const events = [
    { type: "turn_start", id: working },
    { type: "user_message", id: "brief", text: "Use this brief. Later instructions take precedence.\n" + JSON.stringify(worker) },
    { type: "step_start", id: "step", turn_id: working },
    { type: "model_receipt", id: "paid", receipt, turn_id: working },
    { type: "tool_call", id: "call", ...tool, arguments: { action: "read_thread", tunnel_id: "b" } },
    { type: "tool_result", id: "result", ...tool, ok: true, content: JSON.stringify({
      type: "aris.result_thread", role: "publisher", thread: threads[1],
    }) },
    { type: "step_end", id: "step", turn_id: working },
    { type: "step_start", id: "final", turn_id: working },
    { type: "model_receipt", id: "paid2", receipt: { ...receipt, call_id: "api2" }, turn_id: working },
    { type: "assistant_message", id: "response", text: "第二项已补充统计口径。" },
    { type: "memory_trace", id: "trace", turn_id: working, assistant_id: "response",
      references: [{ ...pointer, provided: true, searched: false, cited: true }] },
    { type: "step_end", id: "final", turn_id: working },
    { type: "turn_end", id: working },
  ].map(item => ({ at: stamp, ...item }));
  show();
  const row = (await screen.findByText("2 条意见")).closest("summary")!;
  fireEvent.click(row);
  expect(mock).toHaveBeenCalledTimes(2);
  mock.mockResolvedValueOnce({ session: { id: publisher.session_id, cwd: workspace, events } });
  click("作者查阅与模型回执");
  expect(await screen.findByText("有查阅回执的意见 1/2 条")).toBeTruthy();
  expect(screen.getByText(/查阅第 2 条/)).toBeTruthy();
  expect(screen.getByText("模型回执")).toBeTruthy();
  expect(mock.mock.calls.map(c => c[1])).toEqual(["teams/inspect", "teams/resultEditions", "sessions/get"]);
  fireEvent.click(screen.getByText("作者本轮答复与项目记忆"));
  expect(screen.getByText("第二项已补充统计口径。")).toBeTruthy();
  expect(mock).toHaveBeenCalledTimes(3);
  mock.mockResolvedValueOnce({ workspace, references: [{ ...pointer, title: "统计口径", content: "按到账日", current: false, version: 2 }] });
  fireEvent.click(await screen.findByRole("button", { name: "项目记忆 · 明确引用 1/1" }));
  await screen.findByText("按到账日");
  expect(mock.mock.calls.at(-1)?.slice(1, 3)).toEqual(["projectMemory/resolveReferences", { references: [pointer] }]);
  expect(screen.getByText("此后已更新")).toBeTruthy();
  expect(screen.getByText("版本历史 · v2")).toBeTruthy();
  click("作者查阅与模型回执");
  mock.mockResolvedValueOnce({ session: { id: publisher.session_id, cwd: "other", events } });
  click("作者查阅与模型回执");
  await screen.findByText("作者会话或项目已变化，请刷新派工记录。");
  expect(screen.queryByText("模型回执")).toBeNull();
});

const read = (item: unknown) => {
  mock.mockResolvedValueOnce({ team: item }).mockResolvedValueOnce(edition);
  return revisionHistory(token, workspace, threads, new AbortController().signal);
};

it("rejects ambiguous event IDs, other actors, queued, cascaded and admin-authored messages", async () => {
  for (const bad of [
    { events: [event, event] }, { messages: [message, message] }, { events: [{ ...event, at: "unknown" }] },
    { events: [{ ...event, agent_id: "not-author" }] },
    ...[{ source: "admin" }, { source: null }, { queued: true }, { cascade: true }, { agent_id: "not-author" },
      { text: "x\n" + message.text }, { text: "【按采纳意见修订】\n{" }].map(change => ({ messages: [{ ...message, ...change }] })),
  ]) expect((await read({ ...team, ...bad })).records).toEqual([]);
});

it("hides the entire dispatch if an identifier or a single selected source fails to match", async () => {
  for (const bad of [
    { items: [] }, { session_id: "archived" }, { published_turn: "new" }, { current_id: "other.v2" },
    { current_turn: "later", current_id: result_id }, { instruction: null },
    ...[{ ...selection("c") }, { question_id: "b0" }, { reply_id: "b1" }, { message_id: "c4" }, { reader_turn: "b-turn1" },
      { tunnel_id: "a" }, { note: 5 }].map(change => ({ items: [selection("c"), { ...selection("b"), ...change }] })),
  ]) {
    const result = await read({ ...team, messages: [{ ...message, text: text({ ...plan, ...bad }) }] });
    expect(result).toMatchObject({ records: [], incomplete: true, covered: 0 });
  }
});

it("refuses archived, reused, duplicate and admin identities or a changed edition", async () => {
  for (const change of [{ archived: true }, { id: "other" }, { agents: [agent, agent] },
    { agents: [{ ...agent, session_id: "new" }] }, { admin: { session_id: publisher.session_id } }]) {
    mock.mockResolvedValueOnce({ team: { ...team, ...change } });
    await expect(revisionHistory(token, workspace, threads, new AbortController().signal)).rejects.toThrow("原作者");
  }
  mock.mockResolvedValueOnce({ team }).mockResolvedValueOnce({ ...edition, workspace: "foreign" });
  await expect(revisionHistory(token, workspace, threads, new AbortController().signal)).rejects.toThrow();
  const modified = structuredClone(edition);
  modified.threads[1].messages[2].text = "替换的提问";
  mock.mockResolvedValueOnce({ team }).mockResolvedValueOnce(modified);
  await expect(revisionHistory(token, workspace, threads, new AbortController().signal)).rejects.toThrow("协商记录已变化");
});

it("compares verified documents via a selected reader only and explains intervening revisions", async () => {
  show();
  mock.mockResolvedValueOnce(pair).mockResolvedValueOnce(link);
  await screen.findByText(compare);
  click(compare);
  await screen.findByText("正文有变化", {}, { timeout: 4_000 });
  expect(screen.getByText(/对比也包含派工前的变动/)).toBeTruthy();
  expect(mock.mock.calls.slice(2).map(call => call.slice(1, 3))).toEqual([
    ["teams/compareResult", anchor("b")], ["teams/resultLink", { ...anchor("b"), current_id: current.result.result_id, workspace }],
  ]);
  click("正文已修改");
  expect(screen.getByRole("region", { name: "成果差异" }).textContent).toContain("18");
});

it("rejects an unrelated current delivery or foreign workspace during comparison", async () => {
  show();
  mock.mockResolvedValueOnce(pair).mockResolvedValueOnce({ ...link, workspace: "another" });
  await screen.findByText(compare);
  click(compare);
  await screen.findByRole("alert");
  expect(screen.queryByRole("region", { name: "成果差异" })).toBeNull();
  expect(screen.queryByText("publish3")).toBeNull();
});

it("cancels a stale load on refresh, never polls closed panels and drops earlier project results", async () => {
  let finish!: (result: unknown) => void;
  const first = new Promise(resolve => { finish = resolve; });
  mock.mockReturnValueOnce(first).mockResolvedValueOnce({ team }).mockResolvedValueOnce(edition);
  const { rerender } = render(<RevisionHistory {...source} />);
  rerender(<RevisionHistory {...source} refresh="r1" />);
  expect(mock).not.toHaveBeenCalled();
  click();
  await waitFor(() => expect(mock).toHaveBeenCalledOnce());
  rerender(<RevisionHistory {...source} refresh="r2" />);
  await screen.findByText(plan.instruction);
  expect(mock.mock.calls[0][3]?.aborted).toBe(true);
  rerender(<RevisionHistory {...source} workspace="D:/reports" />);
  await act(async () => finish({ team }));
  expect(mock).toHaveBeenCalledTimes(3);
  expect(screen.queryByText(plan.instruction)).toBeNull();
  expect(screen.getByRole("button", { name: "修订派工记录" }).getAttribute("aria-expanded")).toBe("false");
});
