import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { capacityOffer, missingOffer } from "./capacityOffer";
import { messageAction, toolAction } from "./collaborationActions";
import { conversationEntries, ProcessChat } from "./ProcessChat";
import { TeamTimeline } from "./TeamConversation";
import { TeamTunnelThread } from "./TeamTunnel";
import { WorkspaceTrajectory } from "./WorkspaceTrajectory";
import { newTraceNodes, projectWorkspaceTrace } from "./workspaceTrace";
import type { Team, TeamAgent, TunnelMessage } from "./teamTypes";

vi.mock("./vendor/lancer-light-ui/src/index", () => ({
  createLightLayer: () => ({ activeCount: 0, emit: vi.fn(() => ({ cancel: vi.fn() })), destroy: vi.fn() }),
}));
beforeEach(() => vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} }));
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const at = (s: number) => new Date(Date.UTC(2026, 1, 1, 0, 0, s)).toISOString();
const role = (id: string, name: string): TeamAgent => ({
  id, name, profile_id: "gpt", role: "worker", prompt: "", session_id: "s-" + id, task_id: "later",
  status: id === "lead" ? "running" : "pending", files: [], depends_on: id === "lead" ? [] : ["lead"],
});
const source = { turn_id: "turn", task_id: "task", session_id: "s-lead" };
const snapshot = { ...source, available: ["audit", "backup"], blocked: ["backup"], progress: 3 };
const offer = { at: at(1), kind: "capacity_offer", agent_id: "lead", message: JSON.stringify(snapshot) };
const invite: TunnelMessage = {
  ...source, id: "M", at: at(2), seq: 1, from: "lead", to: "backup", text: "复核总额",
  kind: "cowork_invite", idle_only: true, idle_requested: "audit",
};
const accepted: TunnelMessage = {
  id: "Y", at: at(3), seq: 2, from: "backup", to: "lead", text: "我来核对", kind: "cowork_accept", reply_to: "M",
};
const teamWith = (...messages: TunnelMessage[]): Team => ({
  id: "T", name: "调研", goal: "核对样本", created_at: at(0), status: "running",
  agents: [role("lead", "主笔"), role("audit", "审核"), role("backup", "复核")],
  files: [], checkpoints: [], handoffs: [], events: [offer], tunnels: messages.length ? [{
    id: "C", topic: "查证", created_at: at(2), updated_at: at(3), status: "open",
    participants: ["lead", "backup"], messages,
  }] : [],
});

it("keeps an opportunity in its source lane and never treats availability as an assignment", () => {
  const team = teamWith();
  team.events.push(offer);
  const entries = (id?: string) => conversationEntries(team, {}, id).filter(e => e.offer);
  expect(entries()).toHaveLength(1);
  expect(entries("lead")[0]).toMatchObject({
    noteLabel: "分担建议 · 仅建议，暂无邀请记录",
    note: "主笔 已完成 3 项不同操作\n当时可分担 · 审核、复核\n等待交付 · 复核",
  });
  expect(entries("backup")).toEqual([]);
  const nodes = projectWorkspaceTrace([team]).lanes.flatMap(l => l.nodes);
  expect(nodes.filter(n => n.offer)).toMatchObject([{ agentId: "lead", action: "capacity_offer" }]);
  expect(nodes.some(n => n.tunnelId)).toBe(false);
});

it("requires one matching dynamic invitation from this worker and turn", () => {
  for (const patch of [
    { idle_only: false }, { turn_id: "other" }, { session_id: "other" }, { task_id: "other" },
    { at: at(0) }, { from: "audit" }, { to: "someone" },
  ]) expect(capacityOffer(teamWith({ ...invite, ...patch }), offer)?.invitation).toBeUndefined();
  expect(capacityOffer(teamWith(invite, { ...invite, id: "second" }), offer)?.label).toBe("无法确认关联邀请");
  expect(capacityOffer(teamWith(invite), offer)?.label).toBe("已邀请 复核 · 待接手");
  expect(capacityOffer(teamWith(invite, { ...accepted, kind: "cowork_decline" }), offer)?.label).toContain("已婉拒");
  expect(capacityOffer(teamWith(invite, { ...accepted, kind: "cowork_result" }), offer)?.label).toContain("已交付");
});

it("explains an early hint only for an explicit first-operation decision", () => {
  const detail = (progress: number, early?: unknown) => capacityOffer(teamWith(), {
    ...offer, message: JSON.stringify({ ...snapshot, progress, early }),
  })?.detail;
  expect(detail(1, true)).toContain("至少 3 个团队");
  expect(detail(1, true)).toContain("首次有效操作后提前提醒");
  for (const text of [detail(1), detail(1, "true"), detail(2, true), detail(2, false)])
    expect(text).not.toContain("提前提醒");
});

it("keeps corrupt or stale snapshots out of worker chat and never exposes their raw payload", () => {
  const team = teamWith();
  team.events = ["{secret", ...[{ blocked: [] }, { available: ["other"] }, { session_id: "past" }, { progress: "3" }]
    .map(row => JSON.stringify({ ...snapshot, ...row }))].map(message => ({ ...offer, message }));
  const trace = projectWorkspaceTrace([team]);
  expect(trace.teamEvents.get("T")?.map(node => node.detail)).toEqual(team.events.map(() => missingOffer));
  expect(trace.lanes.flatMap(l => l.nodes).some(n => n.offer)).toBe(false);
  expect(conversationEntries(team, {}, "lead").some(e => e.action === "capacity_offer")).toBe(false);
});

it("links the suggestion, actual invite and timeline to the same exact message", () => {
  const team = teamWith(invite, accepted);
  const props = { team, sessions: {}, onSelectAgent: vi.fn(), onOpenTunnel: vi.fn() };
  const view = render(<ProcessChat {...props} profiles={[]} agentId="lead" />);
  const note = view.container.querySelector(".lp-note")!;
  expect(note.textContent).toContain("主笔 · 分担建议 · 已邀请 复核 · 已接手");
  fireEvent.click(note.querySelector("summary")!);
  fireEvent.click(note.querySelector("button")!);
  const card = view.container.querySelector('[data-message-id="M"]')!;
  expect(card.textContent).toContain("动态分担邀请");
  expect(card.textContent).toContain("空闲队友改选 · 审核 → 复核");
  fireEvent.click(card.querySelector(".lp-peer-topic")!);
  view.rerender(<TeamTimeline {...props} />);
  expect(view.container.querySelector('[data-action-icon="capacity_offer"]')).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /查看分担邀请/ }));
  expect(props.onOpenTunnel.mock.calls).toEqual([["C", "M"], ["C", "M"], ["C", "M"]]);
});

it("uses one reassignment explanation when the router supplied evidence, preserving ordinary invites", () => {
  const team = teamWith({ ...invite, cowork_choice: { requested: "audit", reason: "idle",
    evidence: { requester_model: "gpt", category: "review", adopted: 3, revise: 1, started: 0, timed: 0 } } }, accepted);
  const view = render(<TeamTunnelThread team={team} tunnel={team.tunnels![0]} focusMessageId="M"
    onSelectActor={vi.fn()} onSelectTunnel={vi.fn()} />);
  expect(view.container.textContent).toContain("已定位");
  expect(view.container.textContent).toContain("协助人改选 · 审核 → 复核");
  expect(view.container.textContent).not.toContain("空闲队友改选");
  expect(messageAction({ ...invite, idle_only: undefined })).toBe("cowork_invite");
  expect(toolAction("agent_tunnel", { action: "invite" })).toBe("cowork_invite");
  expect(toolAction("agent_tunnel", { action: "invite", idle_only: true })).toBe("idle_invite");
});

it("updates a single lane marker in place, linking both sides of the tunnel and the team record", () => {
  const team = teamWith(invite, accepted);
  const previous = new Map();
  newTraceNodes(projectWorkspaceTrace([teamWith()]).lanes, previous);
  const added = newTraceNodes(projectWorkspaceTrace([team]).lanes, previous);
  expect(added.filter(n => n.action === "idle_invite")).toHaveLength(2);
  expect(added.some(n => n.offer)).toBe(false);
  const onOpenTunnel = vi.fn();
  const props = { activeTeamId: "T", selectedAgentId: "lead", onSelectAgent: vi.fn(), onOpenTunnel };
  const view = render(<WorkspaceTrajectory {...props} teams={[teamWith()]} />);
  const marker = view.container.querySelector('.wt-node[data-trace-kind="capacity_offer"]')!;
  fireEvent.click(marker);
  const panel = screen.getByRole("region", { name: "节点详情" });
  expect(panel.textContent).toContain("当时可分担 · 审核、复核");
  expect(panel.querySelector(".wt-invitation")).toBeNull();
  view.rerender(<WorkspaceTrajectory {...props} teams={[team]} />);
  expect(panel.textContent).toContain("已邀请 复核 · 已接手");
  fireEvent.click(within(panel).getByRole("button", { name: /查看分担邀请/ }));
  fireEvent.click(screen.getByRole("button", { name: /团队记录/ }));
  const log = screen.getByRole("region", { name: "团队记录" });
  expect(log.textContent).toContain("主笔 · 分担建议");
  fireEvent.click(log.querySelector("summary")!);
  fireEvent.click(log.querySelector(".wt-invitation")!);
  const glyphs = view.container.querySelectorAll('.wt-node [data-action-icon="idle_invite"]');
  expect(glyphs).toHaveLength(2);
  for (const glyph of glyphs) fireEvent.click(glyph.closest("button")!);
  expect(onOpenTunnel.mock.calls).toEqual(Array(4).fill(["T", "C", "M"]));
});
