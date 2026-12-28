import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { BranchProgress } from "./BranchProgress";
import { branchDispatches } from "./branchDispatches";
import { ProcessChat } from "./ProcessChat";
import { projectWorkspaceTrace } from "./workspaceTrace";
import { branchHeader, branchIntro } from "./settings/branchTask";
import type { Schedule } from "./BranchScheduleModel";
import type { BranchProgress as Progress, BranchSubmission } from "./settings/branchProgressModel";
import type { Team, TeamAgent } from "./teamTypes";

vi.mock("./api", async original => ({ ...await original<typeof import("./api")>(), rpc: vi.fn() }));
const read = vi.mocked(rpc);
afterEach(() => { cleanup(); read.mockReset(); });

const at = "2026-12-11T02:04:03Z";
const plan = { branch: "新口径", peer: true, notes: ["计费", "折扣", "单位", "提示"].map((title, i) =>
  ({ id: "n" + i, title, updated_at: at })) };
const scope = { workspace: "/local", team_id: "x", branch: plan.branch };
const guard = "a".repeat(64);
const member = (id: string, name: string): TeamAgent => ({
  id, name, role: name, session_id: "s" + id, profile_id: "p" + id, prompt: "", depends_on: [], files: [], status: "completed",
});
const target = { id: "n0", proposal_id: "proposal", version: 1, updated_at: at };
const opinions: Schedule["steps"][number]["opinions"] = [
  { reviewer_id: "b", verdict: "approve", tunnel_id: "tb", message_id: "mb", forwarded: false },
  { reviewer_id: "c", verdict: "revise", tunnel_id: "tc", message_id: "mc", forwarded: false },
];
const team: Team = {
  id: "x", name: "团队", status: "completed", goal: "原任务", created_at: at, files: [], handoffs: [], checkpoints: [],
  agents: [member("a", "作者"), member("b", "财务"), member("c", "复核")],
  events: opinions.flatMap(({ reviewer_id: id, verdict, tunnel_id, message_id }) => {
    const receipt = { ...target, author_id: "a", author_session_id: "sa", session_id: "s" + id, turn_id: id };
    return [
      { at, kind: "proposal_read", agent_id: id, message: JSON.stringify(receipt) },
      { at, kind: "proposal_review", agent_id: id, message: JSON.stringify({ ...receipt, verdict, tunnel_id, message_id }) },
    ];
  }),
  tunnels: opinions.map(({ reviewer_id: id, verdict, tunnel_id, message_id }) => ({
    id: tunnel_id, topic: "审稿", participants: ["a", id], status: "closed", created_at: at, updated_at: at,
    messages: [{ id: message_id, from: id, to: "a", kind: "notice", text: "审阅意见原文", seq: 1, session_id: "s" + id,
      turn_id: id, at, data: { type: "aris.proposal_review", ...target, verdict } }],
  })),
};
const draft: BranchSubmission = { id: "proposal", name: "计费方案", base_version: 1, versions: [
  { version: 1, updated_at: at, actor: { kind: "agent", via: "team", team_id: "x", agent_id: "a", session_id: "sa" } },
] };
const report: Progress = { ...scope, other_drafts: 0, notes: plan.notes.map(({ id }, i) => ({
  id, state: "current", current_version: 1, drafts: i === 0 ? [draft] : i === 2 ? [{ ...draft, id: "p2" }] : [],
})) };
const seat = { agent_id: "a", profile_id: "pa", active_key: 2, active_model: 1 };
const reviewer = { agent_id: "b", profile_id: "pb", active_key: 0, active_model: 0 };
const schedule: Schedule = { ...scope, guard, steps: [
  { kind: "dispute", ...target, official_updated_at: at, author_id: "a", opinions, seat },
  { kind: "draft", id: "n1", opinions: [] },
  { kind: "draft", id: "n3", opinions: [], seat },
  { kind: "review", id: "n2", proposal_id: "p2", version: 1, author_id: "a", opinions: [], seat: reviewer },
] };
function props() {
  return { team, plan, token: "local", workspace: scope.workspace, disabled: false, paused: false,
    profiles: [{ id: "pa", name: "KEI", family: "gpt" as const, model: "模型一" }],
    onAgent: vi.fn(), onTunnel: vi.fn(), onPrepare: vi.fn(), onSchedule: vi.fn().mockResolvedValue(team) };
}
const board = () => within(screen.getByRole("region", { name: "续办分工" }));
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
async function open() {
  fireEvent.click(await screen.findByText("已交 2/4"));
  click("续办分工");
}

function history() {
  const text = ["【项目记忆分支 · 已确认分工】", JSON.stringify({ team_id: "x", agent_id: "a", branch: plan.branch,
    work: [{ kind: "dispute", ...target, official_updated_at: at, author_id: "a", opinions }] }), "逐条核对"].join("\n");
  const message = { id: "assignment", agent_id: "a", at, source: "admin" as const, text, queued: false, cascade: false };
  const sent = { at, kind: "branch_schedule", agent_id: "a", message: message.id };
  const complete = { ...sent, at: "2026-12-11T02:11:03Z", kind: "branch_schedule_completed" };
  const goal = [branchIntro, branchHeader, JSON.stringify(plan)].join("\n");
  return { message, sent, complete, goal, saved: { ...team, goal, messages: [message], events: [...team.events, sent, complete] } };
}

it("keeps the exact historical assignment separate from a later worker failure", async () => {
  const { saved, complete, message } = history();
  const panel = props();
  const later = { ...saved, agents: [{ ...saved.agents[0], status: "failed" as const }, ...saved.agents.slice(1)] };
  expect(branchDispatches(later).get(message.id)?.completed).toBe(complete.at);
  read.mockResolvedValueOnce(report);
  const view = render(<BranchProgress {...panel} team={later} />);
  fireEvent.click(await screen.findByText("已交 2/4"));
  fireEvent.click(screen.getByText("续办记录 · 1 项"));
  expect(screen.getByText("核对分歧 · 第 1 稿")).toBeTruthy();
  expect(screen.getByText("角色已完成")).toBeTruthy();
  view.unmount();
  render(<ProcessChat team={later} sessions={{}} profiles={[]} onSelectAgent={panel.onAgent} onOpenTunnel={panel.onTunnel} />);
  const card = within(screen.getByRole("article", { name: "分支续办记录" }));
  expect(card.getByText("核对分歧 · 计费")).toBeTruthy();
  const lane = projectWorkspaceTrace([later]).lanes.find(item => item.agent.id === "a")!;
  const records = lane.nodes.filter(node => node.anchorEventId === message.id);
  expect(records.map(node => node.teamEventKind)).toEqual(["branch_schedule", "branch_schedule_completed"]);
  expect(records[0].detail).toContain("核对分歧 · 计费 · 第 1 稿");
  expect(records[1].ok).toBe(true);
  expect(card.getByText("核对分歧 · 计费").closest("article")?.dataset.anchorKey).toBe("message:x:a:assignment");
  fireEvent.click(card.getByRole("button", { name: /财务 · 建议采纳/ }));
  expect(panel.onTunnel).toHaveBeenCalledWith("tb", "mb");
  fireEvent.click(card.getByRole("button", { name: "作者" }));
  expect(panel.onAgent).toHaveBeenCalledWith("a");
});

it("requires the assignment event, matching role, original scope and verified opinions", () => {
  const { saved, sent, complete, message } = history();
  for (const bad of [
    { ...saved, id: "other" }, { ...saved, goal: "other" },
    { ...saved, messages: [message, message] }, { ...saved, events: team.events },
    { ...saved, messages: [{ ...message, source: "user" as const }] },
    { ...saved, events: [...saved.events, sent] }, { ...saved, tunnels: [] },
    { ...saved, messages: [{ ...message, text: message.text.replace("n0", "n4") }] },
    { ...saved, messages: [{ ...message, text: message.text.replace('"version":1', '"version":2') }] },
  ]) expect(branchDispatches(bad).size).toBe(0);
  for (const events of [[...team.events, complete, sent], [...team.events, sent, { ...complete, agent_id: "b" }]]) {
    const item = branchDispatches({ ...saved, events }).get(message.id);
    expect(item).toBeTruthy();
    expect(item?.completed).toBeUndefined();
  }
});

it("checks a mixed plan on demand and sends the selected original indices exactly once", async () => {
  const panel = props();
  let finish!: (value: Team) => void;
  panel.onSchedule.mockReturnValue(new Promise(resolve => { finish = resolve; }));
  read.mockResolvedValueOnce(report).mockResolvedValueOnce(schedule);
  render(<BranchProgress {...panel} />);
  await open();
  await board().findByText("核对分歧");
  expect(read).toHaveBeenCalledTimes(2);
  expect(read).toHaveBeenLastCalledWith("local", "projectMemory/branchSchedule", { ...scope, notes: plan.notes }, expect.any(AbortSignal));
  expect(screen.getByText("准备补交 2 条")).toBeTruthy();
  expect(board().getByText("财务 · 建议采纳　复核 · 建议修改", { normalizer: s => s })).toBeTruthy();
  expect(board().queryByText("审阅意见原文")).toBeNull();
  expect(board().getAllByText("KEI · 模型一")).toHaveLength(2);
  expect(board().getAllByText(/2 个请求进行中，其中此模型 1 个/)).toHaveLength(2);
  expect(board().getByText("该 Key 当前空闲")).toBeTruthy();
  expect(board().getByText("已选 3 项 · 2 位队友")).toBeTruthy();
  const boxes = board().getAllByRole<HTMLInputElement>("checkbox");
  expect(boxes[1].disabled).toBe(true);
  click("清空选择");
  expect(board().getByRole<HTMLButtonElement>("button", { name: "交给 Admin" }).disabled).toBe(true);
  fireEvent.click(boxes[3]);
  fireEvent.click(boxes[0]);
  expect(panel.onSchedule).not.toHaveBeenCalled();
  click("交给 Admin");
  click("正在发送…");
  expect(panel.onSchedule).toHaveBeenCalledExactlyOnceWith({ workspace: scope.workspace, guard, steps: [0, 3] });
  expect(panel.onPrepare).not.toHaveBeenCalled();
  await act(async () => finish(team));
  expect(screen.queryByRole("region", { name: "续办分工" })).toBeNull();
});

it.each([
  { team_id: "wrong" }, { workspace: "/other" }, { branch: "wrong" }, { guard: "stale" },
  { steps: [...schedule.steps, schedule.steps[1]] },
  { steps: [{ ...schedule.steps[1], id: "out-of-scope" }] },
  { steps: [{ ...schedule.steps[0], version: 2 }] },
  { steps: [{ ...schedule.steps[0], updated_at: "2026-12-11T02:04:03.000001Z" }] },
  { steps: [{ ...schedule.steps[0], official_updated_at: "2026-12-11T02:04:03.000001Z" }] },
  { steps: [{ ...schedule.steps[0], seat: reviewer }] },
  { steps: [{ ...schedule.steps[3], seat }] },
  { steps: [{ ...schedule.steps[0], opinions: [opinions[0], { ...opinions[1], forwarded: true }] }] },
  { steps: [{ ...schedule.steps[0], opinions: [opinions[0], { ...opinions[1], message_id: "unknown" }] }] },
  { steps: [{ ...schedule.steps[2], seat: { ...seat, profile_id: "other" } }] },
  { steps: [{ ...schedule.steps[2], seat: { ...seat, active_model: 3 } }] },
])("rejects a mismatched preview without preserving a subset %#", async change => {
  read.mockResolvedValueOnce(report).mockResolvedValueOnce({ ...schedule, ...change });
  render(<BranchProgress {...props()} />);
  await open();
  await board().findByRole("alert");
  expect(board().queryByRole("checkbox")).toBeNull();
  expect(board().queryByText("交给 Admin")).toBeNull();
});

it("drops the old guard after a failed confirmation and rechecks empty and unassigned previews", async () => {
  const panel = props();
  panel.onSchedule.mockRejectedValueOnce(new Error("原稿已变化"));
  read.mockResolvedValueOnce(report).mockResolvedValueOnce(schedule)
    .mockResolvedValueOnce({ ...schedule, steps: [] }).mockResolvedValueOnce({ ...schedule, steps: [schedule.steps[1]] });
  render(<BranchProgress {...panel} />);
  await open();
  fireEvent.click(await board().findByText("交给 Admin"));
  await board().findByText("原稿已变化");
  expect(board().queryByText("交给 Admin")).toBeNull();
  click("刷新分工");
  await board().findByText(/当前没有需要续办/);
  click("刷新分工");
  await board().findByText("暂无可派队友");
  expect(board().queryByText("交给 Admin")).toBeNull();
});

it.each([["question", "clarify", "原作者澄清"], ["revise", "revise", "核对修改建议"]] as const)(
  "offers a %s only to the original author", async (verdict, kind, label) => {
    const reviewer = team.tunnels![1];
    const opinion = { ...opinions[1], verdict };
    const current: Team = { ...team, events: team.events.slice(2).map(event =>
      ({ ...event, message: event.message.replace("revise", verdict) })),
      tunnels: [{ ...reviewer, messages: [{ ...reviewer.messages[0], data: { ...target, type: "aris.proposal_review", verdict } }] }] };
    const next = { ...schedule, steps: [{ ...schedule.steps[0], kind, opinions: [opinion] }] };
    const panel = props();
    read.mockResolvedValueOnce(report).mockResolvedValueOnce(next);
    render(<BranchProgress {...panel} team={current} />);
    await open();
    expect(await board().findByText(label)).toBeTruthy();
    expect(board().getByText("→ 作者")).toBeTruthy();
    expect(board().getByText("已选 1 项 · 1 位队友")).toBeTruthy();
  });

it("invalidates a visible preview when the board refreshes or the team changes", async () => {
  const panel = props();
  read.mockResolvedValueOnce(report).mockResolvedValueOnce(schedule).mockResolvedValueOnce(report)
    .mockResolvedValueOnce(schedule);
  const view = render(<BranchProgress {...panel} />);
  await open();
  await board().findByText("交给 Admin");
  click("刷新投稿进度");
  expect(screen.queryByText("交给 Admin")).toBeNull();
  fireEvent.click(await screen.findByText("续办分工"));
  await board().findByText("交给 Admin");
  view.rerender(<BranchProgress {...panel} team={{ ...team, agents: [team.agents[1]] }} />);
  expect(screen.queryByText("交给 Admin")).toBeNull();
  expect(panel.onSchedule).not.toHaveBeenCalled();
});

it("previews the currently chosen Admin and invalidates both visible and in-flight previews on a switch", async () => {
  let release!: (value: Schedule) => void;
  const panel = props();
  read.mockResolvedValueOnce(report).mockResolvedValueOnce(schedule)
    .mockReturnValueOnce(new Promise(resolve => { release = resolve; })).mockResolvedValueOnce(schedule);
  const view = render(<BranchProgress {...panel} controller="a" />);
  await open();
  await board().findByText("交给 Admin");
  expect(read.mock.calls[1][2]).toEqual({ ...scope, notes: plan.notes, profile_id: "a" });
  view.rerender(<BranchProgress {...panel} controller="b" />);
  expect(screen.queryByText("交给 Admin")).toBeNull();
  click("续办分工");
  expect(read.mock.calls[2][2]).toEqual({ ...scope, notes: plan.notes, profile_id: "b" });
  view.rerender(<BranchProgress {...panel} />);
  expect(read.mock.calls[2][3]?.aborted).toBe(true);
  await act(async () => release(schedule));
  expect(screen.queryByText("交给 Admin")).toBeNull();
  click("续办分工");
  await board().findByText("交给 Admin");
  expect(read.mock.calls[3][2]).toEqual({ ...scope, notes: plan.notes });
  expect(panel.onSchedule).not.toHaveBeenCalled();
});

it("aborts a late preview on close and suppresses scheduling while an agent is working", async () => {
  let finish!: (value: Schedule) => void;
  read.mockResolvedValueOnce(report).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(report);
  const panel = props();
  const view = render(<BranchProgress {...panel} />);
  await open();
  const signal = read.mock.calls[1][3];
  click("收起分工");
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(schedule));
  expect(screen.queryByText("交给 Admin")).toBeNull();
  view.rerender(<BranchProgress {...panel} team={{ ...team, status: "running" }} />);
  await screen.findByText("已交 2/4");
  expect(screen.queryByText("续办分工")).toBeNull();
});
