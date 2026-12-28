import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { watchAttentionChanges } from "../projectAttention";
import { RefreshEstimate } from "../RefreshEstimate";
import { MemoryNavigation } from "./MemoryNavigation";
import { ProjectMemory } from "./ProjectMemory";
import { ProjectQueue } from "./RefreshQueue";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); vi.useRealTimers(); });

const project = { token: "local", workspace: "/a" };
const memory = { memory_id: "rules", latest_updated_at: "2026-12-01T11:00:00.000002Z" };
function plan(id: string, name: string, high: number | null) {
  const usage = { calls: 2, attempts: 3, input_tokens: 4200, output_tokens: 500, cache_read_tokens: 50,
    matched_attempts: 0, billed_usd: null, low_usd: high, high_usd: high };
  const lane = {
    ...usage, agent_id: id, session_id: "agent-" + id, name: name + "负责人", turn_id: id,
    pricing: high == null ? "unknown_model" : "token", model: "model", previous_model: "model",
    model_changed: false, billing: "not_requested", billing_attempts: 3,
  };
  return { team_id: id, name, revision: id + "-rev", lanes: [lane],
    totals: { ...usage, roles: 1, priced_roles: high == null ? 0 : 1, usage_roles: 1, billed_roles: 0 } };
}
const teams = [plan("a", "调研", 0.1), plan("b", "发布", 0.2), plan("c", "评审", null)];
const preview = {
  workspace: project.workspace, ...memory, generated_at: "2026-12-01T12:30:00Z", with_billing: false,
  pricing: "ready", incomplete: false, skipped_teams: 0, teams,
  totals: { ...teams[0].totals, roles: 3, usage_roles: 3, priced_roles: 2, calls: 6, attempts: 9,
    low_usd: 0.3, high_usd: 0.3 },
};
const queue = {
  id: "queue", workspace: project.workspace, ...memory, concurrency: 3, status: "running",
  budget_usd: 0.3, high_usd: 0.30000000000000004, created_at: preview.generated_at, updated_at: preview.generated_at,
  items: teams.slice(0, 2).map(({ team_id, revision, name, totals }, i) => ({
    team_id, revision, name, roles: totals.roles, high_usd: totals.high_usd, message: "", status: i ? "pending" : "running",
  })),
};
const list = { workspace: project.workspace, entries: [
  { id: memory.memory_id, updated_at: memory.latest_updated_at, title: "产品口径", content: "测试", source: "user" },
], inject: true, generate: true };
const estimate = <RefreshEstimate {...project} target={memory} teams={teams} />;
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>("button", { name });
const select = (name: string) => fireEvent.click(screen.getByRole("checkbox", { name: "选择团队 · " + name }));
const budget = (value: string) => fireEvent.change(screen.getByLabelText("预估费用上限 USD"), { target: { value } });
const recent = "最近更新队列";

it("hides unrelated resume actions while scoped and refreshes attention only when the batch settles", async () => {
  vi.useFakeTimers();
  const changed = vi.fn();
  const stop = watchAttentionChanges(changed);
  try {
    vi.mocked(rpc).mockResolvedValueOnce({ queue }).mockResolvedValueOnce({ queue })
      .mockResolvedValueOnce({ queue: { ...queue, status: "stopped" } });
    const view = render(<ProjectQueue {...project} conversation={{ kind: "team", id: "a" }}>{null}</ProjectQueue>);
    await act(async () => fireEvent.click(button(recent)));
    await act(async () => vi.advanceTimersByTimeAsync(2500));
    expect(changed).not.toHaveBeenCalled();
    await act(async () => vi.advanceTimersByTimeAsync(2500));
    expect(screen.getByText(/最近队列包含其他会话/)).toBeTruthy();
    expect(screen.queryByText("检查未完成任务")).toBeNull();
    view.rerender(<ProjectQueue {...project}>{null}</ProjectQueue>);
    expect(button("检查未完成任务")).toBeTruthy();
    expect(changed.mock.calls).toEqual([[project.workspace, "activity"]]);
  } finally { stop(); }
});

it("previews source order using the complete quoted roster, including duplicate names, without changing dispatch selection", async () => {
  const ordered = [teams[1], { ...teams[0], name: "调研" }, { ...teams[2], name: "调研" }];
  vi.mocked(rpc).mockResolvedValueOnce({ ...preview, teams: [
    { ...ordered[0], after_teams: ["c", "a"] }, ...ordered.slice(1),
  ] });
  render(estimate);
  fireEvent.click(button("预估用量与费用"));
  await screen.findByText("同批先更新来源团队 · 调研 · c、调研 · a");
  select("发布");
  expect(screen.getByText("来源团队未选 · 调研 · c、调研 · a")).toBeTruthy();
  expect(button("开始更新所选 1 个团队").disabled).toBe(false);
  select("调研 · a");
  expect(screen.getByText("先更新来源团队 · 调研 · a。来源团队未选 · 调研 · c")).toBeTruthy();
  select("调研 · c");
  expect(screen.getByText("先更新来源团队 · 调研 · c、调研 · a")).toBeTruthy();
  expect(screen.getByRole("checkbox", { name: "选择团队 · 发布" }).getAttribute("aria-description"))
    .toBe("先更新来源团队 · 调研 · c、调研 · a");
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("removes finished teams from the wait reason, including when the reader has not started yet", async () => {
  vi.useFakeTimers();
  const progress = (a: string, c: string, b: string) => ({ queue: { ...queue, items: [
    { ...queue.items[1], after_teams: ["a", "c"], status: b },
    { ...queue.items[0], status: a },
    { ...queue.items[0], team_id: "c", name: "校对", status: c },
  ] } });
  vi.mocked(rpc).mockResolvedValueOnce(progress("running", "pending", "pending"))
    .mockResolvedValueOnce(progress("completed", "running", "pending"))
    .mockResolvedValueOnce(progress("completed", "completed", "pending"))
    .mockResolvedValueOnce(progress("completed", "completed", "running"));
  render(<ProjectQueue {...project}>{null}</ProjectQueue>);
  await act(async () => fireEvent.click(button(recent)));
  expect(screen.getByText("等待来源团队 · 调研、校对")).toBeTruthy();
  await act(async () => vi.advanceTimersByTimeAsync(2500));
  expect(screen.getByText("等待来源团队 · 校对")).toBeTruthy();
  for (let i = 0; i < 2; i++) {
    await act(async () => vi.advanceTimersByTimeAsync(2500));
    expect(screen.queryByText(/等待来源团队/)).toBeNull();
    expect(screen.getByText("来源团队已完成 · 调研、校对")).toBeTruthy();
  }
  expect(rpc).toHaveBeenCalledTimes(4);
});

it("distinguishes a skipped reader after a failed source from a team still waiting in the active queue", async () => {
  const items = [
    { ...queue.items[0], name: "年报", status: "failed" },
    { ...queue.items[1], name: "年报", status: "skipped", after_teams: ["a", "a", "b", "foreign"] },
  ];
  vi.mocked(rpc).mockResolvedValueOnce({ queue: { ...queue, items } });
  render(<ProjectQueue {...project}>{null}</ProjectQueue>);
  fireEvent.click(button(recent));
  await screen.findByText("来源团队未完成 · 年报 · a");
  expect(screen.getByText("已跳过")).toBeTruthy();
  expect(screen.queryByText(/等待来源团队|foreign/)).toBeNull();
});

it("requires explicit team selection, submits only reviewed revisions once and stops further dispatch", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(preview).mockResolvedValueOnce({ queue })
    .mockResolvedValueOnce({ queue: { ...queue, status: "stopping" } });
  render(estimate);
  fireEvent.click(button("预估用量与费用"));
  const boxes = await screen.findAllByRole<HTMLInputElement>("checkbox");
  expect(boxes).toHaveLength(3);
  expect(boxes.every(box => !box.checked)).toBe(true);
  expect(screen.queryByRole("button", { name: /开始更新/ })).toBeNull();
  select("调研");
  select("发布");
  const concurrent = screen.getByRole<HTMLSelectElement>("combobox", { name: "并发团队数" });
  expect(concurrent.value).toBe("2");
  expect(Array.from(concurrent.options).map(option => option.value)).toEqual(["1", "2", "3", "4"]);
  fireEvent.change(concurrent, { target: { value: "3" } });
  expect(screen.getByText(/已选 2 个团队 · 2 个角色 · 上次调用 4 次/)).toBeTruthy();
  expect(screen.getByText("预估上界合计 $0.30")).toBeTruthy();
  expect(screen.getByText(/不限制实际扣费/)).toBeTruthy();
  const start = button("开始更新所选 2 个团队");
  budget("-1");
  expect(start.disabled).toBe(true);
  budget("0.29");
  expect(start.disabled).toBe(true);
  expect(screen.getByRole("alert").textContent).toContain("超过上限");
  budget("0.3");
  expect(start.disabled).toBe(false);
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(start);
  fireEvent.click(start);
  await screen.findByText("更新中 · 已处理 0/2 个团队");
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith(project.token, "teams/startRefreshQueue", {
    ...memory, concurrency: 3, budget_usd: 0.3, revisions: [
      { team_id: "a", revision: "a-rev" }, { team_id: "b", revision: "b-rev" },
    ],
  }, expect.any(AbortSignal));
  expect(screen.getByText(/已启动的团队会继续执行/)).toBeTruthy();
  fireEvent.click(button("停止后续派发"));
  await screen.findByText(/等待已启动的团队结束/);
  expect(rpc).toHaveBeenLastCalledWith(project.token, "teams/stopRefreshQueue", { id: queue.id }, expect.any(AbortSignal));
  expect(screen.queryByRole("button", { name: "停止后续派发" })).toBeNull();
  expect(boxes.every(box => box.disabled)).toBe(true);
});

it("requires all selected roles to be priced only for a capped update and rejects a replaced plan", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(preview).mockResolvedValueOnce({ queue });
  render(estimate);
  fireEvent.click(button("预估用量与费用"));
  await screen.findByText("评审 · 1 个角色");
  select("评审");
  budget("20");
  expect(screen.getByRole("alert").textContent).toContain("未完整计价");
  expect(button("开始更新所选 1 个团队").disabled).toBe(true);
  expect(rpc).toHaveBeenCalledTimes(1);
  budget("");
  fireEvent.click(button("开始更新所选 1 个团队"));
  expect((await screen.findByRole("alert")).textContent).toContain("队列与本次更新不一致");
  expect(rpc).toHaveBeenLastCalledWith(project.token, "teams/startRefreshQueue", {
    ...memory, concurrency: 2, budget_usd: null, revisions: [{ team_id: "c", revision: "c-rev" }],
  }, expect.any(AbortSignal));
  expect(screen.queryByText(/已提交/)).toBeNull();
  expect(screen.queryByText(/启动时预估上界/)).toBeNull();
});

it("rounds the upper bound up and clears old selections on a new estimate", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...preview, teams: [plan("a", "调研", 0.000000001), ...teams.slice(1)] })
    .mockResolvedValueOnce(preview);
  render(estimate);
  fireEvent.click(button("预估用量与费用"));
  await screen.findByText("调研 · 1 个角色");
  select("调研");
  expect(screen.getByText("预估上界合计 $0.00000001")).toBeTruthy();
  fireEvent.click(button("重新估算"));
  expect((await screen.findByRole<HTMLInputElement>("checkbox", { name: "选择团队 · 调研" })).checked).toBe(false);
  expect(screen.queryByRole("button", { name: /开始更新/ })).toBeNull();
});

function inboxEstimate(rows = teams.slice(0, 2)) {
  const revisions = rows.map(({ team_id, revision }) => ({ team_id, revision }));
  const memories = [{ id: memory.memory_id, updated_at: memory.latest_updated_at }];
  return {
    view: <RefreshEstimate {...project} target={{ inbox: true, revisions }} teams={rows} />,
    quote: { ...preview, memory_id: null, latest_updated_at: null, inbox: true,
      teams: rows.map(team => ({ ...team, memories })) },
  };
}

it("keeps inbox opt-outs, concurrency and budget across repricing and failed retries, but never dispatches stale prices", async () => {
  const batch = inboxEstimate();
  const changed = inboxEstimate([plan("a", "调研", 0.13), teams[1]]);
  const saved = { ...queue, inbox: true, memory_id: "", latest_updated_at: "", concurrency: 4, budget_usd: 0.12,
    high_usd: 0.1, items: [{ ...queue.items[0], memories: batch.quote.teams[0].memories }] };
  vi.mocked(rpc).mockResolvedValueOnce(batch.quote).mockResolvedValueOnce(changed.quote)
    .mockRejectedValueOnce(new Error("暂时无法报价")).mockResolvedValueOnce(batch.quote)
    .mockResolvedValueOnce({ queue: saved });
  render(batch.view);
  fireEvent.click(button("预估所选团队用量与费用"));
  await screen.findByText(/本次派发名单 · 调研、发布/);
  select("发布");
  budget("0.12");
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "4" } });
  fireEvent.click(button("重新估算"));
  expect((await screen.findByRole("alert")).textContent).toContain("超过上限");
  expect(button("开始更新所选 1 个团队").disabled).toBe(true);
  fireEvent.click(button("重新估算"));
  expect(screen.queryByRole("button", { name: /开始更新/ })).toBeNull();
  await screen.findByText(/暂时无法报价/);
  expect(screen.queryByRole("button", { name: /开始更新/ })).toBeNull();
  fireEvent.click(button("重新估算"));
  await screen.findByText("本次派发名单 · 调研");
  expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "选择团队 · 发布" }).checked).toBe(false);
  expect(screen.getByLabelText<HTMLInputElement>("预估费用上限 USD").value).toBe("0.12");
  expect(screen.getByRole<HTMLSelectElement>("combobox").value).toBe("4");
  fireEvent.click(button("开始更新所选 1 个团队"));
  await screen.findByText("更新中 · 已处理 0/1 个团队");
  expect(rpc).toHaveBeenLastCalledWith(project.token, "teams/startInboxQueue", {
    revisions: [{ team_id: "a", revision: "a-rev" }], concurrency: 4, budget_usd: 0.12,
  }, expect.any(AbortSignal));
});

it("starts a different inbox team selection with fresh confirmation fields", async () => {
  const initial = inboxEstimate();
  const next = inboxEstimate([teams[1]]);
  vi.mocked(rpc).mockResolvedValueOnce(initial.quote).mockResolvedValueOnce(next.quote);
  const page = render(initial.view);
  fireEvent.click(button("预估所选团队用量与费用"));
  await screen.findByText(/本次派发名单 · 调研、发布/);
  select("发布");
  budget("1");
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "4" } });
  page.rerender(next.view);
  expect(screen.queryByRole("button", { name: /开始更新/ })).toBeNull();
  fireEvent.click(button("预估所选团队用量与费用"));
  await screen.findByText("本次派发名单 · 发布");
  expect(screen.getByLabelText<HTMLInputElement>("预估费用上限 USD").value).toBe("");
  expect(screen.getByRole<HTMLSelectElement>("combobox").value).toBe("2");
});

it("reopens a persisted queue with failure details and links the waiting team in the same project", async () => {
  const open = vi.fn();
  const saved = { ...queue, status: "partial", items: [
    { ...queue.items[0], status: "failed", message: "缺少源文件" },
    { ...queue.items[1], status: "waiting_input", message: "请补充渠道名称" },
  ] };
  vi.mocked(rpc).mockResolvedValueOnce(list).mockResolvedValueOnce({ queue: saved })
    .mockResolvedValueOnce({ conversations: [{ kind: "team", id: "b" }] });
  render(<MemoryNavigation.Provider value={{ open, busy: false }}><ProjectMemory {...project} /></MemoryNavigation.Provider>);
  await screen.findByText("产品口径");
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(button(recent));
  await screen.findByText("部分未完成 · 已处理 2/2 个团队");
  expect(rpc).toHaveBeenLastCalledWith(project.token, "teams/refreshQueue", {}, expect.any(AbortSignal));
  expect(screen.getByText("缺少源文件")).toBeTruthy();
  expect(screen.getByText("请补充渠道名称")).toBeTruthy();
  expect(screen.getByText("本次结束时 · 待补充信息")).toBeTruthy();
  expect(screen.getByText(/已在原会话补充信息/)).toBeTruthy();
  await act(async () => fireEvent.click(button("查看团队 · 发布")));
  expect(open).toHaveBeenCalledExactlyOnceWith(project.token, project.workspace, {
    kind: "team", id: "b", origin: {},
  }, undefined, expect.any(AbortSignal));
});

it("polls once per expanded project, blocks duplicate starts, and discards a late read on project switch", async () => {
  vi.useFakeTimers();
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce({ queue }).mockResolvedValueOnce(preview)
    .mockResolvedValueOnce({ queue }).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ queue });
  const view = render(<ProjectQueue {...project}>{estimate}{estimate}</ProjectQueue>);
  expect(screen.getAllByRole("button", { name: recent })).toHaveLength(1);
  await act(async () => fireEvent.click(button(recent)));
  await act(async () => fireEvent.click(screen.getAllByRole("button", { name: "预估用量与费用" })[0]));
  expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "选择团队 · 调研" }).disabled).toBe(true);
  await act(async () => vi.advanceTimersByTimeAsync(2500));
  expect(rpc).toHaveBeenCalledTimes(3);
  fireEvent.click(button(recent));
  await act(async () => vi.advanceTimersByTimeAsync(10000));
  expect(rpc).toHaveBeenCalledTimes(3);
  fireEvent.click(button(recent));
  const signal = vi.mocked(rpc).mock.calls[3][3];
  view.rerender(<ProjectQueue token="next" workspace="/b">{null}</ProjectQueue>);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish({ queue }));
  expect(screen.queryByText("调研")).toBeNull();
  await act(async () => fireEvent.click(button(recent)));
  expect(screen.getByRole("alert").textContent).toContain("队列与本次更新不一致");
  expect(screen.queryByText("调研")).toBeNull();
});

it("ignores a delayed poll after a stop and ends polling after the last started team finishes", async () => {
  vi.useFakeTimers();
  let late!: (value: unknown) => void;
  const stopped = {
    ...queue, status: "stopped", items: [
      { ...queue.items[0], status: "completed" }, { ...queue.items[1], status: "cancelled" },
    ],
  };
  vi.mocked(rpc).mockResolvedValueOnce({ queue }).mockImplementationOnce(() => new Promise(resolve => { late = resolve; }))
    .mockResolvedValueOnce({ queue: { ...queue, status: "stopping" } }).mockResolvedValueOnce({ queue: stopped });
  render(<ProjectQueue {...project}>{null}</ProjectQueue>);
  await act(async () => fireEvent.click(button(recent)));
  await act(async () => vi.advanceTimersByTimeAsync(2500));
  await act(async () => fireEvent.click(button("停止后续派发")));
  expect(vi.mocked(rpc).mock.calls[1][3]?.aborted).toBe(true);
  await act(async () => late({ queue }));
  expect(screen.getByText(/等待已启动的团队结束/)).toBeTruthy();
  await act(async () => vi.advanceTimersByTimeAsync(2500));
  expect(screen.getByText("已停止派发 · 已处理 2/2 个团队")).toBeTruthy();
  await act(async () => vi.advanceTimersByTimeAsync(15000));
  expect(rpc).toHaveBeenCalledTimes(4);
});

const previous = {
  ...queue, status: "partial", items: [
    { ...queue.items[0], status: "failed" }, { ...queue.items[1], status: "completed" },
    { ...queue.items[0], team_id: "c", name: "财务", status: "waiting_input" },
    { ...queue.items[0], team_id: "d", name: "评审", status: "cancelled" },
    { ...queue.items[0], team_id: "e", name: "归档", status: "skipped" },
  ],
};
const resumePlan = {
  id: previous.id, workspace: project.workspace, ...memory, concurrency: 3, budget_usd: 0.3,
  items: previous.items.map(({ team_id, name }, index) => ({
    team_id, name, mode: ["retry", "completed", "waiting_input", "pending", "blocked"][index],
    revision: index === 0 || index === 3 ? "new-" + team_id : null,
    remaining: index === 0 ? ["归纳", "编辑"] : index === 3 ? ["验稿"] : [],
    retained: index === 0 ? ["检索", "访谈"] : [], high_usd: index === 0 ? 0.08 : null,
    message: index === 2 ? "缺少渠道编号" : "",
  })),
};
const resumed = {
  ...previous, id: "next", resumed_from: previous.id, status: "completed",
  concurrency: 1, high_usd: 0.08, budget_usd: 0.09,
  items: previous.items.map((item, i) => i === 0
    ? { ...item, selected: true, revision: "new-a", status: "completed" }
    : { ...item, selected: false }),
};
const check = "检查未完成任务";
const confirm = "确认续办所选 1 个团队";

it("marks stopped source dependencies as historical during resume and uses the current preview when present", async () => {
  const saved = { ...previous, status: "stopped", items: previous.items.map(item => item.team_id === "d"
    ? { ...item, after_teams: ["a"] } : item) };
  vi.mocked(rpc).mockResolvedValueOnce({ queue: saved }).mockResolvedValueOnce(resumePlan)
    .mockResolvedValueOnce({ ...resumePlan, items: resumePlan.items.map(item => item.team_id === "d"
      ? { ...item, after_teams: [] } : item) });
  render(<ProjectQueue {...project}>{null}</ProjectQueue>);
  fireEvent.click(button(recent));
  await screen.findByText("来源团队未完成 · 调研");
  expect(screen.queryByText(/等待来源团队/)).toBeNull();
  fireEvent.click(button(check));
  await screen.findByText("上次来源团队 · 调研");
  select("评审");
  expect(button(confirm).disabled).toBe(false);
  fireEvent.click(button("重新检查未完成任务"));
  await screen.findByRole("button", { name: "返回队列" });
  expect(screen.queryByText(/来源团队/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("annotates only remaining roles with current and changed assignments in their original order", async () => {
  const items = resumePlan.items.map((item, i) => i === 0 ? {
    ...item, remaining: ["归纳", "编辑", "复核", "归档"], models: [
      { name: "编辑", model: "same", previous_model: "same" },
      { name: "归纳", model: "new", previous_model: "old" },
      { name: "复核", model: "first", previous_model: null },
      { name: "归档", model: null, previous_model: "old" },
      { name: "检索", model: "retained-model", previous_model: null },
    ],
  } : item);
  vi.mocked(rpc).mockResolvedValueOnce({ queue: previous }).mockResolvedValueOnce({ ...resumePlan, items });
  render(<ProjectQueue {...project}>{null}</ProjectQueue>);
  fireEvent.click(button(recent));
  fireEvent.click(await screen.findByRole("button", { name: check }));
  await screen.findByText("待办角色 · 归纳（old → new）、编辑（same）、复核（first）、归档（本次模型待确认）");
  expect(screen.getByText("待办角色 · 验稿")).toBeTruthy();
  expect(screen.getByText("保留交付 · 检索、访谈")).toBeTruthy();
  expect(screen.queryByText(/retained-model/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("checks remaining work on demand and only resumes explicitly chosen fresh revisions", async () => {
  const open = vi.fn();
  vi.mocked(rpc).mockResolvedValueOnce({ queue: previous }).mockResolvedValueOnce(resumePlan)
    .mockResolvedValueOnce({ queue: resumed });
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>
    <ProjectQueue {...project}>{null}</ProjectQueue>
  </MemoryNavigation.Provider>);
  fireEvent.click(button(recent));
  await screen.findByText(check);
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(button(check));
  await screen.findByText("保留交付 · 检索、访谈");
  expect(rpc).toHaveBeenLastCalledWith(project.token, "teams/previewRefreshResume",
    { id: previous.id }, expect.any(AbortSignal));
  expect(screen.getByText("待办角色 · 归纳、编辑")).toBeTruthy();
  expect(screen.getByText("剩余工作预估上界 $0.08")).toBeTruthy();
  expect(screen.getByText(/新预算只针对本次勾选的剩余工作/)).toBeTruthy();
  expect(button("去补充信息 · 财务").disabled).toBe(false);
  const boxes = screen.getAllByRole<HTMLInputElement>("checkbox");
  expect(boxes.every(box => !box.checked)).toBe(true);
  expect(boxes.map(box => box.disabled)).toEqual([false, true, true, false, true]);
  expect(screen.queryByRole("button", { name: /确认续办/ })).toBeNull();
  select("调研");
  expect(screen.getByText(/上次失败的角色会从本轮开头重新执行.*核对已提交的外部操作/)).toBeTruthy();
  expect(screen.getByText("已选 1 个团队 · 2 个角色")).toBeTruthy();
  expect(screen.getByLabelText<HTMLInputElement>("预估费用上限 USD").value).toBe("");
  expect(screen.getByRole<HTMLSelectElement>("combobox").value).toBe("3");
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "1" } });
  budget("0.09");
  select("评审");
  expect(screen.getByRole("alert").textContent).toContain("未完整计价");
  expect(button("确认续办所选 2 个团队").disabled).toBe(true);
  select("评审");
  expect(rpc).toHaveBeenCalledTimes(2);
  const start = button(confirm);
  fireEvent.click(start);
  fireEvent.click(start);
  await screen.findByText("本次续办 · 全部完成 · 已处理 1/1 个团队");
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith(project.token, "teams/resumeRefreshQueue", {
    id: previous.id, revisions: [{ team_id: "a", revision: "new-a" }], concurrency: 1, budget_usd: 0.09,
  }, expect.any(AbortSignal));
  expect(screen.getByText("上次状态 · 待补充信息")).toBeTruthy();
  expect(screen.getByText("上次状态 · 已取消")).toBeTruthy();
  expect(button(check).disabled).toBe(false);
  expect(open).not.toHaveBeenCalled();
});

it("rechecks stopped plans with no inherited selection, discards late checks and never launches on collapse", async () => {
  let resolve!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce({ queue: { ...previous, status: "stopped" } })
    .mockResolvedValueOnce(resumePlan).mockResolvedValueOnce(resumePlan)
    .mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  render(<ProjectQueue {...project}>{null}</ProjectQueue>);
  fireEvent.click(button(recent));
  fireEvent.click(await screen.findByRole("button", { name: check }));
  await screen.findByText("待办角色 · 验稿");
  select("评审");
  expect(button(confirm).disabled).toBe(false);
  fireEvent.click(button("重新检查未完成任务"));
  await screen.findByText("待办角色 · 验稿");
  expect(screen.queryByRole("button", { name: confirm })).toBeNull();
  fireEvent.click(button("重新检查未完成任务"));
  fireEvent.click(button(recent));
  expect(vi.mocked(rpc).mock.calls[3][3]?.aborted).toBe(true);
  await act(async () => resolve(resumePlan));
  expect(screen.queryByText("待办角色 · 验稿")).toBeNull();
  expect(vi.mocked(rpc).mock.calls.every(call => call[1] !== "teams/resumeRefreshQueue")).toBe(true);
});

it.each([
  { id: "newer" }, { workspace: "/b" }, { latest_updated_at: "newer" },
  { items: [resumePlan.items[0], resumePlan.items[0], ...resumePlan.items.slice(2)] },
])("rejects a mismatched or stale resume preview %#", async change => {
  vi.mocked(rpc).mockResolvedValueOnce({ queue: { ...previous, status: "interrupted" } })
    .mockResolvedValueOnce({ ...resumePlan, ...change });
  render(<ProjectQueue {...project}>{null}</ProjectQueue>);
  fireEvent.click(button(recent));
  fireEvent.click(await screen.findByRole("button", { name: check }));
  expect((await screen.findByRole("alert")).textContent).toContain("队列或记忆版本已变化");
  expect(screen.queryByRole("checkbox")).toBeNull();
});

it.each([
  { resumed_from: "another" },
  { items: resumed.items.map(item => ({ ...item, selected: true })) },
  { items: resumed.items.map(item => ({ ...item, revision: "old" })) },
])("rejects a continuation response from another plan %#", async change => {
  vi.mocked(rpc).mockResolvedValueOnce({ queue: previous }).mockResolvedValueOnce(resumePlan)
    .mockResolvedValueOnce({ queue: { ...resumed, ...change } });
  render(<ProjectQueue {...project}>{null}</ProjectQueue>);
  fireEvent.click(button(recent));
  fireEvent.click(await screen.findByRole("button", { name: check }));
  await screen.findByText("待办角色 · 验稿");
  select("调研");
  fireEvent.click(button(confirm));
  expect((await screen.findByRole("alert")).textContent).toContain("队列与本次更新不一致");
  expect(screen.queryByText(/本次续办 · 全部完成/)).toBeNull();
});
