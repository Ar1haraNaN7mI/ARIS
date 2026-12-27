import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { QueueUsage } from "./QueueUsage";
import { ProjectQueue } from "./RefreshQueue";
import type { LaneUsage, UsageReport, UsageSummary } from "./usageReport";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const scope = { token: "local", workspace: "/a" };
const time = "2026-12-03T16:11:12Z";
const queue = {
  ...scope, id: "current", resumed_from: "before", created_at: time, updated_at: time, status: "completed" as const,
  memory_id: "rule", latest_updated_at: time, high_usd: 0.4, concurrency: 2, budget_usd: 1,
  items: ["a", "b"].map(team_id => ({
    team_id, name: team_id === "a" ? "市场" : "运营", revision: "rev", roles: 1,
    high_usd: 0.4, message: "", selected: team_id === "a", status: "completed" as const,
  })),
};
const counts = { calls: 3, attempts: 4, input_tokens: 2400, output_tokens: 500, cache_read_tokens: 900 };
const actual = { calls: 5, attempts: 7, input_tokens: 6000, output_tokens: 750, cache_read_tokens: 1200 };
const usage = { planned: counts, actual, high_usd: 0.4, matched_attempts: 0, billing_attempts: 7, billed_usd: null };
const lane: LaneUsage = {
  ...usage, agent_id: "writer", name: "文案", model: "primary", models: ["primary", "backup"],
  turns: 2, status: "recorded", billing: "not_requested",
};
const totals: UsageSummary = { ...usage, roles: 1, started_roles: 1, verified_roles: 1, billed_roles: 0, delta_usd: null };
function report(sum = totals, lanes = [lane], patch: Partial<UsageReport> = {}): UsageReport {
  return {
    workspace: scope.workspace, id: queue.id, resumed_from: queue.resumed_from, created_at: time, updated_at: time,
    status: "completed", with_billing: false, incomplete: false, budget_usd: 1,
    teams: [{ team_id: "a", name: "市场", status: "completed", totals: sum, lanes }],
    totals: sum, ...patch,
  };
}
const cost = { matched_attempts: 7, billed_usd: 0.35 };
const paid = report({ ...totals, ...cost, billed_roles: 1, delta_usd: -0.05 },
  [{ ...lane, ...cost, billing: "matched" }], { with_billing: true });
const view = <QueueUsage {...scope} latest={queue} />;
const local = "查看本批用量", bill = "用 KEI Key 核对本批费用", history = "历史批次";
const method = "teams/refreshQueueUsage";
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const region = () => within(screen.getByRole("region", { name: "批次用量" }));
const firstTable = () => within(region().getAllByRole("table")[0]);
const search = (id: string) => {
  fireEvent.change(screen.getByLabelText("历史批次编号"), { target: { value: id } });
  click("查询用量");
};
function deferred() {
  let resolve!: (value: UsageReport) => void;
  const promise = new Promise<UsageReport>(done => { resolve = done; });
  return { resolve, promise };
}

it("keeps finished queues local until explicit billing and compares only newly selected roles in a resume", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ queue }).mockResolvedValueOnce(report()).mockResolvedValueOnce(paid);
  render(<ProjectQueue {...scope}>{null}</ProjectQueue>);
  click("最近更新队列");
  await screen.findByRole("button", { name: local });
  expect(rpc).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
  click(local);
  await screen.findByRole("region", { name: "批次用量" });
  expect(rpc).toHaveBeenLastCalledWith(scope.token, method, { id: queue.id, with_billing: false }, expect.any(AbortSignal));
  expect(region().queryByText("运营")).toBeNull();
  expect(region().getByText(/仅统计本次勾选/)).toBeTruthy();
  expect(firstTable().getByText("$0.40")).toBeTruthy();
  expect(firstTable().getByText("未核对")).toBeTruthy();
  expect(firstTable().getByText("重试").parentElement?.textContent).toBe("重试12");
  expect(firstTable().getByText("缓存读取").parentElement?.textContent).toBe("缓存读取9001,200");
  fireEvent.click(region().getByText("市场"));
  fireEvent.click(region().getByText("文案"));
  expect(region().getByText("primary、backup")).toBeTruthy();
  expect(region().getByText(/回执完整 · 2 轮/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
  click(bill);
  await screen.findAllByText("低于预估上界 $0.05");
  expect(rpc).toHaveBeenLastCalledWith(scope.token, method, { id: queue.id, with_billing: true }, expect.any(AbortSignal));
  expect(firstTable().getByText("$0.35")).toBeTruthy();
  expect(region().getByText(/订阅额度/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
});

it("keeps partial coverage a subtotal and hides the lookup when all available request IDs matched", async () => {
  const next = { ...lane, agent_id: "helper", name: "协助", model: null, high_usd: null, billing_attempts: 0 };
  const sum = { ...totals, roles: 2, started_roles: 2, verified_roles: 2, actual: { ...actual, calls: 10, attempts: 14 } };
  const result = report({ ...sum, ...cost, billed_roles: 1 },
    [{ ...lane, ...cost, billing: "matched" }, { ...next, billing: "unavailable" }], { with_billing: true });
  vi.mocked(rpc).mockResolvedValueOnce(report(sum, [lane, next])).mockResolvedValueOnce(result);
  render(view);
  click(local);
  await screen.findAllByText("可核对 7/14 次请求");
  click(bill);
  await screen.findAllByText("小计 $0.35");
  expect(region().queryByText(/低于预估上界|高于预估上界/)).toBeNull();
  expect(firstTable().getByText("小计 $0.35")).toBeTruthy();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
});

it.each([
  [0.54, 0.14, "高于预估上界 $0.14"], [0.4, 0, "与预估上界持平"], [0, -0.4, "低于预估上界 $0.40"],
] as const)("shows the reconciled quota equivalent of %s with a signed comparison", async (billed_usd, delta_usd, message) => {
  const sum = { ...paid.totals, billed_usd, delta_usd };
  const result = report(sum, [{ ...paid.teams[0].lanes[0], billed_usd }], { with_billing: true });
  vi.mocked(rpc).mockResolvedValueOnce(report()).mockResolvedValueOnce(result);
  render(view);
  click(local);
  await screen.findByRole("button", { name: bill });
  click(bill);
  await screen.findAllByText(message);
  if (billed_usd === 0) expect(firstTable().getByText("$0.00")).toBeTruthy();
  expect(region().getByText(/按 KEI 日志额度折算/)).toBeTruthy();
});

it("does not treat an unstarted lane as savings, even when all attempted requests matched", async () => {
  const idle: LaneUsage = {
    ...lane, agent_id: "idle", name: "未派发", turns: 0, models: [], billing_attempts: 0,
    status: "not_started", billing: "not_started",
    actual: { calls: 0, attempts: 0, input_tokens: 0, output_tokens: 0, cache_read_tokens: 0 },
  };
  const sum = { ...totals, roles: 2, verified_roles: 2, high_usd: 0.8 };
  const initial = report(sum, [lane, idle]);
  const result = report({ ...sum, ...cost, billed_roles: 1 }, [paid.teams[0].lanes[0], idle], { with_billing: true });
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce(result);
  render(view);
  click(local);
  await screen.findByRole("button", { name: bill });
  click(bill);
  await screen.findAllByText("小计 $0.35");
  expect(region().queryByText(/低于预估上界|高于预估上界|与预估上界持平/)).toBeNull();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
});

it.each(["legacy", "not_started", "missing", "unidentified"] as const)("does not claim a zero charge for %s", async kind => {
  const recorded = kind === "unidentified";
  const actualCounts = recorded ? actual : { calls: 0, attempts: 0, input_tokens: null, output_tokens: null, cache_read_tokens: null };
  const missing = kind === "legacy" || kind === "missing";
  const info = { billing_attempts: 0, actual: actualCounts };
  const lanes: LaneUsage[] = kind === "legacy" ? [] : [{
    ...lane, ...info, turns: recorded ? 1 : 0, status: recorded ? "recorded" : missing ? "missing" : "not_started",
  }];
  const result = report({ ...totals, ...info, started_roles: recorded ? 1 : 0, verified_roles: missing ? 0 : 1 },
    lanes, { incomplete: missing });
  vi.mocked(rpc).mockResolvedValueOnce(result);
  render(view);
  click(local);
  await screen.findByRole("region", { name: "批次用量" });
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
  expect(region().queryByText(/\$0\.00/)).toBeNull();
  if (recorded) expect(screen.getByText(/缺少可核对/)).toBeTruthy();
  else expect(firstTable().getByText(missing ? "未记录" : "未启动")).toBeTruthy();
  if (missing) expect(region().getByText(/本地记录不完整/)).toBeTruthy();
  if (kind === "legacy") expect(region().getByText("未记录角色明细")).toBeTruthy();
});

it("lets a historical lookup replace another, aborts late reads and bills only the batch on screen", async () => {
  const late = deferred();
  const previous = { ...report(), id: "other" };
  vi.mocked(rpc).mockResolvedValueOnce(historyIndex).mockReturnValueOnce(late.promise).mockResolvedValueOnce(previous)
    .mockResolvedValueOnce({ ...paid, id: previous.id });
  render(<QueueUsage {...scope} latest={{ ...queue, status: "running" }} />);
  expect(screen.queryByRole("button", { name: local })).toBeNull();
  expect(rpc).not.toHaveBeenCalled();
  click(history);
  click("按编号查询");
  search("  before ");
  const signal = vi.mocked(rpc).mock.calls[1][3];
  search(" other ");
  await screen.findByText("other");
  expect(signal?.aborted).toBe(true);
  await act(async () => late.resolve({ ...report(), id: "before", resumed_from: null }));
  expect(region().getByText("other")).toBeTruthy();
  click(bill);
  await screen.findAllByText("低于预估上界 $0.05");
  expect(vi.mocked(rpc).mock.calls.map(call => call.slice(1, 3))).toEqual([
    ["teams/refreshQueueHistory", {}],
    [method, { id: "before", with_billing: false }], [method, { id: "other", with_billing: false }],
    [method, { id: "other", with_billing: true }],
  ]);
});

const historyIndex = {
  workspace: scope.workspace, incomplete: true, batches: [
    { id: "current", created_at: time, status: "completed", resumed_from: "before", teams: ["市场"], roles: 1, high_usd: 0.4 },
    { id: "before", created_at: "2026-12-02T16:11:12Z", status: "partial", resumed_from: null,
      teams: ["运营", "SEO"], roles: 3, high_usd: null },
  ],
};

it("opens a project-local history on demand, filters by team or ID locally and reads just the chosen batch", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(historyIndex)
    .mockResolvedValueOnce({ ...report(), id: "before", resumed_from: null, status: "partial" });
  render(view);
  expect(rpc).not.toHaveBeenCalled();
  click(history);
  const filter = await screen.findByLabelText("筛选历史批次");
  expect(rpc).toHaveBeenCalledWith(scope.token, "teams/refreshQueueHistory", {}, expect.any(AbortSignal));
  const list = within(screen.getByRole("region", { name: "本地历史批次" }));
  expect(list.getByText(/部分批次无法读取/)).toBeTruthy();
  const [latest, previous] = list.getAllByRole("button");
  expect(latest.textContent).toContain("续办 · 全部完成");
  expect(previous.textContent).toContain("运营、SEO");
  expect(previous.textContent).toContain("3 个角色 · 预估上界 未完整计价");
  expect(previous.querySelector("time")?.dateTime).toBe(historyIndex.batches[1].created_at);
  fireEvent.change(filter, { target: { value: "  seo " } });
  expect(list.getAllByRole("button")).toEqual([previous]);
  fireEvent.change(filter, { target: { value: "n/a" } });
  expect(list.getByText("没有匹配的批次。")).toBeTruthy();
  fireEvent.change(filter, { target: { value: " BeFo " } });
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(list.getByRole("button"));
  await screen.findByRole("region", { name: "批次用量" });
  expect(screen.queryByLabelText("筛选历史批次")).toBeNull();
  expect(screen.getByLabelText<HTMLInputElement>("历史批次编号").value).toBe("before");
  expect(region().getByText("before")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith(scope.token, method, { id: "before", with_billing: false }, expect.any(AbortSignal));
});

it("keeps manual entry usable with an empty ledger and rejects a different project's history before retry", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...historyIndex, workspace: "/b" })
    .mockResolvedValueOnce({ ...historyIndex, incomplete: false, batches: [] }).mockResolvedValueOnce(report());
  render(<QueueUsage {...scope} latest={null} />);
  click(history);
  await screen.findByRole("alert");
  expect(screen.queryByText("运营、SEO")).toBeNull();
  click("重试");
  await screen.findByText("本项目暂无已结束的批次。");
  click("按编号查询");
  search("current");
  await screen.findByRole("region", { name: "批次用量" });
  expect(rpc).toHaveBeenLastCalledWith(scope.token, method, { id: "current", with_billing: false }, expect.any(AbortSignal));
});

it("aborts pending history when collapsed or moved to another workspace", async () => {
  let resolve!: (value: typeof historyIndex) => void;
  const pending = new Promise<typeof historyIndex>(done => { resolve = done; });
  vi.mocked(rpc).mockReturnValue(pending);
  const page = render(view);
  click(history);
  click(history);
  expect(vi.mocked(rpc).mock.calls[0][3]?.aborted).toBe(true);
  click(history);
  page.rerender(<QueueUsage {...scope} workspace="/b" latest={queue} />);
  expect(vi.mocked(rpc).mock.calls[1][3]?.aborted).toBe(true);
  await act(async () => resolve(historyIndex));
  expect(screen.queryByText("运营、SEO")).toBeNull();
  expect(screen.queryByLabelText("筛选历史批次")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it.each(["project", "queue"])("drops a late reconciliation after switching %s", async kind => {
  const slow = deferred();
  vi.mocked(rpc).mockResolvedValueOnce(report()).mockReturnValueOnce(slow.promise);
  const page = render(view);
  click(local);
  await screen.findByRole("button", { name: bill });
  click(bill);
  const signal = vi.mocked(rpc).mock.calls[1][3];
  page.rerender(kind === "project" ? <QueueUsage {...scope} workspace="/b" latest={queue} /> :
    <QueueUsage {...scope} latest={{ ...queue, id: "new" }} />);
  expect(signal?.aborted).toBe(true);
  await act(async () => slow.resolve(paid));
  expect(screen.queryByRole("region", { name: "批次用量" })).toBeNull();
  expect(screen.queryByText(/\$0\.35/)).toBeNull();
});

it.each([
  { ...report(), workspace: "/b" }, { ...report(), id: "unknown" }, { ...report(), status: "running" }, paid,
  { ...report(), teams: [...report().teams, { ...report().teams[0], team_id: "b" }] },
])("rejects unrelated or incorrectly scoped local replies %#", async result => {
  vi.mocked(rpc).mockResolvedValueOnce(result);
  render(view);
  click(local);
  await screen.findByRole("alert");
  expect(screen.queryByRole("region", { name: "批次用量" })).toBeNull();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
});

it("retries a failed KEI lookup on request and rejects changed local attribution", async () => {
  const changed = { ...paid, teams: [{ ...paid.teams[0], lanes: [{ ...paid.teams[0].lanes[0], agent_id: "other" }] }] };
  vi.mocked(rpc).mockResolvedValueOnce(report()).mockRejectedValueOnce(new Error("日志暂不可用")).mockResolvedValueOnce(changed);
  render(view);
  click(local);
  await screen.findByRole("button", { name: bill });
  click(bill);
  await screen.findByText("日志暂不可用");
  expect(firstTable().getByText("未核对")).toBeTruthy();
  click(bill);
  await screen.findByText(/不一致，请重新查询/);
  expect(screen.queryByRole("region", { name: "批次用量" })).toBeNull();
});
