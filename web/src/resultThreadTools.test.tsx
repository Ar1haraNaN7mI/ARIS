import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ProcessChat } from "./ProcessChat";
import { TeamTimeline } from "./TeamConversation";
import { WorkspaceTrajectory } from "./WorkspaceTrajectory";
import { projectWorkspaceTrace } from "./workspaceTrace";
import type { Team, TeamAgent } from "./teamTypes";
import type { SessionEvent, SessionResult } from "./types";

vi.mock("./vendor/lancer-light-ui/src/index", () => ({
  createLightLayer: () => ({ activeCount: 0, emit: vi.fn(() => ({ cancel: vi.fn() })), destroy: vi.fn() }),
}));
beforeEach(() => { vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} }); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const at = "2026-12-02T10:00:00Z";
const reader = { team_id: "reader-team", agent_id: "worker", session_id: "s1", team_name: "读稿组", agent_name: "编辑" };
const publisher = { team_id: "author-team", agent_id: "worker", session_id: "s2", team_name: "研究组", agent_name: "作者" };
const agent: TeamAgent = { name: reader.agent_name, id: reader.agent_id, session_id: reader.session_id,
  profile_id: "profile", subagent_id: "sub", role: "editor", status: "completed", files: [], depends_on: [], prompt: "" };
const team: Team = { name: reader.team_name, id: reader.team_id, created_at: at, status: "completed", goal: "校稿",
  agents: [agent], events: [], files: [], handoffs: [], checkpoints: [] };
const binding = { reader, publisher, reader_turn: "turn", published_turn: "published", result_id: "author-team.edition" };
const question = { id: "q", kind: "question", from: "reader", turn_id: "turn", at, scientific_workflow: false, text: "隐藏提问" };
const answer = { ...question, id: "a", from: "publisher", kind: "reply", turn_id: "answered", reply_to: "q", text: "隐藏原文" };
const transcript = { type: "aris.result_thread", role: "reader", thread: { id: "room", binding, messages: [question, answer] } };
const privateText = /隐藏|aris\.result_|reply_to|result_id|reader_turn|message_id|tunnel_id|scientific_workflow/;

it("shows a single retained publication notice only for a verified discussion in the original role", () => {
  const record = { message_id: "marker", session_id: reader.session_id, task_id: "new-task", run_id: "new-run",
    turn_id: "confirm", retained_task_id: "prior-task", retained_run_id: "prior-run", retained_turn_id: "published" };
  const checked: Team = { ...team, messages: [{ id: "marker", agent_id: agent.id, source: "user", at,
    text: "【仅协商，保留原交付】\n采纳答复。" }], events: [
    { agent_id: agent.id, at, kind: "consultation_requested", message: "marker" },
    { agent_id: agent.id, at, kind: "consultation_started", message: "new-task" },
    { agent_id: agent.id, at, kind: "consultation_preserved", message: JSON.stringify(record) },
  ] };
  const trace = (t: Team) => projectWorkspaceTrace([t], [], t.id, {}).lanes.flatMap(lane => lane.nodes);
  expect(trace(checked).filter(n => n.action === "consultation_preserved").map(n => n.label)).toEqual(["已保留原交付"]);
  expect(JSON.stringify(trace(checked))).not.toMatch(/retained_task_id|new-task|prior-task/);
  expect(trace({ ...checked, messages: [] }).some(n => n.action === "consultation_preserved")).toBe(false);
  const page = render(<ProcessChat team={checked} agentId={agent.id} sessions={{}} profiles={[]} onSelectAgent={vi.fn()} />);
  expect(page.container.textContent).toContain("已保留原交付");
  expect(page.container.textContent).not.toMatch(/retained_task_id|new-task|prior-task/);
});

function pair(id: string, args: Record<string, unknown>, result: unknown, ok = true): SessionEvent[] {
  const fields = { call_id: id, name: "agent_tunnel", at };
  return [
    { ...fields, id, type: "tool_call", arguments: args },
    { ...fields, id: id + "-result", type: "tool_result", ok, content: typeof result === "string" ? result : JSON.stringify(result) },
  ];
}
function message(kind: string, tunnel_id: string, reply_to?: string) {
  return { type: "aris.result_message", kind, tunnel_id, reply_to, written: true,
    message_id: kind + "-id", blocking: false, scheduled: false, published_turn: "published" };
}
function snapshot(events: SessionEvent[]): Record<string, SessionResult> {
  return { [agent.id]: { state: "completed", task_id: null, session: { id: reader.session_id, name: reader.agent_name,
    events: [{ type: "turn_start", id: "turn", at }, ...events] } } };
}
function nodes(sessions: Record<string, SessionResult>) {
  return projectWorkspaceTrace([team], [], team.id, sessions).lanes.flatMap(lane => lane.nodes)
    .filter(node => node.kind === "tool");
}
const followup = { action: "reply_thread", tunnel_id: "room", reply_to: "a", text: "隐藏追问" };
const history = snapshot([
  ...pair("ask", { action: "ask_author", result_id: binding.result_id, text: question.text }, message("question", "room")),
  ...pair("list", { action: "result_threads" }, { type: "aris.result_threads", incomplete: false,
    threads: [{ tunnel_id: "room", incoming: true }, { tunnel_id: "other", incoming: false }] }),
  ...pair("inspect", { action: "read_thread", tunnel_id: "room" }, transcript),
  ...pair("respond", { action: "reply_thread", tunnel_id: "own", reply_to: "asked", text: "隐藏答复" }, message("reply", "own", "asked")),
  ...pair("further", followup, message("followup", "room", "a")),
  ...pair("agree", { action: "accept_thread", tunnel_id: "other", reply_to: "notice", text: "隐藏采纳" }, message("accept", "other", "notice")),
  ...pair("end", { action: "close_thread", tunnel_id: "own", reply_to: "reply-id", text: "隐藏说明" }, message("close", "own", "reply-id")),
]);
const labels = {
  ask_author: "向原作者提问", result_threads: "查看成果协商", read_thread: "读取协商原文", reply_thread: "跨团队答复",
  followup_thread: "继续追问", accept_thread: "采纳答复", close_thread: "结束成果协商",
};

it("projects one safe node per call and renders seven distinct collaboration glyphs including verified follow-ups", () => {
  const tools = nodes(history);
  expect(tools).toHaveLength(7);
  expect(tools.every(n => n.toolReturned && n.ok && !n.running && n.arguments === undefined && n.result === undefined)).toBe(true);
  expect(JSON.stringify(tools)).not.toMatch(privateText);
  expect(tools.find(n => n.action === "read_thread")?.detail).toContain("读稿组 ↔ 研究组 · 2 条消息");
  expect(tools.find(n => n.action === "result_threads")?.detail).toContain("2 条成果协商，1 条待查看");
  const view = render(<WorkspaceTrajectory teams={[team]} activeTeamId={team.id} selectedAgentId={agent.id} sessions={history}
    profiles={[]} onSelectAgent={vi.fn()} onOpenTunnel={vi.fn()} />);
  const paths = new Set<string>();
  for (const [action, label] of Object.entries(labels)) {
    expect(tools.find(n => n.action === action)?.label).toBe(label);
    const markers = view.container.querySelectorAll('.wt-node [data-tool-state="success"] [data-action-icon="' + action + '"]');
    expect(markers).toHaveLength(1);
    const path = markers[0].querySelector("path")?.getAttribute("d");
    expect(path).toBeTruthy();
    paths.add(path!);
    fireEvent.click(markers[0].closest("button")!);
    expect(screen.getByLabelText("节点详情").textContent).toContain(label);
    expect(view.container.innerHTML).not.toMatch(privateText);
  }
  expect(paths.size).toBe(7);
});

it("folds call/receipt pairs into seven timeline and chat entries, keeping transcripts in the participants' panel", () => {
  const props = { team, profiles: [], sessions: history, onSelectAgent: vi.fn(), onOpenTunnel: vi.fn() };
  const view = render(<TeamTimeline {...props} />);
  fireEvent.click(screen.getByRole("tab", { name: "工具" }));
  expect(screen.getByText("7 条记录")).toBeTruthy();
  expect(screen.getAllByText("查看协商回执")).toHaveLength(7);
  expect(screen.queryByText("查看来源详情")).toBeNull();
  expect(view.container.querySelectorAll(".aw-timeline li")).toHaveLength(7);
  for (const element of [<TeamTimeline {...props} />, <ProcessChat {...props} agentId={agent.id} />]) {
    view.rerender(element);
    for (const [action, label] of Object.entries(labels)) {
      expect(view.container.querySelectorAll('[data-action-icon="' + action + '"]')).toHaveLength(1);
      expect(screen.getByText(label)).toBeTruthy();
    }
    expect(view.container.textContent).toContain("读稿组 ↔ 研究组 · 2 条消息");
    expect(view.container.innerHTML).not.toMatch(privateText);
  }
});

it("keeps explicit errors and missing receipts distinct without printing rejected input or claiming delivery", () => {
  const sessions = snapshot([
    ...pair("failed", followup, "隐藏错误字段", false),
    pair("missing", { action: "ask_author", text: "隐藏待确认" }, {})[0],
    { type: "turn_end", id: "end", at },
  ]);
  const tools = nodes(sessions);
  expect(tools).toHaveLength(2);
  expect(tools.find(n => n.action === "reply_thread")).toMatchObject({ label: "跨团队答复 · 失败", ok: false, toolReturned: true });
  expect(tools.find(n => n.action === "ask_author")).toMatchObject({ running: false, toolReturned: false });
  expect(JSON.stringify(tools)).not.toMatch(privateText);
  const view = render(<WorkspaceTrajectory teams={[team]} activeTeamId={team.id} sessions={sessions}
    profiles={[]} onSelectAgent={vi.fn()} onOpenTunnel={vi.fn()} />);
  expect(view.container.querySelectorAll('.wt-node [data-tool-state="failed"] [data-action-icon="reply_thread"]')).toHaveLength(1);
  expect(view.container.querySelectorAll('.wt-node [data-tool-state="unconfirmed"] [data-action-icon="ask_author"]')).toHaveLength(1);
  expect(view.container.innerHTML).not.toMatch(privateText);
  view.rerender(<TeamTimeline team={team} sessions={sessions} onSelectAgent={vi.fn()} />);
  expect(screen.getByText("跨团队答复 · 失败").closest("li")?.classList.contains("failed")).toBe(true);
  expect(screen.getByText("向原作者提问 · 未收到结果")).toBeTruthy();
  expect(view.container.innerHTML).not.toMatch(privateText);
  expect(view.container.textContent).not.toMatch(/双方可见|继续追问/);
  view.rerender(<ProcessChat team={team} profiles={[]} sessions={sessions} onSelectAgent={vi.fn()} agentId={agent.id} />);
  expect(view.container.querySelector('[data-tool-icon="reply_thread"]')?.getAttribute("data-tool-state")).toBe("failed");
  expect(view.container.querySelector('[data-tool-icon="ask_author"]')?.closest("summary")?.textContent).toContain("未收到结果");
  expect(view.container.innerHTML).not.toMatch(privateText);
});

it("withholds the follow-up glyph for mismatched turns, channels and parents, and hides foreign transcripts", () => {
  const stale = pair("turn", followup, message("followup", "room", "a"));
  stale[1].turn_id = "unrelated";
  const sessions = snapshot([
    ...stale,
    ...pair("wrong-room", followup, message("followup", "elsewhere", "a")),
    ...pair("wrong-parent", followup, message("followup", "room", "bad")),
    ...pair("bad-index", { action: "result_threads" }, { type: "aris.result_threads", threads: [{ incoming: "隐藏数据" }] }),
    ...pair("wrong-reader", { action: "read_thread", tunnel_id: "room" }, { ...transcript, role: "publisher" }),
    ...pair("bad-session", { action: "read_thread", tunnel_id: "room" }, { ...transcript, thread: { ...transcript.thread,
      binding: { ...binding, reader: { ...reader, session_id: "former" } } } }),
  ]);
  const tools = nodes(sessions);
  expect(tools).toHaveLength(6);
  expect(tools.every(node => node.action !== "followup_thread" && node.detail.includes("不匹配"))).toBe(true);
  expect(tools.every(node => node.label.endsWith(" · 未确认") && node.toolReturned && node.ok === undefined)).toBe(true);
  const view = render(<TeamTimeline team={team} sessions={sessions} onSelectAgent={vi.fn()} />);
  expect(screen.getAllByText(/ · 未确认$/)).toHaveLength(6);
  expect(view.container.querySelector(".aw-timeline li.failed")).toBeNull();
  expect(view.container.innerHTML).not.toMatch(privateText);
  expect(view.container.textContent).not.toMatch(/双方可见|继续追问|研究组/);
  view.rerender(<WorkspaceTrajectory teams={[team]} activeTeamId={team.id} selectedAgentId={agent.id} sessions={sessions}
    profiles={[]} onSelectAgent={vi.fn()} onOpenTunnel={vi.fn()} />);
  expect(view.container.querySelectorAll('.wt-node [data-tool-state="unconfirmed"]')).toHaveLength(6);
  const markers = view.container.querySelectorAll('.wt-node[aria-label$=" · 未确认"]');
  expect(markers).toHaveLength(6);
  fireEvent.click(markers[0]);
  expect(screen.getByLabelText("节点详情").textContent).toContain(" · 未确认");
  expect(view.container.innerHTML).not.toMatch(privateText);
  view.rerender(<ProcessChat team={team} profiles={[]} sessions={sessions} onSelectAgent={vi.fn()} agentId={agent.id} />);
  expect(view.container.querySelectorAll('[data-tool-state="unconfirmed"]')).toHaveLength(6);
  expect(screen.getAllByText(/^未确认/, { selector: "small" })).toHaveLength(6);
  expect(view.container.textContent).not.toMatch(/已完成|未收到结果|双方可见/);
  expect(view.container.innerHTML).not.toMatch(privateText);
});

it("recognizes an idempotent retry without implying the role sent a second message", () => {
  const receipt = message("followup", "room", "a");
  const sessions = snapshot([
    ...pair("first", followup, receipt),
    ...pair("retry", followup, { ...receipt, written: false }),
  ]);
  const tools = nodes(sessions);
  expect(tools.filter(n => n.action === "followup_thread")).toHaveLength(2);
  expect(tools.filter(n => n.detail.includes("双方可见"))).toHaveLength(1);
  expect(tools.find(n => n.eventId === "retry-result")?.detail).toContain("未重复发送");
  const view = render(<TeamTimeline team={team} sessions={sessions} onSelectAgent={vi.fn()} />);
  expect(screen.getAllByText(/未重复发送/)).toHaveLength(1);
  expect(view.container.innerHTML).not.toMatch(privateText);
});

it("keeps orphaned mutation and transcript receipts unconfirmed without leaking the underlying records", () => {
  const sessions = snapshot([
    pair("orphan", followup, message("followup", "room", "a"))[1],
    pair("read", { action: "read_thread", tunnel_id: "room" }, transcript)[1],
  ]);
  const tools = nodes(sessions);
  expect(tools).toHaveLength(2);
  expect(tools.every(n => n.unverified && !n.ok && n.action !== "followup_thread")).toBe(true);
  expect(JSON.stringify(tools)).not.toMatch(privateText);
  const view = render(<TeamTimeline team={team} sessions={sessions} onSelectAgent={vi.fn()} />);
  expect(screen.getAllByText("查看协商回执")).toHaveLength(2);
  expect(screen.getAllByText(/ · 未确认$/)).toHaveLength(2);
  expect(view.container.innerHTML).not.toMatch(privateText);
  view.rerender(<ProcessChat team={team} profiles={[]} sessions={sessions} onSelectAgent={vi.fn()} agentId={agent.id} />);
  expect(view.container.querySelectorAll('[data-tool-state="unconfirmed"]')).toHaveLength(2);
  expect(view.container.innerHTML).not.toMatch(privateText);
});
