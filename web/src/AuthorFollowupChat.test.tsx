import { cleanup, fireEvent, render, waitFor, within } from "@testing-library/react";
import * as api from "./api";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { conversationEntries, ProcessChat } from "./ProcessChat";
import { TeamTimeline } from "./TeamConversation";
import { WorkspaceTrajectory } from "./WorkspaceTrajectory";
import { projectWorkspaceTrace } from "./workspaceTrace";
import { authorMessage, type TeamMessage } from "./settings/authorRequest";
import type { Team, TeamAgent } from "./teamTypes";
import type { SessionResult } from "./types";

vi.mock("./vendor/lancer-light-ui/src/index", () => ({
  createLightLayer: () => ({ activeCount: 0, emit: vi.fn(() => ({ cancel: vi.fn() })), destroy: vi.fn() }),
}));
beforeEach(() => { vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} }); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
const at = (n: number) => `2026-12-06T09:00:${String(n).padStart(2, "0")}Z`;
const answer = "退款时按实际退款日冲减当月回款。";
const report = "原始月报";
const writer = { id: "writer", name: "主笔", session_id: "chat", subagent_id: "worker", task_id: "original",
  run_id: "publication", role: "作者", profile_id: "model", prompt: "", files: [], depends_on: [],
  status: "completed", output: report } satisfies TeamAgent;
const review = { tunnelId: "discussion", messageId: "opinion", text: "跨月退款归属哪一个月？", at: at(3), verdict: "question" } as const;
const draft = { id: "note", proposal_id: "candidate", version: 1, updated_at: at(1) };
const target = { ...draft, author_id: writer.id, author_session_id: writer.session_id };
const read = { actorId: "peer", sessionId: "peer-chat", turnId: "review", at: at(2), review };
const lookup = { ...target, session_id: read.sessionId, turn_id: read.turnId };
const text = authorMessage({ stamp: at(0), teamId: "sales", target, read });
const attempt = (id: string, second: number): TeamMessage =>
  ({ id, text, at: at(second), source: "user", queued: false, cascade: false, agent_id: writer.id });
const first = attempt("first", 4), next = attempt("retry", 9);

function fixture(active = false) {
  const team: Team = { id: "sales", name: "财务", goal: "撰写月报", created_at: at(0),
    status: active ? "running" : "completed", handoffs: [], checkpoints: [], files: [], messages: [first, next],
    agents: [{ ...writer, status: active ? "running" : "completed" }, { ...writer, id: read.actorId, name: "审阅人",
      session_id: read.sessionId, subagent_id: "reader", output: "审阅完成" }],
    tunnels: [{ id: review.tunnelId, participants: [writer.id, read.actorId], status: "closed", topic: "回款口径",
      created_at: at(2), updated_at: review.at, messages: [{ id: review.messageId, seq: 1, at: review.at,
        from: read.actorId, to: writer.id, text: review.text, session_id: read.sessionId, turn_id: read.turnId,
        kind: "notice", expects_reply: false, data: { type: "aris.proposal_review", ...draft, verdict: review.verdict } }] }],
    events: [
      { kind: "proposal_read", at: read.at, agent_id: read.actorId, message: JSON.stringify(lookup) },
      { kind: "proposal_review", at: review.at, agent_id: read.actorId, message: JSON.stringify({
        ...lookup, tunnel_id: review.tunnelId, message_id: review.messageId, verdict: review.verdict }) },
    ] };
  const chat: SessionResult = { session: { name: null, id: writer.session_id, events: [
    { type: "assistant_message", at: at(1), id: "original", text: report },
  ] }, task_id: null, state: team.status };
  for (const [index, message] of [first, next].entries()) {
    const start = index ? 9 : 4;
    const task_id = "task-" + index, run_id = "run-" + index, turn_id = "turn-" + index;
    const emit = (kind: string, body: unknown, stamp = start) => team.events.push({ at: at(stamp), kind,
      agent_id: writer.id, message: typeof body === "string" ? body : JSON.stringify(body) });
    const identity = { team_id: team.id, session_id: writer.session_id, subagent_id: writer.subagent_id };
    emit("proposal_retention_started", { ...identity, message_count: index, task_id: writer.task_id, run_id: writer.run_id });
    emit("user_message", text);
    const retry = index ? { retry_of: first.id } : {};
    if (index) emit("proposal_followup_retry", { ...retry, message_id: message.id });
    emit("proposal_followup", message.id);
    emit("agent_started", writer.name, start + 1);
    emit("proposal_followup_turn", { message_id: message.id, session_id: writer.session_id, task_id, run_id, turn_id }, start + 1);
    const brief = { type: "aris.brief", agent_id: writer.id, ...retry, instructions: [
      { id: message.id, source: "user", text, to: writer.id, at: message.at }] };
    chat.session.events.push({ type: "turn_start", id: turn_id, at: at(start + 1) },
      { type: "user_message", id: "brief-" + index, at: at(start + 1), text: "执行本次指派\n" + JSON.stringify(brief) });
    if (index && active) break;
    if (index) chat.session.events.push({ type: "assistant_message", id: "answer", at: at(start + 2), text: answer });
    chat.session.events.push({ type: "turn_end", id: turn_id, at: at(start + 3) });
    const state = index ? "completed" : "failed";
    emit("proposal_retention_finished", { ...identity, message_id: message.id, task_id, run_id, task_state: state,
      run_state: state, status: index ? "completed" : "interrupted", turn_id: index ? turn_id : null,
      retained_task_id: writer.task_id, retained_run_id: writer.run_id }, start + 3);
  }
  return { team, sessions: { writer: chat }, profiles: [], onSelectAgent: vi.fn(), onOpenTunnel: vi.fn() };
}

it("shows one anchored request and result per attempt with direct links back to the same review", () => {
  const props = fixture();
  const view = render(<ProcessChat {...props} />);
  for (const agentId of [undefined, writer.id]) {
    view.rerender(<ProcessChat {...props} agentId={agentId} />);
    const cards = Array.from(view.container.querySelectorAll<HTMLElement>("article[data-author-action]"));
    expect(cards.map(card => card.dataset.authorAction)).toEqual(["author_request", "author_stopped", "author_retry", "author_done"]);
    expect(cards.map(card => card.dataset.anchorKey)).toEqual(["first", "first/result", "retry", "retry/result"]
      .map(id => "message:sales:writer:" + id));
    expect(cards[1].textContent).toContain("处理中断");
    expect(cards[2].textContent).toContain(review.text);
    expect(cards[3].textContent).toContain("处理完成");
    for (const card of cards) {
      expect(card.querySelector("[data-action-icon]")?.getAttribute("data-action-icon")).toBe(card.dataset.authorAction);
      fireEvent.click(within(card).getByRole("button", { name: /查看原始审阅意见/ }));
      expect(props.onOpenTunnel).toHaveBeenLastCalledWith(review.tunnelId, review.messageId);
      if (!agentId) {
        fireEvent.click(within(card).getByRole("button", { name: "打开主笔的会话" }));
        expect(props.onSelectAgent).toHaveBeenLastCalledWith(writer.id);
      }
    }
    expect(view.container.textContent).not.toMatch(/aris\.brief|proposal_followup|official_updated_at|执行本次指派/);
    expect(view.getByText(answer)).toBeTruthy();
  }
  view.rerender(<ProcessChat {...props} agentId={read.actorId} />);
  expect(view.container.querySelector("[data-author-action]")).toBeNull();
  expect(view.queryByText(answer)).toBeNull();
});

it("shows the second dispatch's model on its own chat cards, keeping raw configuration out of chat and lanes", () => {
  const props = fixture();
  const { team, sessions } = props;
  const after = team.events.findIndex(e => e.kind === "proposal_followup" && e.message === next.id);
  team.events.splice(after + 1, 0, { kind: "proposal_followup_route", at: at(9), agent_id: writer.id,
    message: JSON.stringify({ session_id: writer.session_id, message_id: next.id, original_profile_id: writer.profile_id,
      profile_id: "writer-backup", model: "new-model" }) });
  const list = conversationEntries(team, sessions, writer.id).filter(entry => entry.followup);
  expect(list).toHaveLength(4);
  for (const row of list.slice(0, 2)) expect(row.followup!.detail).not.toContain("new-model");
  for (const row of list.slice(2)) expect(row.followup!.detail).toContain("本次选用 new-model · 档案 writer-backup");
  const view = render(<TeamTimeline {...props} />);
  expect(view.container.textContent).not.toMatch(/original_profile_id|proposal_followup_route/);
  const nodes = projectWorkspaceTrace([team], [], team.id, sessions).lanes.flatMap(l => l.nodes);
  expect(JSON.stringify(nodes)).not.toContain("original_profile_id");
});

it("does not present the retained report as a live reply while the author is working", () => {
  const { team, sessions } = fixture(true);
  const items = conversationEntries(team, sessions, writer.id);
  expect(items.filter(entry => entry.followup).map(entry => entry.id)).toEqual(["first", "first/result", "retry"]);
  expect(items.filter(entry => entry.event?.text === report)).toHaveLength(1);
  expect(items.some(entry => entry.partial)).toBe(false);
  const later = fixture();
  later.team.status = "running";
  later.team.agents[0] = { ...writer, status: "running", output: "更新后的摘要" };
  later.team.messages!.push({ ...next, id: "ordinary", at: at(16), text: "更新摘要" });
  later.team.events.push({ kind: "agent_started", agent_id: writer.id, at: at(17), message: writer.name });
  expect(conversationEntries(later.team, later.sessions, writer.id).find(entry => entry.partial)?.event?.text).toBe("更新后的摘要");
});

function chatRetry() {
  const props = fixture(true);
  const { team, sessions } = props;
  const workspace = "/sales";
  team.agents[0].status = team.status = "completed";
  team.events.push({ kind: "proposal_retention_finished", agent_id: writer.id, at: at(13), message: JSON.stringify({
    team_id: team.id, subagent_id: writer.subagent_id, session_id: writer.session_id, message_id: next.id,
    status: "cancelled", task_id: "task-1", run_id: "run-1", task_state: "cancelled", run_state: "cancelled",
    retained_task_id: writer.task_id, retained_run_id: writer.run_id, turn_id: null,
  }) });
  const snapshot = { workspace, current: { id: draft.id, updated_at: at(0) }, proposals: [{
    id: draft.proposal_id, name: "财务", versions: [{ version: 1, updated_at: draft.updated_at, title: "月报", content: "实际到账",
      actor: { kind: "agent", via: "team", team_id: team.id, agent_id: writer.id, session_id: writer.session_id, turn_id: "source" } }],
  }] };
  const rpc = vi.spyOn(api, "rpc").mockImplementation(async (_, method) => {
    switch (method) {
      case "projects/history": return { workspace, conversations: [{ id: team.id, kind: "team" }] };
      case "teams/inspect": return { workspace, team, proposal_followup: true, proposal_followup_retry: true };
      case "projectMemory/proposals": return snapshot;
      case "sessions/get": return { session: { ...sessions.writer.session, cwd: workspace } };
      case "settings/get": return { effective: { permissions: "read-only", memory_inject: true, memory_generate: false } };
      case "kei/config": return { revision: "revision", profiles: [{ id: "model", name: "作者", model: "kei-direct", family: "gpt" }],
        profile_status: { model: { state: "ready", key_source: "profile", model: "kei-direct" } } };
      case "teams/answerProposal": throw new Error("connection lost");
      default: throw new Error(method);
    }
  });
  const view = render(<ProcessChat {...props} token="local" workspace={workspace} />);
  return { props, view, rpc, snapshot };
}

it("loads an author's draft from the last chat card on demand and confirms exactly one continuation", async () => {
  const { view, rpc } = chatRetry();
  const writes = () => rpc.mock.calls.filter(([, method]) => method === "teams/answerProposal");
  expect(rpc).not.toHaveBeenCalled();
  fireEvent.click(view.getByRole("button", { name: "查看处理进度" }));
  fireEvent.click(await view.findByRole("button", { name: "预览续办" }));
  const send = await view.findByRole("button", { name: "确认续办" });
  expect(view.getByText(/kei-direct/)).toBeTruthy();
  expect(writes()).toHaveLength(0);
  fireEvent.click(send);
  fireEvent.click(send);
  await view.findByText(/转交回执暂时无法核对/);
  expect(writes()).toHaveLength(1);
  expect(writes()[0][2]).toMatchObject({ retry_of: next.id, message: text, agent_id: writer.id, workspace: "/sales" });
  expect(view.queryByText("确认续办")).toBeNull();
  expect(view.queryByText("预览续办")).toBeNull();
});

it.each(["workspace", "writer", "stamp", "newer draft"])("blocks inline retries after a change to %s", async change => {
  const { view, snapshot, rpc } = chatRetry();
  const draft = snapshot.proposals[0].versions[0];
  if (change === "workspace") snapshot.workspace = "/other";
  if (change === "writer") draft.actor.session_id = "replacement";
  if (change === "stamp") snapshot.current.updated_at = at(18);
  if (change === "newer draft") snapshot.proposals[0].versions.unshift({ ...draft, version: 2, updated_at: at(17) });
  fireEvent.click(view.getByRole("button", { name: "查看处理进度" }));
  await waitFor(() => expect(view.getByRole("button", { name: "收起进度" })).toBeTruthy());
  expect(view.queryByText("预览续办")).toBeNull();
  expect(rpc.mock.calls.map(c => c[1])).toEqual(["projects/history", "teams/inspect", "sessions/get", "projectMemory/proposals"]);
});

it("keeps ordinary messages and unmatched worker instructions even when the text looks like a dispatch", () => {
  const { team, sessions } = fixture();
  const manual = "【备选方案 · 请原作者处理审阅意见】\n请先等我确认";
  team.messages!.push({ ...next, id: "manual", text: manual, at: at(15) });
  const other = { ...sessions.writer.session.events[2], id: "other", at: at(16) };
  other.text = other.text!.replace('"id":"first"', '"id":"unrelated"');
  sessions.writer.session.events.push(other);
  const entries = conversationEntries(team, sessions, writer.id);
  expect(entries.find(entry => entry.id === "manual")?.user).toBe(manual);
  expect(entries.filter(entry => entry.noteLabel === "执行上下文").map(entry => entry.note)).toEqual([other.text]);
  team.events = team.events.filter(event => event.kind !== "proposal_followup");
  const unverified = conversationEntries(team, sessions, writer.id);
  expect(unverified.filter(entry => entry.user === text)).toHaveLength(2);
  expect(unverified.some(entry => entry.followup)).toBe(false);
});

it("gives each dispatch and outcome a distinct lane anchor, symbol and verified route back to the notice", () => {
  const props = fixture(), { team, sessions, onOpenTunnel } = props;
  const actions = ["author_request", "author_stopped", "author_retry", "author_done"];
  const trace = projectWorkspaceTrace([team], [], team.id, sessions);
  const nodes = trace.lanes.flatMap(l => l.nodes).filter(n => n.action?.startsWith("author_"));
  expect(nodes.map(n => n.action)).toEqual(actions);
  expect(nodes.map(n => n.anchorEventId)).toEqual(["first", "first/result", "retry", "retry/result"]);
  expect(nodes.map(n => n.ok)).toEqual([undefined, false, undefined, true]);
  for (const node of nodes) expect(node).toMatchObject({
    agentId: writer.id, tunnelId: review.tunnelId, tunnelMessageId: review.messageId,
  });
  const view = render(<TeamTimeline {...props} />);
  const internals = /aris\.brief|proposal_followup|official_updated_at|retained_task_id|执行本次指派|原交付的保留记录无法核对/;
  expect(view.container.textContent).not.toMatch(internals);
  for (const action of actions)
    expect(view.container.querySelectorAll('[data-action-icon="' + action + '"]')).toHaveLength(1);
  const links = view.getAllByRole("button", { name: "定位原意见" });
  expect(links).toHaveLength(4);
  fireEvent.click(links[2]);
  expect(onOpenTunnel).toHaveBeenLastCalledWith(review.tunnelId, review.messageId);
  view.rerender(<WorkspaceTrajectory teams={[team]} activeTeamId={team.id} sessions={sessions}
    onSelectAgent={props.onSelectAgent} onOpenTunnel={onOpenTunnel} />);
  const paths = new Set<string | null>();
  for (const action of actions) {
    const marks = view.container.querySelectorAll('.wt-node [data-action-icon="' + action + '"]');
    expect(marks).toHaveLength(1);
    paths.add(marks[0].querySelector("path")!.getAttribute("d"));
    fireEvent.click(marks[0].closest("button")!);
    expect(onOpenTunnel).toHaveBeenLastCalledWith(team.id, review.tunnelId, review.messageId);
  }
  expect(paths.size).toBe(4);
  expect(view.container.textContent).not.toMatch(internals);
});

it.each(["missing link", "fork", "reused turn", "other author", "changed delivery"])(
  "withholds follow-up labels and targeted navigation for a chain with %s", fault => {
    const { team } = fixture();
    const links = team.events.filter(e => e.kind === "proposal_followup_retry");
    const last = team.events.at(-1)!;
    const close = JSON.parse(last.message);
    switch (fault) {
      case "missing link": team.events = team.events.filter(e => e !== links[0]); break;
      case "fork": team.events.push({ ...links[0], message: JSON.stringify({ message_id: "else", retry_of: first.id }) }); break;
      case "reused turn": {
        const turn = team.events.filter(e => e.kind === "proposal_followup_turn")[1];
        turn.message = JSON.stringify({ ...JSON.parse(turn.message), turn_id: "turn-0" });
        last.message = JSON.stringify({ ...close, turn_id: "turn-0" });
        break;
      }
      case "other author": last.agent_id = read.actorId; break;
      case "changed delivery": last.message = JSON.stringify({ ...close, retained_task_id: "new" }); break;
    }
    const nodes = projectWorkspaceTrace([team]).lanes.flatMap(l => l.nodes);
    expect(nodes.some(n => n.action?.startsWith("author_"))).toBe(false);
    expect(conversationEntries(team, {}).some(e => e.followup)).toBe(false);
  });
