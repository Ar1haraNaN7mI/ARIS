import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { KeiRouting } from "./KeiRouting";
import { KeiSettings } from "./KeiSettings";
import { AgentModelChoice } from "./ModelChoiceEvidence";
import type { KeiConfig, TeamAgent } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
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
  vi.mocked(rpc).mockResolvedValue({ learning_enabled: false, profiles: { p: { ...report.profiles.p, reference_usd: null } } });
  render(panel());
  open();
  await screen.findByText(/项目学习已关闭/);
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(screen.queryByText(/同类任务完成/)).toBeNull();
  expect(screen.getByText(/请求限流/)).toBeTruthy();
  expect(screen.getByText("暂无公开价")).toBeTruthy();
  expect(screen.queryByText(/参考价 \$/)).toBeNull();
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
