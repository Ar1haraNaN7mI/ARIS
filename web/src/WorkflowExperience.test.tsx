import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { KeiRouting } from "./KeiRouting";
import { WorkflowExperience, workflowSnapshot } from "./WorkflowExperience";
import type { Workflow, WorkflowGroup } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const parallel: WorkflowGroup = {
  intents: ["research", "writing"], adopted: 3, revise: 1,
  nodes: [
    { category: "research", depends_on: [] },
    { category: "research", depends_on: [] },
    { category: "review", depends_on: [0] },
    { category: "writing", depends_on: [1, 2] },
  ],
};
const chain: WorkflowGroup = {
  ...parallel, adopted: 1, revise: 0,
  nodes: parallel.nodes.map(({ category }, i) => ({ category, depends_on: i ? [i - 1] : [] })),
};
const solo: WorkflowGroup = {
  intents: ["writing"], adopted: 4, revise: 1, nodes: [{ category: "writing", depends_on: [] }],
};
const workspace = "/news";
const report = { workspace, learning_enabled: true, profiles: {}, workflows: [parallel, chain, solo] };
const record = (token: string, workflow?: Workflow) => ({
  token, workflow, team_name: token, agent_name: "主笔", team_id: token, agent_id: "author",
  run_id: token, category: "writing", rating: "adopted", model: "local", rated_at: "2026-12-01T00:00:00Z",
});
const history = { workspace, enabled: true, records: [record("专题", parallel), record("周刊", chain), record("早期记录")] };
const panel = (token = "one") => <KeiRouting token={token} busy={false} saved={{
  profiles: [], configured: true, base_url: "https://example.invalid",
}} />;
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
async function show() {
  render(panel());
  click("派工参考");
  fireEvent.click(await screen.findByText("分工经验 · 2 类任务"));
}

it("shows exact task combinations and direct edges for distinct full structures even with no current profiles", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(report);
  await show();
  const table = within(screen.getByRole("table", { name: "调研 + 写作的分工经验" }));
  expect(table.getByRole("row", { name: "4 人 3 1 75%" })).toBeTruthy();
  expect(table.getByRole("row", { name: "4 人 1 0 未满 3 个团队" })).toBeTruthy();
  expect(table.getByText("可并行")).toBeTruthy();
  const [fork, serial] = table.getAllByRole("group", { name: "调研 + 写作 · 4 人分工" });
  expect(within(fork).getAllByText("调研")).toHaveLength(2);
  expect(within(fork).getByText("接收 1")).toBeTruthy();
  expect(within(fork).getByText("接收 2、3")).toBeTruthy();
  expect(within(serial).queryByText("可并行")).toBeNull();
  fireEvent.change(screen.getByRole("combobox", { name: "任务组合" }), { target: { value: "写作" } });
  expect(screen.queryByText("可并行")).toBeNull();
  expect(screen.getByRole("row", { name: "1 人 4 1 80%" })).toBeTruthy();
  expect(screen.getByText("独立交付")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("opens only ratings of the exact graph, lets the user inspect it and clears a withdrawn snapshot despite refresh failure", async () => {
  let late!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(report).mockResolvedValueOnce(history)
    .mockImplementationOnce(() => new Promise(resolve => { late = resolve; }))
    .mockResolvedValueOnce({ ...history, records: history.records.slice(1) })
    .mockRejectedValueOnce(new Error("刷新失败"));
  await show();
  click("查看第 1 种分工的评价");
  await screen.findByText("专题 · 主笔");
  expect(screen.queryByText("周刊 · 主笔")).toBeNull();
  expect(screen.queryByText("早期记录 · 主笔")).toBeNull();
  fireEvent.click(screen.getByText("当时的分工 · 调研 + 写作 · 4 人"));
  expect(screen.getAllByText("接收 2、3")).toHaveLength(2);
  click("查看第 2 种分工的评价");
  expect(screen.getByText("周刊 · 主笔")).toBeTruthy();
  expect(screen.queryByText("专题 · 主笔")).toBeNull();
  click("清除分工筛选");
  expect(screen.getByText("早期记录 · 主笔")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
  click("刷新本地记录");
  click("撤销评价 · 专题 · 主笔 · local");
  expect((await screen.findByRole("alert")).textContent).toContain("刷新失败");
  expect(vi.mocked(rpc).mock.calls[2][3]?.aborted).toBe(true);
  await act(async () => late(report));
  expect(screen.queryByText(/分工经验/)).toBeNull();
  expect(screen.queryByText("专题 · 主笔")).toBeNull();
  expect(vi.mocked(rpc).mock.calls[3][2]).toEqual({ workspace, forget: "专题" });
});

it("shows the latest vote for each team before filtering, and restores an older one on retraction", async () => {
  const older = { ...record("旧稿", parallel), team_id: "专题", rating: "revise", rated_at: "2026-12-02T00:00:00Z" };
  vi.mocked(rpc).mockResolvedValueOnce(report)
    .mockResolvedValueOnce({ ...history, records: [history.records[0], older] })
    .mockResolvedValueOnce({ ...history, records: [older] })
    .mockResolvedValueOnce({ ...report, workflows: [{ ...parallel, adopted: 2, revise: 2 }] });
  await show();
  click("查看第 1 种分工的评价");
  await screen.findByText("该团队已有更新评价");
  expect(screen.getAllByText("本次计入分工统计")).toHaveLength(1);
  const selector = screen.getByLabelText("筛选交付评价");
  fireEvent.change(selector, { target: { value: "revise" } });
  expect(screen.queryByText("本次计入分工统计")).toBeNull();
  expect(screen.getByText("该团队已有更新评价")).toBeTruthy();
  fireEvent.change(selector, { target: { value: "" } });
  click("撤销评价 · 专题 · 主笔 · local");
  await screen.findByText("分工经验 · 1 类任务");
  expect(screen.getByText("旧稿 · 主笔")).toBeTruthy();
  expect(screen.getByText("本次计入分工统计")).toBeTruthy();
  expect(screen.queryByText("该团队已有更新评价")).toBeNull();
  fireEvent.click(screen.getByText("分工经验 · 1 类任务"));
  expect(screen.getByRole("row", { name: "4 人 2 2 50%" })).toBeTruthy();
});

it("keeps votes from the same graph and team separate across scopes, including unmarked earlier records", async () => {
  const focused: WorkflowGroup = { ...parallel, scope: "focused", adopted: 5 };
  const extended: WorkflowGroup = { ...parallel, scope: "extended", adopted: 7 };
  const condensed: WorkflowGroup = { ...parallel, scope: "condensed", adopted: 9 };
  const workflows = [focused, extended, condensed, parallel];
  const names = ["短稿", "长文", "简报", "旧稿"];
  const records = workflows.map((path, i) => ({ ...record(names[i], path), team_id: "同一个团队" }));
  vi.mocked(rpc).mockResolvedValueOnce({ ...report, workflows }).mockResolvedValueOnce({ ...history, records });
  render(panel());
  click("派工参考");
  fireEvent.click(await screen.findByText("分工经验 · 4 类任务"));
  const select = screen.getByLabelText("任务组合");
  for (const [i, scope] of ["单项或短篇", "多项、深度或长篇", "多项取材、精简交付", "规模未标明"].entries()) {
    const label = "调研 + 写作 · " + scope;
    const option = within(select).getByRole<HTMLOptionElement>("option", { name: label });
    fireEvent.change(select, { target: { value: option.value } });
    expect(screen.getByText(label + " · 1 种分工")).toBeTruthy();
    expect(screen.getByRole("row", { name: new RegExp("4 人 " + workflows[i].adopted + " 1") })).toBeTruthy();
    click("查看第 1 种分工的评价");
    expect(await screen.findByText(names[i] + " · 主笔")).toBeTruthy();
    expect(screen.getByText("仅看此分工 · " + label + " · 4 人")).toBeTruthy();
    expect(screen.getByText("本次计入分工统计")).toBeTruthy();
    expect(screen.getAllByRole("listitem")).toHaveLength(1);
    if (i < 3) expect(screen.getByText("当时的分工 · " + label + " · 4 人")).toBeTruthy();
  }
  click("清除分工筛选");
  const search = screen.getByLabelText("搜索交付评价");
  fireEvent.change(search, { target: { value: "精简交付" } });
  expect(screen.getByRole("listitem").textContent).toContain("简报 · 主笔");
  fireEvent.change(search, { target: { value: "规模未标明" } });
  expect(screen.getByRole("listitem").textContent).toContain("旧稿 · 主笔");
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("discards project-specific views on a project change and hides automatic learning with the setting disabled", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(report).mockResolvedValueOnce(history)
    .mockResolvedValueOnce({ ...report, learning_enabled: false, workspace: "/other" });
  const page = render(panel());
  click("派工参考");
  fireEvent.click(await screen.findByText(/分工经验/));
  click("查看第 1 种分工的评价");
  await screen.findByText("专题 · 主笔");
  page.rerender(panel("other"));
  expect(screen.queryByText("专题 · 主笔")).toBeNull();
  click("派工参考");
  await screen.findByText(/项目学习已关闭/);
  expect(screen.queryByText(/仅看此分工|分工经验/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("rejects disconnected, circular, ambiguous or corrupt graphs without affecting unrelated ratings", () => {
  const [source, , , writer] = parallel.nodes;
  const malformed = [
    { scope: "constructor" }, { scope: ["focused"] }, { scope: "future" }, { scope: null },
    { intents: [] }, { intents: ["review", "review"] }, { intents: ["general", "research"] },
    { intents: ["writing", "coding"] }, { intents: ["constructor"] }, { nodes: null }, { nodes: [] },
    { nodes: [source, source] }, { nodes: [source, writer] }, { nodes: [source, { ...writer, depends_on: [1] }] },
    { nodes: [source, { ...writer, depends_on: [0, 0] }] }, { nodes: [null] },
    { nodes: Array.from({ length: 9 }, (_, i) => ({ category: "analysis", depends_on: i ? [i - 1] : [] })) },
    { nodes: [{ category: "unknown", depends_on: [] }] },
  ];
  for (const data of malformed) expect(workflowSnapshot({ ...parallel, ...data } as Workflow)).toBeUndefined();
  expect(workflowSnapshot(solo, "review")).toBeUndefined();
  render(<WorkflowExperience values={[
    { ...parallel, adopted: -1 }, { ...chain, revise: 0.1 }, parallel, { ...parallel, revise: 4 },
    { ...solo, intents: ["general"] }, { ...solo, intents: ["general"] },
  ]} />);
  fireEvent.click(screen.getByText("分工经验 · 1 类任务"));
  expect(screen.getByText(/通用任务仅供查看/)).toBeTruthy();
  expect(screen.getAllByRole("rowheader")).toHaveLength(1);
});
