import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import type { Summary } from "./ConversationBreakdown";
import type { ConversationReport } from "./ConversationUsage";
import { ADMIN_VIEW } from "./teamConversationModel";
import type { Team } from "./teamTypes";
import { TeamWorkspace } from "./TeamWorkspace";
import type { SessionResult } from "./types";

const mocks = vi.hoisted(() => ({ teams: vi.fn(), activity: vi.fn(), send: vi.fn() }));
vi.mock("./useTeams", () => ({ useTeams: mocks.teams }));
vi.mock("./useTeamActivity", () => ({ useTeamActivity: mocks.activity }));
vi.mock("./useHarness", () => ({ useHarness: () => ({ data: { token: "local", workspace: "/reports" } }) }));
vi.mock("./api", () => ({ rpc: vi.fn(), errorText: String }));
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => null }));
vi.mock("./WorkspaceTrajectory", () => ({ WorkspaceTrajectory: () => null }));
vi.mock("./WorkflowReview", () => ({ WorkflowReview: () => null }));

const at = "2026-12-19T09:20:00Z";
const role = { agent_id: "writer", session_id: "writer-session", selected: true, previous_turn: "draft", turns: ["edit", "edit-2"] };
const plan = { id: "revision", admin_session: "admin-session", admin_turn: "dispatch", roles: [role] };
const team: Team = {
  id: "team", name: "简讯", goal: "核实日期", created_at: at, status: "completed",
  admin: { session_id: plan.admin_session, profile_id: "p", model_id: "m", family: "gpt", phase: "delegated", response: "已派工" },
  agents: [{ id: role.agent_id, name: "主笔", session_id: role.session_id, profile_id: "p", role: "writer",
    status: "completed", prompt: "", files: [], depends_on: [] }],
  files: [], handoffs: [], checkpoints: [], events: [], followups: [plan],
};
const basis = { roles: 1, usage_roles: 1, priced_roles: 0, calls: 1, attempts: 1, low_usd: null, high_usd: null };
const usage = (turns: number): Summary => ({
  turns, calls: turns, attempts: turns, incomplete: false, input_tokens: null, output_tokens: null,
  cache_read_tokens: null, priced_attempts: 0, low_usd: null, high_usd: null,
  billing: "off", matched_attempts: 0, billed_usd: null,
});
const report: ConversationReport = {
  workspace: "/reports", team_id: team.id, session_id: null, turn_id: null, lanes: [], totals: usage(4),
  with_billing: false, prices_at: null, price_refresh_failed: false,
  followups: [{ id: plan.id, at, admin: usage(1), workers: usage(2), selected: basis, all: basis,
    skipped: { ...basis, roles: 0, usage_roles: 0, calls: 0, attempts: 0 },
    roles: [{ agent_id: role.agent_id, name: "主笔", session_id: role.session_id, selected: true,
      previous_status: "current", model: "m", fallback_models: [], previous_turn: role.previous_turn,
      previous: basis, actual: usage(2) }] }],
};

function snapshot(id: string, turns: string[]): SessionResult {
  return { task_id: null, state: "completed", session: { id, name: null, cwd: "/reports",
    events: turns.map(turn_id => ({
      type: "model_receipt", id: "receipt-" + turn_id, turn_id, at, receipt: {
        stage: id === plan.admin_session ? "admin" : "worker", call_id: "call-" + turn_id,
        attempt: 1, route: "primary", status: "success", elapsed_ms: 5,
        usage: { model: "m", protocol: "responses" },
      },
    })),
  } };
}

beforeAll(async () => { await Promise.all([import("./ProcessChat"), import("./ReceiptDetails"), import("./TeamTunnel")]); });
beforeEach(() => {
  localStorage.clear();
  vi.mocked(rpc).mockImplementation(async (_, method) => method === "usage/conversation" ? report : { templates: [] });
});
afterEach(() => { cleanup(); vi.clearAllMocks(); });

function enter(current = team, transcript = snapshot(role.session_id, [role.previous_turn, ...role.turns])) {
  mocks.teams.mockReturnValue({ team: current, teams: [current], select: vi.fn(), loading: false,
    config: { configured: true, profiles: [{ id: "p", name: "Model", family: "gpt", model: "m" }] },
    run: mocks.send, message: mocks.send, admin: mocks.send });
  mocks.activity.mockReturnValue({ approvals: [], sessions: {
    [ADMIN_VIEW]: snapshot(current.admin!.session_id, [plan.admin_turn]),
    [role.agent_id]: transcript,
  } });
  // Enter through the sidebar as well as the existing overview transcript.
  const page = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(page.container.querySelector(".lp-group-heading")!);
  return page.container;
}

const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
async function compare() {
  click("团队用量");
  fireEvent.click(await screen.findByText("续办对比"));
  fireEvent.click(within(screen.getByRole("region", { name: "续办角色明细" })).getByText("主笔 · 已派工"));
  fireEvent.click(within(screen.getByRole("region", { name: "本次实际请求" })).getByText("Admin"));
}

it("round-trips from the team comparison to the original, the second worker turn and the Admin dispatch", async () => {
  const container = enter();
  for (const [button, marker, owner, turn] of [
    ["上次交付回执", "上次交付回执", role.agent_id, role.previous_turn],
    ["本次第 2 轮回执", "续办执行回执", role.agent_id, "edit-2"],
    ["派工回执", "Admin 派工回执", ADMIN_VIEW, plan.admin_turn],
  ]) {
    await compare();
    click(button);
    expect(screen.queryByRole("region", { name: "团队用量明细" })).toBeNull();
    const anchor = (await screen.findByText(marker)).closest<HTMLElement>("[data-memory-answer]")!;
    expect(container.querySelectorAll("[data-memory-answer]")).toHaveLength(1);
    const entry = anchor.closest<HTMLElement>("[data-process-event]")!;
    expect(entry.dataset.processAgent).toBe(owner);
    expect(entry.dataset.processEvent).toBe("receipt-" + turn);
    expect(await within(anchor).findByRole("button", { name: "本轮用量" })).toBeTruthy();
    click("回到最新");
    expect(container.querySelector("[data-memory-answer]")).toBeNull();
  }
  expect(mocks.send).not.toHaveBeenCalled();
  expect(vi.mocked(rpc).mock.calls.filter(call => call[1] === "usage/conversation").map(call => call[2]))
    .toEqual(Array(3).fill({ workspace: report.workspace, team_id: team.id }));
});

it("locates the invitation which started a collaboration turn in a closed tunnel without sending a new message", async () => {
  const sender = { ...role, agent_id: "source", session_id: "source-session", turns: ["source-turn"] };
  const current: Team = {
    ...team, agents: [...team.agents, { ...team.agents[0], id: sender.agent_id, name: "调研", session_id: sender.session_id }],
    followups: [{ ...plan, roles: [role, sender] }],
    tunnels: [{ id: "room", topic: "核对数字", participants: [sender.agent_id, role.agent_id], status: "closed",
      created_at: at, updated_at: at, messages: [{ id: "ask", seq: 1, from: sender.agent_id, to: role.agent_id,
        text: "请复核", at, kind: "cowork_invite", session_id: sender.session_id, turn_id: "source-turn", expects_reply: true }] }],
  };
  const response = structuredClone(report);
  response.followups![0].roles[0].activity = {
    previous: usage(1), previous_models: [], routes: [],
    turns: [{ id: "edit", kind: "work", links: [], actual: usage(1) },
      { id: "edit-2", kind: "cowork", links: [{ tunnel_id: "room", message_id: "ask" }], actual: usage(1) }],
  };
  vi.mocked(rpc).mockImplementation(async (_, method) => method === "usage/conversation" ? response : { templates: [] });
  enter(current);
  await compare();
  click("查看与调研的协作 · 核对数字");
  expect((await screen.findByText("本轮协作请求")).closest("article")?.dataset.messageId).toBe("ask");
  expect(screen.queryByRole("region", { name: "团队用量明细" })).toBeNull();
  expect(mocks.send).not.toHaveBeenCalled();
});

it.each(["a different turn", "the wrong stage"])("keeps the original conversation without using a receipt from %s", async mismatch => {
  const worker = snapshot(role.session_id, [role.previous_turn, "edit", mismatch === "a different turn" ? "edit-20" : "edit-2"]);
  if (mismatch === "the wrong stage") worker.session.events[2].receipt!.stage = "admin";
  const container = enter(team, worker);
  await compare();
  click("本次第 2 轮回执");
  const notice = "已打开原会话，聊天中暂时找不到这一轮的回执。用量明细仍按留存记录统计。";
  expect(await screen.findByText(notice)).toBeTruthy();
  expect(screen.getByLabelText("发送给 主笔")).toBeTruthy();
  expect(container.querySelector("[data-memory-answer]")).toBeNull();
  expect(screen.queryByText("回到最新")).toBeNull();
  click("知道了");
  expect(screen.queryByText(notice)).toBeNull();
});

it.each([
  ["a replaced session even with matching turn IDs", { ...team, admin: { ...team.admin!, session_id: "other-admin" },
    agents: [{ ...team.agents[0], session_id: "other-writer" }] }],
  ["a different dispatch even with the same role sessions", { ...team, followups: [{ ...plan, id: "different" }] }],
] satisfies [string, Team][])("withholds receipt links for %s", async (_, current) => {
  enter(current, snapshot(current.agents[0].session_id!, [role.previous_turn, ...role.turns]));
  await compare();
  expect(screen.queryByRole("button", { name: /上次交付回执|本次.*回执|派工回执/ })).toBeNull();
  expect(mocks.send).not.toHaveBeenCalled();
});

it("withholds an unrelated previous delivery without losing the single verified current turn", async () => {
  const single = { ...role, previous_turn: "old-draft", turns: ["edit"] };
  enter({ ...team, followups: [{ ...plan, roles: [single] }] });
  await compare();
  expect(screen.queryByRole("button", { name: "上次交付回执" })).toBeNull();
  click("本次回执");
  const marker = await screen.findByText("续办执行回执");
  expect(marker.closest<HTMLElement>("[data-process-event]")?.dataset.processEvent).toBe("receipt-edit");
});

it("checks the role selection in the dispatch while preserving the matching Admin link", async () => {
  enter({ ...team, followups: [{ ...plan, roles: [{ ...role, selected: false }] }] });
  await compare();
  expect(screen.queryByRole("button", { name: /上次交付回执|本次.*回执/ })).toBeNull();
  expect(screen.getByRole("button", { name: "派工回执" })).toBeTruthy();
});
