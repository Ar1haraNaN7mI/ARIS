import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { DeliveryFeedback } from "./DeliveryFeedback";
import { TeamDelivery } from "./TeamDelivery";
import { TeamWorkspace } from "./TeamWorkspace";
import type { Team, TeamAgent } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const workspaceState = vi.hoisted(() => ({ teams: vi.fn(), harness: vi.fn() }));
vi.mock("./useTeams", () => ({ useTeams: workspaceState.teams }));
vi.mock("./useHarness", () => ({ useHarness: workspaceState.harness }));
vi.mock("./useTeamActivity", () => ({ useTeamActivity: () => ({ sessions: {}, approvals: [], error: "" }) }));
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => null }));
vi.mock("./KeiSettingsPanel", () => ({ KeiSettingsPanel: () => null }));
vi.mock("./WorkspaceTrajectory", () => ({ WorkspaceTrajectory: () => null }));
afterEach(() => { cleanup(); localStorage.clear(); vi.resetAllMocks(); });

const worker: TeamAgent = {
  id: "writer", session_id: "s1", run_id: "r1", name: "主笔", profile_id: "profile",
  role: "writer", files: [], prompt: "", status: "completed", delivery: "final", depends_on: [],
};
const team: Team = {
  id: "weekly", name: "本周报告", status: "completed", goal: "整理进展", agents: [worker], files: [],
  created_at: "2026-11-11T17:00:00Z", events: [], checkpoints: [], handoffs: [],
};
const props = { team, token: "local", workspace: "/demo", agent: worker };
const address = { workspace: "/demo", id: "weekly", agent_id: "writer", session_id: "s1", run_id: "r1" };
const result = {
  ...address, available: true, enabled: true, revision: "v1", turn_id: "t1", category: "writing", model: "actual-request",
};
const adopted = { ...result, rating: "adopted", token: "saved-1" };
const button = (name: string) => screen.getByRole("button", { name }) as HTMLButtonElement;
const click = (name: string) => fireEvent.click(button(name));
const show = () => click("评价交付");

it("shows the exact upstream roles from the delivery receipt while rating only the selected result", async () => {
  const partner = { category: "research", model: "grok", private: "sensitive-note" };
  vi.mocked(rpc).mockResolvedValueOnce({ ...result, inputs: [partner, partner, { category: "analysis", model: "kimi" }] });
  const view = render(<DeliveryFeedback {...props} />);
  show();
  await screen.findByText("直接上游 · 调研 grok ×2 ＋ 分析 kimi");
  expect(screen.getByText(/本次只评价接收这些成果后交付的内容/)).toBeTruthy();
  expect(view.container.innerHTML).not.toContain("sensitive-note");
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("offers a scoped rating in the selected worker's chat and closes it on leaving the chat", async () => {
  workspaceState.harness.mockReturnValue({ data: { token: "local", workspace: "/demo" } });
  workspaceState.teams.mockReturnValue({ team, teams: [team], select: vi.fn(), busy: false,
    config: { configured: true, profiles: [{ id: "profile", name: "Writer", model: "assigned", family: "gpt" }] } });
  vi.mocked(rpc).mockImplementation(async (_, method) => method === "teams/feedback" ? result : { templates: [] });
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={team.id} initialOrigin={{ agent: worker.id, session: "s1" }} />);
  const ratings = () => vi.mocked(rpc).mock.calls.filter(call => call[1] === "teams/feedback");
  await screen.findByRole("button", { name: "评价交付" });
  expect(ratings()).toHaveLength(0);
  show();
  await screen.findByText("actual-request");
  expect(ratings()).toEqual([["local", "teams/feedback", address, expect.any(AbortSignal)]]);
  click("记录");
  expect(screen.queryByText("评价交付")).toBeNull();
  click("对话");
  expect(button("评价交付").getAttribute("aria-expanded")).toBe("false");
  expect(ratings()).toHaveLength(1);
});

it("reads only on demand and binds each explicit change or removal to the last receipt", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(result).mockResolvedValueOnce(adopted)
    .mockResolvedValueOnce({ ...result, rating: "revise", token: "saved-2" })
    .mockResolvedValueOnce({ ...result, rating: null, token: "saved-3" });
  render(<DeliveryFeedback {...props} />);
  expect(rpc).not.toHaveBeenCalled();
  show();
  await screen.findByText("actual-request");
  expect(screen.getByText("写作")).toBeTruthy();
  expect(screen.getByText(/共用一次评价/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "撤销评价" })).toBeNull();
  click("采纳");
  await screen.findByText("已标记为采纳");
  expect(button("采纳").getAttribute("aria-pressed")).toBe("true");
  expect(button("采纳").disabled).toBe(true);
  click("需返工");
  await screen.findByText("已标记为需返工");
  click("撤销评价");
  await screen.findByText("已撤销评价");
  expect(button("需返工").getAttribute("aria-pressed")).toBe("false");
  expect(vi.mocked(rpc).mock.calls.map(([token, method, args]) => [token, method, args])).toEqual([
    ["local", "teams/feedback", address],
    ["local", "teams/feedback", { ...address, revision: "v1", expected: null, rating: "adopted" }],
    ["local", "teams/feedback", { ...address, revision: "v1", expected: "saved-1", rating: "revise" }],
    ["local", "teams/feedback", { ...address, revision: "v1", expected: "saved-2", rating: null }],
  ]);
});

it("keeps removal available but blocks voting while learning is disabled", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...adopted, enabled: false })
    .mockResolvedValueOnce({ ...result, enabled: false });
  render(<DeliveryFeedback {...props} />);
  show();
  await screen.findByText(/项目学习已关闭/);
  expect(button("采纳").disabled).toBe(true);
  expect(button("需返工").disabled).toBe(true);
  click("撤销评价");
  await screen.findByText("已撤销评价");
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("unavailable deliveries can be checked again without writing", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...address, enabled: true, available: false, reason: "交付已过期" })
    .mockResolvedValueOnce(result);
  render(<DeliveryFeedback {...props} />);
  show();
  await screen.findByText("交付已过期");
  expect(screen.queryByRole("button", { name: "采纳" })).toBeNull();
  click("重新读取");
  await screen.findByText("actual-request");
  expect(vi.mocked(rpc).mock.calls.map(args => args[2])).toEqual([address, address]);
});

it.each([
  { workspace: "/other" }, { id: "other" }, { agent_id: "peer" }, { session_id: "s2" }, { run_id: "r2" },
  { revision: "" }, { rating: "adopted", token: null }, { rating: "bad", token: "token" },
])("rejects invalid or mismatched delivery feedback %o", async patch => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...result, ...patch });
  render(<DeliveryFeedback {...props} />);
  show();
  expect((await screen.findByRole("alert")).textContent).toMatch(/重新读取/);
  expect(screen.queryByText("actual-request")).toBeNull();
  expect(screen.queryByRole("button", { name: "采纳" })).toBeNull();
});

it("disables competing actions during a write and requires a fresh read after a conflict", async () => {
  let reject!: (error: Error) => void;
  vi.mocked(rpc).mockResolvedValueOnce(result)
    .mockReturnValueOnce(new Promise((_, fail) => { reject = fail; })).mockResolvedValueOnce(adopted);
  render(<DeliveryFeedback {...props} />);
  show();
  await screen.findByText("actual-request");
  click("需返工");
  for (const label of ["需返工", "采纳", "评价交付"]) expect(button(label).disabled).toBe(true);
  await act(async () => reject(new Error("另一窗口已更新评价")));
  expect(screen.getByRole("alert").textContent).toContain("另一窗口已更新评价");
  expect(screen.queryByText("需返工")).toBeNull();
  click("重新读取");
  await screen.findByText("撤销评价");
  expect(rpc).toHaveBeenLastCalledWith("local", "teams/feedback", address, expect.any(AbortSignal));
});

it.each([{ revision: "different" }, { turn_id: "different" }, { rating: "revise" }])(
  "does not announce a successful save from another version or rating %o", async patch => {
    vi.mocked(rpc).mockResolvedValueOnce(result).mockResolvedValueOnce({ ...adopted, ...patch });
    render(<DeliveryFeedback {...props} />);
    show();
    await screen.findByText("actual-request");
    click("采纳");
    await screen.findByRole("alert");
    expect(screen.queryByText("已标记为采纳")).toBeNull();
  });

it("cancels obsolete reads and shields another project from a late save", async () => {
  let read!: (value: unknown) => void;
  let save!: (value: unknown) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise(done => { read = done; }))
    .mockResolvedValueOnce(result).mockReturnValueOnce(new Promise(done => { save = done; }));
  const view = render(<DeliveryFeedback {...props} />);
  show(); show();
  expect(vi.mocked(rpc).mock.calls[0][3]?.aborted).toBe(true);
  show();
  await screen.findByText("actual-request");
  await act(async () => read(adopted));
  expect(button("采纳").disabled).toBe(false);
  click("采纳");
  view.rerender(<DeliveryFeedback {...props} workspace="/another-project" />);
  expect(vi.mocked(rpc).mock.calls[2][3]?.aborted).toBe(true);
  await act(async () => save(adopted));
  expect(button("评价交付").getAttribute("aria-expanded")).toBe("false");
  expect(screen.queryByText("已标记为采纳")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("requires a completed unambiguous current worker and an active project", () => {
  const view = render(<DeliveryFeedback {...props} disabled />);
  expect(button("评价交付").disabled).toBe(true);
  const hidden = [
    { workspace: undefined }, { team: { ...team, archived: true } }, { team: { ...team, status: "running" as const } },
    { agent: { ...worker, status: "failed" as const } }, { agent: { ...worker, run_id: "stale" } },
    { team: { ...team, agents: [worker, { ...worker, id: "other" }] } },
    { team: { ...team, admin: { session_id: "s1" } as Team["admin"] } },
  ];
  for (const patch of hidden) {
    view.rerender(<DeliveryFeedback {...props} {...patch} />);
    expect(screen.queryByText("评价交付")).toBeNull();
  }
  expect(rpc).not.toHaveBeenCalled();
});

const delivery = {
  agent_id: "writer", run_id: "r1", session_id: "s1", status: "completed", stale: false, text: "交付文本", tunnel_ids: [],
  artifacts: [{ path: "one.md", text: "初稿" }, { path: "two.md", text: "定稿" }],
  sources: [{ agent_id: "peer", artifacts: [{ path: "peer.md", text: "来源" }] }],
};

it("keeps one rating across author files and never attaches it to supporting material", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ delivery }).mockResolvedValueOnce(adopted);
  render(<TeamDelivery {...props} onOpenTunnel={vi.fn()} />);
  await screen.findByText("初稿");
  expect(rpc).toHaveBeenCalledTimes(1);
  show();
  await screen.findByText("撤销评价");
  click("two.md");
  expect(button("采纳").getAttribute("aria-pressed")).toBe("true");
  click("peer.md");
  await screen.findByText("来源");
  expect(screen.queryByText("评价交付")).toBeNull();
  expect(screen.queryByText("撤销评价")).toBeNull();
  click("one.md");
  expect(button("评价交付").getAttribute("aria-expanded")).toBe("false");
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("verifies the displayed final delivery's session and run, including text-only drafts", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ delivery: { ...delivery, artifacts: [], session_id: undefined } })
    .mockResolvedValueOnce({ delivery: { ...delivery, artifacts: [] } });
  const view = render(<TeamDelivery {...props} onOpenTunnel={vi.fn()} />);
  await screen.findByText("交付文本");
  expect(screen.queryByText("评价交付")).toBeNull();
  view.rerender(<TeamDelivery {...props} token="new" onOpenTunnel={vi.fn()} />);
  await waitFor(() => expect(button("评价交付")).toBeTruthy());
  expect(rpc).toHaveBeenCalledTimes(2);
});
