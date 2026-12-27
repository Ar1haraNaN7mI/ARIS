import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { ReviewBatchUsage } from "./ReviewBatchUsage";
import type { LaneUsage, UsageReport, UsageSummary } from "./usageReport";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const props = { token: "test", workspace: "local", teamId: "west", batchId: "saved", status: "failed", disabled: false };
const when = "2026-12-09T10:20:47Z";
const actual = { calls: 2, attempts: 3, input_tokens: 9200, output_tokens: 614, cache_read_tokens: 7000 };
const shared = { planned: actual, actual, high_usd: 0.2, billing_attempts: 3, matched_attempts: 0, billed_usd: null };
const lane: LaneUsage = { ...shared, agent_id: "copy editor", name: "编辑", model: "writer", models: ["writer", "other"],
  status: "recorded", turns: 2, billing: "not_requested" };
const totals: UsageSummary = { ...shared, roles: 1, verified_roles: 1, started_roles: 1, billed_roles: 0, delta_usd: null };

function example(): UsageReport {
  const twice = { calls: 4, attempts: 6, input_tokens: 18400, output_tokens: 1228, cache_read_tokens: 14000 };
  return {
    id: props.batchId, workspace: props.workspace, created_at: when, updated_at: when,
    resumed_from: "previous", status: "partial", with_billing: false, incomplete: false, budget_usd: null,
    totals: { ...totals, roles: 2, started_roles: 2, verified_roles: 2, actual: twice, planned: twice, high_usd: 0.4, billing_attempts: 6 },
    teams: [
      { team_id: "east", name: "月报", status: "completed", totals: { ...totals }, lanes: [{ ...lane, name: "其他队员" }] },
      { team_id: "west", name: "月报", status: "failed", totals: { ...totals }, lanes: [{ ...lane }] },
    ],
  };
}
function billed() {
  const report = example();
  report.with_billing = true;
  report.totals = { ...report.totals, billed_roles: 2, matched_attempts: 6, billed_usd: 0.34, delta_usd: -0.06 };
  for (const team of report.teams) {
    const n = team.team_id === "west" ? 0.15 : 0.19;
    team.totals = { ...team.totals, billed_roles: 1, matched_attempts: 3, billed_usd: n, delta_usd: n - 0.2 };
    team.lanes[0] = { ...team.lanes[0], matched_attempts: 3, billing: "matched", billed_usd: n };
  }
  return report;
}

const read = "查看本队用量", bill = "用 KEI Key 核对整批费用";
const click = (name = read) => fireEvent.click(screen.getByRole("button", { name }));
const scope = async () => within(await screen.findByRole("region", { name: "本队用量" }));

it("loads the exact historical team locally, then reconciles the whole batch only on request", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(example()).mockResolvedValueOnce(billed());
  render(<ReviewBatchUsage {...props} />);
  expect(rpc).not.toHaveBeenCalled();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
  click();
  const team = await scope();
  expect(team.getByText("月报 · west · 更新失败")).toBeTruthy();
  expect(team.getByText(/2 次调用 · 3 次请求 · 缓存读取 7,000/)).toBeTruthy();
  const row = within(team.getByTitle("copy editor").closest("tr")!);
  expect(row.getByText("编辑")).toBeTruthy();
  expect(row.getByText("writer、other")).toBeTruthy();
  expect(row.getByText("9,200")).toBeTruthy();
  expect(row.getByText("614")).toBeTruthy();
  expect(team.queryByText("其他队员")).toBeNull();
  expect(rpc).toHaveBeenCalledExactlyOnceWith("test", "teams/refreshQueueUsage", {
    id: "saved", with_billing: false,
  }, expect.any(AbortSignal));
  expect(screen.getByText(/将查询整批请求/)).toBeTruthy();
  click(bill);
  expect(await team.findByText(/本队额度折算 \$0.15/)).toBeTruthy();
  expect(team.queryByText(/\$0.34/)).toBeNull();
  fireEvent.click(screen.getByText("整批用量与预估对比 · 2 个团队"));
  const batch = within(screen.getByRole("region", { name: "批次用量" }));
  expect(batch.getByText("月报 · 当前团队 · west")).toBeTruthy();
  expect(batch.getByText("$0.34")).toBeTruthy();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith("test", "teams/refreshQueueUsage",
    { id: "saved", with_billing: true }, expect.any(AbortSignal));
});

it("distinguishes a confirmed zero charge from a missing price", async () => {
  const data = billed();
  data.teams[1].lanes[0].billed_usd = 0;
  data.teams[1].totals = { ...data.teams[1].totals, billed_usd: 0, delta_usd: -0.2 };
  data.totals = { ...data.totals, billed_usd: 0.19, delta_usd: -0.21 };
  vi.mocked(rpc).mockResolvedValueOnce(example()).mockResolvedValueOnce(data);
  render(<ReviewBatchUsage {...props} />);
  click();
  const team = await scope();
  click(bill);
  expect(await team.findByText(/本队额度折算 \$0\.00/)).toBeTruthy();
});

it.each(["missing", "legacy", "not_started"] as const)("does not claim zero spend for %s", async kind => {
  const data = example();
  data.teams.shift();
  const target = data.teams[0];
  const empty = { calls: 0, attempts: 0, input_tokens: null, output_tokens: null, cache_read_tokens: null };
  data.incomplete = kind !== "not_started";
  data.totals = target.totals = { ...totals, actual: empty, started_roles: 0, verified_roles: data.incomplete ? 0 : 1, billing_attempts: 0 };
  target.lanes = kind === "legacy" ? [] : [{ ...lane, models: [], actual: empty, turns: 0, status: kind,
    billing_attempts: 0, billing: data.incomplete ? "not_requested" : "not_started" }];
  vi.mocked(rpc).mockResolvedValueOnce(data);
  render(<ReviewBatchUsage {...props} />);
  click();
  const team = await scope();
  expect(team.getByText(kind === "legacy" ? "未记录角色明细" : data.incomplete ? "未记录" : "未启动")).toBeTruthy();
  expect(team.getByText(data.incomplete ? "有启动记录 0/1 个角色" : "已启动 0/1 个角色")).toBeTruthy();
  expect(team.queryByText(/0 次请求|\$0.00/)).toBeNull();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
});

it("labels duplicate roles and shows only the matched subtotal when the other role lacks request IDs", async () => {
  const original = example();
  const data = billed();
  for (const result of [original, data]) {
    const team = result.teams[1];
    const other = { ...lane, agent_id: "review", billing_attempts: 0, billing: result.with_billing ? "unmatched" as const : "not_requested" as const };
    team.lanes.push(other);
    team.totals = { ...team.totals, roles: 2, started_roles: 2, verified_roles: 2, delta_usd: null, actual: result.totals.actual };
    result.totals = { ...result.totals, roles: 3, verified_roles: 3, started_roles: 3, delta_usd: null,
      actual: { calls: 6, attempts: 9, input_tokens: 27600, output_tokens: 1842, cache_read_tokens: 21000 } };
  }
  vi.mocked(rpc).mockResolvedValueOnce(original).mockResolvedValueOnce(data);
  render(<ReviewBatchUsage {...props} />);
  click();
  const team = await scope();
  expect(team.getByText("编辑 · copy editor")).toBeTruthy();
  expect(team.getByText("编辑 · review")).toBeTruthy();
  click(bill);
  await team.findByText(/本队额度折算 小计 \$0.15/);
  expect(team.getByText("未完整核对")).toBeTruthy();
});

it.each(["project", "batch", "team", "status", "active", "duplicate", "lane", "charge"] as const)(
  "rejects wrong %s attribution before showing usage", async mismatch => {
    const data = example();
    if (mismatch === "project") data.workspace = "/other";
    if (mismatch === "batch") data.id = "next";
    if (mismatch === "team") data.teams[1].team_id = "next";
    if (mismatch === "status") data.teams[1].status = "completed";
    if (mismatch === "active") data.status = "running";
    if (mismatch === "duplicate") data.teams.push(data.teams[1]);
    if (mismatch === "lane") data.teams[1].lanes.push(lane);
    if (mismatch === "charge") data.teams[1].totals.billed_usd = 0;
    vi.mocked(rpc).mockResolvedValueOnce(data);
    render(<ReviewBatchUsage {...props} />);
    click();
    await screen.findByRole("alert");
    expect(screen.queryByRole("button", { name: bill })).toBeNull();
    expect(screen.queryByText(/月报/)).toBeNull();
  });

it.each(["local counts", "team name", "role identity", "status", "incomplete charge", "team subtotal", "batch subtotal"] as const)(
  "retires the report if billing changes %s", async change => {
    const data = billed();
    const target = data.teams[1];
    if (change === "local counts") target.lanes[0].actual = { ...actual, output_tokens: 118 };
    if (change === "team name") target.name = "新团队";
    if (change === "role identity") target.lanes[0].agent_id = "another";
    if (change === "status") target.status = "completed";
    if (change === "incomplete charge") target.lanes[0].matched_attempts = 1;
    if (change === "team subtotal") target.totals.billed_usd = 14.5;
    if (change === "batch subtotal") data.totals.billed_usd = 0;
    vi.mocked(rpc).mockResolvedValueOnce(example()).mockResolvedValueOnce(data);
    render(<ReviewBatchUsage {...props} />);
    click();
    await scope();
    click(bill);
    await screen.findByRole("alert");
    expect(screen.queryByRole("region", { name: "本队用量" })).toBeNull();
    expect(screen.queryByText(/\$0.15/)).toBeNull();
  });

it.each(["close", "team", "workspace", "batch", "status", "token"] as const)(
  "ignores late KEI replies on %s change", async change => {
    let resolve!: (report: UsageReport) => void;
    vi.mocked(rpc).mockResolvedValueOnce(example()).mockReturnValueOnce(new Promise<UsageReport>(done => { resolve = done; }));
    const view = render(<ReviewBatchUsage {...props} />);
    click();
    await scope();
    click(bill);
    const signal = vi.mocked(rpc).mock.calls[1][3];
    if (change === "close") click();
    else view.rerender(<ReviewBatchUsage {...props} {...{ [change === "team" ? "teamId" : change === "batch" ? "batchId" : change]: "changed" }} />);
    expect(signal?.aborted).toBe(true);
    await act(async () => resolve(billed()));
    expect(screen.queryByText(/月报|\$0.15/)).toBeNull();
    expect(rpc).toHaveBeenCalledTimes(2);
  });
