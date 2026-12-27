import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useHarness } from "./useHarness";
import * as api from "./api";
import type { Bootstrap, EventBatch, Profile, SessionResult } from "./types";

vi.mock("./api", async (original) => ({
  ...(await original<typeof import("./api")>()),
  rpc: vi.fn(),
  bootstrap: vi.fn(),
}));
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});
const data: Bootstrap = {
  token: "test",
  workspace: "test",
  profile: { username: "Operator", badge_id: "01" },
  model: { name: "test", backend: "test", ready: true, local: true },
  status: "ready",
  startup: {
    enabled: false,
    next_enabled: null,
    sound: false,
    interactive: true,
    reduced_motion: false,
  },
  inventory_mode: "mounted",
  skills: [],
  plugins: [],
  latest_sequence: 10,
  sessions: [
    {
      id: "s1",
      name: null,
      archived: false,
      updated_at: null,
      event_count: 0,
      task_id: null,
      state: null,
    },
  ],
};
const snapshot = {
  session: { id: "s1", name: null, events: [] },
  task_id: null,
  state: null,
};
describe("Harness request lifecycle", () => {
  it("streams current chat attempts through the existing event wait without a second reader", async () => {
    let deliver!: (batch: EventBatch) => void;
    const boot = { ...data, workspace: "/chat" };
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get") return snapshot;
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise(resolve => { deliver = resolve; });
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(boot));
    await waitFor(() => expect(result.current.snapshot).toBe(snapshot));
    const call = (sequence: number, stage = "chat") => ({
      event_type: sequence === 12 ? "model.attempt" : "model.usage", sequence, occurred_at: "2026-12-01T00:00:00Z",
      event_id: "id-" + sequence, turn_id: "turn", payload: { workspace: boot.workspace, session_id: "s1", stage,
        transport: { call_id: "call", attempt: sequence - 11, elapsed_ms: 200 }, usage: { input_tokens: 17 } },
    });
    await act(async () => deliver({ events: [
      { ...call(11), event_type: "agent.turn_started" }, call(12), call(13), call(14, "reviewer"),
      { ...call(15), turn_id: "unrelated" },
    ], latest_sequence: 15, timed_out: false }));
    expect(result.current.live?.receipts?.map(row => row.id)).toEqual(["id-12", "id-13"]);
    expect(result.current.live?.entries).toEqual([]);
    expect(result.current.snapshot?.session.events).toHaveLength(0);
    expect(vi.mocked(api.rpc).mock.calls.filter(([, method]) => method === "sessions/get")).toHaveLength(1);
    expect(vi.mocked(api.rpc).mock.calls.some(([, method]) => method === "usage/conversation")).toBe(false);
  });
  it("keeps conversation edits ahead of stale list responses and restores without selecting a different chat", async () => {
    let stale!: (value: { sessions: Bootstrap["sessions"] }) => void;
    let reads = 0;
    const restored = { ...data.sessions[0], name: "核对样本", pinned: true };
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get") return snapshot;
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise(() => {});
      if (method === "sessions/list") {
        if (++reads === 1) return new Promise(resolve => { stale = resolve; });
        return { sessions: [restored] };
      }
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(data));
    await waitFor(() => expect(result.current.currentId).toBe("s1"));
    const pending = result.current.refreshSessions();
    act(() => {
      result.current.applyConversationChange("s1", { name: "核对样本" });
      result.current.applyConversationChange("s1", { pinned: true });
    });
    await act(async () => { stale({ sessions: data.sessions }); await pending; });
    expect(result.current.sessions).toEqual([restored]);
    expect(result.current.currentId).toBe("s1");
    act(() => result.current.applyConversationChange("s1", { archived: true }));
    expect(result.current.sessions).toEqual([]);
    expect(result.current.currentId).toBeUndefined();
    act(() => result.current.applyConversationChange("s1", { archived: false }));
    await waitFor(() => expect(result.current.sessions).toEqual([restored]));
    expect(result.current.currentId).toBeUndefined();
  });

  it("keeps an explicitly blank chat empty and skips foreign-only event pages", async () => {
    const cursors: number[] = [];
    vi.mocked(api.rpc).mockImplementation(async (_token, method, params) => {
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") {
        cursors.push(params?.sequence as number);
        if (cursors.length === 1) return { events: [], next_sequence: 18, latest_sequence: 30 };
        return new Promise(() => {});
      }
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(data, undefined, true, null));
    await waitFor(() => expect(cursors).toEqual([10, 18]));
    expect(result.current.currentId).toBeUndefined();
    expect(vi.mocked(api.rpc).mock.calls.some(([, method]) => method.startsWith("sessions/"))).toBe(false);
  });

  it("opens the exact requested history entry and sends the follow-up in that session", async () => {
    const selected = { ...data, token: "selected-project", sessions: [...data.sessions, { ...data.sessions[0], id: "s2" }] };
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise(() => {});
      if (method === "sessions/get") return { ...snapshot, session: { ...snapshot.session, id: "s2" } };
      if (method === "sessions/list") return { sessions: selected.sessions };
      if (method === "agent/turn") return { accepted: true, task_id: "follow-up" };
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(selected, undefined, true, "s2"));
    await waitFor(() => expect(result.current.snapshot?.session.id).toBe("s2"));
    await act(async () => { await result.current.send("继续审阅"); });
    expect(api.rpc).toHaveBeenCalledWith("selected-project", "agent/turn", {
      session_id: "s2", prompt: "继续审阅", wait: false,
    });
    expect(vi.mocked(api.rpc).mock.calls.some(([, method]) => method === "sessions/create")).toBe(false);
  });

  it("does not start an independent session observer inside the collaboration workbench", async () => {
    const { result } = renderHook(() => useHarness(data, undefined, false));
    await waitFor(() => expect(result.current.data?.token).toBe("test"));
    expect(api.rpc).not.toHaveBeenCalled();
    expect(result.current.snapshot).toBeUndefined();
  });
  it("keeps the fresh bootstrap profile after a service restart instead of restoring an older parent snapshot", async () => {
    const refreshed: Bootstrap = { ...data, token: "restarted-service", profile: { username: "Current operator", badge_id: "ARIS-03", visual_style: "laterano" } };
    vi.mocked(api.bootstrap).mockResolvedValue(refreshed);
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get") return snapshot;
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise(() => {});
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(data, data.profile));
    await waitFor(() => expect(result.current.snapshot).toBeTruthy());
    act(() => result.current.reconnect());
    await waitFor(() => expect(result.current.data?.token).toBe("restarted-service"));
    expect(result.current.data?.profile).toEqual(refreshed.profile);
    expect(api.bootstrap).toHaveBeenCalledOnce();
  });
  it("updates a verified external profile without restarting event polling or replacing the selected session", async () => {
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get") return snapshot;
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise(() => {});
      throw new Error(method);
    });
    const { result, rerender } = renderHook(({ profile }: { profile: Profile }) => useHarness(data, profile), { initialProps: { profile: data.profile } });
    await waitFor(() => expect(result.current.snapshot).toBeTruthy());
    const selected = result.current.snapshot;
    const initialCalls = vi.mocked(api.rpc).mock.calls.length;
    rerender({ profile: { username: "Updated operator", badge_id: "ARIS-02", visual_style: "laterano" } });
    await waitFor(() => expect(result.current.data?.profile.visual_style).toBe("laterano"));
    expect(result.current.data?.profile.username).toBe("Updated operator");
    expect(result.current.snapshot).toBe(selected);
    expect(result.current.currentId).toBe("s1");
    expect(vi.mocked(api.rpc).mock.calls).toHaveLength(initialCalls);
    expect(api.bootstrap).not.toHaveBeenCalled();
  });
  it("does not let an older selection snapshot replace completion or erase a newer turn", async () => {
    let finishInitial!: (value: SessionResult) => void;
    let deliverEvents!: (value: EventBatch) => void;
    let reads = 0;
    const completed: SessionResult = {
      ...snapshot, task_id: "t1", state: "completed",
      session: { ...snapshot.session, events: [{ id: "answer", type: "assistant_message", text: "Final reply", at: "2026-10-07T00:00:00Z" }] },
    };
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get") {
        if (++reads === 1) return new Promise((resolve) => { finishInitial = resolve; });
        return completed;
      }
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise((resolve) => { deliverEvents = resolve; });
      if (method === "sessions/list") return { sessions: data.sessions };
      if (method === "agent/turn") return { accepted: true, task_id: "t2" };
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(data));
    await waitFor(() => expect(finishInitial).toBeTypeOf("function"));
    await act(async () => deliverEvents({ latest_sequence: 12, events: [
      { sequence: 11, event_type: "agent.text_delta", occurred_at: "", task_id: "t1", payload: { session_id: "s1", text: "Final reply" } },
      { sequence: 12, event_type: "agent.done", occurred_at: "", task_id: "t1", payload: { session_id: "s1" } },
    ] }));
    await waitFor(() => expect(result.current.snapshot?.session.events).toHaveLength(1));
    await act(async () => { expect(await result.current.send("New task")).toBe(true); });
    await act(async () => finishInitial(snapshot));
    expect(result.current.snapshot?.session.events).toHaveLength(1);
    expect(result.current.live?.running).toBe(true);
    expect(result.current.live?.prompt).toBe("New task");
  });

  it("lets a newer selection retire a finished stream and invalidates reads for deleted sessions", async () => {
    let finishReconcile!: (value: SessionResult) => void;
    let deliverEvents!: (value: EventBatch) => void;
    let reads = 0;
    let deleted = false;
    const other = { ...data.sessions[0], id: "s2" };
    const initial = { ...data, sessions: [...data.sessions, other] };
    const completed: SessionResult = {
      ...snapshot, task_id: "t1", state: "completed",
      session: { ...snapshot.session, events: [{ id: "answer", type: "assistant_message", text: "Final reply", at: "2026-10-07T00:00:00Z" }] },
    };
    vi.mocked(api.rpc).mockImplementation(async (_token, method, params) => {
      if (method === "sessions/get") {
        if (params?.id === "s2") return { ...snapshot, session: { ...snapshot.session, id: "s2" } };
        if (deleted) throw new Error("Session deleted");
        if (++reads === 2) return new Promise((resolve) => { finishReconcile = resolve; });
        return reads > 2 ? completed : snapshot;
      }
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise((resolve) => { deliverEvents = resolve; });
      if (method === "sessions/list") return { sessions: deleted ? [other] : initial.sessions };
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(initial));
    await waitFor(() => expect(result.current.snapshot).toBeTruthy());
    await act(async () => deliverEvents({ latest_sequence: 12, events: [
      { sequence: 11, event_type: "agent.text_delta", occurred_at: "", task_id: "t1", payload: { session_id: "s1", text: "Final reply" } },
      { sequence: 12, event_type: "agent.done", occurred_at: "", task_id: "t1", payload: { session_id: "s1" } },
    ] }));
    await waitFor(() => expect(finishReconcile).toBeTypeOf("function"));
    act(() => result.current.selectSession("s2"));
    await waitFor(() => expect(result.current.snapshot?.session.id).toBe("s2"));
    act(() => result.current.selectSession("s1"));
    await waitFor(() => expect(result.current.snapshot?.session.events).toHaveLength(1));
    expect(result.current.live?.entries).toHaveLength(0);
    deleted = true;
    await act(async () => { await result.current.refreshSessions(); });
    await act(async () => finishReconcile(completed));
    act(() => result.current.selectSession("s1"));
    await waitFor(() => expect(result.current.error).toContain("deleted"));
    expect(result.current.snapshot).toBeUndefined();
    expect(result.current.live).toBeUndefined();
  });

  it("retries an approval refresh after its event was consumed, without duplicate notifications", async () => {
    let approvalReads = 0;
    let eventReads = 0;
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get") return snapshot;
      if (method === "approvals/list") {
        approvalReads++;
        if (approvalReads === 2) throw new Error("temporary approval fetch failure");
        return { approvals: approvalReads > 2 ? [{ request_id:"a1",call_id:"call1",name:"shell",summary:"fixture",task_id:"t1",run_id:null }] : [] };
      }
      if (method === "events/wait") {
        if (++eventReads > 1) return new Promise(() => {});
        return { latest_sequence:11, events:[{sequence:11,event_type:"agent.approval_needed",occurred_at:"",task_id:"t1",payload:{session_id:"s1"}}] };
      }
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(data));
    await waitFor(() => expect(result.current.approvals).toHaveLength(1), {timeout:3500});
    expect(approvalReads).toBe(3);
    expect(result.current.notices).toHaveLength(1);
  });
  it("does not undo an accepted task when the following sidebar refresh fails", async () => {
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get") return snapshot;
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise(() => {});
      if (method === "agent/turn") return { accepted: true, task_id: "t1" };
      if (method === "sessions/list") throw new Error("sidebar unavailable");
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(data));
    await waitFor(() => expect(result.current.snapshot).toBeTruthy());
    let submitted = false;
    await act(async () => {
      submitted = await result.current.send("real prompt");
    });
    expect(submitted).toBe(true);
    expect(result.current.live?.running).toBe(true);
    expect(result.current.error).toBe("");
    expect(result.current.eventError).toContain("任务已提交");
  });
  it("keeps a turn completed when its event stream beats the acceptance response", async () => {
    let finishAccepted!: (value: unknown) => void;
    let deliverEvents!: (value: EventBatch) => void;
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get") return snapshot;
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait")
        return new Promise((resolve) => {
          deliverEvents = resolve;
        });
      if (method === "agent/turn")
        return new Promise((resolve) => {
          finishAccepted = resolve;
        });
      if (method === "sessions/list") return { sessions: data.sessions };
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(data));
    await waitFor(() => expect(result.current.snapshot).toBeTruthy());
    let submission!: Promise<boolean>;
    act(() => {
      submission = result.current.send("fast");
    });
    await waitFor(() => expect(finishAccepted).toBeTypeOf("function"));
    await act(async () =>
      deliverEvents({
        latest_sequence: 11,
        events: [
          {
            sequence: 11,
            event_type: "agent.done",
            occurred_at: "",
            task_id: "t1",
            payload: { session_id: "s1" },
          },
        ],
      }),
    );
    expect(result.current.live?.running).toBe(false);
    await act(async () => {
      finishAccepted({ accepted: true, task_id: "t1" });
      await submission;
    });
    expect(result.current.live?.running).toBe(false);
    expect(result.current.live?.prompt).toBeUndefined();
  });
  it("hydrates a running task and refuses a duplicate send before any new event", async () => {
    const running = {
      ...data,
      sessions: [
        { ...data.sessions[0], task_id: "t1", state: "waiting_approval" },
      ],
    };
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get")
        return { ...snapshot, task_id: "t1", state: "waiting_approval" };
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise(() => {});
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(running));
    await waitFor(() => expect(result.current.live?.running).toBe(true));
    expect(result.current.live?.taskId).toBe("t1");
    let accepted = true;
    await act(async () => {
      accepted = await result.current.send("duplicate");
    });
    expect(accepted).toBe(false);
    expect(
      vi.mocked(api.rpc).mock.calls.some((call) => call[1] === "agent/turn"),
    ).toBe(false);
  });
  it("lets a reopened session answer its pending MCP request on the original task", async () => {
    const waiting = { ...data, sessions: [{ ...data.sessions[0], task_id: "t1", state: "waiting_event" }] };
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "sessions/get") return {
        ...snapshot, state: "waiting_event", task_id: "t1",
        session: { ...snapshot.session, pending_mcp: { task_id: "t1", question: "Which repository?" } },
      };
      if (method === "sessions/list") return { sessions: waiting.sessions };
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait") return new Promise(() => {});
      if (method === "agent/turn") return { accepted: true, task_id: "t1" };
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(waiting));
    await waitFor(() => expect(result.current.live?.running).toBe(false));
    await act(async () => { expect(await result.current.send("Use example/operations")).toBe(true); });
    expect(api.rpc).toHaveBeenCalledWith("test", "agent/turn", {
      session_id: "s1", task_id: "t1", prompt: "Use example/operations", wait: false,
    });
  });
  it("stops polling an expired token and reconnects with a fresh bootstrap without resending", async () => {
    vi.mocked(api.bootstrap).mockResolvedValue({ ...data, token: "fresh" });
    vi.mocked(api.rpc).mockImplementation(async (token, method) => {
      if (method === "sessions/get") return snapshot;
      if (method === "approvals/list") return { approvals: [] };
      if (method === "events/wait" && token === "test")
        throw new api.ApiError("expired", 403);
      if (method === "events/wait") return new Promise(() => {});
      throw new Error(method);
    });
    const { result } = renderHook(() => useHarness(data));
    await waitFor(() =>
      expect(result.current.connectionError).toContain("令牌已失效"),
    );
    expect(
      vi
        .mocked(api.rpc)
        .mock.calls.filter(
          (call) => call[1] === "events/wait" && call[0] === "test",
        ),
    ).toHaveLength(1);
    act(() => result.current.reconnect());
    await waitFor(() => expect(result.current.data?.token).toBe("fresh"));
    expect(result.current.connectionError).toBe("");
    expect(
      vi.mocked(api.rpc).mock.calls.some((call) => call[1] === "agent/turn"),
    ).toBe(false);
  });
});
