import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import type { DecisionLog } from "./reviewDecision";
import type { ReviewUsageReport } from "./reviewUsageApi";
import { TimelineDecisions } from "./TimelineDecisions";
import type { UsageSummary } from "./usageReport";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const scope = { workspace: "/monthly", id: "date", version: 3, updated_at: "2026-09-01T11:01:00.000001Z" };
const log: DecisionLog = {
  ...scope, reviewed_at: "2026-09-01T12:00:00Z", model: "reviewer",
  check: { kind: "delivery", id: "D1", role: "主笔", conversation: "月报", agent_id: "writer",
    files: ["summary.md"], relation: "direct", versions: [1], reason: "旧口径", action: "核对" },
  events: [
    { status: "accepted", at: "2026-09-01T12:10:00Z", sequence: 1, via: "panel", note: "私人备注" },
    { status: "completed", at: "2026-09-01T12:35:00Z", sequence: 2, via: "cli" },
  ],
};
const second = { ...log, check: { ...log.check, id: "D2", role: "校对", agent_id: "editor" } };
const data = (billing = false): ReviewUsageReport => {
  function usage(n: number, paid = 0): UsageSummary {
    const counts = { calls: n, attempts: n * 2, input_tokens: n * 700, output_tokens: n * 90, cache_read_tokens: null };
    return { roles: n, started_roles: n, verified_roles: n, planned: counts, actual: counts, high_usd: n * 0.1,
      billing_attempts: n * 2, matched_attempts: paid * 2, billed_roles: paid, billed_usd: paid ? 0.13 : null, delta_usd: null };
  }
  const team = { team_id: "team", name: "月报", checks: ["D1", "D2"], shared: true };
  return { ...scope, snapshot: "a".repeat(64), with_billing: billing, incomplete: false,
    accepted: ["D1", "D2", "D3"], total_teams: 1, completed_teams: 1, duration_ms: 125000, timed_batches: 2,
    totals: usage(3, Number(billing)), batches: [
      { id: "retry", resumed_from: "original", created_at: "2026-09-01T12:30:00Z", updated_at: "2026-09-01T12:30:05Z",
        status: "completed", teams: [{ ...team, status: "completed", published: ["D2"], totals: usage(1, Number(billing)) }] },
      { id: "original", resumed_from: null, created_at: "2026-09-01T12:15:00Z", updated_at: "2026-09-01T12:17:00Z",
        status: "partial", teams: [{ ...team, status: "failed", published: ["D1"], totals: usage(2) }] },
    ] };
};
const view = (path = scope.workspace, logs = [log, second]) =>
  <TimelineDecisions logs={logs} token="token" workspace={path} disabled={false} />;
const button = (name: string) => screen.getByRole("button", { name });
const open = () => fireEvent.click(button("协作统计"));
const bill = "用 KEI Key 核对跨批次费用";
const refresh = () => fireEvent.click(button("刷新协作统计"));
const stats = async () => within(await screen.findByRole("region", { name: "本版协作统计" }));

it("shows one rollup for two related checks and attributes only the additional work to the retry", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(data()).mockResolvedValueOnce(data(true));
  render(view());
  expect(rpc).not.toHaveBeenCalled();
  open();
  const panel = await stats();
  expect(panel.getByText("本版曾采纳 3 条交付建议 · 已派工 2 条 · 有交稿记录 2 条")).toBeTruthy();
  expect(panel.getByText("未查到派工记录的建议 D3")).toBeTruthy();
  expect(panel.getByText("1/1 队")).toBeTruthy();
  expect(panel.getByText("2 批 · 续办 1 批")).toBeTruthy();
  expect(panel.getByText("2 分 5 秒")).toBeTruthy();
  expect(panel.getByText("3 次调用 · 6 次请求")).toBeTruthy();
  expect(panel.getByText(/输入 2,100 · 输出 270 · 缓存读取 未记录/)).toBeTruthy();
  const retry = panel.getByText("续办 · 全部完成");
  fireEvent.click(retry);
  const detail = within(retry.closest("details")!);
  expect(detail.getByText("关联 D1、D2 · 已交稿 D2")).toBeTruthy();
  expect(detail.getByText("1 次调用 · 2 次请求")).toBeTruthy();
  expect(detail.getByText(/同时更新了多条记忆/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledExactlyOnceWith("token", "teams/reviewUsage",
    { ...scope, with_billing: false }, expect.any(AbortSignal));
  fireEvent.click(button(bill));
  expect(await panel.findByText("KEI 额度折算 小计 $0.13")).toBeTruthy();
  expect(panel.getByText(/已匹配 2\/6 次请求/)).toBeTruthy();
  expect(panel.queryByText(/\$0\.00/)).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith("token", "teams/reviewUsage",
    { ...scope, with_billing: true, snapshot: data().snapshot }, expect.any(AbortSignal));
  expect(JSON.stringify(vi.mocked(rpc).mock.calls)).not.toContain("私人备注");
});

it.each(["exact", "foreign", "closed"])("reads only the published role from this exact retry (%s)", async mode => {
  const retries = data();
  const { workspace, ...stamp } = scope;
  const pointer = { ...stamp, reviewed_at: second.reviewed_at, check_id: "D2" };
  const { teams, ...row } = retries.batches[0];
  const batch = { ...row, team_id: mode === "foreign" ? "unrelated" : teams[0].team_id, team_name: teams[0].name,
    team_status: teams[0].status, agent_id: second.check.agent_id, role: second.check.role, roles: 1, sequence: 1,
    before_available: true, after_available: true };
  const draft = (text: string) => ({ at: batch.updated_at, files: [], artifacts: [], text });
  const delivery = { workspace, pointer, batch, before: draft("月报第一稿"), after: draft("月报交付稿") };
  let receive!: (result: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(retries).mockImplementationOnce(() => new Promise(resolve => { receive = resolve; }));
  render(view());
  open();
  const panel = await stats();
  const retry = panel.getByText("续办 · 全部完成");
  fireEvent.click(retry);
  const compare = await panel.findByRole("button", { name: "对比改稿 · 校对 · D2" });
  expect(panel.queryByRole("button", { name: /对比改稿 · 主笔/ })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(compare);
  expect(rpc).toHaveBeenLastCalledWith("token", "projectMemory/reviewDelivery",
    { pointer, batch_id: "retry" }, expect.any(AbortSignal));
  if (mode === "closed") {
    fireEvent.click(retry);
    await vi.waitFor(() => expect(vi.mocked(rpc).mock.calls[1][3]?.aborted).toBe(true));
  }
  await act(async () => receive(delivery));
  if (mode === "exact") {
    expect(panel.getByText("正文已修改")).toBeTruthy();
    expect(panel.getByRole("region", { name: "交付对比" }).textContent).toContain("交付稿");
  } else {
    expect(panel.queryByText("正文已修改")).toBeNull();
    if (mode === "foreign") expect(panel.getByRole("alert").textContent).toContain("不一致");
  }
});

it("only refreshes active work on request, without inferring zero spend or interrupted time", async () => {
  const active = data();
  active.batches.splice(0, 1);
  const batch = active.batches[0];
  batch.status = "running";
  const team = batch.teams[0];
  team.status = "running";
  active.totals = team.totals = null;
  active.timed_batches = active.completed_teams = 0;
  active.duration_ms = null;
  const final = data();
  final.batches[1].status = "interrupted";
  final.timed_batches = 1;
  final.duration_ms = 5000;
  vi.mocked(rpc).mockResolvedValueOnce(active).mockResolvedValueOnce({ queue: { workspace: scope.workspace } })
    .mockResolvedValueOnce(final);
  render(view(scope.workspace, [log]));
  open();
  const panel = await stats();
  expect(panel.getByText(/仍有批次在处理/)).toBeTruthy();
  expect(panel.getByText("暂无记录")).toBeTruthy();
  expect(panel.queryByText(/0 次请求|\$0.00/)).toBeNull();
  expect(panel.queryByRole("button", { name: bill })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
  refresh();
  const latest = await stats();
  expect(latest.getByText("5 秒")).toBeTruthy();
  expect(latest.getByText(/耗时覆盖 1\/2 批/)).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual(["teams/reviewUsage", "teams/refreshQueue", "teams/reviewUsage"]);
});

it("keeps an unlinked accepted revision local and quietly hides the panel for unaccepted or answer-only logs", async () => {
  const root = render(view(scope.workspace, [{ ...log, events: [{ ...log.events[0], status: "deferred" }] },
    { ...second, check: { ...second.check, kind: "answer", relation: "cited" } }]));
  expect(screen.queryByText("协作统计")).toBeNull();
  root.rerender(view());
  vi.mocked(rpc).mockResolvedValueOnce({ ...data(), batches: [], totals: null, total_teams: 0, completed_teams: 0,
    duration_ms: null, timed_batches: 0, incomplete: true });
  open();
  const panel = await stats();
  expect(panel.getByText(/仅统计可查部分/)).toBeTruthy();
  expect(panel.getByText(/未查到派工记录的建议 D1、D2、D3/)).toBeTruthy();
  expect(panel.queryByRole("button", { name: bill })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each(["counts", "missing", "status"])("rejects a local rollup inconsistent with its teams (%s)", async change => {
  const local = data();
  if (change === "counts") local.totals!.actual.attempts++;
  if (change === "missing") local.totals!.actual.cache_read_tokens = 0;
  if (change === "status") local.completed_teams = 0;
  vi.mocked(rpc).mockResolvedValueOnce(local);
  render(view());
  open();
  expect((await screen.findByRole("alert")).textContent).toContain("不一致");
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
});

it.each(["workspace", "stamp", "snapshot", "owner", "count", "amount", "duplicate"])(
  "refuses a mismatched billing response (%s) and allows a fresh local read", async change => {
    const next = data(true);
    const row = next.batches[0];
    if (change === "workspace") next.workspace = "/elsewhere";
    if (change === "stamp") next.updated_at = "2026-09-01T11:01:00.000002Z";
    if (change === "snapshot") next.snapshot = "b".repeat(64);
    if (change === "owner") row.teams[0].team_id = "another";
    if (change === "count") next.totals!.actual.attempts++;
    if (change === "amount") next.totals!.billed_usd = 0.4;
    if (change === "duplicate") next.batches.push(row);
    vi.mocked(rpc).mockResolvedValueOnce(data()).mockResolvedValueOnce(next).mockResolvedValueOnce(data());
    render(view());
    open();
    await stats();
    fireEvent.click(button(bill));
    expect((await screen.findByRole("alert")).textContent).toContain("不一致");
    expect(screen.queryByText(/额度折算/)).toBeNull();
    refresh();
    await stats();
    expect(vi.mocked(rpc).mock.calls[2][2]).toEqual({ ...scope, with_billing: false });
  });

it.each(["close", "project", "revision"])("cancels an outstanding lookup on %s", async change => {
  let done!: (result: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(data()).mockImplementationOnce(() => new Promise(resolve => { done = resolve; }));
  const root = render(view());
  open();
  await stats();
  fireEvent.click(button(bill));
  const signal = vi.mocked(rpc).mock.calls[1][3];
  if (change === "close") open();
  else if (change === "project") root.rerender(view("/other"));
  else root.rerender(view(scope.workspace, [{ ...log, version: 4 }]));
  expect(signal?.aborted).toBe(true);
  await act(async () => done(data(true)));
  expect(screen.queryByText(/额度折算/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});
