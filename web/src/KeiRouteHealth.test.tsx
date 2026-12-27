import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { KeiSettings } from "./KeiSettings";
import { keiChanged, watchKei } from "./keiSync";
import type { KeiConfig } from "./teamTypes";
import type { KeiHealth } from "./types";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.useRealTimers(); vi.resetAllMocks(); });

const saved: KeiConfig = {
  base_url: "https://example.invalid/v1", revision: "saved", configured: true,
  profiles: [
    { id: "primary", model: "writer", name: "主模型", family: "gpt", fallback_profile_ids: ["backup"] },
    { id: "backup", model: "reader", name: "校对", family: "glm", api_key_env: "PROFILE_KEY" },
  ],
  profile_status: {
    primary: { state: "ready", key_source: "gateway" }, backup: { state: "ready", key_source: "profile" },
  },
};
const limited: KeiHealth = {
  state: "cooldown", reason: "rate_limit", http_status: 429, failures: 2,
  retry_after_secs: 47, last_failure_at_ms: 1746087000000,
};
const calls = (method: string) => vi.mocked(rpc).mock.calls.filter(call => call[1] === method);
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const tick = (ms = 0) => act(async () => vi.advanceTimersByTimeAsync(ms));
function mount(initial: KeiConfig, action?: (method: string) => Promise<unknown>) {
  vi.mocked(rpc).mockImplementation(async (token, method) => {
    if (method === "kei/config") return token === "local" ? initial : saved;
    if (method === "kei/import/status") return { status: "idle" };
    if (action) return action(method);
    throw new Error(method);
  });
  return render(<KeiSettings token="local" />);
}

it("shows matching primary and backup health, and releases only the selected saved route", async () => {
  const primary = { ...limited, reason: "server_error" as const, http_status: 503 };
  let finish!: (v: unknown) => void;
  mount({ ...saved, health: { primary, backup: limited } }, () => new Promise(resolve => { finish = resolve; }));
  await screen.findByText(/HTTP 503 · 服务异常 · 连续失败 2 次/);
  expect(screen.getByText(/固定单模型仍直连/)).toBeTruthy();
  expect(screen.getByText(/首次限流或超时等待 30 秒/)).toBeTruthy();
  const main = within(screen.getByRole("group", { name: "主模型" }));
  fireEvent.click(main.getByText("1 条备用线路待恢复"));
  const reset = await main.findByRole<HTMLButtonElement>("button", { name: "提前允许重试 · 备用 校对 · reader" });
  expect(main.getByText("HTTP 429 · 请求限流 · 连续失败 2 次")).toBeTruthy();
  fireEvent.change(main.getByLabelText("名称"), { target: { value: "未保存草稿" } });
  fireEvent.click(reset);
  fireEvent.click(reset);
  expect(calls("kei/health/reset")).toEqual([
    ["local", "kei/health/reset", { profile_id: "backup", revision: "saved" }, expect.any(AbortSignal)],
  ]);
  await act(async () => finish({ health: { primary } }));
  expect(screen.getByText(/已解除这条线路的冷却/)).toBeTruthy();
  expect(screen.getByDisplayValue("未保存草稿")).toBeTruthy();
  expect(screen.queryByText(/HTTP 429/)).toBeNull();
  expect(screen.getByText(/HTTP 503/)).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.map(call => call[1]).sort()).toEqual(["kei/config", "kei/health/reset", "kei/import/status"]);
});

it("counts down locally and refreshes all profiles together without sending a probe", async () => {
  vi.useFakeTimers();
  const waiting = { ...limited, state: "probe_ready", retry_after_secs: 0 };
  mount({ ...saved, health: { primary: { ...limited, retry_after_secs: 2 }, backup: limited } }, async method => {
    if (method !== "kei/health") throw new Error(method);
    if (calls(method).length === 1) return { health: { primary: waiting } };
    if (calls(method).length === 2) return { health: { primary: { ...waiting, state: "probing" } } };
    return { health: {} };
  });
  await tick();
  expect(screen.getByText("冷却剩余 2 秒")).toBeTruthy();
  await tick(1000);
  expect(screen.getByText("冷却剩余 1 秒")).toBeTruthy();
  expect(screen.getByText("冷却剩余 46 秒")).toBeTruthy();
  expect(calls("kei/health")).toHaveLength(0);
  await tick(1000);
  expect(screen.getByText("等待下一次任务重试")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /提前允许重试/ })).toBeNull();
  expect(calls("kei/health")).toHaveLength(1);
  await tick(10000);
  expect(screen.getByText("正在验证恢复情况")).toBeTruthy();
  await tick(2500);
  expect(screen.queryByText(/HTTP 429/)).toBeNull();
  await tick(60000);
  expect(calls("kei/health")).toHaveLength(3);
  expect(calls("kei/config")).toHaveLength(1);
  expect(rpc).toHaveBeenCalledTimes(5);
});

it("withholds reset for changed model, protocol, endpoint or gateway key and keeps draft values across local reads", async () => {
  mount({ ...saved, health: { primary: limited } }, async () => ({ health: { primary: { ...limited, http_status: 503 } } }));
  await screen.findByText(/HTTP 429/);
  const main = within(screen.getByRole("group", { name: "主模型" }));
  for (const [element, value, original] of [
    [main.getByLabelText("模型 ID"), "new", "writer"],
    [main.getByLabelText("API 协议"), "responses", ""],
    [screen.getByLabelText("API Base URL"), "https://other.invalid/v1", saved.base_url],
    [screen.getByPlaceholderText("输入新密钥"), "example-only", ""],
  ] as const) {
    fireEvent.change(element, { target: { value } });
    expect(screen.queryByRole("button", { name: /提前允许重试/ })).toBeNull();
    fireEvent.change(element, { target: { value: original } });
    expect(button("提前允许重试 · 主模型")).toBeTruthy();
  }
  fireEvent.change(main.getByLabelText("名称"), { target: { value: "待保存" } });
  fireEvent.click(button("刷新线路状态"));
  await screen.findByText(/HTTP 503/);
  expect(screen.getByDisplayValue("待保存")).toBeTruthy();
  expect(calls("kei/health")).toEqual([["local", "kei/health", {}, expect.any(AbortSignal)]]);
  expect(calls("kei/update")).toHaveLength(0);
});

it("uses a fresh same-revision snapshot on reopen and coalesces lightweight reads after focus", async () => {
  vi.useFakeTimers();
  const observer = vi.fn();
  const stop = watchKei("local", observer);
  try {
    keiChanged("local", { ...saved, health: { primary: limited } });
    mount(saved, async () => ({ health: { primary: limited } }));
    await tick();
    expect(screen.queryByText(/HTTP 429/)).toBeNull();
    await tick(30000);
    expect(calls("kei/health")).toHaveLength(0);
    window.dispatchEvent(new Event("focus"));
    document.dispatchEvent(new Event("visibilitychange"));
    await tick(180);
    expect(calls("kei/health")).toHaveLength(1);
    expect(screen.getByText(/HTTP 429/)).toBeTruthy();
    expect(observer).toHaveBeenCalledTimes(1);
  } finally { stop(); }
});

it("discards stale health responses on profile replacement and project switches", async () => {
  let finish!: (v: unknown) => void;
  const view = mount(saved, () => new Promise(resolve => { finish = resolve; }));
  await screen.findByLabelText("API Base URL");
  fireEvent.click(button("刷新线路状态"));
  act(() => keiChanged("local", { ...saved, revision: "newer", health: { primary: limited } }));
  expect(calls("kei/health")[0][3]?.aborted).toBe(true);
  await act(async () => finish({ health: {} }));
  expect(screen.getByText(/HTTP 429/)).toBeTruthy();
  fireEvent.click(button("提前允许重试 · 主模型"));
  expect(calls("kei/health/reset")[0][2]).toEqual({ profile_id: "primary", revision: "newer" });
  view.rerender(<KeiSettings token="another" />);
  expect(calls("kei/health/reset")[0][3]?.aborted).toBe(true);
  await act(async () => finish({ health: { backup: limited } }));
  expect(screen.queryByText(/HTTP 429/)).toBeNull();
  expect(screen.queryByText(/已解除这条线路/)).toBeNull();
});
