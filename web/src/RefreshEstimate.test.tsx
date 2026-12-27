import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { RefreshEstimate } from "./RefreshEstimate";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const usage = {
  calls: 1, attempts: 2, input_tokens: 1200, output_tokens: 80, cache_read_tokens: 0,
  low_usd: 0.005, high_usd: 0.025, matched_attempts: 0, billed_usd: null,
};
const first = { agent_id: "edit", session_id: "v2" };
const second = { agent_id: "proof", session_id: "v3" };
const editor = {
  ...usage, ...first, name: "编辑", model: "new-model", previous_model: "old-model", model_changed: true,
  pricing: "request", turn_id: "t1", billing: "not_requested", billing_attempts: 2,
};
const proof = {
  ...editor, ...second, name: "校对", model: "other", previous_model: "other", model_changed: false,
  turn_id: "t2", pricing: "incomplete_usage", low_usd: null, high_usd: null, billing_attempts: 1,
  input_tokens: null, output_tokens: null, cache_read_tokens: null,
};
const totals = { ...usage, input_tokens: null, output_tokens: null, cache_read_tokens: null,
  calls: 2, attempts: 4, roles: 2, usage_roles: 2, priced_roles: 1, billed_roles: 0 };
const team = { team_id: "a", name: "出版", revision: "rev", totals, lanes: [editor, proof] };
const report = {
  workspace: "/work", generated_at: "2026-12-01T04:00:00Z", with_billing: false, pricing: "ready",
  incomplete: false, skipped_teams: 0, totals, teams: [team],
};
const props = {
  token: "local", workspace: report.workspace, target: { id: team.team_id, revision: team.revision },
  teams: [{ team_id: team.team_id, lanes: [first, second] }],
};
const memory = { memory_id: "style", latest_updated_at: "2026-12-01T01:00:00.000022Z" };
const toggle = () => fireEvent.click(screen.getByRole("button", { name: "预估用量与费用" }));
const bill = "用 KEI Key 核对上次用量";

it("identifies the ordered backup path included in a role's public upper price", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({
    ...report, teams: [{ ...team, lanes: [{ ...editor, fallback_models: ["backup-b", "backup-a"] }, proof] }],
  });
  render(<RefreshEstimate {...props} />);
  toggle();
  fireEvent.click(await screen.findByText("2 个备用"));
  expect(screen.getByText("备用顺序 · backup-b → backup-a")).toBeTruthy();
  expect(screen.getByText(/预估上界已计入备用路径/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("separates public pricing from optional matched spend, including partial and missing coverage", async () => {
  const billed = { ...totals, matched_attempts: 3, billed_roles: 1, billed_usd: 0.000006 };
  vi.mocked(rpc).mockResolvedValueOnce(report).mockResolvedValueOnce({
    ...report, totals: billed, with_billing: true, teams: [{ ...team, totals: billed, lanes: [
      { ...editor, billing: "matched", matched_attempts: 2, billed_usd: billed.billed_usd },
      { ...proof, billing: "partial", matched_attempts: 1 },
    ] }],
  });
  render(<RefreshEstimate {...props} />);
  expect(rpc).not.toHaveBeenCalled();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
  toggle();
  await screen.findByText("本轮参考价 小计 $0.005 – $0.025");
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "teams/estimateRefresh",
    { id: "a", revision: "rev", with_billing: false }, expect.any(AbortSignal));
  expect(screen.getByText("已计价 1/2 个角色")).toBeTruthy();
  expect(screen.getByText("回执覆盖 2/2 个角色")).toBeTruthy();
  expect(screen.queryByRole("checkbox")).toBeNull();
  expect(screen.queryByRole("button", { name: "最近更新队列" })).toBeNull();
  expect(screen.getByText("上次交付 · 2 次调用 · 4 次请求")).toBeTruthy();
  expect(screen.getByText(/上限计入上次重试/)).toBeTruthy();
  fireEvent.click(screen.getByText("编辑 · new-model"));
  expect(screen.getByText(/本轮已换模型/)).toBeTruthy();
  expect(screen.getByText("上次模型 · old-model")).toBeTruthy();
  fireEvent.click(screen.getByText("校对 · other"));
  expect(screen.getByText("未计价")).toBeTruthy();
  expect(screen.getByText("上次用量不完整")).toBeTruthy();
  expect(screen.getAllByText("Token · 输入 未知 · 输出 未知 · 缓存读取 未知")).toHaveLength(2);
  expect(screen.getByText("Token · 输入 1,200 · 输出 80 · 缓存读取 0")).toBeTruthy();
  expect(screen.queryByText(/上次用量折算/)).toBeNull();
  expect(screen.getByText(/可核对 3\/4 次请求/)).toBeTruthy();
  expect(screen.getByText("可核对的 KEI 请求编号 · 1/2")).toBeTruthy();
  expect(screen.getByText(/仅查询相应 Key 的近期用量日志/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: bill }));
  await screen.findByText("上次用量折算 小计 $0.000006");
  expect(screen.getByText("完整匹配 1/2 个角色 · 匹配 3/4 次请求")).toBeTruthy();
  expect(screen.getByText("上次用量折算 未完整匹配 · 匹配 1/2 次请求")).toBeTruthy();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
  expect(screen.getByRole("button", { name: "重新估算" })).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/estimateRefresh",
    { id: "a", revision: "rev", with_billing: true }, expect.any(AbortSignal));
  toggle();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("offers a manual retry only while eligible request IDs remain unmatched", async () => {
  const partial = { ...totals, matched_attempts: 1 };
  vi.mocked(rpc).mockResolvedValueOnce(report).mockResolvedValueOnce({
    ...report, totals: partial, with_billing: true, teams: [{ ...team, totals: partial, lanes: [
      { ...editor, billing: "partial", matched_attempts: 1 }, { ...proof, billing: "unmatched" },
    ] }],
  });
  render(<RefreshEstimate {...props} />);
  toggle();
  fireEvent.click(await screen.findByRole("button", { name: bill }));
  await screen.findByText("完整匹配 0/2 个角色 · 匹配 1/4 次请求");
  expect(screen.getByRole<HTMLButtonElement>("button", { name: bill }).disabled).toBe(false);
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("shows incomplete cross-team costs and per-role prices for the whole plan including unrelated pending changes", async () => {
  const next = { ...team, team_id: "b", name: "复核" };
  vi.mocked(rpc).mockResolvedValueOnce({
    ...report, ...memory, incomplete: true, skipped_teams: 2, teams: [team, next],
    totals: { ...totals, calls: 4, attempts: 8, roles: 4, usage_roles: 4, priced_roles: 2, low_usd: 0.01, high_usd: 0.05 },
  });
  render(<RefreshEstimate {...props} target={memory} teams={[
    { team_id: "a", lanes: [first] }, { team_id: "b", lanes: [second] },
  ]} />);
  toggle();
  await screen.findByText("本轮参考价 小计 $0.01 – $0.05");
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "teams/estimateRefresh", { ...memory, with_billing: false }, expect.any(AbortSignal));
  expect(screen.getByText("已跳过 2 个团队")).toBeTruthy();
  expect(screen.getByText(/部分记录无法读取/)).toBeTruthy();
  expect(screen.getByText(/可能包含其他改动/)).toBeTruthy();
  const row = screen.getByText("复核 · 2 个角色");
  fireEvent.click(row);
  const group = within(row.closest("details")!);
  expect(group.getByText("本轮参考价 小计 $0.005 – $0.025")).toBeTruthy();
  expect(group.getByText("编辑 · new-model")).toBeTruthy();
  expect(group.getByText("校对 · other")).toBeTruthy();
});

it("keeps usage visible during a price outage and withholds billing for absent receipts", async () => {
  const missing = {
    ...usage, calls: 0, attempts: 0, low_usd: null, high_usd: null, input_tokens: null, output_tokens: null,
    cache_read_tokens: null, pricing: "no_receipts", billing_attempts: 0,
  };
  const gap = { ...totals, ...missing, usage_roles: 0, priced_roles: 0 };
  vi.mocked(rpc).mockResolvedValueOnce({
    ...report, pricing: "unavailable", totals: gap, teams: [{ ...team, totals: gap, lanes: [
      { ...editor, ...missing }, { ...proof, ...missing },
    ] }],
  });
  render(<RefreshEstimate {...props} />);
  toggle();
  await screen.findByText(/公开价暂不可用/);
  expect(screen.getByText("本轮参考价 未计价")).toBeTruthy();
  expect(screen.queryByText(/\$0/)).toBeNull();
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
  expect(screen.queryByText(/上次回执缺少/)).toBeNull();
});

it.each(["request", "not_kei"])("withholds KEI lookup without explicit request IDs for %s", async pricing => {
  vi.mocked(rpc).mockResolvedValueOnce({
    ...report, teams: [{ ...team, lanes: team.lanes.map(lane => ({ ...lane, billing_attempts: 0, pricing })) }],
  });
  render(<RefreshEstimate {...props} />);
  toggle();
  await screen.findByText(/本轮参考价/);
  expect(screen.queryByRole("button", { name: bill })).toBeNull();
  expect(!!screen.queryByText("上次回执缺少可核对的 KEI 请求编号。")).toBe(pricing === "request");
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each([
  { workspace: "elsewhere" }, { with_billing: true }, { teams: [{ ...team, revision: "old" }] },
  { teams: [{ ...team, team_id: "other" }] }, { teams: [{ ...team, lanes: [editor] }] },
  { teams: [{ ...team, lanes: [editor, { ...proof, session_id: "old" }] }] },
])("rejects a foreign plan or billing response %#", async change => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...report, ...change });
  render(<RefreshEstimate {...props} />);
  toggle();
  expect((await screen.findByRole("alert")).textContent).toMatch(/当前交付不一致/);
  expect(screen.queryByText(/本轮参考价/)).toBeNull();
});

it("rejects a stale memory version even in the same workspace", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...report, ...memory, latest_updated_at: "older" });
  render(<RefreshEstimate {...props} target={memory} />);
  toggle();
  expect((await screen.findByRole("alert")).textContent).toMatch(/当前交付不一致/);
});

it("requires the same plans when looking up the previous bill from a memory scan", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...report, ...memory })
    .mockResolvedValueOnce({ ...report, ...memory, with_billing: true, teams: [{ ...team, revision: "new-plan" }] });
  render(<RefreshEstimate {...props} target={memory} />);
  toggle();
  fireEvent.click(await screen.findByRole("button", { name: bill }));
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/estimateRefresh", {
    ...memory, with_billing: true, revisions: [{ team_id: "a", revision: "rev" }],
  }, expect.any(AbortSignal));
  expect((await screen.findByRole("alert")).textContent).toMatch(/当前交付不一致/);
  expect(screen.queryByText(/上次用量折算/)).toBeNull();
  expect(screen.queryByText(/本轮参考价/)).toBeNull();
});

it("cancels on collapse or project changes and discards late pricing or billing", async () => {
  let resolve!: (v: unknown) => void;
  const pending = () => new Promise(done => { resolve = done; });
  vi.mocked(rpc).mockImplementationOnce(pending).mockResolvedValueOnce(report).mockImplementationOnce(pending);
  const view = render(<RefreshEstimate {...props} />);
  toggle();
  toggle();
  expect(vi.mocked(rpc).mock.calls[0][3]?.aborted).toBe(true);
  toggle();
  await screen.findByText(/本轮参考价/);
  await act(async () => resolve({ ...report, workspace: "late" }));
  const button = screen.getByRole("button", { name: bill });
  fireEvent.click(button);
  fireEvent.click(button);
  expect(rpc).toHaveBeenCalledTimes(3);
  view.rerender(<RefreshEstimate {...props} workspace="/other" />);
  expect(vi.mocked(rpc).mock.calls[2][3]?.aborted).toBe(true);
  await act(async () => resolve({ ...report, with_billing: true }));
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.queryByText(/本轮参考价/)).toBeNull();
});
