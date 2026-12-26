import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { KeiSettings } from "./KeiSettings";
import * as api from "./api";

vi.mock("./api", async (original) => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const config = { base_url: "http://127.0.0.1:31880/v1", configured: false, profiles: [] };
const authorizeUrl = "http://127.0.0.1:31880/aris/import?state=test-state";

afterEach(() => { cleanup(); vi.useRealTimers(); vi.restoreAllMocks(); vi.resetAllMocks(); vi.unstubAllGlobals(); });

describe("KEI import browser integration", () => {
  it("refreshes the surrounding model choices when revisiting after an external import", async () => {
    const onChanged = vi.fn();
    vi.mocked(api.rpc).mockResolvedValue(config);
    render(<KeiSettings token="test-token" onChanged={onChanged} />);
    await waitFor(() => expect(onChanged).toHaveBeenCalledOnce());
    expect(screen.getByLabelText("API Base URL")).toBeTruthy();
  });

  it("opens the native external authorization URL without a blank popup and signals completion", async () => {
    vi.stubGlobal("__ARIS_DESKTOP__", true);
    const postMessage = vi.fn(); vi.stubGlobal("ipc", { postMessage });
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "kei/import/start") return { url: authorizeUrl };
      if (method === "kei/import/status") return { status: "completed", imported_count: 2 };
      return config;
    });
    render(<KeiSettings token="test-token" />);
    fireEvent.click(await screen.findByRole("button", { name: "从 KEIAPI 一键导入" }));
    await waitFor(() => expect(postMessage).toHaveBeenCalledWith(JSON.stringify({ event: "aris-imported", version: 1 })));
    expect(open).toHaveBeenCalledExactlyOnceWith(authorizeUrl, "_blank");
    expect((await screen.findByRole("status")).textContent).toContain("2");
  });

  it("reserves a browser popup synchronously then navigates after receiving the URL", async () => {
    const popup = { opener: "parent", location: { href: "about:blank" }, close: vi.fn() };
    const open = vi.spyOn(window, "open").mockReturnValue(popup as unknown as Window);
    let resolveStart: (value: unknown) => void = () => {};
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "kei/import/start") return new Promise((resolve) => { resolveStart = resolve; });
      if (method === "kei/import/status") return { status: "pending" };
      return config;
    });
    render(<KeiSettings token="test-token" />);
    fireEvent.click(await screen.findByRole("button", { name: "从 KEIAPI 一键导入" }));
    expect(open).toHaveBeenCalledExactlyOnceWith("about:blank", "_blank");
    expect(popup.opener).toBeNull();
    resolveStart({ url: authorizeUrl });
    await waitFor(() => expect(popup.location.href).toBe(authorizeUrl));
    expect(screen.getByRole("link", { name: "未打开时点击这里" })).toBeTruthy();
  });
});

const pending = { status: "pending", url: authorizeUrl, remaining_secs: 245, import_id: "first" };
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const count = (method: string) => vi.mocked(api.rpc).mock.calls.filter(call => call[1] === method).length;

describe("resumable KEI import", () => {
  it("reopens pending authorization without a popup, follows exchange and preserves unsaved fields on completion", async () => {
    vi.useFakeTimers();
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    const onChanged = vi.fn();
    const template = { id: "gpt", name: "GPT", family: "gpt", model: "" };
    const imported = { ...template, name: "New model", model: "example-codex", api_key_env: "API_REFERENCE" };
    const states = [pending, { status: "exchanging", url: authorizeUrl }, { status: "completed", imported_count: 1 }];
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "kei/import/status") return states.shift();
      if (method === "kei/config") return { ...config, profiles: [states.length ? template : imported] };
      throw new Error(method);
    });
    render(<KeiSettings token="first-project" onChanged={onChanged} />);
    await advance(0);
    expect(open).not.toHaveBeenCalled();
    expect(screen.getByRole("link", { name: "重新打开授权页" }).getAttribute("href")).toBe(authorizeUrl);
    expect(screen.getByText(/5 分钟内到期/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText("API Base URL"), { target: { value: "https://draft.example/v1" } });
    fireEvent.change(screen.getByLabelText("名称"), { target: { value: "我的模型" } });
    fireEvent.change(screen.getByPlaceholderText("输入新密钥"), { target: { value: "unsaved-input" } });
    await advance(1500);
    expect(screen.getByText(/授权已确认/)).toBeTruthy();
    expect(screen.queryByRole("link")).toBeNull();
    expect(screen.queryByText("取消等待")).toBeNull();
    await advance(1500);
    expect(screen.getByText(/已导入 1 个模型/)).toBeTruthy();
    for (const field of ["我的模型", "example-codex", "API_REFERENCE", "https://draft.example/v1", "unsaved-input"]) {
      expect(screen.getByDisplayValue(field)).toBeTruthy();
    }
    expect(onChanged).toHaveBeenCalledTimes(2);
    await advance(10000);
    expect(count("kei/import/status")).toBe(3);
    expect(count("kei/import/start")).toBe(0);
    expect(count("kei/update")).toBe(0);
  });

  it("cancels the selected pending ID and ignores an older in-flight completion", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("__ARIS_DESKTOP__", true);
    const postMessage = vi.fn();
    vi.stubGlobal("ipc", { postMessage });
    let finish!: (value: unknown) => void;
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "kei/import/status") return count(method) === 1 ? pending : new Promise(resolve => { finish = resolve; });
      if (method === "kei/import/cancel") return { status: "idle" };
      return config;
    });
    render(<KeiSettings token="selected" />);
    await advance(1500);
    fireEvent.click(screen.getByText("取消等待"));
    await advance(0);
    expect(api.rpc).toHaveBeenCalledWith("selected", "kei/import/cancel", { import_id: "first" }, expect.any(AbortSignal));
    expect(screen.getByText(/已取消等待/)).toBeTruthy();
    expect(screen.queryByRole("link")).toBeNull();
    await act(async () => finish({ status: "completed", imported_count: 1 }));
    await advance(9000);
    expect(screen.getByText("从 KEIAPI 一键导入")).toBeTruthy();
    expect(count("kei/import/status")).toBe(2);
    expect(postMessage).not.toHaveBeenCalled();
  });

  it("starts a new authorization only after cancelling the exact earlier one", async () => {
    vi.useFakeTimers();
    const popup = { location: { href: "about:blank" }, close: vi.fn() };
    const open = vi.spyOn(window, "open").mockReturnValue(popup as unknown as Window);
    const next = { ...pending, url: authorizeUrl + "-new", import_id: "second" };
    let finish!: (value: unknown) => void;
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "kei/import/status") return count(method) === 1 ? pending : next;
      if (method === "kei/import/cancel") return new Promise(resolve => { finish = resolve; });
      if (method === "kei/import/start") return next;
      return config;
    });
    render(<KeiSettings token="selected" />);
    await advance(0);
    fireEvent.click(screen.getByText("重新开始"));
    expect(open).toHaveBeenCalledExactlyOnceWith("about:blank", "_blank");
    expect(count("kei/import/start")).toBe(0);
    await act(async () => finish({ status: "idle" }));
    expect(count("kei/import/start")).toBe(1);
    expect(popup.location.href).toBe(next.url);
    expect(screen.getByRole("link").getAttribute("href")).toBe(next.url);
  });

  it("synchronizes an exchange on mount but never repeats a completed import after switching projects", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("__ARIS_DESKTOP__", true);
    const postMessage = vi.fn();
    vi.stubGlobal("ipc", { postMessage });
    let finish!: (value: unknown) => void;
    vi.mocked(api.rpc).mockImplementation(async (token, method) => {
      if (method === "kei/import/status") {
        if (token === "b") return { status: "completed", imported_count: 7 };
        return count(method) === 1 ? { status: "exchanging" } : new Promise(resolve => { finish = resolve; });
      }
      return config;
    });
    const { rerender } = render(<KeiSettings token="a" />);
    await advance(0);
    expect(screen.getByText(/正在导入模型/)).toBeTruthy();
    await advance(1500);
    rerender(<KeiSettings token="b" />);
    await act(async () => finish({ status: "completed", imported_count: 1 }));
    await advance(6000);
    expect(screen.getByText("从 KEIAPI 一键导入")).toBeTruthy();
    expect(screen.queryByText(/已导入/)).toBeNull();
    expect(postMessage).not.toHaveBeenCalled();
    expect(count("kei/import/status")).toBe(3);
  });
});
