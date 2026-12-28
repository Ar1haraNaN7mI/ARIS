import { useContext } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { App } from "./App";
import { rpc } from "./api";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import type { ImpactRow } from "./settings/MemoryImpact";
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
beforeAll(async () => { await Promise.all([import("./ProcessChat"), import("./ChatWorkspace"), import("./settings/checkedUpdate")]); });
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

function reviewFixture(receiver: "chat" | "research" | "admin" = "chat") {
  const kind = receiver === "chat" ? "chat" : "team";
  const session = receiver === "research" ? "research-session" : receiver;
  const agent = receiver === "research" ? receiver : undefined;
  const note = { id: "note", title: "结算口径", updated_at: "2026-12-21T04:00:00.000002Z", version: 3, deleted: false };
  const check = { id: note.id, version: note.version, updated_at: note.updated_at, turn_id: "turn", seenVersion: 1 };
  const target: Destination = { kind, id: kind === "chat" ? session : team.id,
    origin: { session, agent, assistant: "original", memoryCheck: check } };
  const flags = { provided: true, cited: true, searched: false };
  const row: ImpactRow = { kind, id: target.id!, name: "原会话", agent_id: agent, session_id: session,
    at, archived: false, active: false, delivery: false, assistant_id: "original", turn_id: "turn", version: 1, ...flags };
  const reader = { note_id: note.id, status: "pending", latest: row, previous: row, current: null };
  const updates = { workspace: boot.workspace, readers: [reader], notes: [note], teams: [] };
  const references = [
    { id: note.id, updated_at: at, version: 1, title: "统计口径", current: false, content: "历史正文" },
    { ...note, current: true, content: "新版正文" },
  ];
  const history = snapshot(session);
  history.session.cwd = boot.workspace;
  history.session.events.unshift({ id: "turn", type: "turn_start", at });
  history.session.events.splice(2, 0, { id: "trace", type: "memory_trace", at,
    assistant_id: row.assistant_id, turn_id: row.turn_id, references: [{ id: note.id, updated_at: at, ...flags }] },
  { id: "turn", type: "turn_end", at });
  if (kind === "chat") chat(history);
  else mocks.activity.mockReturnValue({ sessions: { [agent ?? ADMIN_VIEW]: history }, approvals: [] });
  vi.mocked(rpc).mockImplementation(async (_, method) =>
    method === "projects/open" ? boot : method === "projectMemory/updates" ? updates :
    method === "projectMemory/resolveReferences" ? { workspace: boot.workspace, references }
      : { projects: [], templates: [], conversations: [] });
  return { target, updates, row, note, reader, references, history };
}

it.each(["chat", "research", "admin"] as const)("appends a checked draft to only the original %s composer", async receiver => {
  const { target } = reviewFixture(receiver);
  render(<App />);
  await jump(target);
  const button = await screen.findByRole("button", { name: "起草复核消息" });
  expect(button.closest("[data-memory-answer]")?.textContent).toContain(target.origin!.session + " 的依据");
  const label = receiver === "chat" ? "任务内容" : receiver === "research" ? "发送给 分析师" : "发送给 ARIS";
  const input = screen.getByLabelText(label) as HTMLTextAreaElement;
  expect(input.value).toBe("");
  vi.mocked(rpc).mockClear();
  fireEvent.click(button);
  fireEvent.change(input, { target: { value: "检查期间写的草稿" } });
  await waitFor(() => expect(input.value).toContain("检查期间写的草稿\n\n请复核"));
  expect(input.value).toMatch(/结算口径.*统计口径.*v1.*v3/);
  expect(input.value).not.toMatch(/历史正文|新版正文|research-session|original/);
  expect(screen.queryByText("起草复核消息")).toBeNull();
  expect(document.activeElement).toBe(input);
  // The App's delayed sidebar read can overlap the click. It may probe
  // metadata once, but must not start a second history scan or write.
  const calls = vi.mocked(rpc).mock.calls;
  const probes = calls.filter(call => call[1] === "projectMemory/attention");
  expect(probes.length).toBeLessThanOrEqual(1);
  for (const probe of probes) expect(probe[2]).toEqual({ workspace: boot.workspace, include_updates: false });
  expect(calls.map(call => call[1]).filter(method => method !== "projectMemory/attention"))
    .toEqual(["projectMemory/updates", "projectMemory/resolveReferences"]);
});

it.each(["changed", "deleted", "archived", "reread", "role", "oldStamp", "otherProject"] as const)(
  "rejects %s during review without replacing a draft", async failure => {
    const { target, updates, note, row, reader, references } = reviewFixture("research");
    render(<App />);
    await jump(target);
    const button = await screen.findByText("起草复核消息");
    const input = screen.getByLabelText("发送给 分析师") as HTMLTextAreaElement;
    fireEvent.change(input, { target: { value: "手写草稿" } });
    if (failure === "changed") note.updated_at = "2026-12-21T04:00:00.000003Z";
    if (failure === "deleted") note.deleted = true;
    if (failure === "archived") row.archived = true;
    if (failure === "reread") reader.status = "current";
    if (failure === "role") row.agent_id = "replacement";
    if (failure === "oldStamp") references[0].updated_at = "2026-12-19T04:00:00.000001Z";
    if (failure === "otherProject") updates.workspace = "/different";
    fireEvent.click(button);
    expect(await screen.findByText(/更新中心/)).toBeTruthy();
    expect(input.value).toBe("手写草稿");
  });

it("refuses a mismatched answer trace, and cancels an in-flight lookup when the marker is dismissed", async () => {
  const { target, history } = reviewFixture();
  history.session.events[2].turn_id = "wrong";
  render(<App />);
  await jump(target);
  expect(await screen.findByText(/原回答与记忆查阅记录不符/)).toBeTruthy();
  expect(screen.queryByText("起草复核消息")).toBeNull();
  history.session.events[2].turn_id = "turn";
  await jump(target);
  const button = await screen.findByText("起草复核消息");
  let release!: () => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => { release = () => resolve({}); }));
  fireEvent.click(button);
  const signal = vi.mocked(rpc).mock.calls.at(-1)?.[3];
  fireEvent.click(screen.getByText("回到最新"));
  expect(signal?.aborted).toBe(true);
  await act(async () => { release(); });
  expect((screen.getByLabelText("任务内容") as HTMLTextAreaElement).value).toBe("");
  expect(screen.queryByText(/更新中心/)).toBeNull();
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
