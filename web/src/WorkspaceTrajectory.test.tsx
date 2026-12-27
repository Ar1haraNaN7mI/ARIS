import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WorkspaceTrajectory } from "./WorkspaceTrajectory";
import { newTraceNodes, projectWorkspaceTrace } from "./workspaceTrace";
import type { ModelProfile, Team, TeamAgent } from "./teamTypes";
import type { ModelReceipt, SessionEvent, SessionResult } from "./types";

// The animation transport needs browser layout/canvas; these tests exercise the
// real projection and interactive component, without running its visual effects.
vi.mock("./vendor/lancer-light-ui/src/index", () => ({
  createLightLayer: () => ({ activeCount: 0, emit: vi.fn(() => ({ cancel: vi.fn() })), destroy: vi.fn() }),
}));

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const at = (second: number) => new Date(Date.UTC(2026, 10, 19, 0, 0, second)).toISOString();
const profiles: ModelProfile[] = [{ id: "same-model", name: "同一模型", model: "gpt-6.2-astra", family: "gpt", protocol: "chat_completions" }];
const role = (team: string, id: string, name: string, depends_on: string[] = []): TeamAgent => ({
  id, name, role: name, profile_id: "same-model", session_id: `${team}-session-${id}`,
  prompt: "实际任务", depends_on, files: [], status: "completed", output: "",
});
const event = (id: string, type: string, second: number, rest: Partial<SessionEvent> = {}): SessionEvent => ({ id, type, at: at(second), ...rest });
const session = (agent: TeamAgent, events: SessionEvent[]): SessionResult => ({ session: { id: agent.session_id!, name: agent.name, events }, task_id: null, state: "completed" });

function fixture(): { current: Team; archive: Team; sessions: Record<string, SessionResult> } {
  const agents = [role("current", "cost", "成本核算员"), role("current", "score", "机会评分员"), role("current", "writer", "决策主笔", ["cost", "score"])];
  const current: Team = {
    id: "current", name: "本次模拟复盘", goal: "并行核验后汇总", created_at: at(0), status: "completed", agents,
    files: [], handoffs: [], checkpoints: [], messages: [], events: [
      { at: at(0), agent_id: null, kind: "created", message: "Shared workspace created" },
      { at: at(1), agent_id: "cost", kind: "agent_started", message: "成本核算员" },
      { at: at(2), agent_id: "score", kind: "agent_started", message: "机会评分员" },
      { at: at(4), agent_id: "cost", kind: "agent_finished", message: "成本核算员: completed" },
      { at: at(5), agent_id: "score", kind: "agent_finished", message: "机会评分员: completed" },
      { at: at(6), agent_id: "writer", kind: "agent_started", message: "决策主笔" },
      { at: at(9), agent_id: "writer", kind: "agent_finished", message: "决策主笔: completed" },
      { at: at(10), agent_id: null, kind: "checkpoint", message: "保存对照版本" },
    ],
  };
  // Reusing a role ID in another task must never collapse its column or select
  // the current task's session merely because both use the same model.
  const archive: Team = { id: "archive", name: "另一项历史任务", goal: "旧记录", created_at: at(-20), status: "completed", agents: [role("archive", "cost", "历史核验员")], files: [], handoffs: [], checkpoints: [], events: [{ at: at(-10), agent_id: "cost", kind: "agent_finished", message: "历史核验员: completed" }] };
  const sessions = {
    cost: session(agents[0], [event("cost-start", "turn_start", 1, { profile_id: "same-model", model_id: "gpt-6.2-astra", family: "gpt" }), event("cost-reply", "assistant_message", 3, { text: "成本核算的实际证据" }), event("cost-end", "turn_end", 4)]),
    score: session(agents[1], [event("score-start", "turn_start", 2, { profile_id: "same-model", model_id: "gpt-6.2-astra", family: "gpt" }), event("score-reply", "assistant_message", 4, { text: "机会评分的实际证据" }), event("score-end", "turn_end", 5)]),
    writer: session(agents[2], [event("writer-start", "turn_start", 6, { profile_id: "same-model", model_id: "gpt-6.2-astra", family: "gpt" }), event("writer-reply", "assistant_message", 8, { text: "两项证据合并后的决策" }), event("writer-end", "turn_end", 9)]),
  };
  return { current, archive, sessions };
}

const headers = (container: HTMLElement) => Array.from(container.querySelectorAll<HTMLButtonElement>(".wt-lane-head[data-lane-team][data-lane-agent]"));

function attempt(id: string, turn_id: string, second: number, patch: Partial<ModelReceipt> = {}) {
  return event(id, "model_receipt", second, {
    turn_id, receipt: {
      stage: "worker", assigned_model: "original", call_id: "primary-call", route: "primary",
      attempt: 1, elapsed_ms: 250, status: "success", http_status: 200,
      usage: { model: "original", protocol: "responses", requested_model: "original", reported_model: "original" },
      ...patch,
    },
  });
}

it("draws each real memory update once in the receiving lane and distinguishes a late observation from refresh", () => {
  const { current, archive, sessions } = fixture();
  const previous = { id: "budget", updated_at: at(1) };
  const update = event("observe", "memory_update", 2, { turn_id: "cost-start", stage: "late",
    changes: [{ kind: "updated", previous, current: { ...previous, updated_at: at(2) } }] });
  sessions.cost.session.events.splice(1, 0, update, update, event("refresh", "memory_update", 3,
    { turn_id: "cost-start", stage: "refreshed", changes: update.changes }));
  const select = vi.fn();
  const { container } = render(<WorkspaceTrajectory teams={[current, archive]} profiles={profiles} sessions={sessions}
    activeTeamId={current.id} selectedAgentId="cost" onSelectAgent={select} />);
  expect(container.querySelectorAll('[data-trace-kind="memory"]')).toHaveLength(2);
  const late = screen.getByRole("button", { name: "成本核算员 · 记忆变更 · 待核对" });
  expect(late.querySelector(".wt-marker svg")).toBeTruthy();
  fireEvent.click(late);
  expect(select).toHaveBeenCalledWith("current", "cost");
  const panel = within(screen.getByLabelText("节点详情"));
  fireEvent.click(panel.getByText(/记忆变更 · 待核对 1 条/));
  expect(panel.getByText(/本次请求未收到更新/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "成本核算员 · 记忆变更 · 已同步" }));
  expect(screen.getByLabelText("节点详情").textContent).toContain("已同步 1 条");
});

describe("role-owned model receipts", () => {
  it("updates a single marker through retries, preserves the chat anchor and exposes every physical attempt", async () => {
    const { current } = fixture();
    const owner = current.agents[0];
    const select = vi.fn();
    // The first frame predates the retry. Older completed tasks are not replayed.
    current.events = current.events.filter(e => e.at <= at(2));
    current.status = "running";
    owner.status = "running";
    const start = event("t", "turn_start", 1, { model_id: "original" });
    const rejected = attempt("rejected", "t", 2, { status: "failed", http_status: 400,
      usage: { model: "original", requested_model: "original", protocol: "responses", request_id: "first-id" } });
    const retry = attempt("recovery", "t", 3, { attempt: 2, route: "protocol_retry", elapsed_ms: 750,
      usage: { model: "returned", requested_model: "original", reported_model: "returned", protocol: "chat_completions",
        gateway_request_id: "gw-second", input_tokens: 42, cache_read_tokens: 0 } });
    const trace = (events: SessionEvent[]) => ({ teams: [current], activeTeamId: current.id, selectedAgentId: owner.id,
      profiles, onSelectAgent: select, sessions: { [owner.id]: session(owner, events) } });
    const first = trace([start, rejected]);
    const view = render(<WorkspaceTrajectory {...first} />);
    expect(view.container.querySelector(".wt-lane-usage")?.textContent).toContain("1 次");
    const button = screen.getByRole("button", { name: /成本核算员 · 模型回执 · 1 次.*1 次失败/ });
    expect(button.dataset.receiptState).toBe("failed");
    expect(button.querySelector(".wt-marker svg.wt-receipt")).toBeTruthy();
    expect(view.container.querySelector(".wt-legend .wt-receipt")).toBeTruthy();
    fireEvent.click(button);
    expect(select).toHaveBeenCalledWith(current.id, owner.id);
    const detail = screen.getByRole("region", { name: "节点详情" });
    expect(await within(detail).findByText("first-id")).toBeTruthy();
    const updated = trace([start, rejected, retry, retry]);
    view.rerender(<WorkspaceTrajectory {...updated} />);
    expect(view.container.querySelector(".wt-lane-usage")?.textContent).toContain("2 次");
    expect(screen.getByRole("button", { name: /成本核算员 · 模型回执 · 2 次.*1 次模型名有差异.*1 次失败/ })).toBe(button);
    expect(button.dataset.receiptState).toBe("mismatch");
    expect(button.textContent).toContain("1 s");
    expect(screen.getByRole("region", { name: "节点详情" })).toBe(detail);
    expect(within(detail).getAllByRole("listitem")).toHaveLength(2);
    for (const text of ["切换协议重试", "Chat Completions", "gw-second", "缓存读取 0", "输入 42", "失败 · HTTP 400"]) {
      expect(detail.textContent).toContain(text);
    }
    expect(detail.textContent).toContain("returned");
    expect(detail.textContent).not.toContain("gpt-6.2-astra");
    const project = (data: typeof first) => projectWorkspaceTrace([current], profiles, current.id, data.sessions).lanes;
    const history = new Map();
    expect(newTraceNodes(project(first), history)).toEqual([]);
    expect(newTraceNodes(project(updated), history)).toMatchObject([{ kind: "receipt", eventId: "recovery", anchorEventId: "rejected", durationMs: 1000 }]);
    expect(newTraceNodes(project(updated), history)).toHaveLength(0);
  });

  it("separates an independent Admin, two same-model roles and multiple turns without a turn header", () => {
    const { current, archive } = fixture();
    current.admin = { session_id: "standalone", profile_id: "same-model", model_id: "controller", family: "gpt", phase: "answered", response: "" };
    const admin = projectWorkspaceTrace([current]).lanes.find(l => l.kind === "admin")!.agent;
    const [cost, score] = current.agents;
    const sessions = {
      [admin.id]: session(admin, [attempt("shared-id", "same-turn", 1, { stage: "admin", assigned_model: "controller" })]),
      [cost.id]: session(cost, [attempt("shared-id", "same-turn", 1), attempt("next", "other-turn", 2, { status: "cancelled" })]),
      [score.id]: session(score, [attempt("shared-id", "same-turn", 1, { status: "timeout" })]),
    };
    const { lanes } = projectWorkspaceTrace([current, archive], profiles, current.id, sessions);
    const receipts = lanes.flatMap(lane => lane.nodes.filter(n => n.receipts));
    expect(new Set(receipts.map(n => n.id)).size).toBe(4);
    expect(receipts.map(n => [n.teamId, n.agentId, n.receiptState])).toEqual([
      [current.id, admin.id, "mismatch"], [current.id, cost.id, "success"], [current.id, cost.id, "cancelled"],
      [current.id, score.id, "failed"],
    ]);
    expect(receipts[0].detail).toContain("controller");
    expect(receipts[1].detail).not.toContain("controller");
  });

  it("discards stale detail and hover state when a role ID is reused with another session", () => {
    const { current } = fixture();
    const owner = current.agents[0];
    const first = attempt("same-event", "same-turn", 3);
    const props = { teams: [current], activeTeamId: current.id, selectedAgentId: owner.id, profiles, onSelectAgent: vi.fn(),
      sessions: { [owner.id]: session(owner, [first]) } };
    const view = render(<WorkspaceTrajectory {...props} />);
    const button = screen.getByRole("button", { name: /成本核算员 · 模型回执/ });
    fireEvent.click(button);
    fireEvent.mouseEnter(button);
    expect(screen.getByRole("tooltip").textContent).toContain("original");
    expect(screen.getByRole("region", { name: "节点详情" })).toBeTruthy();
    const replacement = { ...owner, session_id: "replacement" };
    const teams = [{ ...current, agents: [replacement] }];
    view.rerender(<WorkspaceTrajectory {...props} teams={teams} />);
    expect(view.container.querySelector(".wt-receipt")).toBeNull();
    expect(screen.queryByRole("tooltip")).toBeNull();
    expect(screen.queryByRole("region", { name: "节点详情" })).toBeNull();
    const next = attempt("same-event", "same-turn", 4, { usage: { protocol: "responses", model: "fallback-name" } });
    view.rerender(<WorkspaceTrajectory {...props} teams={teams} sessions={{ [owner.id]: session(replacement, [next]) }} />);
    const node = screen.getByRole("button", { name: /成本核算员 · 模型回执/ });
    expect(node.dataset.receiptState).toBe("unknown");
    fireEvent.mouseEnter(node);
    expect(screen.getByRole("tooltip").textContent).not.toContain("fallback-name");
    expect(screen.queryByRole("region", { name: "节点详情" })).toBeNull();
  });

  it("never uses a receipt to hide a newer tool summary or to imply a delivery", () => {
    const { current } = fixture();
    const owner = current.agents[0];
    current.events = [
      { at: at(3), kind: "tool", message: "waiting-tool", agent_id: owner.id },
      { at: at(5), kind: "agent_started", message: "writer", agent_id: "writer" },
    ];
    const log = [event("prior", "tool_result", 1, { name: "search", ok: true }),
      event("broken", "model_receipt", 2), attempt("usage", "turn", 4, { status: "truncated" })];
    const { lanes } = projectWorkspaceTrace([current], profiles, current.id, { [owner.id]: session(owner, log) });
    expect(lanes[0].nodes.map(n => n.kind)).toEqual(["tool", "tool", "receipt"]);
    expect(lanes[0].nodes[1].label).toBe("waiting-tool");
    expect(lanes[0].nodes[2].receiptState).toBe("truncated");
    expect(lanes[2].nodes[0].parentIds).toHaveLength(0);
  });
});

describe("role-owned workspace trajectory", () => {
  it("keeps three roles on the same model distinct and selects each exact role", () => {
    const { current, archive, sessions } = fixture(); const select = vi.fn();
    const view = render(<WorkspaceTrajectory teams={[current, archive]} activeTeamId={current.id} profiles={profiles} sessions={sessions} onSelectAgent={select} />);
    const buttons = headers(view.container);
    expect(buttons).toHaveLength(3);
    expect(buttons.map((button) => button.dataset.laneAgent)).toEqual(["cost", "score", "writer"]);
    for (const agent of current.agents) {
      const button = buttons.find((candidate) => candidate.dataset.laneAgent === agent.id)!;
      expect(button.dataset.laneTeam).toBe(current.id);
      expect(`${button.title} ${button.getAttribute("aria-label") || ""}`).toContain(agent.name);
      expect(button.textContent).toContain(agent.name);
      expect(button.textContent).toContain("gpt-6.2-astra");
      fireEvent.click(button);
    }
    expect(select.mock.calls).toEqual([["current", "cost"], ["current", "score"], ["current", "writer"]]);
    const reply = Array.from(view.container.querySelectorAll<HTMLButtonElement>(".wt-node[data-trace-kind='reply']")).find((node) => node.textContent?.includes("机会评分的实际证据"));
    expect(reply).toBeTruthy(); fireEvent.click(reply!);
    expect(select).toHaveBeenLastCalledWith("current", "score");
  });

  it("connects the two participating lanes until their temporary discussion closes", () => {
    const { current } = fixture();
    const open = vi.fn();
    const team: Team = { ...current, tunnels: [{ id: "thread", topic: "定价依据", status: "open", participants: ["cost", "score"], messages: [], created_at: at(1), updated_at: at(2) }] };
    const props = { activeTeamId: team.id, profiles, onSelectAgent: vi.fn(), onOpenTunnel: open };
    const view = render(<WorkspaceTrajectory {...props} teams={[team]} />);
    fireEvent.click(screen.getByRole("button", { name: /打开协商 · 成本核算员 ↔ 机会评分员 · 定价依据/ }));
    expect(open).toHaveBeenCalledWith(team.id, "thread");
    view.rerender(<WorkspaceTrajectory {...props} teams={[{ ...team, tunnels: [{ ...team.tunnels![0], status: "closed" }] }]} />);
    expect(screen.queryByLabelText("正在协商的角色")).toBeNull();
    expect(headers(view.container)).toHaveLength(3);
  });

  it("displays the actual invitation symbol on both endpoints, the open channel and the event legend", () => {
    const { current } = fixture();
    const team: Team = { ...current, tunnels: [{
      id: "review", topic: "复算", status: "open", created_at: at(3), updated_at: at(3), participants: ["cost", "score"],
      messages: [{ id: "ask", seq: 1, at: at(3), from: "cost", to: "score", kind: "cowork_invite", text: "请独立复算" }],
    }] };
    const { container } = render(<WorkspaceTrajectory teams={[team]} activeTeamId={team.id} profiles={profiles} onSelectAgent={vi.fn()} />);
    const invite = '[data-action-icon="cowork_invite"]';
    expect(container.querySelectorAll(`.wt-node[data-trace-kind="tunnel"] ${invite}`)).toHaveLength(2);
    expect(container.querySelector(`.wt-tunnel-rail ${invite}`)).toBeTruthy();
    expect(container.querySelector(`.wt-legend ${invite}`)?.parentElement?.parentElement?.textContent).toBe("协作邀请");
    expect(container.querySelector('.wt-legend [data-action-icon="cowork_decline"]')).toBeNull();
  });

  it("preserves the metadata-only admin column while new same-model roles start independently", () => {
    const select = vi.fn();
    const initial: Team = {
      id: "growing", name: "持续展开的任务", goal: "按需安排两个独立核验角色", created_at: at(0), status: "planning",
      agents: [], files: [], handoffs: [], checkpoints: [],
      admin: { session_id: "admin-session", profile_id: "same-model", model_id: "gpt-6.2-astra", family: "gpt", phase: "planning", response: "" },
      events: [{ at: at(1), kind: "admin_started", message: "正在分析任务" }],
    };
    const view = render(<WorkspaceTrajectory teams={[initial]} activeTeamId={initial.id} profiles={profiles} onSelectAgent={select} />);
    expect(headers(view.container)).toHaveLength(1);
    const adminHeader = headers(view.container)[0];
    const adminId = adminHeader.dataset.laneAgent!;
    const adminLaneId = adminHeader.dataset.laneId!;
    const adminColor = adminHeader.style.getPropertyValue("--lc");
    const markers = () => Array.from(view.container.querySelectorAll<HTMLElement>(".wt-marker[data-event-lane]"));
    const markersFor = (laneId: string) => markers().filter((marker) => marker.dataset.eventLane === laneId);
    const adminStart = markersFor(adminLaneId)[0];
    expect(adminStart).toBeTruthy();
    expect(adminColor).not.toBe("");
    const assertAdminPreserved = () => {
      const current = headers(view.container).find((header) => header.dataset.laneAgent === adminId);
      expect(current).toBe(adminHeader);
      expect(current?.dataset.laneId).toBe(adminLaneId);
      expect(current?.style.getPropertyValue("--lc")).toBe(adminColor);
      expect(markersFor(adminLaneId)).toContain(adminStart);
    };

    const pending: Team = {
      ...initial,
      admin: { ...initial.admin!, phase: "delegated", response: "分别核验成本与机会。" },
      agents: [role(initial.id, "cost", "成本核算员"), role(initial.id, "score", "机会评分员")].map((agent) => ({ ...agent, session_id: null, status: "pending" })),
      events: [...initial.events, { at: at(2), kind: "admin_delegated", message: "已安排两个独立角色" }],
    };
    view.rerender(<WorkspaceTrajectory teams={[pending]} activeTeamId={initial.id} profiles={profiles} onSelectAgent={select} />);
    expect(headers(view.container)).toHaveLength(3);
    assertAdminPreserved();
    const workerHeaders = pending.agents.map((agent) => headers(view.container).find((header) => header.dataset.laneAgent === agent.id)!);
    for (const header of workerHeaders) {
      expect(header.dataset.laneTeam).toBe(initial.id);
      expect(header.dataset.status).toBe("pending");
      expect(header.textContent).toContain("待执行");
      expect(header.textContent).toContain("gpt-6.2-astra");
      expect(markersFor(header.dataset.laneId!)).toHaveLength(0);
    }
    const workerColors = workerHeaders.map((header) => header.style.getPropertyValue("--lc"));

    let latest = pending;
    for (const [index, agent] of pending.agents.entries()) {
      latest = {
        ...latest, status: "running",
        agents: latest.agents.map((value) => value.id === agent.id ? { ...value, session_id: `${initial.id}-session-${value.id}`, status: "running" } : value),
        events: [...latest.events, { at: at(3 + index), agent_id: agent.id, kind: "agent_started", message: agent.name }],
      };
      view.rerender(<WorkspaceTrajectory teams={[latest]} activeTeamId={initial.id} profiles={profiles} onSelectAgent={select} />);
      assertAdminPreserved();
      const header = headers(view.container).find((value) => value.dataset.laneAgent === agent.id)!;
      expect(header).toBe(workerHeaders[index]);
      expect(header.style.getPropertyValue("--lc")).toBe(workerColors[index]);
      expect(header.dataset.status).toBe("running");
      const owned = markersFor(header.dataset.laneId!);
      expect(owned).toHaveLength(1);
      expect(owned[0].dataset.eventType).toBe("start");
      const node = owned[0].closest("button")!;
      expect(node.getAttribute("aria-label")).toContain(agent.name);
      expect(node.textContent).toContain(`${agent.name} · 开始`);
      fireEvent.click(node);
      expect(select).toHaveBeenLastCalledWith(initial.id, agent.id);
      expect(markersFor(workerHeaders[1 - index].dataset.laneId!)).toHaveLength(index);
    }
    expect(select.mock.calls).toEqual([[initial.id, "cost"], [initial.id, "score"]]);
    expect(markersFor(adminLaneId).some((marker) => /成本核算员|机会评分员/.test(marker.closest("button")?.textContent || ""))).toBe(false);
  });

  it("draws both dependency edges across role columns into the actual synthesis role", () => {
    const { current, sessions } = fixture();
    const view = render(<WorkspaceTrajectory teams={[current]} activeTeamId={current.id} profiles={profiles} sessions={sessions} onSelectAgent={vi.fn()} />);
    const { lanes } = projectWorkspaceTrace([current], profiles, current.id, sessions);
    const laneId = (agentId: string) => lanes.find((lane) => lane.agent.id === agentId)!.id;
    expect(new Set(lanes.map((lane) => lane.id)).size).toBe(3);
    const edges = Array.from(view.container.querySelectorAll<SVGPathElement>("path[data-edge-from-lane][data-edge-to-lane]"));
    const merge = edges.filter((edge) => edge.dataset.edgeToLane === laneId("writer") && edge.dataset.edgeFromLane !== laneId("writer"));
    expect(new Set(merge.map((edge) => edge.dataset.edgeFromLane))).toEqual(new Set([laneId("cost"), laneId("score")]));
    expect(edges.some((edge) => (edge.dataset.edgeFromLane === laneId("cost") && edge.dataset.edgeToLane === laneId("score")) || (edge.dataset.edgeFromLane === laneId("score") && edge.dataset.edgeToLane === laneId("cost")))).toBe(false);
    expect(merge.every((edge) => !!edge.getAttribute("d"))).toBe(true);
  });

  it("defaults to the active task and exposes other task roles only in all-lanes mode", () => {
    const { current, archive, sessions } = fixture(); const select = vi.fn();
    const view = render(<WorkspaceTrajectory teams={[current, archive]} activeTeamId={current.id} profiles={profiles} sessions={sessions} onSelectAgent={select} />);
    expect(headers(view.container).every((button) => button.dataset.laneTeam === "current")).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "全部泳道" }));
    expect(headers(view.container)).toHaveLength(4);
    const historical = headers(view.container).find((button) => button.dataset.laneTeam === "archive")!;
    expect(historical.dataset.laneAgent).toBe("cost"); fireEvent.click(historical);
    expect(select).toHaveBeenLastCalledWith("archive", "cost");
    fireEvent.click(screen.getByRole("button", { name: /当前任务|聚焦/ }));
    expect(headers(view.container)).toHaveLength(3);
    view.rerender(<WorkspaceTrajectory teams={[current, archive]} activeTeamId={archive.id} profiles={profiles} sessions={{}} onSelectAgent={select} />);
    expect(headers(view.container)).toHaveLength(1);
    expect(headers(view.container)[0].dataset.laneTeam).toBe("archive");
  });

  it("shows each dispatch in team records and only the latest live wait in the right role header", () => {
    const { current, archive } = fixture();
    current.status = "running";
    current.agents[0].status = current.agents[1].status = "running";
    current.agents[2].status = "pending";
    const first = { parallel_limit: 2, active: ["cost"], starting: ["score"],
      settled: [{ agent_id: "cost", requests: 2, tokens: 5010 }],
      queued: [{ agent_id: "writer", reason: "dependency", blocked_by: ["score", "cost"] }],
      remaining_requests: 0, remaining_tokens: 12000, remaining_usd: 0.03 };
    current.events = [{ at: at(3), kind: "dispatch_wave", message: JSON.stringify(first) }];
    archive.events.push({ at: at(-2), kind: "dispatch_wave", message: JSON.stringify({
      parallel_limit: 1, active: [], starting: ["cost"], queued: [],
    }) });
    const select = vi.fn();
    const draw = (team: Team) => <WorkspaceTrajectory teams={[team, archive]} activeTeamId={team.id} profiles={profiles} sessions={{}} onSelectAgent={select} />;
    const view = render(draw(current));
    const waiting = () => view.container.querySelector('.wt-lane-head[data-lane-agent="writer"] .wt-lane-state')?.textContent;
    expect(waiting()).toBe("等待前置任务 · 机会评分员、成本核算员");
    expect(view.container.querySelector(".wt-heading")?.textContent).toContain("1 排队");
    expect(view.container.querySelector(".wt-node[data-trace-kind=dispatch_wave]")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "团队记录" }));
    const records = screen.getByRole("region", { name: "团队记录" });
    const details = records.querySelector("details[data-trace-kind=dispatch_wave]")!;
    expect(details.querySelector('summary [data-action-icon="dispatch"]')).toBeTruthy();
    expect(details.querySelector("summary")?.textContent).toContain("第 1 批派工 · 启动 1 · 排队 1");
    fireEvent.click(details.querySelector("summary")!);
    expect(details.textContent).toContain("并发上限 2 个角色");
    expect(details.textContent).toContain("当时全队剩余 0 次请求 · 12,000 Token · $0.03");
    expect(details.textContent).toContain("已在执行 · 成本核算员");
    expect(details.textContent).toContain("本轮已结算 · 成本核算员 · 2 次请求 · 5,010 Token");
    expect(details.textContent).toContain("本批启动 · 机会评分员");
    expect(details.textContent).toContain("排队 · 决策主笔 · 等待前置任务 · 机会评分员、成本核算员");
    expect(records.textContent).not.toContain("历史核验员");
    expect(view.container.textContent).not.toContain("parallel_limit");
    expect(select).not.toHaveBeenCalled();
    const next = { ...current, events: [...current.events, { at: at(4), kind: "dispatch_wave", message: JSON.stringify({
      ...first, active: [], starting: ["cost"], queued: [{ agent_id: "writer", reason: "tokens" }],
    }) }] };
    view.rerender(draw(next));
    expect(waiting()).toBe("Token 余量有限");
    expect(records.textContent).toContain("第 2 批派工");
    expect(records.querySelector("details[data-trace-kind=dispatch_wave]")?.textContent).not.toContain("本轮已结算");
    expect(records.textContent).toContain("等待前置任务");
    view.rerender(draw({ ...next, status: "completed" }));
    expect(waiting()).toBe("待执行");
    expect(view.container.querySelector(".wt-heading")?.textContent).not.toContain("排队");
    view.rerender(draw({ ...next, events: [...next.events, { at: at(5), kind: "started", message: "new run" }] }));
    expect(waiting()).toBe("待执行");
    fireEvent.click(screen.getByRole("button", { name: "全部泳道" }));
    expect(records.textContent).toContain("本批启动 · 历史核验员");
  });

  it.each([["requests", "请求余量有限"], ["usd", "受费用预算限制"], ["parallel", "等待并发空位"],
    ["files", "等待文件释放"], ["cowork", "等待协作"]])("explains %s and clears stale waits after an unreadable dispatch", (reason, expected) => {
    const { current } = fixture();
    current.status = "running";
    current.agents[2].status = "pending";
    current.events = [{ at: at(5), kind: "dispatch_wave", message: JSON.stringify({
      parallel_limit: 2, active: ["score"], starting: ["cost"], queued: [{ agent_id: "writer", reason }],
    }) }];
    const project = () => projectWorkspaceTrace([current]);
    expect(project().lanes.find(lane => lane.agent.id === "writer")?.waitingReason).toBe(expected);
    current.events.push({ at: at(6), kind: "dispatch_wave", message: '{"parallel_limit":2}' });
    const trace = project();
    expect(trace.lanes.some(lane => lane.waitingReason)).toBe(false);
    expect(trace.teamEvents.get(current.id)?.at(-1)?.detail).toContain("派工记录不完整");
  });

  it("keeps budget changes and limits on their original team and timestamp, even when the IDs and times overlap", () => {
    const { current, archive } = fixture();
    const change = { at: at(11), agent_id: null, kind: "budget_changed", message: "已调整任务预算，保留本期累计用量" };
    const limit = { ...change, kind: "budget_reached", message: "部分请求未返回完整 Token 数，请核对后调整任务预算" };
    current.events.push(change, limit);
    archive.events.push(change);
    const { teamEvents, lanes } = projectWorkspaceTrace([current, archive], profiles, current.id, {});
    const records = teamEvents.get(current.id)!.filter((node) => node.kind.startsWith("budget_"));
    expect(records).toHaveLength(2);
    expect(records).toContainEqual(expect.objectContaining({ kind: change.kind, teamId: current.id, at: change.at, detail: change.message }));
    expect(records).toContainEqual(expect.objectContaining({ kind: limit.kind, teamId: current.id, at: limit.at, detail: limit.message }));
    const other = teamEvents.get(archive.id)!.find((node) => node.kind === change.kind)!;
    expect(other.teamId).toBe(archive.id);
    expect(new Set([...records, other].map((node) => node.id)).size).toBe(3);
    expect(lanes.flatMap((lane) => lane.nodes).some((node) => node.kind.startsWith("budget_"))).toBe(false);
  });

  it("distinguishes both budget icons and preserves the full reason in team records without selecting a role", () => {
    const { current, archive, sessions } = fixture(); const select = vi.fn();
    const reason = "本轮请求未返回完整 Token 数，暂时无法核算全部用量。请核对缺失的模型回执后调整任务预算。";
    current.events.push(
      { at: at(11), kind: "budget_changed", message: "已启用任务预算，从下一次请求开始累计" },
      { at: at(12), kind: "budget_reached", message: reason },
    );
    const draw = (team: Team) => <WorkspaceTrajectory teams={[current, archive]} activeTeamId={team.id} profiles={profiles} sessions={sessions} onSelectAgent={select} />;
    const view = render(draw(current));
    const toggle = screen.getByRole("button", { name: "团队记录" });
    expect(toggle.title).toContain(reason);
    expect(view.container.querySelectorAll(".wt-legend .wt-budget")).toHaveLength(2);
    fireEvent.click(toggle);
    const records = screen.getByRole("region", { name: "团队记录" });
    const summary = (kind: string) => records.querySelector(`[data-budget-kind="${kind}"]`)!.closest("summary")!;
    expect(summary("budget_changed").textContent).toContain("预算变更");
    const reached = summary("budget_reached");
    expect(reached.textContent).toContain("预算受限");
    fireEvent.click(reached);
    expect(reached.closest("details")?.querySelector("pre")?.textContent).toBe(reason);
    expect(select).not.toHaveBeenCalled();
    view.rerender(draw(archive));
    expect(view.container.querySelector(".wt-budget")).toBeNull();
  });

  it("keeps shared checkpoints in team records rather than inventing a role column", () => {
    const { current, sessions } = fixture(); const select = vi.fn();
    const view = render(<WorkspaceTrajectory teams={[current]} activeTeamId={current.id} profiles={profiles} sessions={sessions} onSelectAgent={select} />);
    expect(headers(view.container)).toHaveLength(3);
    expect(Array.from(view.container.querySelectorAll(".wt-node")).some((node) => node.textContent?.includes("保存对照版本"))).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: /团队记录/ }));
    const records = screen.getByRole("region", { name: "团队记录" });
    const checkpoint = Array.from(records.querySelectorAll("details")).find((record) => record.querySelector("summary")?.textContent?.includes("保存对照版本"));
    expect(checkpoint).toBeTruthy();
    expect(checkpoint?.querySelector("pre")?.textContent).toBe("保存对照版本");
    expect(select).not.toHaveBeenCalled();
    expect(headers(view.container)).toHaveLength(3);
  });

  it("keeps the tool glyph and updates its accessible state on the same lane node", () => {
    const { current } = fixture();
    current.status = "running"; const agent = current.agents[0]; agent.status = "running";
    const name = "plugin.collector.summarize_sources";
    const calls = [event("p", "tool_call", 1, { name, call_id: "p" }), event("s", "tool_call", 2, { name: "skill_load", call_id: "s", arguments: { name: "report-polish" } })];
    const renderLane = (rows: SessionEvent[]) => <WorkspaceTrajectory teams={[current]} activeTeamId={current.id} selectedAgentId={agent.id} profiles={profiles} sessions={{ [agent.id]: session(agent, rows) }} onSelectAgent={vi.fn()} />;
    const automatic = event("research", "skill_loaded", 1, { name: "scientific-workflow" });
    const view = render(renderLane([automatic, ...calls]));
    const loaded = view.getByRole("button", { name: /scientific-workflow.*已完成/ });
    expect(loaded.querySelector('[data-tool-icon="skillLoad"][data-tool-state="success"]')).toBeTruthy();
    const native = event("m", "tool_call", 3, { name: "mcp.catalog.get_item", call_id: "m" });
    view.rerender(renderLane([...calls, native]));
    expect(view.getByRole("button", { name: /mcp\.catalog\.get_item.*执行中/ }).querySelector('[data-tool-icon="mcpRun"]')).toBeTruthy();
    const node = view.getByRole("button", { name: /plugin\.collector\.summarize_sources.*执行中/ });
    expect(node.querySelector('[data-tool-icon="pluginRun"][data-tool-state="running"]')).toBeTruthy();
    const result = event("pr", "tool_result", 3, { call_id: "p", ok: false, content: "fixture error" });
    view.rerender(renderLane([...calls, result]));
    expect(view.getByRole("button", { name: /plugin\.collector\.summarize_sources.*失败/ })).toBe(node);
    expect(node.querySelector('[data-tool-icon="pluginRun"][data-tool-state="failed"]')).toBeTruthy();
    const skill = view.getByRole("button", { name: /report-polish.*执行中/ });
    expect(skill.querySelector('[data-tool-icon="skillLoad"]')).toBeTruthy();
    fireEvent.click(node);
    expect(view.getByRole("region", { name: "节点详情" }).textContent).toContain("fixture error");
  });
  it("distinguishes a project result lookup from reading the selected snapshot in the lane", () => {
    const { current } = fixture();
    const agent = current.agents[0];
    const name = "project_results";
    const source = { result_id: "key", team_name: "市场研究", team_id: "research", agent_name: "审阅员", agent_id: "review",
      session_id: "old", turn_id: "old-turn", saved_at: at(0), files: [] };
    const content = JSON.stringify({ action: "read", result: source, text: "历史成果正文", references: [], files: [] });
    const events = [
      event("s", "tool_call", 1, { name, call_id: "s", arguments: { action: "search", query: "市场" } }),
      event("sr", "tool_result", 2, { name, call_id: "s", ok: true, content: JSON.stringify({ action: "search", results: [source] }) }),
      event("r", "tool_call", 3, { name, call_id: "r", arguments: { action: "read", result_id: "key" } }),
      event("rr", "tool_result", 4, { name, call_id: "r", ok: true, content }),
    ];
    const renderLane = () => <WorkspaceTrajectory teams={[current]} activeTeamId={current.id} selectedAgentId={agent.id}
      token="local" workspace="/project" profiles={profiles}
      sessions={{ [agent.id]: session(agent, [event("reader", "turn_start", 0), ...events]) }} onSelectAgent={vi.fn()} />;
    const view = render(renderLane());
    const search = view.getByRole("button", { name: /查找项目成果.*已完成/ });
    expect(search.querySelector('[data-tool-icon="resultSearch"]')).toBeTruthy();
    fireEvent.click(search);
    expect(screen.getByText("找到 1 项候选成果")).toBeTruthy();
    expect(screen.queryByText("与当前稿对比")).toBeNull();
    expect(screen.queryByText("历史成果正文")).toBeNull();
    const read = view.getByRole("button", { name: /读取项目成果.*已完成/ });
    expect(read.querySelector('[data-tool-icon="resultRead"]')).toBeTruthy();
    fireEvent.click(read);
    expect(screen.getByText("市场研究")).toBeTruthy();
    expect(screen.getByText("历史成果正文")).toBeTruthy();
    expect(screen.getByText("与当前稿对比")).toBeTruthy();
    expect(screen.getByText(content)).toBeTruthy();
    events[3] = { ...events[3], ok: false, content: "结果已失效" };
    view.rerender(renderLane());
    expect(view.getByRole("button", { name: /读取项目成果.*失败/ })).toBe(read);
    expect(screen.queryByText("已读取项目成果")).toBeNull();
    expect(screen.queryByText("与当前稿对比")).toBeNull();
    expect(screen.getByText("结果已失效")).toBeTruthy();
  });
  it("renders legacy role-owned summaries without admin or session identity metadata", () => {
    const { archive } = fixture(); const select = vi.fn();
    archive.events = [{ at: at(1), agent_id: "cost", kind: "tool", message: "read_file" }, { at: at(2), agent_id: "cost", kind: "tool_finished", message: "read_file: completed" }];
    const view = render(<WorkspaceTrajectory teams={[archive]} activeTeamId={archive.id} profiles={profiles} onSelectAgent={select} />);
    expect(headers(view.container)).toHaveLength(1);
    expect(headers(view.container)[0].textContent).toContain("历史核验员");
    const node = Array.from(view.container.querySelectorAll<HTMLButtonElement>(".wt-node")).find((candidate) => candidate.textContent?.includes("read_file"));
    expect(node).toBeTruthy(); fireEvent.click(node!);
    expect(select).toHaveBeenLastCalledWith("archive", "cost");
    expect(view.container.querySelectorAll(".wt-lane-head[data-lane-agent='admin']")).toHaveLength(0);
  });
});
