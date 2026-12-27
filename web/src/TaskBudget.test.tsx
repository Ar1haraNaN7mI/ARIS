import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { budgetProgress, draftFor, parseBudget } from "./budgetLimits";
import { BudgetNotice, TaskBudget } from "./TaskBudget";
import { useTeams } from "./useTeams";
import type { Team, TeamBudget } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
vi.mock("./keiSync", () => ({ readKei: async () => ({}), watchKei: () => () => {} }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });
const context = { token: "local", workspace: "/reports", busy: false };
const period: TeamBudget = {
  revision: "current", started_at: "2026-12-01T10:00:00Z",
  limits: { max_requests: 10, max_tokens: 5000, max_usd: 0.3 },
  requests: 10, tokens: 5100, usd_high: 0.14, in_flight: 0, unpriced: 0, unknown_tokens: 0, blocked: "团队请求数已达上限",
};
const team: Team = {
  id: "alpha", name: "市场", goal: "调研", status: "failed", agents: [], usage_budget: period,
  created_at: period.started_at, files: [], handoffs: [], events: [], checkpoints: [],
};
const open = "任务预算", requests = "请求次数上限", tokens = "Token 上限", usd = "预估费用上限 USD";
const apply = "应用预算", save = "保存预算", refresh = "刷新 KEI 公开价";
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const set = (name: string, value: string) => fireEvent.change(screen.getByLabelText(name), { target: { value } });

it("keeps new limits opt-in, requires positive integer counts and never refreshes prices when setting a cap", () => {
  const accept = vi.fn();
  render(<TaskBudget {...context} apply={accept} />);
  click(open);
  expect(button(apply).disabled).toBe(true);
  for (const raw of ["0", "-2", "1.1", "9007199254740992"]) {
    set(requests, raw);
    expect(button(apply).disabled).toBe(true);
    expect(screen.getByRole("alert").textContent).toContain("正整数");
  }
  set(requests, " 7 ");
  set(tokens, "1200");
  set(usd, "0");
  expect(button(apply).disabled).toBe(true);
  set(usd, ".3");
  click(apply);
  expect(accept).toHaveBeenCalledExactlyOnceWith({ max_requests: 7, max_tokens: 1200, max_usd: 0.3 });
  expect(rpc).not.toHaveBeenCalled();
  expect(parseBudget(draftFor({ max_usd: 1e-9 })).limits).toEqual({ max_usd: 1e-9 });
  expect(budgetProgress({ max_usd: 0.3 }, { ...period, usd_high: 0.1 + 0.2 })[0].left).toBe("剩余 $0.00");
});

it("shows remaining and overage, preserves counters while replacing limits and never resumes by itself", async () => {
  const update = vi.fn().mockResolvedValue(team);
  render(<><BudgetNotice team={team} /><TaskBudget {...context} team={team} save={update} /></>);
  expect(screen.getByRole("status").textContent).toContain("点顶部「继续」");
  expect(button(open).textContent).toContain("10/10 次");
  click(open);
  expect(screen.getByText("剩余 0")).toBeTruthy();
  expect(screen.getByText("超出 100")).toBeTruthy();
  expect(screen.getByText("剩余 $0.16")).toBeTruthy();
  expect(button(save).disabled).toBe(true);
  set(requests, "20");
  set(tokens, "");
  await act(async () => click(save));
  expect(update).toHaveBeenCalledExactlyOnceWith(context.workspace, team.id, period.revision, { max_requests: 20, max_usd: 0.3 });
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(rpc).not.toHaveBeenCalled();
});

it("stays read-only while running, then accepts a manual re-save of unresolved reservations after interruption", async () => {
  const update = vi.fn().mockResolvedValue(team);
  const usage_budget = { ...period, in_flight: 2, blocked: null };
  const view = render(<TaskBudget {...context} team={{ ...team, status: "running", usage_budget }} save={update} />);
  click(open);
  expect(screen.getByText("待结算 2 次请求")).toBeTruthy();
  expect(screen.queryByLabelText(tokens)).toBeNull();
  expect(screen.queryByRole("button", { name: "关闭预算" })).toBeNull();
  view.rerender(<TaskBudget {...context} team={{ ...team, usage_budget }} save={update} />);
  expect(screen.getByText(/上轮仍有未结算请求/)).toBeTruthy();
  await act(async () => click(save));
  expect(update).toHaveBeenCalledExactlyOnceWith(context.workspace, team.id, period.revision, period.limits);
});

it("retains pending edits on conflicts, prevents writes against a stale version and requires confirmation to clear", async () => {
  const update = vi.fn().mockRejectedValueOnce(new Error("预算已变更")).mockResolvedValueOnce(team);
  const revised = { ...team, usage_budget: { ...period, revision: "new", unpriced: 1, unknown_tokens: 2 } };
  const view = render(<TaskBudget {...context} team={team} save={update} />);
  click(open);
  set(requests, "25");
  await act(async () => click(save));
  expect(screen.getByRole("alert").textContent).toContain("预算已变更");
  view.rerender(<TaskBudget {...context} team={revised} save={update} />);
  expect(screen.getByLabelText<HTMLInputElement>(requests).value).toBe("25");
  expect(screen.getAllByText("剩余待核对")).toHaveLength(2);
  expect(button(save).disabled).toBe(true);
  click("载入最新预算");
  expect(screen.getByLabelText<HTMLInputElement>(requests).value).toBe("10");
  click("关闭预算");
  expect(update).toHaveBeenCalledTimes(1);
  await act(async () => click("确认关闭预算"));
  expect(update).toHaveBeenLastCalledWith(context.workspace, team.id, "new", null);
});

it("allows anonymous price refresh only on click, never starts work and discards a late response on project switch", async () => {
  let resolve!: (value: unknown) => void;
  vi.mocked(rpc).mockRejectedValueOnce(new Error("暂时离线")).mockReturnValueOnce(new Promise(done => { resolve = done; }));
  const accept = vi.fn();
  const page = render(<TaskBudget {...context} apply={accept} />);
  click(open);
  set(usd, "2");
  expect(rpc).not.toHaveBeenCalled();
  click(refresh);
  await screen.findByText("暂时离线");
  click(refresh);
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith(context.token, "kei/routing/prices", {}, expect.any(AbortSignal));
  const signal = vi.mocked(rpc).mock.calls[1][3];
  page.rerender(<TaskBudget {...context} workspace="/other" apply={accept} />);
  expect(signal?.aborted).toBe(true);
  await act(async () => resolve({}));
  expect(screen.queryByRole("dialog")).toBeNull();
  click(open);
  expect(screen.getByLabelText<HTMLInputElement>(usd).value).toBe("");
  expect(screen.queryByText(/已刷新公开价/)).toBeNull();
  expect(accept).not.toHaveBeenCalled();
});

it("writes the exact budget revision including null on first enable without changing a newer selection", async () => {
  const idle = { ...team, usage_budget: null };
  let complete!: (value: unknown) => void;
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "teams/list") return { teams: [idle, { ...idle, id: "other" }] };
    if (method === "teams/setBudget") return new Promise(resolve => { complete = resolve; });
    throw Error(method);
  });
  const { result } = renderHook(() => useTeams(context.token));
  await waitFor(() => expect(result.current.teams).toHaveLength(2));
  act(() => result.current.select(team.id));
  let pending!: Promise<Team | undefined>;
  act(() => { pending = result.current.setBudget(context.workspace, team.id, null, period.limits); });
  act(() => result.current.select("other"));
  await act(async () => { complete({ team }); await pending; });
  expect(result.current.selectedId).toBe("other");
  expect(result.current.teams[0].usage_budget).toEqual(period);
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith(context.token, "teams/setBudget", {
    workspace: context.workspace, id: team.id, expected_revision: null, limits: period.limits,
  });
});

it("only sends the optional budget to a new Admin or template team", async () => {
  vi.mocked(rpc).mockImplementation(async (_, method) => method === "teams/list" ? { teams: [team] } : { team });
  const { result } = renderHook(() => useTeams(context.token));
  await act(async () => { await result.current.admin("hello"); });
  await act(async () => { await result.current.admin("new", undefined, "p", period.limits); });
  await act(async () => { await result.current.admin("more", team.id, "p", period.limits); });
  const draft = { name: "模板", goal: "写作", agents: [], files: [] };
  await act(async () => { await result.current.create(draft); });
  await act(async () => { await result.current.create({ ...draft, budget: period.limits }); });
  expect(vi.mocked(rpc).mock.calls.filter(([, method]) => method !== "teams/list").map(([, , value]) => value))
    .toEqual([{ message: "hello" }, { message: "new", profile_id: "p", budget: period.limits },
      { message: "more", id: team.id, profile_id: "p" }, draft, { ...draft, budget: period.limits }]);
});

it("does not hand a team back to the template launcher when its budget was not confirmed", async () => {
  vi.mocked(rpc).mockImplementation(async (_, method) => method === "teams/list"
    ? { teams: [] } : { team: { ...team, usage_budget: null } });
  const { result } = renderHook(() => useTeams(context.token));
  await act(async () => {
    const created = await result.current.create({
      name: "调研", goal: "市场", agents: [], files: [], budget: { max_requests: 12 },
    });
    expect(created).toBeUndefined();
  });
  expect(result.current.error).toContain("预算与提交的上限不一致");
});
