import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ProcessChat } from "./ProcessChat";
import { TeamTimeline, flowEventLabel } from "./TeamConversation";
import { WorkspaceTrajectory } from "./WorkspaceTrajectory";
import { projectWorkspaceTrace } from "./workspaceTrace";
import { ADMIN_VIEW } from "./teamConversationModel";
import type { Team, TeamAgent } from "./teamTypes";

vi.mock("./vendor/lancer-light-ui/src/index", () => ({
  createLightLayer: () => ({ activeCount: 0, emit: vi.fn(() => ({ cancel: vi.fn() })), destroy: vi.fn() }),
}));
beforeEach(() => { vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} }); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const at = (n: number) => new Date(Date.UTC(2026, 11, 11, 10, 0, n)).toISOString();
const actor = (id: string, name: string, depends_on: string[] = []): TeamAgent => ({
  id, name, role: name, session_id: "session-" + id, profile_id: "m", files: [], depends_on, prompt: "", status: "completed",
});
const authors = [
  { agent_id: "a", session_id: "session-a", turn_id: "original-a", files: ["notes.md", "cohort.csv"] },
  { agent_id: "b", session_id: "session-b", turn_id: "original-b", files: [] },
];
const reuse = { at: at(3), kind: "delivery_reused", agent_id: "c", message: JSON.stringify({ session_id:"session-c", turn: "new-c", sources: authors }) };
const team: Team = {
  id: "team", name: "产品分析", goal: "更新结论", status: "completed", created_at: at(0), handoffs: [], checkpoints: [], files: [],
  agents: [actor("a", "数据员"), actor("b", "核验员", ["a"]), actor("c", "主笔", ["b"]), actor("d", "翻译")],
  events: [
    { kind: "agent_finished", at: at(1), agent_id: "a", message: "数据员: completed" },
    { kind: "agent_finished", at: at(1), agent_id: "b", message: "核验员: completed" },
    { kind: "agent_started", at: at(2), agent_id: "c", message: "主笔" }, reuse,
  ],
};

it("never links an old reuse to a replacement recipient using the same role ID", () => {
  const changed = { ...team, agents: team.agents.map(a => a.id === "c" ? { ...a, session_id: "new-session" } : a) };
  const graph = projectWorkspaceTrace([changed], [], changed.id);
  expect(graph.lanes.flatMap(lane => lane.nodes).some(node => node.reusedFrom)).toBe(false);
  const view = render(<TeamTimeline team={changed} sessions={{}} onSelectAgent={vi.fn()} />);
  expect(view.container.textContent).not.toMatch(/original-a|session-c|cohort.csv/);
});

it("groups the original authors under a single receipt and scopes the chat to the roles involved", () => {
  const select = vi.fn();
  const chat = (agentId?: string) => <ProcessChat team={team} sessions={{}} profiles={[]} onSelectAgent={select} agentId={agentId} />;
  const view = render(chat());
  for (const selected of [undefined, "c"]) {
    view.rerender(chat(selected));
    expect(screen.getByText("沿用交付")).toBeTruthy();
    expect(screen.getByText("notes.md、cohort.csv")).toBeTruthy();
    expect(screen.getByText("仅文字")).toBeTruthy();
    expect(view.container.querySelectorAll('[data-action-icon="delivery_reused"]')).toHaveLength(1);
    expect(view.container.textContent).not.toMatch(/session_id|turn_id|节省|重新运行/);
  }
  expect(select).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "数据员" }));
  expect(select).toHaveBeenCalledWith("a");
  view.rerender(chat("a"));
  expect(screen.getByText("notes.md、cohort.csv")).toBeTruthy();
  expect(screen.queryByText("仅文字")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "主笔" }));
  expect(select).toHaveBeenCalledWith("c");
  view.rerender(chat("d"));
  expect(screen.queryByText("沿用交付")).toBeNull();
});

it("binds the timeline and both reuse arrows to their team, including retained indirect dependencies", () => {
  const select = vi.fn();
  const history = { ...team, events: [...team.events, reuse] };
  const view = render(<TeamTimeline team={history} sessions={{}} onSelectAgent={select} />);
  expect(screen.getByText("沿用交付")).toBeTruthy();
  const list = within(view.container.querySelector<HTMLElement>(".lp-reused-sources")!);
  expect(list.getAllByRole("listitem").map(row => row.textContent)).toEqual(["数据员→主笔notes.md、cohort.csv", "核验员→主笔仅文字"]);
  fireEvent.click(list.getByRole("button", { name: "核验员" }));
  expect(select).toHaveBeenCalledWith("b");
  view.rerender(<WorkspaceTrajectory teams={[history]} activeTeamId={team.id} selectedAgentId="c" onSelectAgent={select} />);
  const edges = [...view.container.querySelectorAll('[data-edge-kind="reuse"]')];
  expect(edges.map(edge => edge.getAttribute("data-edge-from-lane")).sort()).toEqual(["role/team/a", "role/team/b"]);
  expect(edges.every(edge => edge.getAttribute("data-edge-to-lane") === "role/team/c")).toBe(true);
  expect(view.container.querySelector('[data-edge-kind="dependency"][data-edge-to-lane="role/team/c"]')).toBeNull();
  expect(view.container.querySelectorAll('.wt-node [data-action-icon="delivery_reused"]')).toHaveLength(4);
  expect(screen.getByRole("button", { name: "主笔 · 沿用交付 ← 核验员" }).textContent).toContain("仅文字");
  fireEvent.click(screen.getByRole("button", { name: "主笔 · 沿用交付 ← 数据员" }));
  const detail = screen.getByRole("region", { name: "节点详情" });
  expect(detail.textContent).toContain("上轮交付 · original-a");
  expect(detail.textContent).toContain("本轮接收 · new-c");
  fireEvent.click(within(detail).getByRole("button", { name: /查看原作者会话/ }));
  expect(select).toHaveBeenLastCalledWith(team.id, "a");
  fireEvent.click(screen.getByRole("button", { name: "核验员 · 沿用交付 → 主笔" }));
  expect(select).toHaveBeenLastCalledWith(team.id, "b");
});

it("does not redirect a previous delivery to a replacement session or expose unparsed payloads", () => {
  const stale = { ...team, agents: team.agents.map(agent => agent.id === "b" ? { ...agent, name: "新核验员", session_id: "other" } : agent) };
  const select = vi.fn();
  const view = render(<ProcessChat team={stale} sessions={{}} profiles={[]} onSelectAgent={select} />);
  expect(screen.getByText("原作者会话已变更或移除")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "新核验员" })).toBeNull();
  const graph = projectWorkspaceTrace([stale]);
  const replacement = graph.lanes.find(lane => lane.agent.id === "b")!;
  expect(replacement.nodes.some(node => node.action === "delivery_reused")).toBe(false);
  const recipient = graph.lanes.find(lane => lane.agent.id === "c")!;
  expect(recipient.nodes.find(node => node.detail.includes("original-b"))?.reusedFrom).toBeUndefined();
  expect(recipient.nodes.some(node => Object.values(node.parentKinds).includes("dependency"))).toBe(false);
  for (const message of ['{"sources":"never-raw"', JSON.stringify({ turn: "never-raw", sources: [{ ...authors[0], files: "file" }] }),
    JSON.stringify({ turn: "never-raw", sources: [] })]) {
    const broken = { ...team, events: [{ ...reuse, message }] };
    view.rerender(<TeamTimeline team={broken} sessions={{}} onSelectAgent={select} />);
    expect(view.container.textContent).toContain("沿用交付记录不完整");
    expect(view.container.textContent).not.toContain("never-raw");
    expect(view.container.querySelector("button.aw-text-link")).toBeNull();
    expect(projectWorkspaceTrace([broken]).teamEvents.get(team.id)?.[0]?.detail).not.toContain("never-raw");
    expect(flowEventLabel(broken.events[0])).toBe("沿用交付");
  }
  expect(select).not.toHaveBeenCalled();
});

it("shows one replan per planning request only on an actual event, with a safe team fallback", () => {
  const plan = { kind: "admin_started", at: at(1), message: "planning" };
  const replan = { kind: "admin_replanned", agent_id: null, at: at(2), message: "交付文件已更新，重新安排核验。" };
  const sample: Team = { ...team, admin: { session_id: "controller", profile_id: "p", model_id: "m", family: "gpt", phase: "delegated", response: "" },
    events: [plan, replan, replan] };
  const props = { sessions: {}, profiles: [], onSelectAgent: vi.fn() };
  const view = render(<ProcessChat {...props} team={team} />);
  expect(screen.queryByText("重新规划")).toBeNull();
  view.rerender(<ProcessChat {...props} team={sample} agentId={ADMIN_VIEW} />);
  expect(screen.getByText("重新规划")).toBeTruthy();
  expect(view.container.textContent).toContain(replan.message);
  view.rerender(<ProcessChat {...props} team={sample} agentId="a" />);
  expect(view.container.textContent).not.toContain(replan.message);
  view.rerender(<TeamTimeline {...props} team={sample} />);
  expect(view.container.querySelectorAll('[data-action-icon="admin_replanned"]')).toHaveLength(1);
  const graph = projectWorkspaceTrace([{ ...sample, events: [...sample.events, plan, replan] }]);
  expect(graph.lanes.find(lane => lane.kind === "admin")?.nodes.filter(node => node.action === "admin_replanned")).toHaveLength(2);
  const fallback = projectWorkspaceTrace([{ ...team, events: [replan] }]);
  expect(fallback.teamEvents.get(team.id)?.[0]?.detail).toBe(replan.message);
  expect(fallback.lanes.flatMap(lane => lane.nodes)).toHaveLength(0);
});
