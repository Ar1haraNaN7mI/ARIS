import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { RefreshEstimate } from "../RefreshEstimate";
import { MemoryInbox } from "./MemoryInbox";
import { ProjectMemory } from "./ProjectMemory";
import { ProjectQueue } from "./RefreshQueue";
import type { Delivery, Inbox, InboxSearch } from "./inboxItems";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); vi.useRealTimers(); });

const workspace = "/one";
const at = "2026-12-11T01:02:03.000001Z";
const scope = { token: "local", workspace };
const notes = ["时区", "折扣", "结算"].map((title, i) => ({ id: "n" + i, title, version: 3, updated_at: at, deleted: false }));
const stamps = notes.map(({ id, updated_at }) => ({ id, updated_at }));
function team(id: string, name: string, memories: Delivery["lanes"][number]["memories"]): Delivery {
  const role = { agent_id: id + "-agent", session_id: id + "-thread" };
  return { team_id: id, name, revision: id + "-revision", archived: false, plan: [role],
    lanes: [{ ...role, status: "affected", name: "编辑", files: [id + ".md"], memories }] };
}
const a = team("a", "调研", [
  { id: "n0", version: 2, relation: "cited", change: "memory_updated" },
  { id: "n1", version: 1, relation: "searched", change: "memory_updated" },
]);
const b = team("b", "推广", [{ id: "old-id", version: 1, relation: "searched", change: "memory_merged" }]);
const passive = team("c", "仅提供", [{ id: "n1", relation: "provided", change: "memory_provided" }]);
const report: Inbox = {
  workspace, generated_at: at, incomplete: false, warnings: [], notes, proposals: [], issues: [],
  teams: [a, b, a, passive, { ...a, name: "待补参", team_id: "blocked", blocked: "等待输入" },
    { ...b, name: "已归档", team_id: "past", archived: true }],
};
const totals = { calls: 1, attempts: 1, input_tokens: 70, output_tokens: 20, cache_read_tokens: 10, matched_attempts: 0,
  billed_usd: null, low_usd: 0.1, high_usd: 0.2, priced_roles: 1, roles: 1, usage_roles: 1, billed_roles: 0 };
function quoted(group: Delivery, memories: typeof stamps) {
  return { team_id: group.team_id, revision: group.revision, name: group.name, memories, totals,
    lanes: group.plan.map(role => ({ ...role, ...totals, name: "编辑", model: "m", previous_model: "m", turn_id: "t",
      pricing: "token", billing_attempts: 1, billing: "not_requested" })) };
}
const qa = quoted(a, stamps.slice(0, 2));
const qb = quoted(b, [stamps[2]]);
const estimate = { workspace, generated_at: at, inbox: true, memory_id: null, latest_updated_at: null, incomplete: false,
  with_billing: false, skipped_teams: 0, pricing: "ready", teams: [qb, qa],
  totals: { ...totals, roles: 2, calls: 2, attempts: 2, priced_roles: 2, low_usd: 0.2, high_usd: 0.4 } };
const revisions = estimate.teams.map(({ team_id, revision }) => ({ team_id, revision }));
const queue = {
  workspace, inbox: true, memory_id: "", latest_updated_at: "", id: "q", created_at: at, updated_at: at,
  status: "running", concurrency: 2, budget_usd: null, high_usd: 0.4,
  items: estimate.teams.map(({ team_id, name, revision, memories }, i) => ({
    team_id, name, revision, memories, roles: 1, high_usd: 0.2, message: "", status: i ? "pending" : "running",
  })),
};
const preview = { ...queue, items: queue.items.map((item, i) => ({
  ...item, mode: i ? "retry" : "completed", remaining: i ? ["编辑"] : [], retained: ["分析"], revision: i ? "fresh" : null,
})) };
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string | RegExp) => fireEvent.click(button(name));
const box = (name: string) => screen.getByRole<HTMLInputElement>("checkbox", { name });
const quote = "预估所选团队用量与费用";
const audit = "用 KEI Key 核对上次用量";
const selectAll = /全选当前结果/;
const queueTitle = "最近更新队列";
const launch = /开始更新所选/;
function Page({ path = workspace }: { path?: string }) {
  const [search, setSearch] = useState<InboxSearch>({ query: "", filter: "all" });
  return <MemoryInbox {...scope} workspace={path} search={search} onSearch={setSearch} onBack={vi.fn()}
    onEntry={vi.fn()} onHistory={vi.fn()} onProposal={vi.fn()} />;
}
async function show() {
  vi.mocked(rpc).mockResolvedValueOnce(report);
  const result = render(<Page />);
  await screen.findByRole("button", { name: selectAll });
  return result;
}
function choose() {
  fireEvent.click(box("加入批量估算 · 推广"));
  click(selectAll);
  click(quote);
}
const panel = <RefreshEstimate {...scope} target={{ inbox: true, revisions }} teams={estimate.teams} />;
const finished = { ...queue, status: "completed", items: queue.items.map(item => ({ ...item, status: "completed" })) };

it.each([false, true])("restores queue observation across dispatch history and still links notes after the last review closes (settled while away %s)", async settledAway => {
  const source = { ...notes[2], content: "每月结算", source: "user" };
  const history = { workspace, versions: [{ version: 3, entry: source, actor: { kind: "user", via: "panel" }, action: "edited" }] };
  let reads = 0;
  let scans = 0;
  let done = false;
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "projectMemory/list") return { workspace, entries: [source], inject: true, generate: true };
    if (method === "projectMemory/history") return history;
    if (method === "projectMemory/inbox") {
      scans++;
      // A merged target and finished team can both be absent from this index.
      return { ...report, teams: done ? [] : [b], notes: [] };
    }
    if (method === "teams/refreshQueue") {
      reads++;
      return { queue: done ? finished : queue };
    }
    throw Error(method);
  });
  render(<ProjectMemory {...scope} />);
  await screen.findByText(source.title);
  click("待审中心");
  await screen.findByRole("button", { name: selectAll });
  fireEvent.change(screen.getByLabelText("搜索待审事项"), { target: { value: "推广" } });
  click(queueTitle);
  const first = (await screen.findAllByRole("button", { name: "查看派工依据 · 1" }))[0];
  fireEvent.click(first);
  await screen.findByText("派工依据");
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/history", { id: source.id }, expect.any(AbortSignal));
  done = settledAway;
  vi.useFakeTimers();
  await act(async () => click("返回待审中心"));
  expect(button(queueTitle).getAttribute("aria-expanded")).toBe("true");
  expect(reads).toBe(2);
  done = true;
  await act(async () => vi.advanceTimersByTimeAsync(2500));
  expect(screen.getByRole<HTMLInputElement>("searchbox").value).toBe("推广");
  expect(screen.getByText("没有匹配的待审事项")).toBeTruthy();
  expect(screen.getByText(/全部完成 · 已处理 2\/2/)).toBeTruthy();
  await act(async () => vi.advanceTimersByTimeAsync(15000));
  expect(reads).toBe(settledAway ? 2 : 3);
  expect(scans).toBe(3);
  const next = screen.getAllByRole("button", { name: "查看派工依据 · 1" })[0];
  await act(async () => fireEvent.click(next));
  expect(screen.getByText("派工依据")).toBeTruthy();
});

it("refreshes the filtered review list once after running and stopping, so select-all uses only the latest remaining plan", async () => {
  await show();
  vi.useFakeTimers();
  const revised = { ...b, revision: "still-pending" };
  vi.mocked(rpc).mockResolvedValueOnce({ queue }).mockResolvedValueOnce({ queue: { ...queue, status: "stopping" } })
    .mockResolvedValueOnce({ queue: finished }).mockResolvedValueOnce({ ...report, teams: [revised] })
    .mockResolvedValueOnce({ ...estimate, teams: [{ ...qb, revision: revised.revision }], totals });
  fireEvent.change(screen.getByLabelText("搜索待审事项"), { target: { value: ".md" } });
  click(/^可更新 /);
  await act(async () => click(queueTitle));
  await act(async () => vi.advanceTimersByTimeAsync(2500));
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual(["projectMemory/inbox", "teams/refreshQueue", "teams/refreshQueue"]);
  await act(async () => vi.advanceTimersByTimeAsync(2500));
  await act(async () => vi.advanceTimersByTimeAsync(20000));
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual([
    "projectMemory/inbox", "teams/refreshQueue", "teams/refreshQueue", "teams/refreshQueue", "projectMemory/inbox",
  ]);
  expect(screen.getByRole<HTMLInputElement>("searchbox").value).toBe(".md");
  expect(button("可更新 1").getAttribute("aria-pressed")).toBe("true");
  click(selectAll);
  await act(async () => click(quote));
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/estimateInbox",
    { revisions: [{ team_id: "b", revision: "still-pending" }], with_billing: false }, expect.any(AbortSignal));
});

it("reloads on an immediately completed start, without polling an idle project or re-reading when merely opening a terminal queue", async () => {
  await show();
  vi.useFakeTimers();
  vi.mocked(rpc).mockResolvedValueOnce({ queue: null }).mockResolvedValueOnce(estimate)
    .mockResolvedValueOnce({ queue: finished }).mockResolvedValueOnce({ ...report, teams: [] }).mockResolvedValueOnce({ queue: finished });
  await act(async () => vi.advanceTimersByTimeAsync(30000));
  expect(rpc).toHaveBeenCalledTimes(1);
  await act(async () => click(queueTitle));
  await act(async () => vi.advanceTimersByTimeAsync(30000));
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(box("加入批量估算 · 推广"));
  click(selectAll);
  await act(async () => click(quote));
  await act(async () => click(launch));
  expect(screen.getByText("本项目暂无待审事项。")).toBeTruthy();
  click(queueTitle);
  await act(async () => click(queueTitle));
  await act(async () => vi.advanceTimersByTimeAsync(30000));
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual([
    "projectMemory/inbox", "teams/refreshQueue", "teams/estimateInbox", "teams/startInboxQueue", "projectMemory/inbox", "teams/refreshQueue",
  ]);
});

it("defers a terminal transition discovered on re-open until the panel is idle", async () => {
  vi.useFakeTimers();
  const onFinished = vi.fn();
  const widget = (blocked: boolean) => <ProjectQueue {...scope} blocked={blocked} onFinished={onFinished}>{null}</ProjectQueue>;
  vi.mocked(rpc).mockResolvedValueOnce({ queue }).mockResolvedValueOnce({ queue: finished });
  const page = render(widget(false));
  await act(async () => click(queueTitle));
  click(queueTitle);
  await act(async () => vi.advanceTimersByTimeAsync(30000));
  expect(rpc).toHaveBeenCalledTimes(1);
  page.rerender(widget(true));
  await act(async () => click(queueTitle));
  expect(onFinished).not.toHaveBeenCalled();
  page.rerender(widget(false));
  page.rerender(widget(true));
  page.rerender(widget(false));
  expect(onFinished).toHaveBeenCalledOnce();
});

it("keeps a short disambiguator for same-name teams through ID search, confirmation and queue tracking", async () => {
  const name = "复核";
  const left = { ...a, team_id: "sample-project-1111", name };
  const right = { ...b, team_id: "sample-project-2222", name };
  const label = name + " · sample…2222";
  const result = quoted(right, [stamps[2]]);
  const active = { ...queue, items: [{ ...queue.items[0], name, team_id: right.team_id }] };
  vi.mocked(rpc).mockResolvedValueOnce({ ...report, teams: [left, right] })
    .mockResolvedValueOnce({ ...estimate, teams: [result], totals }).mockResolvedValueOnce({ queue: active });
  render(<Page />);
  await screen.findByRole("button", { name: selectAll });
  expect(box("加入批量估算 · 复核 · sample…1111")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("搜索待审事项"), { target: { value: right.team_id } });
  expect(screen.getAllByRole("checkbox")).toHaveLength(1);
  fireEvent.click(box("加入批量估算 · " + label));
  click(quote);
  await screen.findByText("本次派发名单 · " + label);
  expect(box("选择团队 · " + label).title).toBe(right.team_id);
  click(launch);
  await screen.findByText(/更新中 · 已处理/);
  expect(screen.getAllByTitle(right.team_id).filter(el => el.textContent === label)).toHaveLength(2);
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/startInboxQueue", {
    revisions: [{ team_id: right.team_id, revision: right.revision }], concurrency: 2, budget_usd: null,
  }, expect.any(AbortSignal));
});

it("combines distinct teams in click order, preserves opt-outs across billing and submits only explicitly confirmed revisions", async () => {
  await show();
  expect(screen.getAllByRole("checkbox")).toHaveLength(2);
  expect(rpc).toHaveBeenCalledTimes(1);
  const accepted = { ...queue, concurrency: 3, budget_usd: 0.25, items: [queue.items[1]] };
  vi.mocked(rpc).mockResolvedValueOnce(estimate).mockResolvedValueOnce({ ...estimate, with_billing: true })
    .mockResolvedValueOnce({ queue: accepted });
  choose();
  await screen.findByText("本次派发名单 · 推广、调研");
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/estimateInbox", { revisions, with_billing: false }, expect.any(AbortSignal));
  expect(screen.getByText("估算清单 · 2 个团队 · 2 个角色")).toBeTruthy();
  expect(box("选择团队 · 推广").checked).toBe(true);
  fireEvent.click(box("选择团队 · 推广"));
  fireEvent.change(screen.getByLabelText("并发团队数"), { target: { value: "3" } });
  const budget = screen.getByLabelText("预估费用上限 USD");
  fireEvent.change(budget, { target: { value: "0.19" } });
  expect(button(launch).disabled).toBe(true);
  fireEvent.change(budget, { target: { value: "0.25" } });
  click(audit);
  await screen.findAllByText(/上次用量折算/);
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/estimateInbox", { revisions, with_billing: true }, expect.any(AbortSignal));
  expect(screen.getByText("本次派发名单 · 调研")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(3);
  click("开始更新所选 1 个团队");
  await screen.findByText("关联 2 条记忆");
  expect(button("查看派工依据 · 时区").disabled).toBe(false);
  expect(button("查看派工依据 · 折扣").disabled).toBe(false);
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/startInboxQueue", {
    revisions: [revisions[1]], concurrency: 3, budget_usd: 0.25,
  }, expect.any(AbortSignal));
  expect(screen.queryByRole("button", { name: launch })).toBeNull();
  expect(box("加入批量估算 · 推广").disabled).toBe(true);
});

it("limits select-all to visible teams, resets quotes on filters, list refresh and project switches", async () => {
  const page = await show();
  const find = (value: string) => fireEvent.change(screen.getByLabelText("搜索待审事项"), { target: { value } });
  find("b.md");
  click(selectAll);
  expect(screen.getByText("估算清单 · 1 个团队 · 1 个角色")).toBeTruthy();
  click("清空选择");
  expect(screen.queryByRole("button", { name: quote })).toBeNull();
  let finish!: (result: unknown) => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click(selectAll);
  click(quote);
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/estimateInbox",
    { revisions: [revisions[0]], with_billing: false }, expect.any(AbortSignal));
  const signal = vi.mocked(rpc).mock.calls[1][3];
  find("");
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(estimate));
  expect(screen.queryByRole("button", { name: quote })).toBeNull();
  vi.mocked(rpc).mockResolvedValueOnce(estimate).mockResolvedValueOnce(report);
  choose();
  await screen.findByRole("button", { name: launch });
  click(/^可更新 /);
  expect(screen.queryByRole("button", { name: launch })).toBeNull();
  click(selectAll);
  click("刷新待审中心");
  await screen.findByRole("button", { name: selectAll });
  expect(screen.queryByRole("button", { name: quote })).toBeNull();
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(() => {}))
    .mockResolvedValueOnce({ ...report, workspace: "/next" });
  choose();
  const old = vi.mocked(rpc).mock.calls.at(-1)?.[3];
  page.rerender(<Page path="/next" />);
  expect(old?.aborted).toBe(true);
  await screen.findByRole("button", { name: selectAll });
  expect(screen.queryByRole("button", { name: quote })).toBeNull();
  expect(vi.mocked(rpc).mock.calls.some(call => call[1].includes("start"))).toBe(false);
});

it.each([
  { workspace: "/other" }, { inbox: false }, { teams: [qa, qb] }, { teams: [qb] },
  { teams: [qb, { ...qa, revision: "wrong" }] }, { teams: [qb, { ...qa, lanes: [{ ...qa.lanes[0], session_id: "wrong" }] }] },
  { teams: [qb, { ...qa, memories: [] }] }, { teams: [qb, { ...qa, memories: [stamps[0], stamps[0]] }] },
  { teams: [qb, { ...qa, memories: [{ ...stamps[2], updated_at: "stale" }] }] },
])("rejects inconsistent team quotes before offering dispatch %#", async patch => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...estimate, ...patch });
  render(panel);
  click(quote);
  await screen.findByText(/估算与当前交付不一致/);
  expect(screen.queryByRole("button", { name: launch })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each(["billing", "start"])("consumes a quote if %s returns a different memory version", async operation => {
  const changed = [{ ...stamps[0], updated_at: "new" }, stamps[1]];
  vi.mocked(rpc).mockResolvedValueOnce(estimate).mockResolvedValueOnce(operation === "billing"
    ? { ...estimate, with_billing: true, teams: [qb, { ...qa, memories: changed }] }
    : { queue: { ...queue, items: [queue.items[0], { ...queue.items[1], memories: changed }] } });
  render(panel);
  click(quote);
  await screen.findByRole("button", { name: launch });
  click(operation === "billing" ? audit : launch);
  await screen.findByRole("alert");
  expect(screen.queryByRole("button", { name: launch })).toBeNull();
  expect(screen.queryByText(/已提交，进度/)).toBeNull();
});

it("stops a project queue and previews only explicitly selected pending work for an inbox resume", async () => {
  const stopped = { ...queue, status: "stopped" };
  const resumed = { ...queue, id: "next", resumed_from: queue.id, status: "completed", items: [
    { ...queue.items[0], selected: false, status: "completed" },
    { ...queue.items[1], revision: "fresh", status: "completed" },
  ] };
  vi.mocked(rpc).mockResolvedValueOnce({ queue }).mockResolvedValueOnce({ queue: stopped })
    .mockResolvedValueOnce(preview).mockResolvedValueOnce({ queue: resumed });
  render(<ProjectQueue {...scope} titles={notes}>{null}</ProjectQueue>);
  click(queueTitle);
  fireEvent.click(await screen.findByRole("button", { name: "停止后续派发" }));
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/stopRefreshQueue", { id: queue.id }, expect.any(AbortSignal));
  fireEvent.click(await screen.findByRole("button", { name: "检查未完成任务" }));
  await screen.findByText("待办角色 · 编辑");
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/previewRefreshResume", { id: queue.id }, expect.any(AbortSignal));
  expect(box("选择团队 · 推广").disabled).toBe(true);
  expect(box("选择团队 · 调研").checked).toBe(false);
  fireEvent.click(box("选择团队 · 调研"));
  click("确认续办所选 1 个团队");
  await screen.findByText(/本次续办 · 全部完成 · 已处理 1\/1/);
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/resumeRefreshQueue", {
    id: "q", revisions: [{ team_id: "a", revision: "fresh" }], concurrency: 2, budget_usd: null,
  }, expect.any(AbortSignal));
});

it("rejects a resume preview with shifted targets even if the team IDs still match", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ queue: { ...queue, status: "partial" } })
    .mockResolvedValueOnce({ ...preview, items: [preview.items[0], { ...preview.items[1], memories: stamps.slice(1) }] });
  render(<ProjectQueue {...scope}>{null}</ProjectQueue>);
  click(queueTitle);
  fireEvent.click(await screen.findByRole("button", { name: "检查未完成任务" }));
  await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("队列或记忆版本已变化"));
  expect(screen.queryByRole("checkbox")).toBeNull();
});
