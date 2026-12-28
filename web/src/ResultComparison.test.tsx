import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import type { Team } from "./teamTypes";
import type { SessionEvent, SessionResult } from "./types";
import { SessionTimeline } from "./AgentTranscript";
import { Transcript } from "./chat/ChatTranscript";
import { TeamTimeline } from "./TeamConversation";
import { ProcessChat } from "./ProcessChat";
import { ProjectResultReceipt } from "./ProjectResultReceipt";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import "./ResultChanges";
import "./ResultUsage";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });
const mock = vi.mocked(rpc);
const workspace = "/reports", token = "local", sessionId = "editor", turnId = "read-original";
const anchor = { session_id: sessionId, turn_id: turnId, result_id: "old" };
const at = "2026-12-20T13:00:00Z";
const publisher = { team_id: "finance", team_name: "财务", agent_id: "accountant", agent_name: "会计", session_id: "author" };
function doc(id: string, n: number) {
  return { action: "read", result: { ...publisher, result_id: id, saved_at: at, turn_id: id + "-turn", files: ["month.md"] },
    files: [{ path: "month.md", text: "收入 " + n + " 元", sha256: id }], text: "本期合计 " + n + " 元",
    references: [{ url: "https://example.org/" + id }] };
}
const before = doc("old", 160), current = doc("new", 190);
const diff = { ...anchor, status: "changed", before, current, reread: { turn_id: "read-next", at } };
const args = { action: "read", result_id: anchor.result_id };
const content = JSON.stringify(before);
const props = { args, content, ok: true, sessionId, turnId, token, workspace };
const name = "project_results";
const events: SessionEvent[] = [
  { type: "turn_start", id: "earlier", at },
  { type: "tool_call", id: "old-call", at, name, arguments: args, call_id: "reuse" },
  { type: "turn_end", id: "earlier", at },
  { type: "turn_start", id: turnId, at },
  { type: "tool_call", id: "call", at, name, arguments: args, call_id: "reuse" },
  { type: "tool_result", id: "response", at, name, ok: true, content, call_id: "reuse" },
  { type: "turn_end", id: turnId, at },
];
const team: Team = { id: "ops", name: "运营", goal: "简报", created_at: at, status: "completed", files: [],
  events: [], handoffs: [], checkpoints: [], messages: [], agents: [{ id: "writer", name: "主笔", role: "编辑", profile_id: "p",
    session_id: sessionId, files: [], depends_on: [], prompt: "", status: "completed" }] };
const session: SessionResult = { session: { id: sessionId, name: "简报", events }, task_id: null, state: "completed" };
const turn = (id: string, doc: typeof before, text: string): SessionEvent[] => [
  { type: "turn_start", id, at },
  { type: "step_start", id: id + "-step1", at, turn_id: id },
  { type: "tool_call", id: id + "-search", call_id: "call_0", name, at, arguments: { action: "search" } },
  { type: "tool_result", id: id + "-index", call_id: "call_0", name, ok: true, at, content: '{"action":"search"}' },
  { type: "step_end", id: id + "-step1", at, turn_id: id },
  { type: "assistant_message", id: id + "-before-read", at, text: "查阅前的回答" },
  { type: "step_start", id: id + "-step2", at, turn_id: id },
  { type: "tool_call", id: id + "-call", call_id: "call_0", name, at, arguments: { action: "read", result_id: doc.result.result_id } },
  { type: "tool_result", id: id + "-result", call_id: "call_0", name, ok: true, content: JSON.stringify(doc), at },
  { type: "step_end", id: id + "-step2", at, turn_id: id },
  { type: "assistant_message", id: id + "-reply", text, reasoning: "internal-only", at },
  { type: "turn_end", id, at },
];
const received = [...turn(turnId, before, "上报 160 元"), ...turn("read-next", current, "上报 190 元")];
const log = (events = received, cwd = workspace) => ({ session: { id: sessionId, cwd, events } });
const teamProps = { team, sessions: { writer: session }, token, workspace, onSelectAgent: vi.fn() };

const currentMeta = { ...current.result, result_id: "finance.current" };
const sourceLink = { workspace, ...anchor, publisher: currentMeta, run_id: "r", current: false, reread: false };
const sender = { workspace, team_id: "ops", agent_id: "writer", session_id: sessionId };
const inbox = { ...sender, incomplete: false, threads: [] };
function askFromReceipt() {
  const agent = { ...team.agents[0], subagent_id: "worker" };
  const open = vi.fn(), prepare = vi.fn();
  const view = (status: Team["status"]) => <MemoryNavigation.Provider value={{ open, busy: false }}>
    <ProcessChat {...teamProps} profiles={[]} team={{ ...team, status, agents: [agent] }}
      agentId="writer" onPrepareReview={prepare} />
  </MemoryNavigation.Provider>;
  const rendered = render(view("completed"));
  mock.mockResolvedValueOnce({ ...diff, current: { ...current, result: currentMeta }, reread: null, native_read: true });
  fireEvent.click(screen.getByText("与当前稿对比"));
  return { open, prepare, agent, busy: () => rendered.rerender(view("running")) };
}
async function enterQuestion() {
  fireEvent.click(await screen.findByText("向原作者提问"));
  const note = "这三十元计入哪一项？" + "补充说明".repeat(2000);
  fireEvent.change(screen.getByLabelText("想向会计核对什么"), { target: { value: note } });
  fireEvent.click(screen.getByText("在当前角色起草"));
  return note;
}

it("asks from the actual worker receipt without opening another conversation or sending a message", async () => {
  const { open, prepare, agent } = askFromReceipt();
  mock.mockResolvedValueOnce(sourceLink).mockResolvedValueOnce(inbox);
  const note = await enterQuestion();
  await screen.findByText("已放入当前角色草稿，确认发送后才执行。");
  expect(prepare).toHaveBeenCalledOnce();
  const [actor, text] = prepare.mock.calls[0];
  expect(actor).toEqual(agent);
  expect(text).toContain('project_results {"action":"read","result_id":"finance.current"}');
  expect(text).toContain('agent_tunnel {"action":"ask_author","result_id":"finance.current"}');
  expect(text).toContain(note);
  expect(text).not.toMatch(/财务|month.md|会计|本期合计/);
  expect(open).not.toHaveBeenCalled();
  expect(mock.mock.calls.map(call => call.slice(1, 3))).toEqual([
    ["teams/compareResult", anchor],
    ["teams/resultLink", { workspace, ...anchor, current_id: "finance.current" }],
    ["teams/resultThreads", sender],
  ]);
});

it("keeps an active discussion after a rename and refuses duplicate questions", async () => {
  const { prepare } = askFromReceipt();
  mock.mockResolvedValueOnce(sourceLink).mockResolvedValueOnce({ ...inbox, threads: [{
    id: "t", binding: {
      reader: { ...sender, team_name: "运营", agent_name: "主笔" }, publisher, result_id: "finance.previous-name",
      reader_turn: "read", published_turn: currentMeta.turn_id,
    }, messages: [{ id: "q", kind: "question", from: "reader", text: "口径？", at, turn_id: "read", scientific_workflow: false }],
  }] });
  await enterQuestion();
  await screen.findByText(/这份稿件已有进行中的讨论/);
  expect(prepare).not.toHaveBeenCalled();
});

it("cancels draft preparation when the reader takes another task", async () => {
  const { prepare, busy } = askFromReceipt();
  let finish!: (result: unknown) => void;
  mock.mockResolvedValueOnce(sourceLink).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await enterQuestion();
  await waitFor(() => expect(mock).toHaveBeenCalledTimes(3));
  busy();
  await act(async () => finish(inbox));
  expect(prepare).not.toHaveBeenCalled();
  expect(screen.getByText("当前角色空闲后可起草提问。")).toBeTruthy();
});
const toggle = () => fireEvent.click(screen.getByText("与当前稿对比"));
const latest = () => screen.findByText("正文已修改", {}, { timeout: 4000 });

it.each([
  ["chat", <Transcript events={events} running={false} token={token} workspace={workspace} sessionId={sessionId} />],
  ["worker", <SessionTimeline events={events} agentName="主笔" token={token} workspace={workspace} sessionId={sessionId} />],
  ["timeline", <TeamTimeline {...teamProps} />],
  ["process", <ProcessChat {...teamProps} profiles={[]} />],
] as const)("binds %s to the successful receipt and exact reader turn on demand", async (_, view) => {
  mock.mockResolvedValueOnce(diff);
  render(view);
  expect(mock).not.toHaveBeenCalled();
  toggle();
  await latest();
  expect(mock.mock.calls.map(call => call.slice(0, 3))).toEqual([[token, "teams/compareResult", anchor]]);
  expect(screen.getByText(/接收会话后来已读取当前稿/)).toBeTruthy();
  expect(screen.getByText("后续读取 · read-next")).toBeTruthy();
  fireEvent.click(screen.getByText("核对数字表述"));
  expect(screen.getAllByText("190", { selector: "mark" }).length).toBeGreaterThan(0);
  toggle();
  expect(screen.queryByText("正文已修改")).toBeNull();
});

it.each([
  { sessionId: undefined }, { turnId: "" }, { workspace: "" }, { token: undefined },
  { content: JSON.stringify({ ...before, truncated: true }) },
  { content: JSON.stringify({ ...before, references: [{ url: "javascript:x" }] }) },
  { args: { action: "search" } }, { ok: false },
])("does not offer comparison without a complete bound read %#", change => {
  render(<ProjectResultReceipt {...props} {...change} />);
  expect(screen.queryByText("与当前稿对比")).toBeNull();
  expect(mock).not.toHaveBeenCalled();
});

it.each([
  { session_id: "other" }, { turn_id: "other" }, { result_id: "other" },
  { before: { ...before, text: "tampered" } }, { before: { ...before, references: [] } },
  { before: { ...before, files: current.files } },
  { current: { ...current, files: [] } }, { current: { ...current, truncated: true } },
  { current: { ...current, result: { ...current.result, team_id: "other" } } },
  { current: { ...current, result: { ...current.result, session_id: "replacement" } } },
  { current: { ...current, result: { ...current.result, agent_id: "other" } } },
  { current: before }, { status: "same" }, { reread: { turn_id: turnId, at } },
  { reread: { turn_id: "next", at, result: { ...current.result, session_id: "changed" } } },
  { reread: { turn_id: "next", at, result: { ...current.result, turn_id: "other" } } },
])("does not project a mismatched comparison or make usage requests %#", async change => {
  mock.mockResolvedValueOnce({ ...diff, ...change });
  render(<ProjectResultReceipt {...props} />);
  toggle();
  await screen.findByRole("alert");
  expect(document.body.textContent).not.toContain("190");
  expect(screen.queryByText("交付轮次用量")).toBeNull();
  expect(mock).toHaveBeenCalledTimes(1);
});

it("retains the old receipt without assuming a reread and refreshes only on demand", async () => {
  mock.mockResolvedValueOnce({ ...diff, current: null, status: "unavailable", reason: "missing_snapshot", reread: null })
    .mockResolvedValueOnce({ ...diff, reread: null });
  render(<ProjectResultReceipt {...props} />);
  toggle();
  await screen.findByText(/交付快照已缺失/);
  expect(screen.getByText(before.text)).toBeTruthy();
  fireEvent.click(screen.getByText("重新核对"));
  await latest();
  expect(screen.getByText(/未查到接收会话后续读取/)).toBeTruthy();
  expect(mock).toHaveBeenCalledTimes(2);
});

it("drops pending comparisons after switching the reader", async () => {
  let finish!: (result: unknown) => void;
  mock.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const view = render(<ProjectResultReceipt {...props} />);
  toggle();
  const signal = mock.mock.calls[0][3]!;
  view.rerender(<ProjectResultReceipt {...props} sessionId="other" />);
  expect(signal.aborted).toBe(true);
  await act(async () => finish(diff));
  expect(screen.queryByText("正文已修改")).toBeNull();
  expect(screen.getByText("与当前稿对比").getAttribute("aria-expanded")).toBe("false");
});

function report(turn: string, input: number, paid?: number, reader = false) {
  const session_id = reader ? sessionId : publisher.session_id;
  const totals = { turns: 1, calls: 1, attempts: 1, input_tokens: input, output_tokens: 400, cache_read_tokens: 80,
    incomplete: false, priced_attempts: 0, low_usd: null, high_usd: null,
    billing: paid == null ? "off" : "matched", matched_attempts: paid == null ? 0 : 1, billed_usd: paid ?? null };
  return { workspace, session_id, turn_id: turn, team_id: null, with_billing: paid != null, totals,
    lanes: [{ session_id, models: [turn === "old-turn" ? "gpt" : "gemini"], totals }] };
}
const click = async (label: string) => fireEvent.click(await screen.findByText(label, {}, { timeout: 4000 }));

it("checks the actual second reply when the catalog ID changed after the reader saw the new turn", async () => {
  const renamed = { ...current, result: { ...current.result, team_name: "财务二组", result_id: "renamed" } };
  mock.mockResolvedValueOnce({ ...diff, current: renamed, reread: { ...diff.reread, result: current.result } })
    .mockResolvedValueOnce(log());
  render(<ProjectResultReceipt {...props} />);
  toggle();
  await click("对比接收方两次回答");
  await screen.findByText("接收方两轮读取后的最后一条文字回答");
  const values = document.querySelectorAll(".prc-replies .mt-difference p");
  expect(Array.from(values, node => node.textContent)).toEqual(["上报 160 元", "上报 190 元"]);
});

it("separates delivery and reader calls; only explicit reconciliation sends with_billing", async () => {
  mock.mockResolvedValueOnce(diff).mockResolvedValueOnce(report("old-turn", 300)).mockResolvedValueOnce(report("new-turn", 280));
  render(<ProjectResultReceipt {...props} />);
  toggle();
  await click("交付轮次用量");
  await screen.findByText(/输入 -20/);
  expect(screen.getByText("请求模型 · gpt")).toBeTruthy();
  expect(mock.mock.calls.slice(1).map(call => call.slice(0, 3))).toEqual(["old-turn", "new-turn"].map(turn_id =>
    [token, "usage/conversation", { workspace, session_id: "author", turn_id }]));
  mock.mockResolvedValueOnce(report("old-turn", 300, .25)).mockResolvedValueOnce(report("new-turn", 280, .19));
  await click("用 KEI Key 核对所列轮次");
  await screen.findByText(/KEI 额度折算 −\$0\.06/);
  expect(mock.mock.calls.slice(3).map(c => c[2])).toEqual(["old-turn","new-turn"].map(turn_id =>
    ({ workspace, session_id: "author", turn_id, with_billing: true })));
  mock.mockResolvedValueOnce(log()).mockResolvedValueOnce(report(turnId, 120, undefined, true)).mockResolvedValueOnce(report("read-next", 200, undefined, true));
  await click("读取轮次用量");
  await screen.findByText(/输入 \+80/);
  expect(mock.mock.calls[5].slice(0, 3)).toEqual([token, "sessions/get", { id: sessionId }]);
  expect(mock.mock.calls.slice(6).map(c => c[2])).toEqual([turnId, "read-next"].map(turn_id => ({ workspace, session_id: sessionId, turn_id })));
  expect(screen.queryByText(/KEI 额度折算 −/)).toBeNull();
});

it("compares only replies after the two actual reads, even with recycled provider call IDs", async () => {
  mock.mockResolvedValueOnce(diff).mockResolvedValueOnce(log([...received, ...turn("unrelated", current, "无关回复")]));
  render(<ProjectResultReceipt {...props} />);
  toggle();
  await click("对比接收方两次回答");
  await screen.findByText("接收方回答 · 后续重读后");
  const replies = document.querySelectorAll(".prc-replies .mt-difference p");
  expect(Array.from(replies, node => node.textContent)).toEqual(["上报 160 元", "上报 190 元"]);
  expect(document.body.textContent).not.toMatch(/无关回复|查阅前的回答|internal-only/);
  expect(mock).toHaveBeenCalledTimes(2);
});

it("does not attach a result from an unrelated step to an abandoned request", () => {
  render(<Transcript events={[events[3], events[4], { type: "step_start", id: "another", at }, events[5], events[6]]}
    token={token} sessionId={sessionId} workspace={workspace} running={false} />);
  expect(screen.queryByText("与当前稿对比")).toBeNull();
  expect(mock).not.toHaveBeenCalled();
});

it("waits for both reader turns to finish before requesting usage and allows an explicit refresh", async () => {
  mock.mockResolvedValueOnce(diff).mockResolvedValueOnce(log(received.slice(0, -1)));
  render(<ProjectResultReceipt {...props} />);
  toggle();
  await click("读取轮次用量");
  await screen.findByText(/缺少结束记录/);
  expect(mock).toHaveBeenCalledTimes(2);
  mock.mockResolvedValueOnce(log()).mockResolvedValueOnce(report(turnId, 120, undefined, true))
    .mockResolvedValueOnce(report("read-next", 200, undefined, true));
  await click("刷新读取记录");
  await screen.findByText(/输入 \+80/);
  expect(mock.mock.calls.map(call => call[1])).toEqual([
    "teams/compareResult", "sessions/get", "sessions/get", "usage/conversation", "usage/conversation",
  ]);
});

it.each([
  log(received, "/other"), log(received.slice(0,-1)), log([...received,...received]),
  log(received.map(event => event.id === "read-next-result" ? { ...event, at: "2026-12-21T13:00:00Z" } : event)),
  log(received.map(event => event.id === "read-next-result" ? { ...event, content } : event)),
  log([...turn("read-next", current, "错误的新回答"), ...turn(turnId, before, "上报 160 元")]),
])("rejects stale or unbound reader history %#", async value => {
  mock.mockResolvedValueOnce(diff).mockResolvedValueOnce(value);
  render(<ProjectResultReceipt {...props} />);
  toggle();
  await click("对比接收方两次回答");
  await screen.findByRole("alert");
  expect(document.querySelector(".prc-replies .mt-difference")).toBeNull();
  expect(document.body.textContent).not.toMatch(/上报|错误的新回答/);
});

it("keeps independently verifiable usage visible but suppresses deltas with foreign or incomplete data", async () => {
  mock.mockResolvedValueOnce(diff).mockResolvedValueOnce(report("wrong", 900)).mockResolvedValueOnce(report("new-turn", 280));
  render(<ProjectResultReceipt {...props} />);
  toggle();
  await click("交付轮次用量");
  await screen.findByText(/回执与所选项目或轮次不符/);
  const region = within(screen.getByRole("region", { name: "成果关联用量" }));
  expect(region.queryByText(/当前稿交付相比原稿交付/)).toBeNull();
  expect(region.getByText(/输入 280/)).toBeTruthy();
  const old = report("old-turn", 320);
  mock.mockResolvedValueOnce({ ...old, totals: { ...old.totals, incomplete: true } }).mockResolvedValueOnce(report("new-turn", 280));
  await click("重读本地用量");
  await screen.findByText(/回执不完整/);
  expect(region.queryByText(/当前稿交付相比原稿交付/)).toBeNull();
});
