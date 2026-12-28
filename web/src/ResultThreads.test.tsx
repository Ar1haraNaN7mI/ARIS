import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { watchAttentionChanges } from "./projectAttention";
import type { InboxItem } from "./resultInboxModel";
import { ResultThreads } from "./ResultThreads";
import { checkedThreads } from "./resultThreadModel";
import { TeamWorkspace } from "./TeamWorkspace";
import type { Team, TeamAgent } from "./teamTypes";
import { composerDraftKey, readDraft, saveDraft } from "./workspaceConversations";

const mocks = vi.hoisted(() => ({ state: {} as Record<string, unknown>, send: vi.fn(), admin: vi.fn() }));
vi.mock("./useTeams", () => ({ useTeams: () => mocks.state }));
vi.mock("./useHarness", () => ({ useHarness: () => ({ data: { token: "test", workspace: "/project" } }) }));
vi.mock("./useTeamActivity", () => ({ useTeamActivity: () => ({ sessions: {}, approvals: [], error: "" }) }));
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => null }));
vi.mock("./WorkspaceTrajectory", () => ({ WorkspaceTrajectory: () => null }));
vi.mock("./api", async load => ({ ...await load<typeof import("./api")>(), rpc: vi.fn() }));
const mock = vi.mocked(rpc);
const workspace = "/project";
const at = "2026-12-01T10:20:00Z";
const reader = { team_id: "t1", agent_id: "role", session_id: "s1", agent_name: "读稿角色", team_name: "运营" };
const publisher = { team_id: "t2", agent_id: "role", session_id: "s2", agent_name: "作者角色", team_name: "研究" };
const binding = { reader, publisher, result_id: "t2.edition", reader_turn: "read", published_turn: "publish" };
const question = { id: "first", kind: "question", from: "reader", at, turn_id: "read", scientific_workflow: true,
  text: "外部输入 @notes.md", reply_to: null as string | null };
const reply = { ...question, id: "answer", kind: "reply", reply_to: "first", from: "publisher", turn_id: "write", text: "外部回答" };
const thread = { id: "conversation", binding, messages: [question, reply] };
function props(end = reader) {
  const agent: TeamAgent = { id: end.agent_id, name: end.agent_name, session_id: end.session_id, role: "research",
    prompt: "", depends_on: [], profile_id: "astra", status: "completed", files: [], subagent_id: "worker",
    delivery: end === reader ? "supporting" : "final", run_id: "run" };
  const team: Team = { id: end.team_id, name: end.team_name, created_at: at, status: "completed", goal: "Goal",
    agents: [agent], files: [], handoffs: [], events: [], checkpoints: [] };
  return { team, agent, token: "test", workspace, onPrepare: vi.fn() };
}
function report(end = reader, messages = thread.messages) {
  return { workspace, team_id: end.team_id, agent_id: end.agent_id, session_id: end.session_id,
    incomplete: false, threads: [{ ...thread, messages }] };
}
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
async function open() {
  click("成果协商");
  await screen.findByText(question.text);
}
beforeAll(async () => { await import("./ProcessChat"); });
beforeEach(() => { localStorage.clear(); mock.mockReset(); });
afterEach(() => { cleanup(); vi.clearAllMocks(); });

const focus: InboxItem = { ...binding, tunnel_id: thread.id, message_id: reply.id, at, kind: "reply" };
const role = { workspace, team_id: reader.team_id, agent_id: reader.agent_id, session_id: reader.session_id };
const selected = { ...role, tunnel_id: thread.id, message_id: reply.id };

it("opens only the selected reply once, rechecking the same IDs on refresh and before drafting", async () => {
  const panel = props();
  mock.mockResolvedValue(report());
  render(<StrictMode><ResultThreads {...panel} focus={focus} /></StrictMode>);
  expect((await screen.findByText(reply.text)).closest("li")?.getAttribute("aria-current")).toBe("true");
  expect(screen.queryByText(question.text)).toBeNull();
  click("查看前 1 条消息");
  expect(screen.getByText(question.text)).toBeTruthy();
  expect(mock).toHaveBeenCalledOnce();
  click("刷新协商");
  await waitFor(() => expect(screen.queryByText("正在读取协商记录…")).toBeNull());
  expect(panel.onPrepare).not.toHaveBeenCalled();
  click("请本角色采纳");
  await waitFor(() => expect(panel.onPrepare).toHaveBeenCalledOnce());
  expect(panel.onPrepare).toHaveBeenCalledWith(expect.stringContaining('"tunnel_id":"conversation","reply_to":"answer"'));
  expect(mock).toHaveBeenCalledTimes(3);
  for (const call of mock.mock.calls) expect(call).toEqual(["test", "teams/resultThreads", selected, expect.any(AbortSignal)]);
});

it.each(["question", "followup"] as const)("opens an incoming %s for its original publisher after navigation unlocks", async kind => {
  const panel = props(publisher);
  const last = kind === "question" ? question : { ...question, kind, id: "again", reply_to: reply.id, text: "口径是否一致？" };
  mock.mockResolvedValue(report(publisher, kind === "question" ? [question] : [question, reply, last]));
  const item = { ...focus, kind, message_id: last.id };
  const page = render(<ResultThreads {...panel} focus={item} disabled />);
  expect(await screen.findByText("空闲后自动读取协商…")).toBeTruthy();
  expect(mock).not.toHaveBeenCalled();
  page.rerender(<ResultThreads {...panel} focus={item} />);
  await screen.findByText(last.text);
  expect(screen.getByRole("button", { name: "请本角色答复" })).toBeTruthy();
  expect(mock).toHaveBeenCalledOnce();
  expect(mock).toHaveBeenCalledWith("test", "teams/resultThreads", {
    workspace, team_id: publisher.team_id, agent_id: publisher.agent_id, session_id: publisher.session_id,
    tunnel_id: thread.id, message_id: last.id,
  }, expect.any(AbortSignal));
  expect(panel.onPrepare).not.toHaveBeenCalled();
});

it("keeps an expired selection closed to other transcripts until explicitly switching to all", async () => {
  const dirty = vi.fn();
  const unwatch = watchAttentionChanges(dirty);
  try {
    mock.mockResolvedValueOnce({ ...report(), threads: [] }).mockResolvedValueOnce(report());
    render(<StrictMode><ResultThreads {...props()} focus={focus} /></StrictMode>);
    expect((await screen.findByRole("alert")).textContent).toMatch(/已变化或已处理/);
    expect(mock).toHaveBeenCalledOnce();
    expect(dirty).toHaveBeenCalledOnce();
    expect(dirty).toHaveBeenCalledWith(workspace, "settings");
    click("查看全部协商");
    await screen.findByText(question.text);
    expect(mock).toHaveBeenCalledTimes(2);
    expect(mock).toHaveBeenLastCalledWith("test", "teams/resultThreads", role, expect.any(AbortSignal));
  } finally {
    unwatch();
  }
});

it.each([
  { ...report(), incomplete: true }, { ...report(), threads: [thread, { ...thread, id: "other" }] },
  { ...report(), threads: [{ ...thread, id: "other" }] },
  { ...report(), threads: [{ ...thread, binding: { ...binding, publisher: { ...publisher, session_id: "other" } } }] },
  { ...report(), threads: [{ ...thread, binding: { ...binding, result_id: "t2.other" } }] },
  { ...report(), threads: [{ ...thread, binding: { ...binding, published_turn: "other" } }] },
  report(reader, [question, { ...reply, id: "other" }]),
  report(reader, [question, { ...reply, at: "2026-12-01T10:21:00Z" }]),
  report(reader, [question, { ...reply, kind: "close" }]),
])("hides unrelated or stale inbox contents (%#)", async response => {
  mock.mockResolvedValueOnce(response);
  render(<ResultThreads {...props()} focus={focus} />);
  await screen.findByRole("alert");
  expect(screen.queryByText(reply.text)).toBeNull();
  expect(screen.queryByText("请本角色采纳")).toBeNull();
  expect(mock).toHaveBeenCalledOnce();
});

it("rejects a wrong recipient before reading and ignores a late result after switching projects", async () => {
  const panel = props();
  const page = render(<ResultThreads {...props(publisher)} focus={focus} />);
  await screen.findByRole("alert");
  expect(mock).not.toHaveBeenCalled();
  let finish!: () => void;
  mock.mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(report()); }));
  page.rerender(<ResultThreads {...panel} focus={focus} />);
  await waitFor(() => expect(mock).toHaveBeenCalledOnce());
  page.rerender(<ResultThreads {...panel} workspace="/other" />);
  expect(mock.mock.calls[0][3]?.aborted).toBe(true);
  await act(async () => finish());
  expect(screen.queryByText(reply.text)).toBeNull();
  expect(mock).toHaveBeenCalledOnce();
});

it("drops a changed transcript on focused draft verification even if the head matches", async () => {
  const panel = props();
  mock.mockResolvedValueOnce(report()).mockResolvedValueOnce(report(reader, [{ ...question, text: "其他内容" }, reply]));
  render(<ResultThreads {...panel} focus={focus} />);
  await screen.findByText(reply.text);
  click("请本角色追问");
  await screen.findByRole("alert");
  expect(screen.queryByText(reply.text)).toBeNull();
  expect(panel.onPrepare).not.toHaveBeenCalled();
});

it("cancels a focused draft when busy and never repeats it on unlock", async () => {
  const panel = props();
  let finish!: () => void;
  mock.mockResolvedValueOnce(report()).mockImplementationOnce(() =>
    new Promise(resolve => { finish = () => resolve(report()); }));
  const page = render(<ResultThreads {...panel} focus={focus} />);
  await screen.findByText(reply.text);
  click("请本角色采纳");
  page.rerender(<ResultThreads {...panel} focus={focus} disabled />);
  expect(mock.mock.calls[1][3]?.aborted).toBe(true);
  page.rerender(<ResultThreads {...panel} focus={focus} />);
  await act(async () => finish());
  expect(panel.onPrepare).not.toHaveBeenCalled();
  expect(mock).toHaveBeenCalledTimes(2);
  expect(screen.getByText("当前角色状态已变化，请稍后重新起草。")).toBeTruthy();
});

const edition = { ...publisher, turn_id: binding.published_turn, result_id: binding.result_id, files: [], saved_at: at };
const before = { action: "read", result: edition, text: "当时稿的统计范围", files: [], references: [] };
const comparison = { session_id: reader.session_id, turn_id: binding.reader_turn, result_id: binding.result_id,
  native_read: true, before, status: "changed", current: { text: "后来改稿的范围" } };
const originalRead = { type: "tool_result", id: "result", name: "project_results", call_id: "call", ok: true,
  content: JSON.stringify(before), at };
const trace = { type: "memory_trace", id: "trace", turn_id: "read", assistant_id: "answer", at, references: [
  { id: "unrelated", updated_at: at, provided: true },
  { id: "other", updated_at: at, via_results: [{ ...edition, turn_id: "other", relation: "searched" }] },
  { id: "shared", updated_at: at, via_results: [{ ...edition, relation: "cited" },
    { ...edition, team_name: "同轮其他团队", result_id: "other.edition", relation: "result" }] },
] };
const savedLog = { id: reader.session_id, cwd: workspace, events: [
  { type: "turn_start", id: "read", at },
  { type: "tool_call", id: "input", call_id: "call", name: "project_results", arguments: { action: "read", result_id: binding.result_id }, at },
  originalRead, { type: "assistant_message", id: "answer", text: "读者的其他内容", at },
  trace, { type: "turn_end", id: "read", at },
] };

it.each([reader, publisher])("shows only versions carried by the exact publication on the $team_id side", async who => {
  const note = { id: "shared", updated_at: at };
  mock.mockResolvedValueOnce(report(who)).mockResolvedValueOnce(comparison)
    .mockResolvedValueOnce({ session: savedLog })
    .mockResolvedValueOnce({ workspace, references: [{ ...note, title: "签约口径", version: 3, current: false, content: "按签约日" }] });
  render(<ResultThreads {...props(who)} />);
  await open();
  expect(mock).toHaveBeenCalledOnce();
  click("提问时的稿件与记忆");
  await screen.findByText(before.text);
  expect(screen.queryByText("读者的其他内容")).toBeNull();
  expect(screen.queryByText(comparison.current.text)).toBeNull();
  expect(mock).toHaveBeenCalledTimes(3);
  fireEvent.click(screen.getByText(/项目记忆 · 1 条/));
  await screen.findByText("版本历史 · v3");
  expect(screen.getByText("提问时随稿传递的记忆")).toBeTruthy();
  expect(screen.queryByText(/同轮其他团队/)).toBeNull();
  expect(mock.mock.calls.slice(1).map(call => call.slice(1, 3))).toEqual([
    ["teams/compareResult", { session_id: "s1", turn_id: "read", result_id: "t2.edition" }],
    ["sessions/get", { id: "s1" }], ["projectMemory/resolveReferences", { references: [note] }],
  ]);
});

it.each([
  { ...savedLog, cwd: "another-project" }, { ...savedLog, archived: true },
  { ...savedLog, events: savedLog.events.filter(row => row !== originalRead) },
  { ...savedLog, events: savedLog.events.map(row => row === originalRead
    ? { ...row, content: JSON.stringify({ ...before, text: "不同内容" }) } : row) },
])("hides unverified draft and memory after a reader snapshot change %#", async session => {
  mock.mockResolvedValueOnce(report()).mockResolvedValueOnce(comparison).mockResolvedValueOnce({ session });
  render(<ResultThreads {...props()} />);
  await open();
  click("提问时的稿件与记忆");
  await screen.findByText(/原读取回执与协商记录不符/);
  expect(screen.queryByText(before.text)).toBeNull();
  expect(screen.queryByText(/项目记忆 ·/)).toBeNull();
});

it.each([
  { who: publisher, button: "请本角色答复", tool: "reply_thread", last: "first" },
  { who: reader, button: "请本角色追问", tool: "reply_thread", last: "answer" },
  { who: reader, button: "请本角色采纳", tool: "accept_thread", last: "answer" },
  { who: publisher, button: "请本角色结束协商", tool: "close_thread", last: "first" },
])("prepares $button in the active worker's composer, preserving edits without sending", async ({ who, button, tool, last }) => {
  const { team, agent } = props(who);
  const target = report(who, who === reader ? [question, reply] : [question]);
  const key = composerDraftKey(workspace, team.id, agent.id);
  saveDraft(key, "未发草稿");
  mocks.state = { team, teams: [team], admin: mocks.admin, message: mocks.send, select: vi.fn(), loading: false,
    busy: false, error: "", config: { configured: true, profiles: [{ id: "astra", name: "Astra", model: "astra", family: "gpt" }] } };
  let finish!: () => void;
  let lookups = 0;
  mock.mockImplementation(async (_token, method) => {
    if (method !== "teams/resultThreads") return { templates: [] };
    if (++lookups === 2) await new Promise<void>(resolve => { finish = resolve; });
    return target;
  });
  const page = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(page.container.querySelector(".lp-session-row")!);
  expect(lookups).toBe(0);
  const composer = screen.getByLabelText("发送给 " + who.agent_name) as HTMLTextAreaElement;
  expect(composer.value).toBe("未发草稿");
  await open();
  expect(lookups).toBe(1);
  if (who === publisher) expect(screen.queryByText("请本角色采纳")).toBeNull();
  fireEvent.change(screen.getByLabelText("给当前角色的补充意见"), { target: { value: "补充实验细节" } });
  click(button);
  expect(lookups).toBe(2);
  fireEvent.change(composer, { target: { value: "未发草稿已修改" } });
  await act(async () => finish());
  await waitFor(() => expect(composer.value).toContain('"action":"' + tool + '"'));
  expect(composer.value.startsWith("未发草稿已修改\n\n")).toBe(true);
  expect(readDraft(key)).toBe(composer.value);
  expect(composer.value).toContain('"action":"read_thread","tunnel_id":"conversation"');
  expect(composer.value.includes('"include_original":true')).toBe(tool === "reply_thread");
  expect(screen.getByText(/有其他草稿在前/)).toBeTruthy();
  click("本轮只协商");
  expect(composer.value.startsWith("【仅协商，保留原交付】\n未发草稿已修改")).toBe(true);
  click("移除首行");
  expect(composer.value).not.toContain("【仅协商，保留原交付】");
  expect(composer.value).toContain('"tunnel_id":"conversation","reply_to":"' + last + '"');
  expect(composer.value).toContain('"result_id":"t2.edition","reader_turn":"read","published_turn":"publish"');
  expect(composer.value).toContain("补充实验细节");
  expect(composer.value).not.toMatch(/外部|角色|@notes|研究|运营/);
  expect(lookups).toBe(2);
  expect(mocks.send).not.toHaveBeenCalled();
  expect(mocks.admin).not.toHaveBeenCalled();
});

it("loads usage only on demand, matching each message to the sender's original session and turn", async () => {
  const panel = props();
  mock.mockResolvedValueOnce(report()).mockRejectedValue(new Error("用量离线"));
  render(<ResultThreads {...panel} />);
  await open();
  expect(mock).toHaveBeenCalledTimes(1);
  expect(mock).toHaveBeenCalledWith("test", "teams/resultThreads",
    { workspace, team_id: "t1", agent_id: "role", session_id: "s1" }, expect.any(AbortSignal));
  expect(screen.getAllByText("科研工作流")).toHaveLength(2);
  const toggles = screen.getAllByRole("button", { name: "本轮用量" });
  for (const [i, message] of [question, reply].entries()) {
    fireEvent.click(toggles[i]);
    await screen.findByText("用量离线");
    expect(mock).toHaveBeenLastCalledWith("test", "usage/conversation", {
      workspace, session_id: i === 0 ? "s1" : "s2", turn_id: message.turn_id,
    }, expect.any(AbortSignal));
  }
});

function usage(session_id: string, turn_id: string, input_tokens: number, paid?: number) {
  const totals = { turns: 1, calls: 1, attempts: 1, input_tokens, output_tokens: 20, cache_read_tokens: 5,
    incomplete: false, priced_attempts: 0, low_usd: null, high_usd: null,
    billing: paid == null ? "off" : "matched", matched_attempts: paid == null ? 0 : 1, billed_usd: paid ?? null };
  return { workspace, session_id, turn_id, team_id: null, with_billing: paid != null, totals,
    lanes: [{ session_id, models: [session_id === reader.session_id ? "gemini" : "gpt"], totals }] };
}

it("compares question and reply from the publisher side, querying KEI only on a second click", async () => {
  const accepted = { ...question, id: "end", kind: "accept", reply_to: reply.id, turn_id: "ack", text: "" };
  mock.mockResolvedValueOnce(report(publisher, [question, reply, accepted]))
    .mockResolvedValueOnce(usage("s1", "read", 170)).mockResolvedValueOnce(usage("s2", "write", 220));
  render(<ResultThreads {...props(publisher)} />);
  await open();
  expect(mock).toHaveBeenCalledOnce();
  expect(screen.getByRole("button", { name: "对照问答用量" }).closest("li")?.textContent).toContain(reply.text);
  click("对照问答用量");
  await screen.findByText(/作者 · 作者角色 · 答复相比读者 · 读稿角色 · 提问.*输入 \+50/);
  const turns = [{ workspace, session_id: "s1", turn_id: "read" }, { workspace, session_id: "s2", turn_id: "write" }];
  expect(mock.mock.calls.slice(1).map(call => call.slice(0, 3))).toEqual(turns.map(target => ["test", "usage/conversation", target]));
  mock.mockResolvedValueOnce(usage("s1", "read", 170, .25)).mockResolvedValueOnce(usage("s2", "write", 220, .19));
  click("用 KEI Key 核对所列轮次");
  await screen.findByText(/KEI 额度折算 −\$0\.06/);
  expect(mock.mock.calls.slice(3).map(call => call[2])).toEqual(turns.map(target => ({ ...target, with_billing: true })));
  click("对照问答用量");
  expect(screen.queryByText(/额度折算/)).toBeNull();
});

it("pairs a focused answer with the hidden followup, keeping its usage mounted across history changes", async () => {
  const again = { ...question, kind: "followup", id: "again", turn_id: "shared", reply_to: reply.id, text: "追问内容" };
  const last = { ...reply, id: "last", turn_id: "shared", reply_to: again.id, text: "追问的答复" };
  mock.mockResolvedValueOnce(report(reader, [question, reply, again, last]))
    .mockResolvedValueOnce(usage("s1", "shared", 100)).mockResolvedValueOnce(usage("s2", "shared", 310));
  render(<StrictMode><ResultThreads {...props()} focus={{ ...focus, message_id: last.id }} /></StrictMode>);
  await screen.findByText(last.text);
  expect(screen.queryByText(again.text)).toBeNull();
  expect(mock).toHaveBeenCalledOnce();
  click("对照问答用量");
  await screen.findByText(/答复相比读者 · 读稿角色 · 追问.*输入 \+210/);
  expect(mock.mock.calls.slice(1).map(call => call[2])).toEqual(["s1", "s2"].map(session_id =>
    ({ workspace, session_id, turn_id: "shared" })));
  click("查看前 3 条消息");
  expect(screen.getAllByRole("button", { name: "对照问答用量" })).toHaveLength(2);
  click("收起前文");
  expect(screen.getByText(/输入 \+210/)).toBeTruthy();
  expect(mock).toHaveBeenCalledTimes(3);
  click("查看前 3 条消息");
  mock.mockResolvedValueOnce(usage("s1", "read", 100)).mockResolvedValueOnce(usage("s2", "write", 180));
  fireEvent.click(screen.getAllByRole("button", { name: "对照问答用量" })[0]);
  await screen.findByText(/提问.*输入 \+80/);
  expect(screen.queryByText(/输入 \+210/)).toBeNull();
  click("收起前文");
  click("查看前 3 条消息");
  expect(screen.queryByRole("region", { name: "问答用量对照" })).toBeNull();
  expect(mock).toHaveBeenCalledTimes(5);
});

it("aborts a pending pair on switching to single-turn usage or the original source", async () => {
  mock.mockResolvedValueOnce(report()).mockImplementationOnce(() => new Promise(() => {}))
    .mockImplementationOnce(() => new Promise(() => {}))
    .mockResolvedValueOnce(usage("s2", "write", 200)).mockRejectedValueOnce(new Error("原稿离线"));
  render(<ResultThreads {...props()} focus={focus} />);
  await screen.findByText(reply.text);
  click("对照问答用量");
  await waitFor(() => expect(mock).toHaveBeenCalledTimes(3));
  click("本轮用量");
  await screen.findByText("请求模型 · gpt");
  expect(mock.mock.calls[1][3]?.aborted).toBe(true);
  expect(mock.mock.calls[2][3]?.aborted).toBe(true);
  expect(screen.getByRole("button", { name: "对照问答用量" }).getAttribute("aria-expanded")).toBe("false");
  click("提问时的稿件与记忆");
  await screen.findByText("原稿离线");
  expect(screen.queryByText("请求模型 · gpt")).toBeNull();
  expect(screen.getByRole("button", { name: "本轮用量" }).getAttribute("aria-expanded")).toBe("false");
});

it("shows the actual final notice on both sides and prevents drafting against an old head", async () => {
  const panel = props();
  const close = { ...reply, id: "end", reply_to: "answer", kind: "close", text: "" };
  mock.mockResolvedValueOnce(report()).mockResolvedValueOnce(report(reader, [question, reply, close]));
  render(<ResultThreads {...panel} />);
  await open();
  click("请本角色采纳");
  await screen.findByText("协商已结束。");
  expect(screen.getByRole("alert").textContent).toMatch(/协商已变化/);
  expect(screen.queryByText("请本角色采纳")).toBeNull();
  expect(panel.onPrepare).not.toHaveBeenCalled();
  cleanup();
  const accepted = { ...close, from: "reader", kind: "accept" };
  mock.mockResolvedValueOnce(report(publisher, [question, reply, accepted]));
  render(<ResultThreads {...props(publisher)} />);
  await open();
  expect(screen.getByText("已采纳。")).toBeTruthy();
  expect(screen.queryByRole("textbox")).toBeNull();
});

it("rejects a rebound publication or an altered transcript even if the last ID is unchanged", async () => {
  const panel = props();
  mock.mockResolvedValueOnce(report())
    .mockResolvedValueOnce({ ...report(), threads: [{ ...thread, binding: { ...binding, published_turn: "changed" } }] })
    .mockResolvedValueOnce(report())
    .mockResolvedValueOnce(report(reader, [{ ...question, text: "Edited" }, reply]));
  render(<ResultThreads {...panel} />);
  await open();
  click("请本角色追问");
  await screen.findByRole("alert");
  click("刷新协商");
  await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  click("请本角色结束协商");
  await screen.findByText("Edited");
  expect(panel.onPrepare).not.toHaveBeenCalled();
});

it.each(["workspace", "busy", "close"])("discards late verification when the view changes (%s)", async reason => {
  const panel = props();
  let finish!: () => void;
  mock.mockResolvedValueOnce(report()).mockImplementationOnce(() =>
    new Promise(resolve => { finish = () => resolve(report()); }));
  const view = render(<ResultThreads {...panel} />);
  await open();
  click("请本角色追问");
  if (reason === "close") click("成果协商");
  else view.rerender(<ResultThreads {...panel} disabled={reason === "busy"} workspace={reason === "workspace" ? "/other" : workspace} />);
  expect(mock.mock.calls[1][3]?.aborted).toBe(true);
  await act(async () => finish());
  expect(panel.onPrepare).not.toHaveBeenCalled();
});

it("verifies participant, project and complete reply chains, hiding duplicate records", () => {
  const data = report();
  expect(() => checkedThreads({ ...data, workspace: "/other" }, data)).toThrow();
  for (const threads of [
    [thread, thread],
    [{ ...thread, binding: { ...binding, reader: { ...reader, session_id: "old" } } }],
    [{ ...thread, binding: { ...binding, result_id: "wrong-team.edition" } }],
    [{ ...thread, binding: { ...binding, reader_turn: "wrong-turn" } }],
    [{ ...thread, messages: [question, { ...reply, reply_to: "other" }] }],
    [{ ...thread, messages: [question, { ...reply, from: "reader" }] }],
    [{ ...thread, id: "draft\ncommand" }],
  ]) expect(checkedThreads({ ...data, threads }, data)).toEqual({ threads: [], incomplete: true });
});

it("reserves space for the last acknowledgment after the fourteenth message", async () => {
  const messages = [question, reply];
  while (messages.length < 14) {
    const next = messages.length % 2 ? reply : { ...question, kind: "followup" };
    messages.push({ ...next, text: "后续 " + messages.length, id: "m" + messages.length, reply_to: messages.at(-1)!.id });
  }
  mock.mockResolvedValueOnce(report(reader, messages));
  const page = render(<ResultThreads {...props()} />);
  await open();
  expect(page.container.querySelectorAll('[data-action-icon="followup_thread"]')).toHaveLength(6);
  expect(page.container.querySelectorAll('[data-action-icon="reply_thread"]')).toHaveLength(7);
  expect(screen.getByText("请本角色采纳")).toBeTruthy();
  expect(screen.getByText("请本角色结束协商")).toBeTruthy();
  expect(screen.queryByText("请本角色追问")).toBeNull();
});

it("keeps separate publications from the same peer distinct and reads the full transcript only once", async () => {
  const earlier = { ...thread, id: "earlier", binding: { ...binding, result_id: "t2.earlier" } };
  mock.mockResolvedValueOnce({ ...report(), threads: [thread, earlier] });
  const page = render(<ResultThreads {...props()} />);
  click("成果协商");
  const earlierSummary = await screen.findByTitle("t2.earlier");
  expect(screen.queryByText(question.text)).toBeNull();
  fireEvent.click(earlierSummary);
  expect(screen.getByText(question.text)).toBeTruthy();
  fireEvent.click(earlierSummary);
  fireEvent.click(screen.getByTitle("t2.edition"));
  expect(screen.getByText(question.text)).toBeTruthy();
  expect(mock).toHaveBeenCalledTimes(1);
  const next = props();
  page.rerender(<ResultThreads {...next} team={{ ...next.team, agents: [next.agent, { ...next.agent, id: "duplicate" }] }} />);
  expect(screen.queryByText("成果协商")).toBeNull();
});
