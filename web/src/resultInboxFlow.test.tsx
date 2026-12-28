import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "./App";
import { rpc } from "./api";
import { lastConversation, composerDraftKey, readDraft } from "./workspaceConversations";
import type { Bootstrap } from "./types";
import "./ProcessChat";
import "./ChatWorkspace";

vi.mock("./api", async original => ({ ...await original<typeof import("./api")>(), rpc: vi.fn() }));
vi.mock("./useTeamActivity", () => ({ useTeamActivity: () => ({ approvals: [], sessions: {}, error: "" }) }));

const workspace = "/accounts";
const at = "2026-12-14T12:04:00Z";
const boot: Bootstrap = { token: "local", workspace, profile: { username: "用户", badge_id: "test" },
  status: "ready", inventory_mode: "mounted", skills: [], plugins: [], latest_sequence: 0, sessions: [],
  model: { backend: "local", name: "stub", local: true, ready: true } };
const reader = { team_id: "ops", agent_id: "editor", session_id: "s1", agent_name: "编辑", team_name: "运营" };
const publisher = { team_id: "finance", agent_id: "editor", session_id: "s2", agent_name: "编辑", team_name: "财务" };
const binding = { reader, publisher, result_id: "finance.v1", reader_turn: "read", published_turn: "write" };
const question = { id: "ask", kind: "question", from: "reader", turn_id: "read", at,
  text: "人数里包含续签吗？", scientific_workflow: false };
const answer = { ...question, id: "answered", kind: "reply", from: "publisher", turn_id: "reply",
  text: "人数包含当月续签。", reply_to: "ask" };
const tunnel_id = "thread";
function team(who: typeof publisher) {
  return { id: who.team_id, name: who.team_name, status: "completed", goal: "交付", files: [], handoffs: [],
    events: [], checkpoints: [], created_at: at, agents: [{ id: who.agent_id, name: who.agent_name,
      role: "编辑", depends_on: [], status: "completed", prompt: "", files: [], profile_id: "kei",
      subagent_id: "worker", run_id: "run", session_id: who.session_id }] };
}
let messages: (typeof question | typeof answer)[];
let teams: ReturnType<typeof team>[];
const methods = () => vi.mocked(rpc).mock.calls.map(([, method]) => method);
const reads = () => vi.mocked(rpc).mock.calls.filter(([, method]) => method === "teams/resultThreads");
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: true, addEventListener() {}, removeEventListener() {} }));
  messages = [question];
  teams = [team(reader), team(publisher)];
  vi.mocked(rpc).mockImplementation(async (_token, method, params) => {
    switch (method) {
      case "templates/list": return { templates: [] };
      case "teams/list": return { teams };
      case "projects/list": return { projects: [{ path: workspace, name: "本月", parent: "/", available: true }] };
      case "projects/open": return boot;
      case "projects/history": return { conversations: teams.map(t => ({ kind: "team", id: t.id, name: t.name, at })) };
      case "kei/config": return { profiles: [], configured: false };
      case "sessions/list": return { sessions: [] };
      case "projectMemory/attention": {
        const last = messages.at(-1)!;
        return { workspace, revision: "r", has_history: false, blocked: 0, reviewing: 0,
          accepted: 0, suggestions: 0, issues: 0, proposals: 0, warnings: [], incomplete: false,
          result_inbox: { workspace, enabled: true, incomplete: false, items: [{
            ...binding, kind: last.kind, tunnel_id, message_id: last.id, at,
          }] } };
      }
      case "teams/resultThreads": return { ...params, incomplete: false, threads: [{ id: tunnel_id, binding, messages }] };
      default: throw new Error("Unexpected method " + method);
    }
  });
});
afterEach(() => { cleanup(); localStorage.clear(); vi.resetAllMocks(); vi.unstubAllGlobals(); });

async function open(status: string) {
  const toggle = await screen.findByRole("button", { name: /^协商收件箱/ }, { timeout: 4_000 });
  if (toggle.getAttribute("aria-expanded") === "false") fireEvent.click(toggle);
  fireEvent.click(screen.getByRole("button", { name: new RegExp("打开.*的" + status + "协商") }));
}
function expectOnlyRead(who: typeof reader, message_id: string, count = 1) {
  expect(reads()).toHaveLength(count);
  expect(reads().at(-1)?.[2]).toEqual({ workspace, team_id: who.team_id, session_id: who.session_id,
    agent_id: who.agent_id, tunnel_id, message_id });
  expect(lastConversation(workspace)).toEqual({ team: who.team_id, agent: who.agent_id });
  expect(methods().filter(m => /^(teams\/(?!list|resultThreads)|turns\/|agent\/|kei\/(?!config))/.test(m))).toEqual([]);
}

it("opens the publisher in a different team with the same role name, retaining the blank chat draft", async () => {
  render(<App initialData={boot} />);
  const draft = await screen.findByLabelText("新消息");
  fireEvent.change(draft, { target: { value: "我的草稿" } });
  fireEvent.click(await screen.findByRole("button", { name: /^协商收件箱/ }, { timeout: 4_000 }));
  fireEvent.click(screen.getByRole("button", { name: "待答复" }));
  await open("待答复");
  expect(await screen.findByText(question.text)).toBeTruthy();
  expectOnlyRead(publisher, question.id);
  expect(screen.getByRole("button", { name: "待答复" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByRole("button", { name: /打开财务.*待答复协商/ }).getAttribute("aria-current")).toBe("location");
  expect(readDraft(composerDraftKey(workspace))).toBe("我的草稿");
  await open("待答复");
  await waitFor(() => expectOnlyRead(publisher, question.id, 2));
  expect(methods()).not.toContain("projects/open");
}, 15_000);

it("opens the exact reply from independent chat without reopening the project or sending a turn", async () => {
  messages.push(answer);
  render(<App initialData={boot} />);
  fireEvent.click(await screen.findByRole("button", { name: "独立聊天" }));
  await waitFor(() => expect(methods()).toContain("projects/open"));
  await open("待确认");
  expect(await screen.findByText(answer.text)).toBeTruthy();
  expect(screen.queryByText(question.text)).toBeNull();
  expectOnlyRead(reader, answer.id);
  expect(screen.getByRole("button", { name: /打开运营.*待确认协商/ }).getAttribute("aria-current")).toBe("location");
  expect(methods().filter(m => m === "projects/open")).toHaveLength(1);
}, 15_000);

it("does not fall back to a recycled role or to its team's overview", async () => {
  render(<App initialData={boot} />);
  await screen.findByRole("button", { name: /^协商收件箱/ }, { timeout: 4_000 });
  teams = [team(reader), team({ ...publisher, session_id: "new-session" })];
  await open("待答复");
  await screen.findByText("协商角色会话已变化，请刷新收件箱后重新打开。");
  expect(reads()).toHaveLength(0);
  expect(lastConversation(workspace)).toBeFalsy();
}, 15_000);

it("organizes a single incoming message from the sidebar without opening its transcript or running a role", async () => {
  const mock = vi.mocked(rpc), other = mock.getMockImplementation()!;
  const changes: Record<string, unknown>[] = [];
  let priority = false, remind_at: string | null = null;
  mock.mockImplementation(async (token, method, params, signal) => {
    if (method !== "teams/organizeInbox") return other(token, method, params, signal);
    changes.push(params!);
    if (params?.action === "prioritize") priority = true;
    if (params?.action === "snooze") remind_at = String(params.remind_at);
    if (params?.action === "resume") remind_at = null;
    return { workspace, tunnel_id, message_id: question.id, priority, remind_at, reminder_revision: "v" + changes.length };
  });
  render(<App initialData={boot} />);
  const draft = await screen.findByLabelText("新消息");
  fireEvent.click(await screen.findByRole("button", { name: /^协商收件箱/ }, { timeout: 4_000 }));
  const click = async (name: RegExp) => fireEvent.click(await screen.findByRole("button", { name }));
  await click(/^优先处理 财务/);
  await screen.findByRole("button", { name: /^取消优先 财务/ });
  await click(/^本月$/);
  await click(/^查看 1 条优先或到期的协商$/);
  await click(/^稍后提醒 财务/);
  await click(/^1 小时后$/);
  await screen.findByRole("button", { name: /^查看稍后 1$/ });
  await click(/^本月$/);
  expect(screen.queryByRole("button", { name: /条优先或到期的协商/ })).toBeNull();
  await click(/^本月$/);
  await click(/^查看稍后 1$/);
  await click(/^提前恢复 财务/);
  await click(/^全部$/);
  await screen.findByRole("button", { name: /^取消优先 财务/ });
  const base = { workspace, tunnel_id, message_id: question.id };
  expect(changes).toEqual([
    { ...base, action: "prioritize", expected_revision: "" },
    { ...base, action: "snooze", expected_revision: "v1", remind_at: expect.any(String) },
    { ...base, action: "resume", expected_revision: "v2" },
  ]);
  expect(screen.getByLabelText("新消息")).toBe(draft);
  expect(methods().filter(method => /^(projects\/open|teams\/(?!list|organizeInbox)|kei\/(?!config)|usage\/)/.test(method)))
    .toEqual([]);
}, 15_000);
