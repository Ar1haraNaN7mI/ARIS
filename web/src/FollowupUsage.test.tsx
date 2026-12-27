import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { ConversationUsage, type ConversationReport } from "./ConversationUsage";
import type { Summary } from "./ConversationBreakdown";
import type { Followup } from "./FollowupUsage";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const at = "2026-12-17T13:01:20Z";
const workspace = "/reports";
const reading = { attempts: 11, tokens: 3456, revision: "11" };
const base = { token: "local", workspace, target: { team_id: "team" }, reading, selected: "research" };
const recent: Summary = {
  turns: 1, calls: 3, attempts: 4, input_tokens: 1230, output_tokens: 420, cache_read_tokens: 30,
  incomplete: false, priced_attempts: 4, low_usd: 0.11, high_usd: 0.11,
  billing: "off", matched_attempts: 0, billed_usd: null,
};
const idle: Summary = { ...recent, turns: 0, attempts: 0, calls: 0, priced_attempts: 0,
  low_usd: null, high_usd: null, input_tokens: null, output_tokens: null, cache_read_tokens: null };
const one = { roles: 1, usage_roles: 1, priced_roles: 1, calls: 5, attempts: 6, low_usd: 0.21, high_usd: 0.31 };
const unpriced = { ...one, usage_roles: 0, priced_roles: 0, calls: 0, attempts: 0, low_usd: null, high_usd: null };
const followup: Followup = {
  id: "current", at, selected: one, skipped: { ...one, calls: 2, attempts: 2, low_usd: 0.04, high_usd: 0.04 },
  all: { roles: 2, usage_roles: 2, priced_roles: 2, calls: 7, attempts: 8, low_usd: 0.25, high_usd: 0.35 },
  workers: { ...recent, turns: 3, calls: 5, attempts: 6, priced_attempts: 6, low_usd: 0.12, high_usd: 0.18 },
  admin: { ...recent, calls: 1, attempts: 1, priced_attempts: 1, low_usd: 0.03, high_usd: 0.03 },
  roles: [
    { agent_id: "a", session_id: "editor", name: "编辑", selected: true, previous_status: "affected",
      model: "main", fallback_models: ["alt-a", "alt-b"], previous_turn: "before-1",
      previous: one, actual: { ...recent, turns: 2 } },
    { agent_id: "b", session_id: "research", name: "调研员", selected: false, previous_status: "current",
      model: "research-model", fallback_models: [], previous_turn: "before-2",
      previous: { ...one, calls: 2, attempts: 2, low_usd: 0.04, high_usd: 0.04 },
      actual: { ...recent, calls: 2, attempts: 2, priced_attempts: 2, low_usd: 0.01, high_usd: 0.07 } },
  ],
};
const first: Followup = { ...followup, id: "first", at: "2026-12-16T10:05:32Z",
  skipped: { ...unpriced, roles: 0 }, all: one, roles: [{ ...followup.roles[0], name: "上轮编辑" }] };
const report: ConversationReport = { workspace, team_id: "team", session_id: null, turn_id: null, with_billing: false,
  prices_at: at, price_refresh_failed: false, totals: recent, lanes: [], followups: [followup, first] };
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
async function open(value = report) {
  vi.mocked(rpc).mockResolvedValueOnce(value);
  render(<ConversationUsage {...base} />);
  expect(rpc).not.toHaveBeenCalled();
  click("团队用量");
  const heading = await screen.findByText("续办对比");
  const panel = heading.closest("details")!;
  expect(panel.open).toBe(false);
  fireEvent.click(heading);
  return panel;
}

it("compares the frozen assignments with all workers, including separately attributed unplanned work and Admin", async () => {
  const panel = await open();
  const estimate = within(screen.getByRole("region", { name: "上次交付重估" }));
  expect(estimate.getByText("按需派工 · 1 个角色").parentElement?.textContent).toContain("5 次调用 · 6 次请求 · $0.21 – $0.31");
  expect(estimate.getByText("全员重跑 · 2 个角色").parentElement?.textContent).toContain("7 次调用 · 8 次请求 · $0.25 – $0.35");
  expect(estimate.getByText("未派工 · 1 个角色").parentElement?.textContent).toContain("2 次调用 · 2 次请求 · $0.04");
  expect(panel.textContent).not.toMatch(/节省 \$|已省|实付/);
  const actual = within(screen.getByRole("region", { name: "本次实际请求" }));
  expect(actual.getByText("执行角色合计").parentElement?.textContent).toContain("3 轮 · 6 次请求 · 参考 $0.12 – $0.18");
  expect(actual.getByText("Admin").parentElement?.textContent).toContain("1 轮 · 1 次请求 · 参考 $0.03");
  const role = screen.getByText("调研员 · 计划外开工").closest("details")!;
  expect(role.dataset.selected).toBe("true");
  expect(role.querySelector("summary")?.textContent).toContain("2 次请求 · 参考 $0.01 – $0.07");
  fireEvent.click(screen.getByText("编辑 · 已派工"));
  expect(screen.getByText("上次交付待更新").parentElement?.textContent).toContain("主模型 main · 备用 alt-a → alt-b");
  expect(panel.textContent).toContain("输入 1,230 · 输出 420 · 缓存读取 30");
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "usage/conversation", { workspace, team_id: "team" }, expect.any(AbortSignal));
});

it("selects an older followup locally and keeps the selection across an explicit public-price refresh", async () => {
  const panel = await open({ ...report, prices_at: null });
  expect(panel.textContent).not.toContain("$");
  const selector = screen.getByRole("combobox", { name: "续办轮次" }) as HTMLSelectElement;
  expect(selector.value).toBe("current");
  expect(selector.options[0].textContent).toContain("最近");
  fireEvent.change(selector, { target: { value: "first" } });
  expect(panel.textContent).toContain("上轮编辑");
  expect(panel.textContent).not.toContain("调研员");
  expect(panel.textContent).not.toContain("0 次请求");
  expect(rpc).toHaveBeenCalledTimes(1);
  vi.mocked(rpc).mockResolvedValueOnce(report);
  click("刷新 KEI 公开价");
  await screen.findByText("公开参考价 $0.11", { selector: ".cu-panel > .cu-breakdown strong" });
  expect(selector.value).toBe("first");
  expect(panel.textContent).toContain("$0.21 – $0.31");
  expect(rpc).toHaveBeenLastCalledWith("local", "usage/conversation",
    { workspace, team_id: "team", refresh_prices: true }, expect.any(AbortSignal));
});

it("leaves new roles, partial baselines and incomplete request records out of monetary comparisons", async () => {
  const incomplete = { ...recent, incomplete: true };
  const partial = { ...followup.all, usage_roles: 1, priced_roles: 1 };
  const sample: Followup = { ...followup, selected: unpriced, all: partial, skipped: { ...one, priced_roles: 0 },
    workers: incomplete, admin: idle, roles: [
      { ...followup.roles[0], previous_status: "new", previous_turn: null, previous: unpriced, actual: incomplete },
      { ...followup.roles[1], previous: { ...one, priced_roles: 0 }, actual: idle, model: null },
    ] };
  const panel = await open({ ...report, followups: [sample] });
  expect(panel.textContent).toContain("已知 1/2 个角色");
  expect(panel.textContent).toContain("缺少上次交付用量");
  expect(panel.textContent).toContain("历史重估 · 无可比交付");
  expect(panel.textContent).toContain("调研员 · 未派工");
  expect(panel.textContent).not.toMatch(/\$|0 次请求|0 次调用/);
  expect(screen.queryByRole("combobox")).toBeNull();
});

it("retains an older selection on a new receipt while retiring the prior prices and billing", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(report).mockResolvedValueOnce({ ...report, prices_at: null });
  const page = render(<ConversationUsage {...base} />);
  click("团队用量");
  fireEvent.click(await screen.findByText("续办对比"));
  fireEvent.change(screen.getByRole("combobox", { name: "续办轮次" }), { target: { value: "first" } });
  expect(screen.getByText("上轮编辑 · 已派工")).toBeTruthy();
  page.rerender(<ConversationUsage {...base} reading={{ ...reading, revision: "12" }} />);
  expect(await screen.findByText("上轮编辑 · 已派工")).toBeTruthy();
  expect(page.container.textContent).not.toContain("$");
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith("local", "usage/conversation", { team_id: "team", workspace }, expect.any(AbortSignal));
});

it("keeps KEI billing separate from projections and only displays complete matches", async () => {
  const panel = await open();
  const actual = screen.getByRole("region", { name: "本次实际请求" });
  fireEvent.click(within(actual).getByText("Admin"));
  fireEvent.click(within(actual).getByText("执行角色合计"));
  const billed: Followup = { ...followup,
    workers: { ...followup.workers, billing: "partial", matched_attempts: 3, billed_usd: 4.05 },
    admin: { ...followup.admin, billing: "matched", matched_attempts: 1, billed_usd: 0.02 } };
  vi.mocked(rpc).mockResolvedValueOnce({ ...report, followups: [billed, first], with_billing: true });
  click("用 KEI Key 核对费用");
  expect(await screen.findByText("KEI 额度折算 $0.02")).toBeTruthy();
  expect(panel.textContent).toContain("已匹配 3/6 次请求");
  expect(panel.textContent).not.toContain("$4.05");
  expect(rpc).toHaveBeenLastCalledWith("local", "usage/conversation",
    { workspace, team_id: "team", with_billing: true }, expect.any(AbortSignal));
});

it("omits followups in a session, a different project and older team reports", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...report, team_id: null, session_id: "chat" })
    .mockResolvedValueOnce({ ...report, followups: undefined }).mockResolvedValueOnce(report);
  const page = render(<ConversationUsage {...base} target={{ session_id: "chat" }} />);
  click("会话用量");
  await screen.findByText("刷新 KEI 公开价");
  expect(screen.queryByText("续办对比")).toBeNull();
  page.rerender(<ConversationUsage {...base} />);
  click("团队用量");
  await screen.findByText("刷新 KEI 公开价");
  expect(screen.queryByText("续办对比")).toBeNull();
  page.rerender(<ConversationUsage {...base} workspace="/other" />);
  click("团队用量");
  await screen.findByRole("alert");
  expect(screen.queryByText("续办对比")).toBeNull();
});
