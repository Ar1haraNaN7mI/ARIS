import { useContext } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { App } from "./App";
import { rpc } from "./api";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import type { Destination } from "./ProjectSidebar";
import { ADMIN_VIEW } from "./teamConversationModel";
import type { Team } from "./teamTypes";
import type { SessionResult } from "./types";

const mocks = vi.hoisted(() => ({ harness: vi.fn(), activity: vi.fn(), teams: vi.fn() }));
let open: NonNullable<React.ContextType<typeof MemoryNavigation>>["open"];
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => {
  open = useContext(MemoryNavigation)!.open;
  return null;
} }));
vi.mock("./api", () => ({ rpc: vi.fn(), errorText: String }));
vi.mock("./useHarness", () => ({ useHarness: mocks.harness }));
vi.mock("./useTeamActivity", () => ({ useTeamActivity: mocks.activity }));
vi.mock("./useTeams", () => ({ useTeams: mocks.teams }));
vi.mock("./WorkspaceTrajectory", () => ({ WorkspaceTrajectory: () => null }));
vi.mock("./WorkflowReview", () => ({ WorkflowReview: () => null }));

const at = "2026-12-19T04:00:00Z";
const team: Team = {
  id: "team", name: "调研", goal: "核对统计口径", created_at: at, status: "completed",
  admin: { session_id: "admin", profile_id: "p", model_id: "m", family: "gpt", phase: "delegated", response: "已委派" },
  agents: [{ id: "research", session_id: "research-session", role: "research", name: "分析师", profile_id: "p",
    status: "completed", prompt: "", depends_on: [], files: [] }],
  files: [], handoffs: [], events: [], checkpoints: [],
};
const boot = { token: "local", workspace: "/repo", sessions: [{ id: "chat", name: "闲聊" }],
  profile: { username: "tester" }, skills: [], plugins: [], model: { name: "model", ready: true } };
const answer = (id: string, text: string) => ({ type: "assistant_message", at, id, text });
function snapshot(id: string): SessionResult {
  return { task_id: null, state: "completed", session: { id, name: null, events: [
    answer("original", id + " 的依据"), answer("original-copy", id + " 的最新回复"),
  ] } };
}
const chat = (result?: SessionResult) => mocks.harness.mockReturnValue({
  data: boot, sessions: boot.sessions, approvals: [], notices: [], currentId: "chat", snapshot: result,
});
const visit = (target: Destination) => open(boot.token, boot.workspace, target);
const jump = (target: Destination) => act(async () => { await visit(target); });
beforeAll(async () => { await Promise.all([import("./ProcessChat"), import("./ChatWorkspace")]); });
beforeEach(() => {
  localStorage.clear();
  chat();
  mocks.teams.mockReturnValue({ teams: [team], team, select: vi.fn(), loading: false });
  mocks.activity.mockReturnValue({ sessions: {
    [ADMIN_VIEW]: snapshot("admin"), research: snapshot("research-session"),
  }, approvals: [] });
  vi.mocked(rpc).mockImplementation(async (_, method) =>
    method === "projects/open" ? boot : { projects: [], templates: [], conversations: [] });
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.clearAllMocks(); });

it("waits for the full chat, centers the historical answer only once and returns to the latest message", async () => {
  const view = render(<App />);
  await jump({ kind: "chat", id: "chat", origin: { session: "chat", assistant: "original" } });
  await screen.findByLabelText("任务内容");
  expect(screen.queryByText(/已找不到/)).toBeNull();
  const scroll = view.container.querySelector<HTMLElement>(".transcript")!;
  Object.defineProperties(scroll, { clientHeight: { value: 400 }, scrollHeight: { value: 2400 } });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    return { top: this.hasAttribute("data-memory-answer") ? 850 : 50, height: 100 } as DOMRect;
  });
  chat(snapshot("chat"));
  view.rerender(<App />);
  const focused = screen.getByText("记忆关联回答").closest("article");
  expect(focused?.textContent).toContain("chat 的依据");
  expect(scroll.scrollTop).toBe(650);
  // Browsers emit a scroll after a programmatic jump. Even near the bottom
  // a live update should not displace the answer being inspected.
  scroll.scrollTop = 1990;
  fireEvent.scroll(scroll);
  const fresh = snapshot("chat");
  fresh.session.events.push(answer("extra", "又来了一条"));
  chat(fresh);
  view.rerender(<App />);
  expect(scroll.scrollTop).toBe(1990);
  fireEvent.click(screen.getByText("回到最新"));
  expect(scroll.scrollTop).toBe(2400);
  expect(screen.queryByText("记忆关联回答")).toBeNull();
});

it.each([["admin", undefined], ["research-session", "research"]])(
  "opens only the original %s reply and clears the anchor after switching views", async (session, agent) => {
    const view = render(<App />);
    await jump({ kind: "team", id: team.id, origin: { session, agent, assistant: "original" } });
    const focused = (await screen.findByText("记忆关联回答")).closest("article");
    expect(focused?.textContent).toContain(session + " 的依据");
    expect(view.container.querySelectorAll("article[data-memory-answer]")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "记录" }));
    fireEvent.click(screen.getByRole("button", { name: "对话" }));
    expect(screen.queryByText("记忆关联回答")).toBeNull();
  });

it("does not redirect an old role session to a reused agent id or accept a partial answer id", async () => {
  render(<App />);
  await jump({ kind: "team", id: team.id, origin: { session: "old", agent: "research", assistant: "original" } });
  expect(await screen.findByText(/原角色会话已变更/)).toBeTruthy();
  expect(screen.queryByText("记忆关联回答")).toBeNull();
  await jump({ kind: "team", id: team.id, origin: { session: "admin", assistant: "orig" } });
  expect(await screen.findByText(/已找不到这条回答/)).toBeTruthy();
  expect(screen.queryByText("记忆关联回答")).toBeNull();
});

it("rejects an inconsistent chat or project before switching", async () => {
  render(<App />);
  const target: Destination = { kind: "chat", id: "chat", origin: { session: "unknown", assistant: "original" } };
  await act(async () => { await expect(visit(target)).rejects.toThrow("回答与来源会话不匹配"); });
  vi.mocked(rpc).mockResolvedValueOnce({ ...boot, workspace: "/other" });
  await act(async () => { await expect(visit(target)).rejects.toThrow("项目目录已变化"); });
  expect(screen.queryByLabelText("任务内容")).toBeNull();
});

const write = { turn: "turn-1", id: "memory-1", updatedAt: "2026-12-19T04:00:00.000002Z" };
it("locates the exact saved revision in an ordinary chat even with two writes in a millisecond", async () => {
  const history = snapshot("chat");
  const pair = (id: string, updated_at: string) => [
    { type: "tool_call", id, call_id: id, name: "project_memory_save", at, arguments: { title: id } },
    { type: "tool_result", id: "result-" + id, call_id: id, name: "project_memory_save", ok: true, at,
      content: JSON.stringify({ id: write.id, saved: true, updated_at }) },
  ];
  history.session.events.unshift({ id: write.turn, type: "turn_start", at },
    ...pair("first-save", "2026-12-19T04:00:00.000001Z"), ...pair("right-save", write.updatedAt));
  chat(history);
  const page = render(<App />);
  await jump({ kind: "chat", id: "chat", origin: { session: "chat", write } });
  const row = (await screen.findByText("项目记忆写入位置")).closest("[data-memory-answer]")!;
  expect(row.textContent).toContain(write.updatedAt);
  expect(row.textContent).not.toContain("000001Z");
  expect(page.container.querySelectorAll("[data-memory-answer]")).toHaveLength(1);
  fireEvent.click(screen.getByText("回到最新"));
  expect(screen.queryByText("项目记忆写入位置")).toBeNull();
});

it("focuses the submitted draft in the original role and falls back only to its turn receipts", async () => {
  const history = snapshot("research-session");
  const proposal = { id: "draft", version: 3 };
  const origin = { session: history.session.id, agent: "research", write: { ...write, proposal } };
  const name = "project_memory_propose";
  history.session.events.unshift(
    { id: write.turn, type: "turn_start", at },
    { id: "call", type: "tool_call", call_id: "draft-call", name, at },
    { id: "result", type: "tool_result", call_id: "draft-call", name, ok: true, at,
      content: JSON.stringify({ id: write.id, proposal_id: proposal.id, version: 3, status: "pending_user_review",
        official_changed: false, updated_at: "previous" }) },
  );
  mocks.activity.mockReturnValue({ sessions: { research: history }, approvals: [] });
  render(<App />);
  await jump({ kind: "team", id: team.id, origin });
  const focused = (await screen.findByText("方案提交位置 · 第 3 稿")).closest("[data-memory-answer]")!;
  expect(focused.textContent).toContain("pending_user_review");
  const compacted = snapshot("research-session");
  compacted.session.events.unshift({
    type: "model_receipt", id: "receipt", turn_id: write.turn, at, receipt: {
      stage: "worker", call_id: "r", attempt: 1, route: "primary", status: "success", elapsed_ms: 4,
      usage: { protocol: "responses", model: "model" },
    },
  });
  mocks.activity.mockReturnValue({ sessions: { research: compacted }, approvals: [] });
  await jump({ kind: "team", id: team.id, origin });
  expect((await screen.findByText(/已定位到当轮回执/)).closest("[data-memory-answer]")?.textContent).toContain("本轮用量");
  await jump({ kind: "team", id: team.id, origin: { ...origin, write: { ...write, turn: "different" } } });
  expect(await screen.findByText(/写入明细和当轮回执/)).toBeTruthy();
  expect(screen.queryByText(/已定位到当轮回执/)).toBeNull();
});
