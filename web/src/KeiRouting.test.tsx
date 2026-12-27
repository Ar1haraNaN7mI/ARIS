import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { KeiRouting } from "./KeiRouting";
import { KeiSettings } from "./KeiSettings";
import { AgentModelChoice } from "./ModelChoiceEvidence";
import type { KeiConfig, KeyFit, ModelChoice, TeamAgent } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
vi.mock("./DeliveryFeedbackHistory", () => ({
  default: ({ workspace, onChanged }: { workspace: string; onChanged: () => void }) =>
    <button onClick={onChanged}>模拟撤回 · {workspace}</button>,
}));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const saved: KeiConfig = {
  base_url: "https://example.invalid/v1", revision: "a", configured: true,
  profiles: [{ id: "p", name: "写作主力", model: "m1", family: "gpt" }],
  profile_status: { p: { state: "ready", key_source: "gateway" } },
};
const report = { learning_enabled: true, profiles: { p: {
  model: "m1", reference_usd: .0243,
  health: { state: "cooldown", reason: "rate_limit", http_status: 429, retry_after_secs: 47, failures: 1, last_failure_at_ms: 500 },
  history: {
    writing: { turns: 5, completed: 4, verified: 2, median_ms: 1250, median_tokens: 31250, median_requests: 4 },
    analysis: { turns: 1, completed: 0, verified: 0, median_ms: null },
  },
} } };
const button = (name: string) => screen.getByRole("button", { name });
const open = () => fireEvent.click(button("派工参考"));
const panel = (token = "project", config = saved) => <KeiRouting token={token} saved={config} busy={false} />;
const source = { category: "research" as const, model: "source" };
const pairing = { category: "writing" as const, inputs: [source, source], adopted: 4, revise: 1 };
const performance = { samples: 3, median_ms: 75300, median_requests: 5, median_tokens: 23045, median_cost_microusd: 4301 };

it("compares saved profiles on demand without changing the draft or automatically asking KEI for prices", async () => {
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "kei/config") return saved;
    if (method === "kei/import/status") return { status: "idle" };
    if (method === "kei/routing") return report;
    if (method === "kei/routing/prices") return { ...report, profiles: { p: { ...report.profiles.p, reference_usd: 0 } } };
    throw new Error(method);
  });
  render(<KeiSettings token="project" />);
  const model = await screen.findByLabelText("模型 ID") as HTMLInputElement;
  fireEvent.change(model, { target: { value: "unsaved" } });
  const calls = () => vi.mocked(rpc).mock.calls.map(call => call[1]).filter(method => method.startsWith("kei/routing"));
  expect(calls()).toEqual([]);
  open();
  await screen.findByText("同类任务完成 4/5 轮");
  expect(screen.getByText(/共享本项目近期记录.*各项检查均通过/)).toBeTruthy();
  expect(screen.getByText("其中 2 轮有验证通过记录")).toBeTruthy();
  expect(screen.getByText("单次调用耗时中位数 1.25 s")).toBeTruthy();
  expect(screen.getByText("成功角色每轮用量中位数 4 次请求 · 31,250 Token")).toBeTruthy();
  expect(screen.getByText("HTTP 429 · 请求限流 · 冷却剩余 47 秒")).toBeTruthy();
  expect(screen.getByText("参考价 $0.0243")).toBeTruthy();
  expect(screen.getByText(/1 万输入、2 千输出 Token.*24 小时/)).toBeTruthy();
  expect(screen.getByText(/用量 → KEI 余额.*同一 Key.*耗时、价格和负载/)).toBeTruthy();
  const selector = screen.getByRole("combobox", { name: "任务类型" });
  fireEvent.change(selector, { target: { value: "analysis" } });
  expect(screen.getByText("同类任务完成 0/1 轮")).toBeTruthy();
  expect(screen.getByText("其中 0 轮有验证通过记录")).toBeTruthy();
  expect(screen.queryByText(/耗时中位数/)).toBeNull();
  expect(screen.queryByText(/每轮用量中位数/)).toBeNull();
  fireEvent.change(selector, { target: { value: "review" } });
  expect(screen.getByText("暂无同类任务记录")).toBeTruthy();
  expect(calls()).toEqual(["kei/routing"]);
  fireEvent.click(button("刷新 KEI 公开价"));
  await screen.findByText("参考价 $0.00");
  expect(calls()).toEqual(["kei/routing", "kei/routing/prices"]);
  expect(model.value).toBe("unsaved");
  expect(screen.getByText("暂无同类任务记录")).toBeTruthy();
});

it("hides evidence when learning is disabled and does not substitute a zero price", async () => {
  vi.mocked(rpc).mockResolvedValue({ learning_enabled: false, workspace: "/one", profiles: { p: {
    ...report.profiles.p, reference_usd: null, quality: { general: { adopted: 5, revise: 1 } }, collaborations: [pairing],
  } } });
  render(panel());
  open();
  await screen.findByText(/项目学习已关闭/);
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(screen.queryByText(/对比搭档/)).toBeNull();
  expect(screen.queryByText(/同类任务完成/)).toBeNull();
  expect(screen.queryByText(/同类交付评价/)).toBeNull();
  expect(button("模拟撤回 · /one")).toBeTruthy();
  expect(screen.getByText(/请求限流/)).toBeTruthy();
  expect(screen.getByText("暂无公开价")).toBeTruthy();
  expect(screen.queryByText(/参考价 \$/)).toBeNull();
});

it("shows only the category's user decisions, even after the runtime evidence window has rolled over", async () => {
  vi.mocked(rpc).mockResolvedValue({ learning_enabled: true, profiles: { p: {
    model: "m1", history: {}, quality: { research: { adopted: 2, revise: 0 }, writing: { adopted: 6, revise: 1 } },
  } } });
  render(panel());
  open();
  await screen.findByText("同类交付评价 · 采纳 2 份 · 需返工 0 份");
  expect(screen.getByText(/满 3 份评价后/)).toBeTruthy();
  expect(screen.queryByText(/暂无同类任务记录|验证通过记录/)).toBeNull();
  const selector = screen.getByRole("combobox", { name: "任务类型" });
  fireEvent.change(selector, { target: { value: "writing" } });
  expect(screen.getByText("同类交付评价 · 采纳 6 份 · 需返工 1 份")).toBeTruthy();
  expect(screen.queryByText(/满 3 份评价后/)).toBeNull();
  fireEvent.change(selector, { target: { value: "review" } });
  expect(screen.queryByText(/同类交付评价/)).toBeNull();
  expect(screen.getByText("暂无同类任务记录")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("compares each downstream model once, locally filtering by both category and the full upstream set", async () => {
  const alias = { ...saved.profiles[0], id: "alias" };
  const second = { ...saved.profiles[0], id: "other", model: "m2" };
  const p = { model: "m1", history: {}, collaborations: [
    pairing, { ...pairing, inputs: [source], adopted: 8 }, { ...pairing, category: "review", adopted: 7 },
    { ...pairing, inputs: [source, null] }, { ...pairing, inputs: [], adopted: 10 },
  ] };
  vi.mocked(rpc).mockResolvedValueOnce({ learning_enabled: true, profiles: {
    p, alias: p, other: { model: "m2", history: {}, collaborations: [{ ...pairing, adopted: 1 }] },
  } });
  render(panel("project", { ...saved, profiles: [...saved.profiles, alias, second] }));
  open();
  fireEvent.click(await screen.findByText("对比搭档 · 写作 · 2 组"));
  const table = within(screen.getByRole("table", { name: "写作交付的搭档记录" }));
  expect(table.getAllByRole("row")).toHaveLength(3);
  expect(table.getByRole("row", { name: "m1 4 1 80%" })).toBeTruthy();
  expect(table.getByRole("row", { name: "m2 1 1 未满 3 份" })).toBeTruthy();
  const select = screen.getByRole("combobox", { name: "直接上游组合" });
  const one = within(select).getByRole("option", { name: "调研 source" }) as HTMLOptionElement;
  fireEvent.change(select, { target: { value: one.value } });
  expect(table.getAllByRole("row")).toHaveLength(2);
  expect(table.getByRole("row", { name: "m1 8 1 88.9%" })).toBeTruthy();
  const task = screen.getByRole("combobox", { name: "任务类型" });
  fireEvent.change(task, { target: { value: "review" } });
  fireEvent.click(screen.getByText("对比搭档 · 审查 · 1 组"));
  expect(screen.getByRole("row", { name: "m1 7 1 87.5%" })).toBeTruthy();
  fireEvent.change(task, { target: { value: "coding" } });
  expect(screen.queryByText(/对比搭档/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each([true, false])("compares whole turns and retains an official price in either alias order (%s)", async first => {
  const alias = { ...saved.profiles[0], id: "alias" };
  const other = { ...saved.profiles[0], id: "other", model: "m2" };
  const third = { ...saved.profiles[0], id: "older", model: "m3" };
  const aliasRow = { ...pairing, efficiency: { ...performance, median_cost_microusd: null } };
  const data = (amount: number) => ({ learning_enabled: true, profiles: {
    p: { ...report.profiles.p, collaborations: [{ ...pairing, efficiency: { ...performance, median_cost_microusd: amount } }] },
    alias: { model: "m1", history: {}, collaborations: [aliasRow] },
    other: { model: "m2", history: {}, collaborations: [
      { ...pairing, efficiency: { samples: 2, median_ms: 48, median_requests: 1 } },
    ] },
    older: { model: "m3", history: {}, collaborations: [pairing] },
  } });
  vi.mocked(rpc).mockResolvedValueOnce(data(4301)).mockResolvedValueOnce(data(0));
  render(panel("project", { ...saved, profiles: first
    ? [saved.profiles[0], alias, other, third] : [alias, saved.profiles[0], other, third] }));
  open();
  fireEvent.click(await screen.findByText(/对比搭档/));
  const table = within(screen.getByRole("table", { name: "写作交付的搭档记录" }));
  expect(table.getAllByRole("rowheader")).toHaveLength(3);
  expect(table.getByText("下游整轮中位数 · 3/5 份交付有记录")).toBeTruthy();
  expect(table.getByText("耗时 1 分 15.3 秒")).toBeTruthy();
  expect(table.getByText("5 次请求")).toBeTruthy();
  expect(table.getByText("23,045 Token")).toBeTruthy();
  expect(table.getByText("整轮估价 $0.004301")).toBeTruthy();
  expect(screen.getByText("参考价 $0.0243")).toBeTruthy();
  expect(table.getByText(/2\/5 份交付有记录.*样本未满 3 份/)).toBeTruthy();
  expect(table.getByText("耗时 48 毫秒")).toBeTruthy();
  expect(table.getByText("Token 记录不全")).toBeTruthy();
  expect(table.getByText("整轮估价暂缺")).toBeTruthy();
  expect(table.getByText("暂无可核对的整轮记录")).toBeTruthy();
  expect(screen.getByText(/整轮记录.*120%.*整轮估价/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(button("刷新 KEI 公开价"));
  await table.findByText("整轮估价 $0.00");
  expect(table.queryByText("整轮估价 $0.004301")).toBeNull();
  expect(vi.mocked(rpc).mock.calls.map(([, method]) => method)).toEqual(["kei/routing", "kei/routing/prices"]);
});

it("retires a pending lookup and stale counts when a rating is withdrawn even if refreshing fails", async () => {
  const snapshot = { ...report, workspace: "/notes", profiles: { p: {
    ...report.profiles.p, quality: { writing: { adopted: 5, revise: 0 } }, collaborations: [{ ...pairing, efficiency: performance }],
  } } };
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(snapshot)
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockRejectedValueOnce(new Error("读取失败"));
  render(panel());
  open();
  await screen.findByText(/同类交付评价/);
  fireEvent.click(screen.getByText(/对比搭档/));
  fireEvent.click(button("刷新本地记录"));
  const signal = vi.mocked(rpc).mock.calls[1][3];
  fireEvent.click(button("模拟撤回 · /notes"));
  expect(signal?.aborted).toBe(true);
  await screen.findByRole("alert");
  await act(async () => finish(snapshot));
  expect(screen.queryByText(/同类交付评价/)).toBeNull();
  expect(screen.queryByText(/对比搭档|调研 source|整轮估价|23,045 Token/)).toBeNull();
  expect(screen.getByText("同类任务完成 4/5 轮")).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.map(([, method]) => method)).toEqual(Array(3).fill("kei/routing"));
});

it.each(["project", "revision", "collapse"])("retires a pending lookup on %s change", async change => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const view = render(panel());
  open();
  const signal = vi.mocked(rpc).mock.calls[0][3];
  if (change === "collapse") open();
  else if (change === "revision") view.rerender(panel("project", { ...saved, revision: "b" }));
  else view.rerender(panel("new-project"));
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(report));
  expect(screen.queryByText(/同类任务完成/)).toBeNull();
  expect(button("派工参考").getAttribute("aria-expanded")).toBe("false");
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("rejects changed profile bindings and allows retry without losing the last local evidence on a price error", async () => {
  vi.mocked(rpc)
    .mockResolvedValueOnce({ ...report, profiles: { p: { ...report.profiles.p, model: "another" } } })
    .mockResolvedValueOnce(report)
    .mockRejectedValueOnce(new Error("离线"));
  render(panel());
  open();
  expect((await screen.findByRole("alert")).textContent).toContain("档案不一致");
  expect(screen.queryByText(/同类任务完成/)).toBeNull();
  fireEvent.click(button("刷新本地记录"));
  await screen.findByText("同类任务完成 4/5 轮");
  fireEvent.click(button("刷新 KEI 公开价"));
  expect((await screen.findByRole("alert")).textContent).toContain("离线");
  expect(screen.getByText("同类任务完成 4/5 轮")).toBeTruthy();
});

it("keeps legacy roles quiet and closes the snapshot when moving to a different role", () => {
  const agent: TeamAgent = { id: "r", name: "作者", role: "写作", profile_id: "p", prompt: "", files: [], depends_on: [], status: "completed" };
  const view = render(<AgentModelChoice agent={agent} />);
  expect(view.container.childElementCount).toBe(0);
  const snapshot = { profile_id: "p", model: "choice", category: "writing" as const, mode: "fixed" as const, reason: "only" as const };
  view.rerender(<AgentModelChoice agent={{ ...agent, model_choice: snapshot }} />);
  fireEvent.click(button("选模依据"));
  expect(screen.getByText("用户固定 · 写作")).toBeTruthy();
  expect(screen.getByText("暂无同类任务记录")).toBeTruthy();
  expect(screen.queryByText(/参考价|中位数|当时本地推荐|只有这一个/)).toBeNull();
  view.rerender(<AgentModelChoice agent={{ ...agent, id: "s", model_choice: { ...snapshot, mode: "auto" } }} />);
  expect(button("选模依据").getAttribute("aria-expanded")).toBe("false");
  expect(screen.getByText("本地自动推荐 · 写作")).toBeTruthy();
  expect(rpc).not.toHaveBeenCalled();
});

function choiceWith(key_fit: ModelChoice["key_fit"], mode: ModelChoice["mode"] = "auto") {
  const agent: TeamAgent = {
    id: "writer", name: "主笔", role: "撰稿", prompt: "", files: [], depends_on: [], profile_id: "p", status: "running",
    model_choice: { profile_id: "p", model: "writer", category: "writing", reason: "key_quota", key_fit, mode },
  };
  return <AgentModelChoice agent={agent} />;
}

const idle = { active_key: 0, active_model: 0, parallel_key: 0, parallel_model: 0 };

function withPartners(collaboration: ModelChoice["collaboration"], mode: ModelChoice["mode"] = "auto",
  reason: ModelChoice["reason"] = "collaboration") {
  const agent: TeamAgent = {
    id: "author", name: "作者", role: "写作", profile_id: "p", prompt: "", files: [], depends_on: [], status: "completed",
    model_choice: { profile_id: "p", model: "writer", category: "writing", reason, collaboration, mode },
  };
  return <AgentModelChoice agent={agent} />;
}

it("uses the frozen downstream turn evidence for time and cost, distinct from single request comparisons", () => {
  const group = { ...pairing, efficiency: performance };
  const view = render(withPartners(group, "auto", "partner_cost"));
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(/整轮估价较低/)).toBeTruthy();
  expect(screen.getByText("整轮估价 $0.004301")).toBeTruthy();
  expect(screen.getByText(/工具执行时间.*派工时的 KEI 公开价/)).toBeTruthy();
  view.rerender(withPartners(group, "auto", "partner_time"));
  expect(screen.getByText(/整轮耗时较短/)).toBeTruthy();
  expect(screen.queryByText(/单次调用耗时/)).toBeNull();
  for (const mode of ["fixed", "admin"] as const) {
    view.rerender(withPartners(group, mode, "partner_time"));
    expect(screen.getByText("耗时 1 分 15.3 秒")).toBeTruthy();
    expect(screen.queryByText(/整轮耗时较短/)).toBeNull();
  }
  view.rerender(withPartners({ ...group, efficiency: { ...performance, samples: 2 } }, "auto", "partner_time"));
  expect(screen.getByText(/样本未满 3 份/)).toBeTruthy();
  expect(screen.queryByText(/整轮耗时较短/)).toBeNull();
  view.rerender(withPartners({ ...group, efficiency: { ...performance, median_cost_microusd: 0, median_tokens: 0 } },
    "auto", "partner_cost"));
  expect(screen.getByText("整轮估价 $0.00")).toBeTruthy();
  expect(screen.getByText("0 Token")).toBeTruthy();
  expect(screen.getByText(/整轮估价较低/)).toBeTruthy();
  view.rerender(withPartners({ ...group, efficiency: { ...performance, median_cost_microusd: -1, median_tokens: 1.5 } },
    "auto", "partner_cost"));
  expect(screen.queryByText(/整轮估价较低/)).toBeNull();
  expect(screen.getByText("整轮估价暂缺")).toBeTruthy();
  expect(screen.getByText("Token 记录不全")).toBeTruthy();
  expect(rpc).not.toHaveBeenCalled();
});

it.each([null, undefined, {}, { samples: 0 }, { samples: 6 }, { samples: 2.5 }, { median_ms: -1 },
  { median_requests: Number.MAX_SAFE_INTEGER + 1 }, { median_requests: 0 }, { median_ms: "2" },
])("ignores missing or inconsistent partner metrics but preserves the votes %j", patch => {
  const efficiency = patch && Object.keys(patch).length ? { ...performance, ...patch } : patch;
  const group = { ...pairing, efficiency } as ModelChoice["collaboration"];
  render(withPartners(group, "auto", "partner_time"));
  fireEvent.click(button("选模依据"));
  expect(screen.queryByText(/整轮|23,045 Token/)).toBeNull();
  expect(screen.getByText(/采纳 4 份 · 需返工 1 份/)).toBeTruthy();
});

it("distinguishes planned inputs from attribution and explains only automatic choices with enough votes", () => {
  const view = render(withPartners(pairing));
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(/直接上游组合相同.*采纳率更高/)).toBeTruthy();
  expect(screen.getByText("计划上游 · 调研 source ×2")).toBeTruthy();
  expect(screen.getByText("相同搭档的写作交付 · 采纳 4 份 · 需返工 1 份")).toBeTruthy();
  expect(screen.queryByText(/暂无同类任务记录/)).toBeNull();
  for (const mode of ["admin", "fixed"] as const) {
    view.rerender(withPartners(pairing, mode));
    expect(screen.queryByText(/采纳率更高/)).toBeNull();
    expect(screen.getByText(/计划上游/)).toBeTruthy();
  }
  view.rerender(withPartners({ ...pairing, adopted: 1 }));
  expect(screen.queryByText(/采纳率更高/)).toBeNull();
  expect(screen.getByText(/未满 3 份/)).toBeTruthy();
  expect(rpc).not.toHaveBeenCalled();
});

it.each([null, {}, { ...pairing, category: "research" }, { ...pairing, revise: -1 },
  { ...pairing, inputs: [] }, { ...pairing, inputs: [source, { ...source, category: "constructor" }] },
  { ...pairing, inputs: [source, { ...source, model: "abc" }] },
  { ...pairing, inputs: [{ ...source, model: "https://private" }] },
])("hides an invalid or unrelated collaboration snapshot %j", value => {
  render(withPartners(value as ModelChoice["collaboration"]));
  fireEvent.click(button("选模依据"));
  expect(screen.queryByText(/上游|搭档|采纳率更高/)).toBeNull();
});

function withQuality(quality: ModelChoice["quality"], mode: ModelChoice["mode"] = "auto") {
  const agent: TeamAgent = {
    id: "author", name: "作者", role: "写作", profile_id: "p", prompt: "", files: [], depends_on: [], status: "completed",
    model_choice: { profile_id: "p", model: "writer", category: "writing", reason: "quality", quality, mode },
  };
  return <AgentModelChoice agent={agent} />;
}

it("distinguishes user feedback from verification and credits the decision only on automatic assignments", () => {
  const record = { adopted: 4, revise: 1, session_id: "hidden-session", note: "private-comment" };
  const view = render(withQuality(record));
  expect(screen.queryByText(/采纳/)).toBeNull();
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(/采纳率更高/)).toBeTruthy();
  expect(screen.getByText("同类交付评价 · 采纳 4 份 · 需返工 1 份")).toBeTruthy();
  expect(view.container.innerHTML).not.toMatch(/hidden-session|private-comment|验证通过/);
  for (const mode of ["admin", "fixed"] as const) {
    view.rerender(withQuality(record, mode));
    expect(screen.queryByText(/采纳率更高/)).toBeNull();
    expect(screen.getByText(/采纳 4 份/)).toBeTruthy();
  }
  view.rerender(withQuality({ adopted: 2, revise: 0 }));
  expect(screen.queryByText(/采纳率更高/)).toBeNull();
  expect(screen.getByText(/满 3 份评价后/)).toBeTruthy();
  expect(rpc).not.toHaveBeenCalled();
});

it.each([null, undefined, {}, { adopted: 0, revise: 0 }, { adopted: -1, revise: 3 },
  { adopted: 2, revise: "1" }, { adopted: 2, revise: 1.5 }, { adopted: Number.MAX_SAFE_INTEGER, revise: 1 }
])("omits malformed or absent quality snapshots and their reason %j", value => {
  const view = render(withQuality(value as ModelChoice["quality"]));
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(/指派 writer/)).toBeTruthy();
  expect(view.container.textContent).not.toMatch(/评价|采纳|返工/);
  expect(rpc).not.toHaveBeenCalled();
});
function withLoad(route_load: ModelChoice["route_load"], mode: ModelChoice["mode"] = "auto") {
  const agent: TeamAgent = {
    id: "author", name: "作者", role: "写作", profile_id: "p", prompt: "", files: [], depends_on: [], status: "completed",
    model_choice: { profile_id: "p", model: "writer", category: "writing", reason: "route_load", route_load, mode },
  };
  return <AgentModelChoice agent={agent} />;
}

it("distinguishes local request pressure from planned peers and never reveals the anonymous group", () => {
  const counts = { active_key: 3, active_model: 1, parallel_key: 2, parallel_model: 0,
    key_group: "private-alias", credential: "private-credential" };
  const view = render(withLoad(counts));
  expect(screen.queryByText(/线路负载/)).toBeNull();
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(/优先选择了负载较低的线路/)).toBeTruthy();
  const load = screen.getByRole("region", { name: "派工时的线路负载" });
  expect(load.textContent).toContain("本机当前项目");
  expect(load.textContent).toContain("3 个进行中的请求，其中 1 个使用此模型");
  expect(load.textContent).toContain("另有 2 个角色分到此 Key，其中 0 个使用此模型");
  for (const mode of ["admin", "fixed"] as const) {
    view.rerender(withLoad(counts, mode));
    expect(screen.queryByText(/负载较低/)).toBeNull();
    expect(load.textContent).toContain("3 个进行中的请求");
    expect(screen.getByText(mode === "fixed" ? /用户固定/ : /Admin 指定/)).toBeTruthy();
    expect(view.container.innerHTML).not.toMatch(/private-|key_group|额度|\$/);
  }
  expect(rpc).not.toHaveBeenCalled();
});

it("shows an idle selection only when it explains automatic load balancing", () => {
  const view = render(withLoad(idle));
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(/当时没有进行中的请求/)).toBeTruthy();
  expect(screen.getByText(/只有本角色分到此 Key/)).toBeTruthy();
  view.rerender(withLoad(idle, "fixed"));
  expect(screen.queryByText(/线路负载/)).toBeNull();
});

it.each([null, undefined, {}, { ...idle, active_key: -1 }, { ...idle, active_model: 1 },
  { ...idle, parallel_key: 1, parallel_model: 2 }, { ...idle, parallel_key: 1.5 },
  { ...idle, active_key: "1" }, { ...idle, active_key: Number.MAX_SAFE_INTEGER + 1 }
])("hides invalid or absent route snapshots and their reason %j", value => {
  const view = render(withLoad(value as ModelChoice["route_load"]));
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(/指派 writer/)).toBeTruthy();
  expect(view.container.textContent).not.toMatch(/负载|依赖层/);
  expect(rpc).not.toHaveBeenCalled();
});

it("explains the complete Key group independently of concurrent roles without disclosing funding details", () => {
  const fit = { status: "fits" as const, roles: 3, requests: 1250,
    key_remaining_usd: 131.1489, key_group: "hidden-alias", api_key: "hidden-credential", wallet_usd: 15 };
  const view = render(choiceWith(fit));
  expect(screen.queryByText(/预计够用/)).toBeNull();
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(/本地选模优先选择了 Key/)).toBeTruthy();
  const group = screen.getByRole("region", { name: "创建角色时的 Key 额度评估" });
  expect(group.textContent).toContain("本次计划共 3 个角色使用此 Key（含本角色），预计合计 1,250 次请求");
  expect(group.textContent).toMatch(/所有阶段.*请求数中位数.*缺少记录时计 1 次/);
  expect(screen.getByText(/1 万输入、2 千输出 Token.*按次计费/)).toBeTruthy();
  expect(view.container.innerHTML).not.toMatch(/131\.1489|hidden-alias|hidden-credential|wallet_usd|\$/);
  view.rerender(choiceWith(fit, "admin"));
  expect(screen.queryByText(/本地选模优先选择了 Key/)).toBeNull();
  expect(screen.getByText("Key 额度预计够用")).toBeTruthy();
  expect(rpc).not.toHaveBeenCalled();
});

it("warns on estimated Key shortfalls while preserving fixed profiles and opening local usage only by request", () => {
  const usage = vi.fn();
  window.addEventListener("aris-open-project-usage", usage, { once: true });
  render(choiceWith({ status: "shortfall", roles: 1, requests: 2 }, "fixed"));
  const disclosure = screen.getByRole("button", { name: "选模依据", description: "创建时 Key 额度预计不足" });
  fireEvent.click(disclosure);
  expect(screen.getByText(/仅本角色使用此 Key，预计合计 2 次请求/)).toBeTruthy();
  expect(screen.getByText(/已保留固定档案.*仍可派工.*刷新余额.*更换模型档案/)).toBeTruthy();
  expect(screen.queryByText(/本地选模优先选择了 Key/)).toBeNull();
  expect(usage).not.toHaveBeenCalled();
  fireEvent.click(button("打开项目用量"));
  expect(usage).toHaveBeenCalledOnce();
  expect(rpc).not.toHaveBeenCalled();
});

it("distinguishes a Key with no cap from missing public prices", () => {
  const view = render(choiceWith({ status: "unlimited", roles: 2, requests: 3 }, "admin"));
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(/不限额仅指 Key.*钱包、套餐和项目预算另计/)).toBeTruthy();
  expect(screen.queryByText("打开项目用量")).toBeNull();
  view.rerender(choiceWith({ status: "unknown_cost", roles: 2, requests: 3 }, "admin"));
  expect(screen.getByText(/缺少公开价.*待确认/)).toBeTruthy();
  expect(screen.getByText(/刷新 KEI 公开价.*下次派工/)).toBeTruthy();
  expect(screen.queryByText(/预计不足|预计够用|未设限额/)).toBeNull();
  expect(rpc).not.toHaveBeenCalled();
});

it.each([undefined, null, {}, { status: "constructor", roles: 2, requests: 4 },
  { status: "shortfall", roles: 1, requests: 0 }, { status: "fits", roles: 3, requests: 2 },
  { status: "fits", roles: 0, requests: 2 }, { status: "shortfall", roles: 1, requests: 1.5 },
  { status: "unlimited", roles: 1, requests: Number.MAX_SAFE_INTEGER + 1 },
])("omits a missing or invalid Key snapshot %j", value => {
  const view = render(choiceWith(value as KeyFit));
  fireEvent.click(button("选模依据"));
  expect(screen.getByText("创建角色时指派 writer")).toBeTruthy();
  expect(view.container.textContent).not.toMatch(/Key|打开项目用量/);
  expect(rpc).not.toHaveBeenCalled();
});

it("separates shared budget at assignment from the model's typical usage, without fetching missing data", () => {
  const agent: TeamAgent = { id: "r", name: "分析员", role: "分析", profile_id: "p", prompt: "", files: [], depends_on: [], status: "running",
    model_choice: { profile_id: "p", model: "m1", category: "analysis", mode: "auto", reason: "budget", requires_vision: true,
      budget_fit: { assignments: 4, requests: 0, tokens: 90000, usd: 0.102 },
      history: { turns: 5, completed: 5, verified: 2, median_requests: 3 } } };
  render(<AgentModelChoice agent={agent} />);
  expect(screen.queryByText(/选模时全队剩余/)).toBeNull();
  fireEvent.click(button("选模依据"));
  expect(screen.getByText("选模时全队剩余 0 次请求 · 90,000 Token · $0.102 · 本轮分派 4 个角色")).toBeTruthy();
  expect(screen.getByText("成功角色每轮用量中位数 3 次请求")).toBeTruthy();
  expect(screen.getByText(/均分余量.*全队共享额度.*1 次请求、1.2 万 Token.*参考请求数乘以单次参考价/)).toBeTruthy();
  expect(screen.getByText(/1 万输入、2 千输出 Token.*按次计费/)).toBeTruthy();
  expect(screen.getByText("任务需要直接读取图片。")).toBeTruthy();
  expect(screen.queryByText(/参考价 \$/)).toBeNull();
  expect(rpc).not.toHaveBeenCalled();
});

it.each([
  ["only", /只有这一个可用档案/], ["health", /其他线路当时正在冷却或恢复/],
  ["outcome", /同类任务的完成与验证记录/], ["time", /单次调用耗时较短/],
  ["price", /参考价较低/], ["default", /沿用当时的默认档案/], ["order", /按档案顺序/],
  ["budget", /预计占用的预算比例较低/], ["vision", /直接读取图片/], ["load", /分散负载/],
] as const)("shows the recorded automatic selection reason %s only for auto assignments", (reason, label) => {
  const agent: TeamAgent = { id: "r", name: "作者", role: "写作", profile_id: "p", prompt: "", files: [], depends_on: [], status: "completed" };
  const snapshot = { profile_id: "p", model: "choice", category: "writing" as const, reason };
  const view = render(<AgentModelChoice agent={{ ...agent, model_choice: { ...snapshot, mode: "auto" } }} />);
  fireEvent.click(button("选模依据"));
  expect(screen.getByText(label)).toBeTruthy();
  view.rerender(<AgentModelChoice agent={{ ...agent, model_choice: { ...snapshot, mode: "admin" } }} />);
  expect(screen.queryByText(label)).toBeNull();
});
