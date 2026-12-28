import { act, cleanup, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { KeiSettings } from "./KeiSettings";
import { useTeams } from "./useTeams";
import { useHarness } from "./useHarness";
import { watchKei } from "./keiSync";
import { teamChanged, watchAuthorResults } from "./teamChange";
import type { Bootstrap } from "./types";
import { rpc } from "./api";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const tick = (ms = 0) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const calls = (method: string) => vi.mocked(rpc).mock.calls.filter(call => call[1] === method);
const pending = { status: "pending", import_id: "request", url: "https://example.test/authorize", remaining_secs: 310 };
const model = { name: "original", backend: "stub", local: false, ready: false };
const boot: Bootstrap = {
  token: "test", workspace: "demo", profile: { username: "Me", badge_id: "" }, model, status: "missing_credentials",
  inventory_mode: "mounted", skills: [], plugins: [], latest_sequence: 0, sessions: [],
};
const first = {
  revision: "first", base_url: "https://example.test/v1", configured: false, effective_model: model,
  profiles: [{ id: "model", name: "First model", family: "gpt", model: "original" }],
};
const second = {
  ...first, revision: "second", configured: true, effective_model: { ...model, name: "imported", ready: true },
  profiles: [{ ...first.profiles[0], name: "Second model", model: "imported" }],
};
function Workbench({ token, settings }: { token: string; settings: boolean }) {
  const state = useTeams(token);
  return <>
    <p data-testid="model">{state.config?.profiles[0].model}</p>
    {settings && <KeiSettings token={token} onChanged={state.refreshConfig} />}
  </>;
}
const sent = vi.fn();
let receive: (data: string) => void;
beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("BroadcastChannel", class {
    onmessage?: (event: { data: string }) => void;
    constructor() { receive = data => this.onmessage?.({ data }); }
    postMessage = sent;
    close() {}
  });
});
afterEach(async () => {
  cleanup();
  await tick(10000);
  vi.useRealTimers();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

describe("KEI configuration synchronization", () => {
  it("reuses existing lane polling for an exact review completion and sends a single invalidation", async () => {
    const pending = { team_id: "team", author_session_id: "sa", author_id: "a", dispatch_id: "d" };
    const changed = vi.fn();
    const stop = watchAuthorResults("sales", [pending], changed);
    const receipt = (session_id: string) => ({
      kind: "proposal_retention_finished", agent_id: "a",
      message: JSON.stringify({ message_id: "d", team_id: "team", session_id, status: "interrupted" }),
    });
    const team = { id: "team", agents: [], status: "completed", events: [receipt("other")] };
    vi.mocked(rpc).mockImplementation(async (_, method) => method === "teams/list" ? { teams: [structuredClone(team)] } : first);
    try {
      renderHook(() => useTeams("sales"));
      await tick();
      expect(changed).not.toHaveBeenCalled();
      team.events.push(receipt("sa"));
      await tick(5000);
      expect(changed).toHaveBeenCalledTimes(1);
      await tick(5000);
      expect(changed).toHaveBeenCalledTimes(1);
      expect(calls("teams/list")).toHaveLength(3);
      expect(calls("kei/config")).toHaveLength(1);
      expect(sent).not.toHaveBeenCalled();
    } finally { stop(); }
  });

  it("refreshes the right team's lanes immediately after a dispatch, without reloading model settings", async () => {
    vi.mocked(rpc).mockImplementation(async (_, method) => method === "teams/list" ? { teams: [] } : first);
    const view = renderHook(({ token }) => useTeams(token), { initialProps: { token: "sales" } });
    await tick();
    const sales = calls("teams/list")[0];
    expect(calls("teams/list")).toHaveLength(1);
    act(() => teamChanged("other"));
    await tick();
    expect(calls("teams/list")).toHaveLength(1);
    act(() => teamChanged("sales"));
    await tick();
    expect(sales[3]?.aborted).toBe(true);
    expect(calls("teams/list")).toHaveLength(2);
    expect(calls("kei/config")).toHaveLength(1);
    view.rerender({ token: "other" });
    await tick();
    act(() => teamChanged("sales"));
    await tick();
    expect(calls("teams/list").map(c => c[0])).toEqual(["sales", "sales", "other"]);
    expect(sent).not.toHaveBeenCalled();
  });

  it("continues a pending import outside settings, refreshing the current project exactly once", async () => {
    let finished = false;
    vi.mocked(rpc).mockImplementation(async (_token, method) => {
      if (method === "teams/list") return { teams: [] };
      if (method === "kei/config") return finished ? second : first;
      if (method === "kei/import/status") {
        if (calls(method).length === 1) return pending;
        if (calls(method).length === 2) return { status: "exchanging" };
        finished = true;
        return { status: "completed" };
      }
      throw new Error(method);
    });
    const view = render(<Workbench token="a" settings={false} />);
    await tick();
    view.rerender(<Workbench token="a" settings />);
    await tick();
    expect(screen.getByText("等待 KEI API 确认")).toBeTruthy();
    view.rerender(<Workbench token="b" settings={false} />);
    await tick();
    const reads = calls("kei/config").length;
    expect(screen.queryByRole("link")).toBeNull();
    await tick(3000);
    expect(screen.getByTestId("model").textContent).toBe("imported");
    expect(calls("kei/config").at(-1)?.[0]).toBe("b");
    expect(calls("kei/import/status").map(call => call[0])).toEqual(["a", "a", "a"]);
    expect(sent).toHaveBeenCalledExactlyOnceWith("changed");
    await tick(30000);
    expect(calls("kei/config")).toHaveLength(reads + 1);
    expect(calls("kei/import/status")).toHaveLength(3);
    expect(calls("kei/models")).toHaveLength(0);
  });

  it("hands a pending import back to a reopened panel without a second poller", async () => {
    vi.mocked(rpc).mockImplementation(async (_token, method) => {
      if (method === "teams/list") return { teams: [] };
      if (method === "kei/config") return first;
      if (method === "kei/import/status") return pending;
      if (method === "kei/import/cancel") return { status: "idle" };
      throw new Error(method);
    });
    const view = render(<Workbench token="a" settings={false} />);
    await tick();
    view.rerender(<Workbench token="a" settings />);
    await tick();
    view.rerender(<Workbench token="a" settings={false} />);
    await tick(300);
    view.rerender(<Workbench token="a" settings />);
    await tick(1500);
    expect(calls("kei/import/status")).toHaveLength(3);
    fireEvent.click(screen.getByText("取消等待"));
    await tick();
    view.rerender(<Workbench token="a" settings={false} />);
    await tick(30000);
    expect(calls("kei/import/status")).toHaveLength(3);
    expect(sent).not.toHaveBeenCalled();
  });

  it("keeps a completed import's config read alive when the panel closes mid-refresh", async () => {
    let finish!: (value: unknown) => void;
    vi.mocked(rpc).mockImplementation(async (_token, method) => {
      if (method === "teams/list") return { teams: [] };
      if (method === "kei/import/status") return calls(method).length === 1 ? pending : { status: "completed" };
      if (method === "kei/config") return calls(method).length === 1 ? first : new Promise(resolve => { finish = resolve; });
      throw new Error(method);
    });
    const view = render(<Workbench token="a" settings />);
    await tick(1500);
    view.rerender(<Workbench token="a" settings={false} />);
    await act(async () => finish(second));
    await tick(6000);
    expect(screen.getByTestId("model").textContent).toBe("imported");
    expect(calls("kei/import/status")).toHaveLength(2);
    expect(calls("kei/config")).toHaveLength(2);
    expect(sent).toHaveBeenCalledExactlyOnceWith("changed");
  });

  it("coalesces focus, visibility and other-window notifications without restarting chat observers", async () => {
    vi.mocked(rpc).mockImplementation(async (_token, method) => {
      if (method === "kei/config") return second;
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise(() => {});
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(boot));
    await tick();
    const received = vi.fn();
    const unwatch = watchKei(boot.token, received);
    expect(calls("kei/config")).toHaveLength(0);
    window.dispatchEvent(new Event("focus"));
    document.dispatchEvent(new Event("visibilitychange"));
    receive("changed");
    await tick(100);
    expect(calls("kei/config")).toHaveLength(1);
    expect(result.current.data?.model).toEqual(second.effective_model);
    expect(result.current.data?.status).toBe("ready");
    receive("changed");
    await tick(12000);
    expect(received).toHaveBeenCalledOnce();
    expect(calls("kei/config")).toHaveLength(2);
    expect(calls("events/wait")).toHaveLength(1);
    expect(calls("approvals/list")).toHaveLength(1);
    expect(sent).not.toHaveBeenCalled();
    unwatch();
  });

  it("does not let stale reads undo a key change or broadcast credentials", async () => {
    let finish!: (result: unknown) => void;
    vi.mocked(rpc).mockImplementation(async (_token, method) => {
      if (method === "teams/list") return { teams: [] };
      if (method === "kei/import/status") return { status: "idle" };
      if (method === "kei/config") return calls(method).length === 1 ? first : new Promise(resolve => { finish = resolve; });
      if (method === "kei/credential") return second;
      throw new Error(method);
    });
    render(<Workbench token="a" settings />);
    await tick();
    window.dispatchEvent(new Event("focus"));
    await tick(100);
    const secret = screen.getByPlaceholderText("输入新密钥");
    fireEvent.change(secret, { target: { value: "example-key" } });
    fireEvent.click(screen.getByText("保存密钥"));
    await tick();
    expect(calls("kei/credential")[0][2]).toEqual({ api_key: "example-key", revision: "first" });
    expect(calls("kei/config")[1][3]?.aborted).toBe(true);
    await act(async () => finish(first));
    expect(screen.getByTestId("model").textContent).toBe("imported");
    expect(screen.getByDisplayValue("Second model")).toBeTruthy();
    expect((secret as HTMLInputElement).value).toBe("");
    expect(sent).toHaveBeenCalledExactlyOnceWith("changed");
  });

  it("rebases stale edits without overwriting the draft or retrying a write automatically", async () => {
    vi.mocked(rpc).mockImplementation(async (_token, method) => {
      if (method === "kei/import/status") return { status: "idle" };
      if (method === "kei/config") return calls(method).length === 1 ? first : second;
      if (method === "kei/update") throw new Error("配置已被其他窗口更新");
      throw new Error(method);
    });
    render(<KeiSettings token="a" />);
    await tick();
    fireEvent.change(screen.getByLabelText("名称"), { target: { value: "Draft" } });
    fireEvent.click(screen.getByText("保存配置"));
    await tick();
    expect(calls("kei/update")).toHaveLength(1);
    expect(calls("kei/update")[0][2]?.revision).toBe("first");
    expect(screen.getByDisplayValue("Draft")).toBeTruthy();
    expect(screen.getByDisplayValue("imported")).toBeTruthy();
    expect(screen.getByText("配置已被其他窗口更新")).toBeTruthy();
    fireEvent.click(screen.getByText("保存配置"));
    await tick();
    expect(calls("kei/update")[1][2]?.revision).toBe("second");
    expect(sent).not.toHaveBeenCalled();
  });
});
