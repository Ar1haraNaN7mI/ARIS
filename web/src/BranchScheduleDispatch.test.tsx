import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { useTeams } from "./useTeams";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
vi.mock("./keiSync", () => ({ readKei: async () => ({}), watchKei: () => () => {} }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const pick = { workspace: "/reports", guard: "a".repeat(64), steps: [1, 3] };
const confirmed = { accepted: true, team: { id: "x", status: "planning", admin: { request_id: "next", phase: "planning" } } };

it("routes confirmation via Admin with creation disabled and leaves the active conversation alone", async () => {
  let done!: (result: unknown) => void;
  vi.mocked(rpc).mockImplementation(async (_, method) => method === "teams/list" ? { teams: [] } :
    new Promise(resolve => { done = resolve; }));
  const { result } = renderHook(() => useTeams("local"));
  await waitFor(() => expect(result.current.loading).toBe(false));
  let sent!: ReturnType<typeof result.current.scheduleBranch>;
  act(() => { sent = result.current.scheduleBranch("x", pick, "controller"); });
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/admin", {
    message: "按已确认的分工续办项目记忆分支。", id: "x", profile_id: "controller",
    branch_schedule: pick, allow_new_roles: false,
  });
  act(() => result.current.select("other"));
  await act(async () => {
    done(confirmed);
    expect(await sent).toEqual(confirmed.team);
  });
  expect(result.current.selectedId).toEqual("other");
});

it.each([{ ...confirmed, accepted: false }, { ...confirmed, team: { ...confirmed.team, id: "other" } },
  { ...confirmed, team: { id: "x" } }])("keeps a visible error for mismatched confirmation %#", async bad => {
  vi.mocked(rpc).mockImplementation(async (_, method) => method === "teams/list" ? { teams: [] } : bad);
  const { result } = renderHook(() => useTeams("local"));
  await act(async () => { await expect(result.current.scheduleBranch("x", pick)).rejects.toThrow("未收到本次分支续办"); });
  expect(result.current.error).toContain("核对当前团队");
  expect(result.current.teams).toHaveLength(0);
});
