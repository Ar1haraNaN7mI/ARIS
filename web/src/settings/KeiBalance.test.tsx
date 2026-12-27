import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { KeiBalance } from "./KeiBalance";
import { keiBalance, type BalanceReport, type KeyGroup } from "./keiBalanceApi";
import ProjectUsage from "./ProjectUsage";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); vi.useRealTimers(); });

const workspace = "C:/ARIS/调研";
const token = "local";
const method = "usage/keiBalance";
const view = <KeiBalance token={token} workspace={workspace} />;
const toggle = "KEI 余额", refresh = "刷新 KEI 余额";
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const setting = () => screen.getByRole<HTMLButtonElement>("switch", { name: "本项目派工前检查 Key" });

const key: KeyGroup = {
  profiles: ["research", "review"], models: ["alpha", "beta"], status: "unchecked",
  expires_at: null, wallet_usd: null, key_limit_usd: null, key_remaining_usd: null, subscription: null,
};
const local: BalanceReport = {
  workspace, revision: null, preflight: false, checked_at: null, stale: false, groups: [key],
};
const active: KeyGroup = {
  ...key, status: "active", wallet_usd: 0, expires_at: "2027-02-03T00:00:00+00:00",
  subscription: { remaining_usd: 3.123456, limit_usd: 10, expires_at: "2027-01-01T00:00:00Z" },
};
const checked: BalanceReport = { ...local, checked_at: "2026-11-17T10:08:15Z", groups: [active] };

it("reads locally on expansion, then shows independent wallet, key and plan receipts only after a click", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(local).mockResolvedValueOnce({
    ...checked, groups: [active, {
      ...key, profiles: ["editor"], models: ["beta"], status: "exhausted",
      key_limit_usd: 25, key_remaining_usd: 0, wallet_usd: 20,
    }, { ...key, profiles: ["research-b"], models: ["gamma"], status: "rate_limited" }],
  });
  render(view);
  expect(rpc).not.toHaveBeenCalled();
  click(toggle);
  await screen.findByText("尚未查询");
  expect(rpc).toHaveBeenCalledExactlyOnceWith(token, method, { workspace }, expect.any(AbortSignal));
  expect(screen.queryByText("不限额")).toBeNull();
  click(refresh);
  await screen.findByText("查询限流，稍后再试");
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith(token, method, { workspace, refresh: true }, expect.any(AbortSignal));
  const [first, second, third] = screen.getAllByRole("article").map(el => within(el));
  expect(first.getByText("alpha、beta")).toBeTruthy();
  expect(first.getByText(/research、review · Key 到期 2027-02-03/)).toBeTruthy();
  expect(first.getByText("有效")).toBeTruthy();
  expect(first.getByText("$0.00")).toBeTruthy();
  expect(first.getByText("不限额")).toBeTruthy();
  expect(first.getByText("$3.123456").textContent).toBe("$3.123456 / $10.00");
  expect(first.getByText("套餐最早到期 2027-01-01 00:00:00 UTC")).toBeTruthy();
  expect(second.getByText("Key 额度已用完")).toBeTruthy();
  expect(second.getByText("$20.00")).toBeTruthy();
  expect(second.getByText("$0.00").textContent).toBe("$0.00 / $25.00");
  expect(second.getByText("未提供")).toBeTruthy();
  expect(third.queryByText(/\$/)).toBeNull();
  click(toggle);
  expect(screen.queryByRole("article")).toBeNull();
});

it("indicates stale snapshots after 60 seconds without polling", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(checked.checked_at!));
  vi.mocked(rpc).mockResolvedValueOnce(checked);
  render(view);
  await act(async () => { click(toggle); });
  expect(screen.getByText(/查询于 2026-11-17 10:08:15 UTC/)).toBeTruthy();
  expect(screen.queryByText(/快照已过期/)).toBeNull();
  act(() => vi.advanceTimersByTime(60_000));
  expect(screen.getByText(/快照已过期/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("refreshes only public prices while retaining the displayed Key snapshot even on failure", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(checked).mockRejectedValueOnce(new Error("价格服务暂时离线")).mockResolvedValueOnce({});
  render(view);
  click(toggle);
  await screen.findByText("有效");
  expect(screen.getByText(/同一 Key.*估算不足仍可派工.*只记录结论/)).toBeTruthy();
  expect(screen.getByText(/24 小时内.*匿名查询/)).toBeTruthy();
  click("刷新 KEI 公开价");
  await screen.findByText("价格服务暂时离线");
  expect(screen.getByText("$3.123456")).toBeTruthy();
  click("刷新 KEI 公开价");
  await screen.findByText("已刷新 KEI 公开价，供后续派工使用。");
  expect(screen.getByText("$3.123456")).toBeTruthy();
  expect(screen.queryByText("价格服务暂时离线")).toBeNull();
  expect(vi.mocked(rpc).mock.calls.map(c => [c[1], c[2]])).toEqual([
    [method, { workspace }], ["kei/routing/prices", {}], ["kei/routing/prices", {}],
  ]);
});

it("saves the preflight opt-in using the displayed revision and reloads locally on conflict", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(checked).mockResolvedValueOnce({ ...local, preflight: true, revision: "r1" })
    .mockRejectedValueOnce(new Error("设置已变更")).mockResolvedValueOnce({ ...local, groups: [], revision: "r2" });
  render(view);
  click(toggle);
  await screen.findByText("有效");
  expect(setting().getAttribute("aria-checked")).toBe("false");
  fireEvent.click(setting());
  expect(setting().disabled).toBe(true);
  await screen.findByText("尚未查询");
  expect(screen.queryByText("不限额")).toBeNull();
  expect(setting().getAttribute("aria-checked")).toBe("true");
  fireEvent.click(setting());
  await screen.findByText("设置已变更");
  expect(screen.queryByRole("switch")).toBeNull();
  click("重新读取");
  await screen.findByText(/请先在「模型服务」/);
  expect(setting().getAttribute("aria-checked")).toBe("false");
  expect(screen.queryByRole("button", { name: refresh })).toBeNull();
  expect(vi.mocked(rpc).mock.calls.map(c => c[2])).toEqual([
    { workspace }, { workspace, revision: null, preflight: true }, { workspace, revision: "r1", preflight: false }, { workspace },
  ]);
});

it.each(["workspace", "token", "collapse"])("discards a late refresh after %s changes but survives period changes", async change => {
  let reply!: (result: BalanceReport) => void;
  vi.mocked(rpc).mockImplementation(async (_, name, params) => {
    if (name !== method) throw new Error("用量暂不可用");
    return params?.refresh ? new Promise(resolve => { reply = resolve; }) : local;
  });
  const root = render(<ProjectUsage workspace={workspace} token={token} />);
  await screen.findByText("用量暂不可用");
  click(toggle);
  await screen.findByText("尚未查询");
  click(refresh);
  const signal = vi.mocked(rpc).mock.calls.at(-1)?.[3];
  fireEvent.change(screen.getByLabelText("用量时间范围"), { target: { value: "30" } });
  await screen.findByText("用量暂不可用");
  expect(signal?.aborted).toBe(false);
  expect(vi.mocked(rpc).mock.calls.filter(c => c[1] === method)).toHaveLength(2);
  if (change === "collapse") click(toggle);
  else root.rerender(<ProjectUsage token={change === "token" ? "other" : token}
    workspace={change === "workspace" ? "D:/other" : workspace} />);
  expect(signal?.aborted).toBe(true);
  await act(async () => reply(checked));
  expect(screen.queryByText("不限额")).toBeNull();
  expect(screen.queryByRole("article")).toBeNull();
});

it.each([
  ["workspace", { workspace: "other" }], ["bad date", { checked_at: "?" }], ["unchecked", local],
  ["duplicate profile", { groups: [active, active] }], ["invalid status", { groups: [{ ...active, status: "error" }] }],
  ["wallet", { groups: [{ ...active, wallet_usd: -1 }] }], ["partial cap", { groups: [{ ...active, key_limit_usd: 4 }] }],
  ["subscription", { groups: [{ ...active, subscription: { ...active.subscription, limit_usd: 1 } }] }],
  ["missing cap", { groups: [{ ...active, status: "exhausted" }] }],
] as const)("rejects inconsistent KEI receipts (%s)", async (_, patch) => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...checked, ...patch });
  await expect(keiBalance(token, workspace, new AbortController().signal, { refresh: true })).rejects.toThrow("不一致");
});

it("rejects stale or mismatched preflight acknowledgements", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...local, preflight: true, revision: "r1" })
    .mockResolvedValueOnce({ ...local, preflight: false, revision: "r2" });
  const save = () => keiBalance(token, workspace, new AbortController().signal, { revision: "r1", preflight: true });
  await expect(save()).rejects.toThrow("不一致");
  await expect(save()).rejects.toThrow("不一致");
});
