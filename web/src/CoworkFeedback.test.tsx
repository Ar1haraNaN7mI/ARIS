import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { TeamTunnelThread } from "./TeamTunnel";
import { KeiRouting } from "./KeiRouting";
import type { CoworkGroup, KeiConfig, Team, TeamAgent, TeamTunnel, TunnelMessage } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const at = "2026-12-01T00:00:00Z";
const group: CoworkGroup = {
  requester_model: "gpt", category: "review", adopted: 3, revise: 1,
  started: 2, timed: 4, median_start_ms: 0, median_result_ms: 2150,
  efficiency: { samples: 3, median_ms: 2000, median_requests: 2, median_tokens: 1000, median_cost_microusd: 150000 },
};
const invite: TunnelMessage = {
  id: "i", seq: 1, at, from: "ask", to: "help", kind: "cowork_invite", text: "核对样本",
  cowork_choice: { requested: "first", reason: "time", evidence: group },
};
const accepted: TunnelMessage = {
  id: "a", seq: 2, at, from: "help", to: "ask", kind: "cowork_accept", text: "好", reply_to: "i",
};
const result: TunnelMessage = {
  ...accepted, id: "result", seq: 3, kind: "cowork_result", text: "共 12 组",
  run_id: "original", turn_id: "turn", session_id: "s",
};
const tunnel: TeamTunnel = {
  id: "room", topic: "样本核对", participants: ["ask", "help"], status: "closed", created_at: at, updated_at: at,
  messages: [invite, accepted, result],
};
const actor = (id: string, name: string): TeamAgent => ({
  id, name, profile_id: "p", role: "worker", prompt: "", status: "completed", files: [], depends_on: [],
  session_id: id === "help" ? "s" : id, run_id: "later",
});
const team: Team = {
  id: "team", name: "研究", created_at: at, status: "completed", goal: "调研",
  agents: [actor("ask", "主笔"), actor("first", "编辑"), actor("help", "核对员")],
  files: [], checkpoints: [], handoffs: [], events: [], tunnels: [tunnel],
};
const props = { team, tunnel, token: "local", workspace: "/papers", onSelectActor: vi.fn(), onSelectTunnel: vi.fn() };
const target = {
  workspace: props.workspace, id: team.id, agent_id: "help", session_id: "s", run_id: "original",
  turn_id: "turn", tunnel_id: "room", message_id: "result",
};
const cowork = {
  requester_id: "ask", requester_model: "gpt", start_ms: 0, result_ms: 1500,
  tunnel_id: "room", message_id: "result", invite_id: "i",
};
const view = { ...target, cowork, enabled: true, available: true, category: "review", revision: "v1",
  model: "helper-model", rating: null, token: null };
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));

it("rates a specific invitation on demand and keeps the original result turn across edits and withdrawal", async () => {
  const mock = vi.mocked(rpc).mockResolvedValueOnce(view)
    .mockResolvedValueOnce({ ...view, token: "new", rating: "adopted" })
    .mockResolvedValueOnce({ ...view, token: "next", rating: "revise" })
    .mockResolvedValueOnce(view);
  render(<TeamTunnelThread {...props} />);
  expect(screen.getByText("存为项目记忆")).toBeTruthy();
  expect(mock).not.toHaveBeenCalled();
  click("评价协助");
  await screen.findByText("协助邀请方 · gpt");
  expect(screen.getByText("邀请到开工 · 0 毫秒")).toBeTruthy();
  expect(screen.getByText("邀请到交付 · 1.5 秒")).toBeTruthy();
  click("采纳");
  await screen.findByText("已标记为采纳");
  click("需返工");
  await screen.findByText("已标记为需返工");
  click("撤销评价");
  await screen.findByText("已撤销评价");
  expect(mock.mock.calls.map(([token, method, params]) => [token, method, params])).toEqual([
    target,
    { ...target, revision: "v1", expected: null, rating: "adopted" },
    { ...target, revision: "v1", expected: "new", rating: "revise" },
    { ...target, revision: "v1", expected: "next", rating: null },
  ].map(params => ["local", "teams/feedback", params]));
});

it("skips unfinished, archived, ambiguous and incomplete results without fetching", () => {
  const page = render(<TeamTunnelThread {...props} team={{ ...team, status: "running" }} />);
  const hidden = () => expect(screen.queryByText("评价协助")).toBeNull();
  hidden();
  page.rerender(<TeamTunnelThread {...props} team={{ ...team, archived: true }} />);
  hidden();
  for (const key of ["session_id", "turn_id", "run_id", "reply_to"]) {
    page.rerender(<TeamTunnelThread {...props} tunnel={{ ...tunnel, messages: [invite, accepted, { ...result, [key]: "" }] }} />);
    hidden();
  }
  page.rerender(<TeamTunnelThread {...props} tunnel={{ ...tunnel, messages: [{ ...invite, to: "first" }, accepted, result] }} />);
  hidden();
  page.rerender(<TeamTunnelThread {...props} team={{ ...team, agents: [...team.agents, { ...actor("other", "他人"), session_id: "s" }] }} />);
  hidden();
  expect(rpc).not.toHaveBeenCalled();
});

it("rejects a different result or a plain delivery returned for the same turn and aborts reads when switching projects", async () => {
  const mock = vi.mocked(rpc).mockResolvedValueOnce({ ...view, cowork: { ...cowork, message_id: "another" } })
    .mockResolvedValueOnce({ ...view, cowork: undefined })
    .mockReturnValueOnce(new Promise(() => {}));
  const page = render(<TeamTunnelThread {...props} />);
  click("评价协助");
  await screen.findByRole("alert");
  click("重新读取");
  await screen.findByRole("alert");
  expect(screen.queryByText("采纳")).toBeNull();
  click("重新读取");
  page.rerender(<TeamTunnelThread {...props} workspace="/elsewhere" />);
  expect(mock.mock.calls[2][3]?.aborted).toBe(true);
  expect(screen.queryByLabelText("本次协助评价")).toBeNull();
});

it("binds each co-work result independently when the same worker delivers two replies in a single turn", async () => {
  const messages: TunnelMessage[] = [...tunnel.messages, { ...invite, id: "i2", seq: 4 },
    { ...accepted, id: "a2", seq: 5, reply_to: "i2" }, { ...result, id: "r2", seq: 6, reply_to: "i2" }];
  const source = { ...cowork, message_id: "r2", invite_id: "i2", start_ms: null };
  vi.mocked(rpc).mockResolvedValueOnce({ ...view, enabled: false, cowork: source, rating: "adopted", token: "only-2" });
  render(<TeamTunnelThread {...props} tunnel={{ ...tunnel, messages }} />);
  const results = screen.getAllByRole("button", { name: "评价协助" });
  expect(results).toHaveLength(2);
  fireEvent.click(results[1]);
  await screen.findByText("协助邀请方 · gpt");
  expect(rpc).toHaveBeenCalledWith("local", "teams/feedback", { ...target, message_id: "r2" }, expect.any(AbortSignal));
  expect(results[0].getAttribute("aria-expanded")).toBe("false");
  expect(screen.queryByText(/邀请到开工 ·/)).toBeNull();
  expect(screen.getByText("邀请到交付 · 1.5 秒")).toBeTruthy();
  expect(screen.getByRole("button", { name: "需返工" }).hasAttribute("disabled")).toBe(true);
  expect(screen.getByRole("button", { name: "撤销评价" }).hasAttribute("disabled")).toBe(false);
});

it("explains a reroute on the invitation using only the snapshot taken at assignment time", () => {
  const page = render(<TeamTunnelThread {...props} />);
  fireEvent.click(screen.getByText("协助人改选 · 编辑 → 核对员"));
  expect(screen.getByText("同类协助交付更快")).toBeTruthy();
  expect(screen.getByText("邀请时的记录 · gpt 发起的审查协助 · 已采纳 3 份 · 需返工 1 份")).toBeTruthy();
  expect(screen.getByText("当时的 KEI 独立协助估价中位数 · $0.15")).toBeTruthy();
  page.rerender(<TeamTunnelThread {...props} tunnel={{ ...tunnel, messages: [
    { ...invite, cowork_choice: { ...invite.cowork_choice!, requested: "help" } }, accepted, result,
  ] }} />);
  expect(screen.queryByText(/协助人改选/)).toBeNull();
  expect(rpc).not.toHaveBeenCalled();
});

const saved: KeiConfig = { base_url: "https://example.invalid/v1", configured: true, profiles: [
  { id: "p", name: "审稿", model: "helper-model", family: "gpt" },
  { id: "alias", name: "另一条线路", model: "helper-model", family: "gpt" },
  { id: "other", name: "备选", model: "other-model", family: "glm" },
] };
const report = {
  workspace: props.workspace, learning_enabled: true,
  profiles: {
    p: { model: "helper-model", history: {}, cowork: [group] },
    alias: { model: "helper-model", history: {}, cowork: [{ ...group, efficiency: { ...group.efficiency!, median_cost_microusd: null } }] },
    other: { model: "other-model", history: {}, cowork: [
      { ...group, started: 0, efficiency: null },
      { ...group, requester_model: "grok", timed: 0, efficiency: null },
    ] },
  },
};

it.each([true, false])("compares helpers by requester and category without counting aliases twice (quoted profile first %s)", async first => {
  vi.mocked(rpc).mockResolvedValueOnce(report);
  const profiles = first ? saved.profiles : [saved.profiles[1], saved.profiles[0], saved.profiles[2]];
  render(<KeiRouting saved={{ ...saved, profiles }} token="local" busy={false} />);
  click("派工参考");
  fireEvent.click(await screen.findByText("对比协助者 · 审查 · 2 组"));
  const table = within(screen.getByRole("table", { name: "审查协助记录" }));
  expect(table.getAllByText("helper-model")).toHaveLength(1);
  expect(table.getAllByText("邀请到开工中位数 · 0 毫秒（2 份）")).toHaveLength(1);
  expect(table.getAllByText("邀请到交付中位数 · 2.15 秒（4 份）")).toHaveLength(2);
  expect(table.getByText("独立协助轮次中位数 · 3/4 份交付有记录")).toBeTruthy();
  expect(table.getByText("整轮估价 $0.15")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("邀请方模型"), { target: { value: "grok" } });
  expect(table.queryByText("helper-model")).toBeNull();
  expect(table.getByText("other-model")).toBeTruthy();
  expect(table.getByText(/邀请到开工中位数/)).toBeTruthy();
  expect(table.queryByText(/邀请到交付中位数|整轮估价/)).toBeNull();
  fireEvent.change(screen.getByLabelText("任务类型"), { target: { value: "research" } });
  expect(screen.queryByText(/对比协助者/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("keeps paused learning private and permits finding and withdrawing the original co-work record", async () => {
  const record = {
    token: "saved", rated_at: at, team_id: team.id, team_name: team.name, agent_id: "help", agent_name: "核对员",
    run_id: "original", model: "helper-model", category: "review", rating: "adopted", cowork,
  };
  const history = { workspace: props.workspace, enabled: false, records: [record] };
  const paused = { ...report, learning_enabled: false };
  vi.mocked(rpc).mockResolvedValueOnce(paused)
    .mockResolvedValueOnce(history).mockResolvedValueOnce({ ...history, records: [] }).mockResolvedValueOnce(paused);
  render(<KeiRouting saved={saved} token="local" busy={false} />);
  click("派工参考");
  fireEvent.click(await screen.findByRole("button", { name: "本项目交付评价" }));
  await screen.findByText("协助邀请方 · gpt");
  expect(screen.queryByText(/对比协助者/)).toBeNull();
  fireEvent.change(screen.getByLabelText("搜索交付评价"), { target: { value: "协助 gpt result" } });
  expect(screen.getByText(/协助 · 审查 · helper-model/)).toBeTruthy();
  expect(screen.getByText("邀请到交付 · 1.5 秒")).toBeTruthy();
  click(/撤销评价 · .*协助 result/);
  await screen.findByText(/已撤销/);
  expect(rpc).toHaveBeenCalledWith("local", "teams/feedbackHistory",
    { workspace: props.workspace, forget: "saved" }, expect.any(AbortSignal));
  expect(screen.queryByText("协助邀请方 · gpt")).toBeNull();
});
