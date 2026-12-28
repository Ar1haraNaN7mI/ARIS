import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ProcessChat } from "./ProcessChat";
import { TeamTimeline, flowEventLabel } from "./TeamConversation";
import { TeamTunnelThread } from "./TeamTunnel";
import { WorkspaceTrajectory } from "./WorkspaceTrajectory";
import { projectWorkspaceTrace } from "./workspaceTrace";
import { toolAction } from "./collaborationActions";
import { presentTool } from "./toolPresentation";
import type { Team, TeamAgent, TeamTunnel, TunnelMessage } from "./teamTypes";
import type { SessionResult } from "./types";

vi.mock("./vendor/lancer-light-ui/src/index", () => ({
  createLightLayer: () => ({ activeCount: 0, emit: vi.fn(() => ({ cancel: vi.fn() })), destroy: vi.fn() }),
}));
beforeEach(() => { vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} }); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const at = "2026-12-01T12:03:00Z";
const later = "2026-12-01T12:04:00Z";
const role = (id: string, name: string): TeamAgent => ({ id, name, profile_id: "gpt", role: name, session_id: id,
  status: "completed", files: [], depends_on: [], prompt: "" });
const draft = { id: "private-note", proposal_id: "private-draft", version: 2, updated_at: at };
const opinion = { ...draft, type: "aris.proposal_review", verdict: "revise" };
const feedback = "建议将统计口径改为含税价。";
const read = { ...draft, session_id: "reader", turn_id: "check", author_id: "author", author_session_id: "author" };
const sent = { ...read, verdict: opinion.verdict, tunnel_id: "discussion", message_id: "note" };
const notice: TunnelMessage = { id: "note", kind: "notice", seq: 1, at: later, from: "reader", to: "author",
  session_id: "reader", turn_id: "check", expects_reply: false, text: feedback, data: opinion, data_json: JSON.stringify(opinion) };
const tunnel: TeamTunnel = { id: "discussion", topic: "方案讨论", participants: ["author", "reader"], messages: [notice],
  status: "closed", created_at: at, updated_at: later };
const team: Team = { id: "project", name: "核对", goal: "检查材料", created_at: at, status: "completed",
  agents: [role("author", "作者"), role("reader", "审阅人"), role("other", "旁观者")],
  tunnels: [tunnel], files: [], handoffs: [], checkpoints: [], events: [
    { agent_id: "reader", at, kind: "proposal_read", message: JSON.stringify(read) },
    { agent_id: "reader", at: later, kind: "proposal_review", message: JSON.stringify(sent) },
  ] };
const reader: SessionResult = { task_id: null, state: "completed", session: { id: "reader", name: "核对", events: [
  { type: "turn_start", at, id: "check" },
  { type: "tool_call", name: "project_memory_search", at, id: "a", call_id: "read", arguments: draft },
  { type: "tool_result", name: "project_memory_search", at, id: "b", call_id: "read", ok: true,
    content: JSON.stringify({ proposal: { ...draft, content: "private-body" } }) },
  { type: "tool_call", name: "agent_tunnel", at: later, id: "c", call_id: "review",
    arguments: { action: "review_draft", data: opinion, text: feedback } },
  { type: "tool_result", name: "agent_tunnel", at: later, id: "d", call_id: "review", ok: true,
    content: JSON.stringify({ ...opinion, tunnel_id: tunnel.id, message_id: notice.id, duplicate: false }) },
] } };
const sessions = { reader };
const privateText = /private-|proposal_id|author_session_id|aris\.proposal_review/;

it("shares one verified read and one exact notice, without exposing transport data to either participant", () => {
  const props = { team, profiles: [], sessions, onSelectAgent: vi.fn(), onOpenTunnel: vi.fn() };
  const view = render(<ProcessChat {...props} />);
  for (const agentId of [undefined, "reader", "author"]) {
    view.rerender(<ProcessChat {...props} agentId={agentId} />);
    expect(view.container.querySelectorAll('[data-action-icon="read_draft"]')).toHaveLength(1);
    expect(view.container.querySelectorAll('[data-action-icon="review_draft"]')).toHaveLength(1);
    expect(screen.getByText("第 2 稿 · 建议修改")).toBeTruthy();
    expect(screen.getByText(feedback)).toBeTruthy();
    expect(view.container.textContent).not.toMatch(privateText);
    expect(screen.queryByText("查看传递的数据")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /打开方案审阅/ }));
    expect(props.onOpenTunnel).toHaveBeenCalledWith(tunnel.id, notice.id);
  }
  view.rerender(<ProcessChat {...props} agentId="other" />);
  expect(view.container.textContent).not.toContain(feedback);
  view.rerender(<TeamTunnelThread team={team} tunnel={tunnel} onSelectActor={vi.fn()} onSelectTunnel={vi.fn()} focusMessageId="note" />);
  expect(view.container.querySelector('[data-highlighted="true"]')?.textContent).toContain("已定位");
  expect(screen.queryByText("待答复")).toBeNull();
});

it("shows one pair of timeline events and a round trip between lanes, with two distinct symbols", () => {
  const open = vi.fn();
  const view = render(<TeamTimeline team={team} sessions={sessions} onSelectAgent={vi.fn()} onOpenTunnel={open} />);
  expect(screen.getByText("2 条记录")).toBeTruthy();
  expect(view.container.textContent).not.toMatch(privateText);
  expect(screen.getByText(/审阅人 查阅了 作者 的记忆方案/)).toBeTruthy();
  fireEvent.click(screen.getByText("查看审阅意见"));
  expect(open).toHaveBeenCalledWith(tunnel.id, notice.id);
  expect(flowEventLabel(team.events[1])).toBe("审阅记忆方案");
  expect(toolAction("agent_tunnel", { action: "review_draft" })).toBe("review_draft");
  expect(presentTool("agent_tunnel", { action: "review_draft" }).kind).toBe("memoryReview");
  view.rerender(<WorkspaceTrajectory teams={[team]} activeTeamId={team.id} sessions={sessions} onSelectAgent={vi.fn()} onOpenTunnel={open} />);
  const icons = new Set<string>();
  for (const action of ["read_draft", "review_draft"]) {
    const nodes = view.container.querySelectorAll('.wt-node [data-action-icon="' + action + '"]');
    expect(nodes).toHaveLength(2);
    icons.add(nodes[0].querySelector("path")!.getAttribute("d")!);
  }
  expect(icons.size).toBe(2);
  const first = view.container.querySelector('[data-edge-kind="source"]')!;
  expect(first.getAttribute("data-edge-from-lane")).toBe("role/project/author");
  expect(first.getAttribute("data-edge-to-lane")).toBe("role/project/reader");
  fireEvent.click(screen.getByRole("button", { name: "作者 · 审阅记忆方案 · 第 2 稿 · 建议修改 ← 审阅人" }));
  expect(open).toHaveBeenCalledWith(team.id, tunnel.id, notice.id);
});

it("downgrades stale evidence without exposing raw logs or granting a targeted link", () => {
  const stale: Team = { ...team, agents: [{ ...team.agents[0], session_id: "replacement" }, ...team.agents.slice(1)] };
  const props = { team: stale, profiles: [], sessions, onSelectAgent: vi.fn(), onOpenTunnel: vi.fn() };
  const view = render(<TeamTimeline {...props} />);
  expect(view.container.textContent).toContain("方案记录不完整");
  expect(view.container.textContent).not.toMatch(privateText);
  expect(screen.queryByText("查看审阅意见")).toBeNull();
  view.rerender(<ProcessChat {...props} />);
  expect(view.container.textContent).not.toMatch(privateText);
  expect(screen.queryByText(/建议修改|查看传递的数据/)).toBeNull();
  expect(screen.queryByRole("button", { name: /打开方案审阅/ })).toBeNull();
  const trace = projectWorkspaceTrace([stale], [], stale.id, sessions);
  const nodes = trace.lanes.flatMap(lane => lane.nodes).concat(trace.teamEvents.get(stale.id) ?? []);
  expect(nodes.some(n => n.tunnelMessageId === notice.id)).toBe(false);
  expect(JSON.stringify(nodes)).not.toMatch(privateText);
});

it("recognises a repeated opinion only when its receipt matches the verified notice", () => {
  const events = reader.session.events;
  const retry = (id: string) => ({ reader: { ...reader, session: { ...reader.session, events: [...events,
    { ...events[3], id: "retry", call_id: "again" },
    { ...events[4], id: "receipt", call_id: "again",
      content: JSON.stringify({ ...opinion, tunnel_id: tunnel.id, message_id: id, duplicate: true }) },
  ] } } });
  const props = { team, profiles: [], onSelectAgent: vi.fn(), onOpenTunnel: vi.fn() };
  const view = render(<ProcessChat {...props} sessions={retry(notice.id)} />);
  expect(screen.getByText(/未重复通知作者/)).toBeTruthy();
  expect(screen.getAllByText(feedback)).toHaveLength(1);
  view.rerender(<ProcessChat {...props} sessions={retry("missing")} />);
  expect(screen.queryByText(/未重复通知作者/)).toBeNull();
  expect(screen.getByText(/回执不完整，无法核对方案/)).toBeTruthy();
  expect(view.container.textContent).not.toMatch(privateText);
  view.rerender(<TeamTimeline {...props} sessions={retry("missing")} />);
  expect(screen.getByText("查看方案回执")).toBeTruthy();
  expect(view.container.textContent).not.toMatch(privateText);
});
