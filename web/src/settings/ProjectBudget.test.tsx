import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { ProjectBudget } from "./ProjectBudget";
import { projectBudget, type ProjectBudgetView } from "./projectBudgetApi";
import ProjectUsage from "./ProjectUsage";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:/ARIS/周报";
const token = "browser";
const method = "usage/projectBudget";
const off: ProjectBudgetView = {
  workspace, revision: null, limits: null, cycle: "month", started_at: null, resets_at: null,
  requests: 0, in_flight: 0, tokens: 0, unknown_tokens: 0, unpriced: 0, usd_high: 0,
  reserved_tokens: 0, reserved_usd: 0, blocked: null,
};
const limits = { max_requests: 20, max_tokens: 50000, max_usd: 0.5 };
const on: ProjectBudgetView = {
  ...off, revision: "initial", limits, requests: 2, tokens: 3000, usd_high: 0.15,
  started_at: "2026-11-16T19:00:00Z", resets_at: "2026-12-01T00:00:00Z",
};
const pending = { ...on, in_flight: 1, reserved_tokens: 12000, reserved_usd: 0.04 };
const view = <ProjectBudget token={token} workspace={workspace} />;
const toggle = "项目预算", enable = "启用项目预算", save = "保存项目预算", clear = "关闭项目预算";
const refresh = "刷新项目预算", count = "请求次数上限", fee = "预估费用上限 USD";
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const set = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const value = (label: string) => screen.getByLabelText<HTMLInputElement>(label).value;

it("loads only on expansion, validates all caps and saves an explicit daily budget without a price request", async () => {
  const next = { max_requests: 80, max_tokens: null, max_usd: 0.75 };
  vi.mocked(rpc).mockResolvedValueOnce(off).mockResolvedValueOnce({ ...on, cycle: "day", limits: next });
  render(view);
  expect(button(toggle).getAttribute("aria-expanded")).toBe("false");
  expect(rpc).not.toHaveBeenCalled();
  click(toggle);
  await screen.findByLabelText(count);
  expect(rpc).toHaveBeenCalledExactlyOnceWith(token, method, { workspace }, expect.any(AbortSignal));
  expect(button(enable).disabled).toBe(true);
  set(count, "0");
  expect(button(enable).disabled).toBe(true);
  set(count, "80");
  set("预算周期", "day");
  set(fee, "-2");
  expect(button(enable).disabled).toBe(true);
  set(fee, "0.75");
  click(enable);
  await screen.findByText("已保存项目预算。");
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith(token, method, {
    workspace, revision: null, cycle: "day", limits: next,
  }, expect.any(AbortSignal));
  expect(button(save).disabled).toBe(true);
});

it("includes reservations once, refreshes counters without losing edits, and holds clearing until settlement", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(pending).mockResolvedValueOnce({ ...on, tokens: 3500 })
    .mockResolvedValueOnce({ ...on, tokens: 3500, cycle: "manual", resets_at: null, revision: "adjusted" });
  render(view);
  click(toggle);
  await screen.findByLabelText(count);
  expect(screen.getByText(/2026-12-01 00:00 重置/)).toBeTruthy();
  expect(screen.getByText("剩余 18")).toBeTruthy();
  expect(screen.getByText("剩余 35,000")).toBeTruthy();
  expect(screen.getByText("剩余 $0.31")).toBeTruthy();
  expect(screen.getByText(/另预留 12,000/)).toBeTruthy();
  expect(screen.getByRole<HTMLProgressElement>("progressbar", { name: "Token预算进度" }).value).toBeCloseTo(0.3);
  expect(screen.queryByRole("button", { name: clear })).toBeNull();
  set("预算周期", "manual");
  click(refresh);
  await screen.findByText("剩余 46,500");
  expect(value("预算周期")).toBe("manual");
  click(save);
  await screen.findByText("已保存项目预算。");
  expect(rpc).toHaveBeenLastCalledWith(token, method, {
    workspace, revision: on.revision, cycle: "manual", limits,
  }, expect.any(AbortSignal));
  expect(screen.getByText("剩余 46,500")).toBeTruthy();
  expect(screen.queryByText(/2026-12-01 00:00 重置/)).toBeNull();
});

it("preserves a conflicting draft and makes the user load the latest settings before clearing or editing again", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(on).mockRejectedValueOnce(new Error("项目预算已变更"))
    .mockResolvedValueOnce({ ...on, revision: "cli", limits: { ...limits, max_requests: 30 } })
    .mockResolvedValueOnce({ ...off, revision: "closed" }).mockResolvedValueOnce({ ...on, revision: "reopened" });
  render(view);
  click(toggle);
  await screen.findByLabelText(count);
  set(count, "55");
  click(save);
  await screen.findByText("项目预算已变更");
  expect(button(save).disabled).toBe(true);
  click(refresh);
  await screen.findByText(/载入最新设置会替换/);
  expect(value(count)).toBe("55");
  expect(button(clear).disabled).toBe(true);
  expect(button(save).disabled).toBe(true);
  click("载入最新设置");
  expect(value(count)).toBe("30");
  click(clear);
  click("取消");
  click(clear);
  expect(rpc).toHaveBeenCalledTimes(3);
  click("确认关闭项目预算");
  await screen.findByText(/已关闭项目预算/);
  expect(rpc).toHaveBeenLastCalledWith(token, method, {
    workspace, revision: "cli", limits: null, cycle: "month",
  }, expect.any(AbortSignal));
  set(count, "20");
  set(fee, "0.5");
  set("Token 上限", "50000");
  click(enable);
  await screen.findByText("已保存项目预算。");
  expect(rpc).toHaveBeenLastCalledWith(token, method, {
    workspace, revision: "closed", cycle: "month", limits,
  }, expect.any(AbortSignal));
});

it("makes unknown costs visible and refreshes only public prices with explicit consent", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...on, blocked: "预算待核对", unknown_tokens: 1, unpriced: 1 })
    .mockResolvedValueOnce({});
  render(view);
  click(toggle);
  await screen.findByText("预算待核对");
  expect(screen.getAllByText("剩余待核对")).toHaveLength(2);
  expect(screen.getByText(/1 次请求未计价/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
  click("刷新 KEI 公开价");
  await screen.findByText(/已刷新 KEI 公开价/);
  expect(rpc).toHaveBeenLastCalledWith(token, "kei/routing/prices", {}, expect.any(AbortSignal));
  expect(screen.getAllByText("剩余待核对")).toHaveLength(2);
});

it("keeps a draft across date changes and ignores a late save after a project switch", async () => {
  let resolve!: (value: unknown) => void;
  vi.mocked(rpc).mockImplementation(async (_, name, params) => {
    if (name === "usage/project") throw new Error("用量暂不可用");
    if (name === method && params && "revision" in params)
      return new Promise(done => { resolve = done; });
    return { ...off, workspace: params?.workspace };
  });
  const root = render(<ProjectUsage token={token} workspace={workspace} />);
  await screen.findByText("用量暂不可用");
  click(toggle);
  await screen.findByLabelText(count);
  set(count, "20");
  set("用量时间范围", "30");
  await screen.findByText("用量暂不可用");
  expect(value(count)).toBe("20");
  expect(vi.mocked(rpc).mock.calls.filter(c => c[1] === method)).toHaveLength(1);
  click(enable);
  const signal = vi.mocked(rpc).mock.calls.at(-1)?.[3];
  root.rerender(<ProjectUsage token={token} workspace="D:/Other" />);
  expect(signal?.aborted).toBe(true);
  click(toggle);
  await screen.findByLabelText(count);
  await act(async () => resolve({ ...on, limits: { ...limits, max_tokens: null, max_usd: null } }));
  expect(value(count)).toBe("");
  expect(screen.queryByText("已保存项目预算。")).toBeNull();
  await waitFor(() => expect(button(enable).disabled).toBe(true));
});

it.each(["workspace", "revision", "cycle", "limits", "reserved", "inflight", "timestamp"])(
  "rejects inconsistent project budget confirmations (%s)", async key => {
    const bad: Record<string, unknown> = { ...on, revision: "updated" };
    if (key === "workspace") bad.workspace = workspace + "other";
    if (key === "revision") bad.revision = "initial";
    if (key === "cycle") bad.cycle = "day";
    if (key === "limits") bad.limits = { ...limits, max_tokens: null };
    if (key === "reserved") bad.reserved_usd = -1;
    if (key === "inflight") bad.in_flight = 3;
    if (key === "timestamp") bad.started_at = null;
    vi.mocked(rpc).mockResolvedValueOnce(bad);
    await expect(projectBudget(token, workspace, new AbortController().signal, {
      revision: "initial", cycle: "month", limits,
    })).rejects.toThrow("不一致");
  });
