import { StrictMode, useState, type ComponentProps } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { SettingsCenter } from "../SettingsCenter";
import { MemoryNavigation } from "./MemoryNavigation";
import ProjectUsage from "./ProjectUsage";
import { readProjectUsage, type Metrics, type ProjectReport } from "./projectUsageApi";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:\\ARIS\\月报";
const token = "local";
const snapshot = "a".repeat(64);
const tasks = { completed: 3, active: 2, failed: 1, cancelled: 1 };
function report(billing = false): ProjectReport {
  const totals = (n: number, paid = 0): Metrics => ({
    calls: 1, attempts: n, successful: paid, retries: n - paid, fallbacks: n - paid, timeouts: n - paid,
    elapsed_ms: n * 330, token_samples: paid, input_tokens: paid * 850, output_tokens: paid * 170,
    cache_samples: paid, cache_read_tokens: paid * 90, priced_attempts: paid,
    low_usd: paid ? 0.12 : null, high_usd: paid ? 0.14 : null, billing_attempts: n,
    unconfigured_attempts: 0, unavailable_attempts: 0,
    matched_attempts: billing ? paid : 0, billed_usd: billing && paid ? 0.13 : null,
  });
  return { workspace, days: 7, snapshot, with_billing: billing, legacy_records: 2, incomplete: true,
    as_of: billing ? "2026-08-18T04:13:14Z" : "2026-08-18T04:11:00Z", prices_at: "2026-08-17T03:22:33Z",
    totals: totals(2, 1), tasks, conversations: [
      { kind: "team", id: "t1", name: "月报编写", archived: false, totals: totals(2, 1), tasks,
        lanes: [{ session_id: "session", agent_id: "writer", name: "主笔", stage: "worker",
          models: ["alpha", "beta"], tasks, totals: totals(2, 1) }] },
    ], models: [
      { name: "alpha", reported: ["provider-original"], totals: totals(1) },
      { name: "beta", reported: ["provider-actual"], totals: totals(1, 1) },
    ], daily: [
      { date: "2026-08-17", totals: totals(1) }, { date: "2026-08-18", totals: totals(1, 1) },
    ] };
}
const local = { workspace, days: 7, with_billing: false };
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const bill = "核对 KEI 费用";
const view = <ProjectUsage token={token} workspace={workspace} />;
const initial = () => screen.findByText("月报编写");

// One unmatched attempt belongs to the first day, first model and team's
// only lane. Populate every partition to test attribution independently.
function unmatchedRows(data: ProjectReport) {
  const team = data.conversations[0];
  return [data.totals, team.totals, team.lanes[0].totals, data.daily[0].totals, data.models[0].totals];
}

it("distinguishes historical IDs, missing local credentials, unavailable rates and unmatched logs per model", async () => {
  const missing = report(true);
  const unavailable = report(true);
  for (const m of unmatchedRows(missing)) m.unconfigured_attempts = 1;
  for (const m of unmatchedRows(unavailable)) m.unavailable_attempts = 1;
  vi.mocked(rpc).mockResolvedValueOnce(report()).mockResolvedValueOnce(missing)
    .mockResolvedValueOnce(unavailable).mockResolvedValueOnce(report(true));
  render(view);
  await initial();
  const fees = within(screen.getByRole("region", { name: "KEI 费用" }));
  expect(fees.getByText("有历史核对编号 2/2 次请求")).toBeTruthy();
  expect(fees.queryByText(/本机配置可查/)).toBeNull();
  expect(screen.getByText(/备用模型请求 1 次（含协议重试）/)).toBeTruthy();
  click(bill);
  expect(await fees.findByText(/本机配置可查 1 次 · 缺少对应档案或可用 Key 1 次/)).toBeTruthy();
  expect(fees.queryByText(/日志未匹配/)).toBeNull();
  click("模型");
  const alpha = screen.getByText("alpha");
  fireEvent.click(alpha);
  const model = within(alpha.closest("details")!);
  expect(await model.findByText(/本机配置可查 0 次 · 缺少对应档案或可用 Key 1 次/)).toBeTruthy();
  click("重新核对 KEI 费用");
  expect(await fees.findByText(/本机配置可查 2 次 · 日志或折算信息暂不可用 1 次/)).toBeTruthy();
  expect(model.getByText(/日志或折算信息暂不可用 1 次/)).toBeTruthy();
  click("重新核对 KEI 费用");
  expect(await fees.findByText(/本机配置可查 2 次 · 日志未匹配 1 次/)).toBeTruthy();
  expect(model.getByText(/日志未匹配 1 次/)).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.slice(1).map(c => c[2])).toEqual(
    Array(3).fill({ ...local, with_billing: true, snapshot }));
});

it.each(["local missing", "local unavailable", "overlap", "negative", "fraction", "missing field",
  "model sum", "day sum", "lane sum", "historical IDs"])("rejects invalid reconciliation counts (%s)", async scenario => {
  const billing = !scenario.startsWith("local");
  const result = report(billing);
  for (const m of unmatchedRows(result)) {
    if (scenario === "local missing" || scenario === "overlap") m.unconfigured_attempts = 1;
    if (scenario === "local unavailable" || scenario === "overlap") m.unavailable_attempts = 1;
    if (scenario === "negative") m.unconfigured_attempts = -1;
    if (scenario === "fraction") m.unavailable_attempts = 0.5;
    if (scenario === "missing field") Reflect.deleteProperty(m, "unavailable_attempts");
    if (scenario === "historical IDs") m.billing_attempts--;
  }
  if (scenario === "model sum") result.models[0].totals.unconfigured_attempts = 1;
  if (scenario === "day sum") result.daily[0].totals.unavailable_attempts = 1;
  if (scenario === "lane sum") result.conversations[0].lanes[0].totals.unavailable_attempts = 1;
  vi.mocked(rpc).mockResolvedValueOnce(result);
  await expect(readProjectUsage(token, workspace, 7, new AbortController().signal, billing ? report() : undefined))
    .rejects.toThrow("不一致");
});

it("opens from the project shortcut, keeps old storage separate and reads local project usage only", async () => {
  const harness = { data: { token, workspace, model: { name: "stub" }, skills: [],
    profile: { username: "用户", badge_id: "local" } } } as unknown as ComponentProps<typeof SettingsCenter>["harness"];
  function Settings() {
    const [open, setOpen] = useState(false);
    return <SettingsCenter harness={harness} open={open} onOpenChange={setOpen} />;
  }
  vi.mocked(rpc).mockImplementation(async (_, method) => {
    if (method === "usage/project") return report();
    if (method === "settings/get") return { settings: {}, effective: {}, usage: { session_count: 85 } };
    if (method === "sessions/list") return { sessions: [] };
    if (method === "memory/list") return { memories: [], total: 0, feedback: [], feedback_total: 0 };
    throw new Error(method);
  });
  render(<Settings />);
  expect(rpc).not.toHaveBeenCalled();
  act(() => { window.dispatchEvent(new Event("aris-open-project-usage")); });
  await screen.findByText("月报编写", {}, { timeout: 5000 });
  expect(screen.getByText("85").closest("details")?.open).toBe(false);
  expect(vi.mocked(rpc).mock.calls.filter(c => c[1] === "usage/project").map(c => c[2])).toEqual([local]);
});

it("separates task and model outcomes, shows partial coverage and never replays billing on local refresh", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(report()).mockResolvedValueOnce(report(true)).mockResolvedValueOnce(report());
  render(<StrictMode>{view}</StrictMode>);
  await initial();
  expect(rpc).toHaveBeenCalledExactlyOnceWith(token, "usage/project", local, expect.any(AbortSignal));
  expect(screen.getByText("50%")).toBeTruthy();
  expect(screen.getByText("项目任务 · 全部时间")).toBeTruthy();
  expect(screen.getByText("已结束任务完成率 60%")).toBeTruthy();
  expect(screen.getByText(/2 条旧记录/)).toBeTruthy();
  expect(screen.getByText("1,020 · 部分")).toBeTruthy();
  click("2026-08-17 · 1 次请求");
  expect(screen.getByText("2026-08-17 · 1 次请求 · 成功 0 次")).toBeTruthy();
  click("模型");
  fireEvent.change(screen.getByLabelText("搜索用量明细"), { target: { value: "provider-actual" } });
  expect(screen.getByText("beta")).toBeTruthy();
  expect(screen.queryByText("alpha")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
  click(bill);
  expect(await screen.findByText("小计 $0.13")).toBeTruthy();
  expect(screen.getByText("已匹配 1/2 次请求")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith(token, "usage/project", { ...local, with_billing: true, snapshot }, expect.any(AbortSignal));
  click("刷新项目用量");
  await waitFor(() => expect(screen.queryByText("小计 $0.13")).toBeNull());
  expect(vi.mocked(rpc).mock.calls.at(-1)?.[2]).toEqual(local);
});

it.each(["project", "period", "close"])("drops in-flight billing on %s changes", async change => {
  let reply!: (data: unknown) => void;
  const nextWorkspace = "D:\\Other";
  const next = report();
  if (change === "project") {
    next.workspace = nextWorkspace;
    next.conversations[0].name = "竞品调研";
  } else next.days = 30;
  vi.mocked(rpc).mockResolvedValueOnce(report())
    .mockImplementationOnce(() => new Promise(resolve => { reply = resolve; }))
    .mockResolvedValueOnce(next);
  const root = render(view);
  await initial();
  click(bill);
  const signal = vi.mocked(rpc).mock.calls[1][3];
  if (change === "project") root.rerender(<ProjectUsage token="second" workspace={nextWorkspace} />);
  else if (change === "period") fireEvent.change(screen.getByLabelText("用量时间范围"), { target: { value: "30" } });
  else root.unmount();
  expect(signal?.aborted).toBe(true);
  await act(async () => reply(report(true)));
  expect(screen.queryByText("小计 $0.13")).toBeNull();
  if (change !== "close") {
    await screen.findByText(next.conversations[0].name);
    if (change === "project") expect(screen.queryByText("月报编写")).toBeNull();
    expect(vi.mocked(rpc).mock.calls[2][2]).toEqual({ ...local,
      ...(change === "project" ? { workspace: nextWorkspace } : { days: 30 }) });
  }
});

it.each(["workspace", "snapshot", "charges", "owner", "date", "double"])("rejects mismatched billing (%s)", async changed => {
  const result = report(true);
  if (changed === "workspace") result.workspace += "b";
  if (changed === "snapshot") result.snapshot = "b".repeat(64);
  if (changed === "charges") result.totals.billed_usd = 1;
  if (changed === "owner") result.conversations[0].lanes[0].session_id = "substitute";
  if (changed === "date") result.daily[0].date = "2026-08-02";
  if (changed === "double") result.models.push(result.models[0]);
  vi.mocked(rpc).mockResolvedValueOnce(report()).mockResolvedValueOnce(result);
  render(view);
  await initial();
  click(bill);
  expect((await screen.findByRole("alert")).textContent).toContain("不一致");
  expect(screen.queryByText("小计 $0.13")).toBeNull();
});

it("recovers from a local failure, preserving a genuine empty state without a fee lookup", async () => {
  const empty = report();
  for (const k of Object.keys(empty.totals) as (keyof Metrics)[]) {
    if (typeof empty.totals[k] === "number") empty.totals[k] = 0;
  }
  empty.totals.low_usd = empty.totals.high_usd = null;
  empty.conversations = [];
  empty.models = [];
  empty.daily = [];
  empty.tasks = { completed: 0, active: 0, failed: 0, cancelled: 0 };
  vi.mocked(rpc).mockRejectedValueOnce(new Error("暂时无法读取")).mockResolvedValueOnce(empty);
  render(view);
  await screen.findByText("暂时无法读取");
  click("刷新项目用量");
  expect(await screen.findByText("这段时间没有模型请求回执。")).toBeTruthy();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
});

it.each(["team", "roster", "archived", "chat", "admin"])("checks the precise project and session before navigation (%s)", async kind => {
  const data = report();
  const c = data.conversations[0];
  const lane = c.lanes[0];
  const chat = kind === "chat";
  const admin = kind === "admin";
  if (chat) { c.kind = "chat"; c.id = "session"; lane.stage = "chat"; lane.agent_id = null; }
  if (admin) { lane.stage = "admin"; lane.agent_id = null; }
  const open = vi.fn().mockResolvedValue(undefined);
  vi.mocked(rpc).mockResolvedValueOnce(data)
    .mockResolvedValueOnce({ conversations: [{ kind: c.kind, id: c.id, archived: kind === "archived" }] })
    .mockResolvedValueOnce({ team: { id: c.id, agents: admin ? [] :
      [{ id: "writer", session_id: kind === "roster" ? "changed" : "session" }],
      admin: admin ? { session_id: "session", phase: "done" } : undefined } });
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>{view}</MemoryNavigation.Provider>);
  await initial();
  click("智能体");
  fireEvent.click(screen.getByText("主笔"));
  fireEvent.click(await screen.findByRole("button", { name: chat ? "打开来源会话" : "打开智能体会话" }));
  expect(rpc).toHaveBeenCalledWith(token, "projects/history", { path: workspace, all: true }, expect.any(AbortSignal));
  if (kind === "roster" || kind === "archived") {
    expect((await screen.findByRole("alert")).textContent).toContain(kind === "roster" ? "已变化" : "已归档");
    expect(open).not.toHaveBeenCalled();
    return;
  }
  await waitFor(() => expect(open).toHaveBeenCalledWith(token, workspace, {
    kind: c.kind, id: c.id, origin: chat ? { session: "session" } :
      { session: "session", agent: admin ? "__aris_admin_conversation__" : "writer" },
  }, undefined, expect.any(AbortSignal)));
});
