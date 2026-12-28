import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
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
