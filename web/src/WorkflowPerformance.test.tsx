import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { WorkflowExperience, WorkflowPreviewRows } from "./WorkflowExperience";
import type { WorkflowGroup, WorkflowMode } from "./teamTypes";

afterEach(cleanup);

const solo: WorkflowGroup = {
  intents: ["research", "writing"], nodes: [{ category: "writing", depends_on: [] }],
  adopted: 5, revise: 1, modes: [{ mode: "solo", adopted: 3, revise: 1, median_ms: 63320,
    median_requests: 2, median_tokens: 12600, median_cost_microusd: 120000 }],
};
const concurrent: WorkflowMode = { mode: "parallel", adopted: 4, revise: 0, median_ms: 810,
  median_requests: 5, median_tokens: 0, median_cost_microusd: 0, preferred: true };
const queued: WorkflowMode = { mode: "serial", adopted: 1, revise: 1, median_ms: 5210,
  median_requests: 4, median_tokens: null };
const team: WorkflowGroup = {
  intents: solo.intents, nodes: [
    { category: "research", depends_on: [] }, { category: "review", depends_on: [] },
    { category: "writing", depends_on: [0, 1] },
  ],
  adopted: 6, revise: 2, modes: [queued, concurrent],
};
const chart = () => screen.getByRole("table", { name: "调研 + 写作的整轮执行对照" });
const view = (values: WorkflowGroup[]) => <WorkflowExperience values={values} />;
function show(...values: WorkflowGroup[]) {
  const result = render(view(values));
  fireEvent.click(screen.getByText(/分工经验 ·/));
  return result;
}

it("compares observed modes without merging graph votes and links each mode to its actual graph", () => {
  show(solo, team);
  const table = within(chart());
  const independent = table.getByRole("row", { name: /独立执行/ });
  expect(independent.textContent).toContain("3 / 4");
  expect(independent.textContent).toContain("75%");
  expect(independent.textContent).toContain("1 分 3.32 秒");
  expect(independent.textContent).toContain("2 次请求");
  expect(independent.textContent).toContain("12,600 Token");
  expect(independent.textContent).toContain("$0.12");
  const parallel = table.getByRole("row", { name: /实际并行/ });
  expect(parallel.textContent).toContain("历史优选");
  expect(parallel.textContent).toContain("810 毫秒");
  expect(parallel.textContent).toContain("$0.00");
  expect(parallel.textContent).toContain("0 Token");
  const serial = table.getByRole("row", { name: /串行执行/ });
  expect(serial.textContent).toContain("暂无估价");
  expect(serial.textContent).toContain("Token 暂缺");
  expect(serial.textContent).toContain("未满 3 个");
  expect(screen.getByText(/排除 Admin 规划和 Reviewer 复盘/)).toBeTruthy();
  const plans = screen.getByRole("table", { name: "调研 + 写作的分工经验" });
  expect(within(plans).getByText("83.3%")).toBeTruthy();
  expect(within(plans).getByText("75%")).toBeTruthy();
  for (const row of [parallel, serial]) {
    fireEvent.click(within(row).getByRole("button"));
    expect(document.activeElement).toBe(within(plans).getByText("分工 2").closest("tbody"));
  }
});

it("retains the rating diagram but never carries measurements to a different combination or older response", () => {
  const page = show(solo, team, { ...solo, intents: ["writing"], modes: undefined });
  expect(chart()).toBeTruthy();
  fireEvent.change(screen.getByLabelText("任务组合"), { target: { value: "写作" } });
  expect(screen.queryByText(/整轮执行对照/)).toBeNull();
  expect(screen.getByText("暂无可核对的整轮记录。")).toBeTruthy();
  page.rerender(view([{ ...solo, modes: null }, team]));
  expect(screen.queryByText("历史优选")).toBeNull();
  expect(screen.queryByText("$0.12")).toBeNull();
  expect(screen.getByText("暂无可核对的整轮记录")).toBeTruthy();
});

it("shows a preference only when a unique backend choice still has a comparable measured alternative", () => {
  const page = show(solo, team);
  expect(screen.getByText("历史优选")).toBeTruthy();
  const alternative = solo.modes![0];
  for (const other of [
    { ...solo, nodes: [{ category: "research" as const, depends_on: [] }] },
    { ...solo, modes: [{ ...alternative, preferred: true }] },
    { ...solo, modes: [{ ...alternative, adopted: 1 }] },
    { ...solo, modes: [] },
  ]) {
    page.rerender(view([other, team]));
    expect(screen.queryByText("历史优选")).toBeNull();
  }
  page.rerender(view([{ ...solo, intents: ["general"] }, { ...team, intents: ["general"] }]));
  expect(screen.queryByText("历史优选")).toBeNull();
  for (const mode of [{ preferred: false }, { adopted: 1, revise: 2 }, { adopted: 2 }]) {
    page.rerender(view([solo, { ...team, modes: [{ ...concurrent, ...mode }] }]));
    expect(screen.queryByText("历史优选")).toBeNull();
  }
});

it("requires a measured alternative within the same scope before showing a preference", () => {
  const long: WorkflowGroup = { ...team, scope: "extended" };
  const short: WorkflowGroup = { ...solo, scope: "focused" };
  const page = show(long, short, solo);
  const table = () => within(screen.getByRole("table", { name: "调研 + 写作 · 多项、深度或长篇的整轮执行对照" }));
  expect(table().queryByText("独立执行")).toBeNull();
  expect(table().queryByText("历史优选")).toBeNull();
  expect(screen.getByText(/任务规模和交付类型相同/)).toBeTruthy();
  page.rerender(view([long, short, { ...solo, scope: "extended" }]));
  expect(table().getByText("独立执行")).toBeTruthy();
  expect(table().getByText("历史优选")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("任务组合"), { target: { value: "调研 + 写作 · 单项或短篇" } });
  expect(screen.queryByText("实际并行")).toBeNull();
  expect(screen.queryByText("历史优选")).toBeNull();
});

it("previews just the eligible comparisons and role diagrams without history controls or sparse mode samples", () => {
  const groups: WorkflowGroup[] = [team, solo].map(g => ({ ...g, scope: "condensed" }));
  const page = render(<WorkflowPreviewRows values={groups} />);
  expect(page.container.querySelector("details, select")).toBeNull();
  expect(screen.queryByText("查看相关评价")).toBeNull();
  expect(screen.getByText("历史优选")).toBeTruthy();
  expect(screen.getByText("83.3%")).toBeTruthy();
  expect(screen.getByText("接收 1、2")).toBeTruthy();
  expect(screen.queryByText("串行执行")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看实际并行的第 1 种分工图" }));
  expect(document.activeElement).toBe(screen.getByText("分工 1").closest("tbody"));
  for (const bad of [
    [], [groups[0], solo], [groups[0], { ...solo, scope: "focused" }],
    [{ ...solo, adopted: 1, revise: 0 }], [{ ...solo, intents: ["general"] }], [{ ...solo, scope: "invalid" }],
  ]) {
    page.rerender(<WorkflowPreviewRows values={bad as WorkflowGroup[]} />);
    expect(screen.queryByRole("table")).toBeNull();
    expect(screen.getByText(/暂无匹配的分工经验/)).toBeTruthy();
  }
});

it("drops ambiguous or impossible mode summaries, preserving unaffected graphs and valid optional fields", () => {
  const page = show(team, solo);
  for (const modes of [
    [null], {}, [{ ...concurrent, mode: "constructor" }], [{ ...concurrent, mode: "solo" }],
    [concurrent, concurrent], [{ ...concurrent, median_requests: 2 }], [{ ...concurrent, median_ms: 0 }],
    [{ ...concurrent, adopted: 4.5 }], [concurrent, { ...queued, adopted: 3 }],
    [{ ...concurrent, median_requests: "4" }], [{ ...concurrent, median_ms: Number.MAX_SAFE_INTEGER + 1 }],
  ]) {
    page.rerender(view([{ ...team, modes } as WorkflowGroup, solo]));
    expect(within(chart()).getAllByRole("rowheader")).toHaveLength(1);
    expect(within(chart()).getByText("独立执行")).toBeTruthy();
    expect(screen.getByText("可并行")).toBeTruthy();
  }
  page.rerender(view([solo, { ...team, nodes: team.nodes.map((node, i) => ({ ...node, depends_on: i ? [i - 1] : [] })) }]));
  expect(screen.queryByText("实际并行")).toBeNull();
  page.rerender(view([team, { ...team, modes: [queued] }, solo]));
  expect(screen.queryByText("实际并行")).toBeNull();
  page.rerender(view([{ ...team, modes: [{ ...concurrent, median_tokens: -1, median_cost_microusd: -7 }] }]));
  expect(within(chart()).getByText("Token 暂缺")).toBeTruthy();
  expect(within(chart()).getByText("暂无估价")).toBeTruthy();
});
