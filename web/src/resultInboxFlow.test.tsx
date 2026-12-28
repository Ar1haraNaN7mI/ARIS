import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "./App";
import { rpc } from "./api";
import { lastConversation, composerDraftKey, readDraft, saveDraft } from "./workspaceConversations";
import type { Bootstrap } from "./types";
import "./ProcessChat";
import "./ChatWorkspace";
import "./EditionDialog";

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
afterEach(() => { cleanup(); localStorage.clear(); sessionStorage.clear(); vi.resetAllMocks(); vi.unstubAllGlobals(); });

const editionsRead = () => vi.mocked(rpc).mock.calls.filter(([, method]) => method === "teams/resultEditions").map(c => c[2]);
const catalog = { workspace, team_id: publisher.team_id, agent_id: publisher.agent_id, session_id: publisher.session_id, mode: "list" };
const publication = { ...catalog, mode: "view", result_id: binding.result_id, published_turn: binding.published_turn };
const adopted = { ...question, kind: "accept", id: "agreed", reply_to: "explained", text: "沿用月末人数。", turn_id: "adopt" };

async function openEdition(stale = false) {
  const mock = vi.mocked(rpc), other = mock.getMockImplementation()!;
  const peer = { ...reader, team_id: "audit", session_id: "s3", team_name: "审计" };
  teams.push(team(peer));
  const follow = { ...binding, reader: peer, reader_turn: "audit-read" };
  const peerQuestion = { ...question, id: "audit-ask", text: "何时统计？", turn_id: follow.reader_turn };
  const peerAnswer = { ...answer, id: "audit-reply", text: "每月最后一天。", reply_to: peerQuestion.id };
  const oldQuestion = { ...peerQuestion, id: "first", turn_id: "old-read" };
  const oldAnswer = { ...peerAnswer, id: "explained", reply_to: "first" };
  const threads = [
    { id: tunnel_id, binding, messages },
    { id: "waiting", binding: follow, messages: [peerQuestion, peerAnswer] },
    { id: "resolved", binding: { ...follow, reader_turn: "old-read" }, messages: [oldQuestion, oldAnswer, adopted] },
  ];
  const edition = { result_id: binding.result_id, published_turn: binding.published_turn, last_at: at,
    counts: { teams: 2, threads: 3, messages: 6, pending_replies: 1, pending_confirmations: 1, accepted: 1, closed: 0 } };
  mock.mockImplementation(async (token, method, params, signal) => {
    if (method === "projectMemory/attention") {
      const data = await other(token, method, params, signal) as { result_inbox: { items: unknown[] } };
      data.result_inbox.items.push({ ...follow, kind: peerAnswer.kind, tunnel_id: "waiting", message_id: peerAnswer.id, at });
      return data;
    }
    if (method === "teams/resultEditions") {
      if (params?.mode === "list") return { ...catalog, editions: [edition], incomplete: false };
      return { ...catalog, ...edition, incomplete: false, threads,
        ...(stale && !!params?.message_id && { session_id: "replaced" }) };
    }
    if (method === "teams/resultThreads" && params?.tunnel_id === "waiting")
      return { ...params, incomplete: false, threads: [threads[1]] };
    return other(token, method, params, signal);
  });
  render(<App initialData={boot} />);
  const draft = await screen.findByLabelText("新消息");
  fireEvent.change(draft, { target: { value: "未发送的问题" } });
  fireEvent.click(await screen.findByRole("button", { name: /^协商收件箱/ }, { timeout: 4_000 }));
  fireEvent.click(screen.getByRole("button", { name: "按稿件" }));
  expect(screen.getAllByRole("button", { name: /的全部协商，待答复 1 · 待确认 1/ })).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "待答复" }));
  expect(editionsRead()).toHaveLength(0);
  fireEvent.click(screen.getByRole("button", { name: /的全部协商，待答复 1 · 待确认 0/ }));
  return { peer, peerAnswer };
}

function checkLocal() {
  expect(methods().filter(m => /^(projects\/open|teams\/(?!list|resultThreads|resultEditions)|turns\/|agent\/|usage\/|kei\/(?!config))/.test(m)))
    .toEqual([]);
  expect(readDraft(composerDraftKey(workspace))).toBe("未发送的问题");
}

it("previews the exact accepted row, keeps both drafts intact and dispatches only after explicit confirmation", async () => {
  const originalDraft = "【仅协商，保留原交付】\n已写但未发的追问";
  const draftKey = composerDraftKey(workspace, publisher.team_id, publisher.agent_id);
  saveDraft(draftKey, originalDraft);
  const { peer } = await openEdition();
  const mock = vi.mocked(rpc), other = mock.getMockImplementation()!;
  const source = { ...publisher, result_id: binding.result_id, turn_id: binding.published_turn, saved_at: at, files: [] };
  const anchor = { session_id: peer.session_id, turn_id: "old-read", result_id: source.result_id };
  const instruction = "保留表格顺序";
  const note = "给月末口径补一条脚注";
  const input = { workspace, id: publisher.team_id, session_id: publisher.session_id, agent_id: publisher.agent_id,
    result_id: binding.result_id, published_turn: binding.published_turn, instruction, items: [{ message_id: adopted.id, note }] };
  const plan = { result_id: source.result_id, published_turn: source.turn_id, current_id: source.result_id,
    current_turn: source.turn_id, session_id: publisher.session_id, instruction,
    items: [{ tunnel_id: "resolved", message_id: adopted.id, reply_id: "explained", question_id: "first",
      reader_turn: "old-read", note }] };
  const message = "【按采纳意见修订】\n" + JSON.stringify(plan) + "\n只修订选中意见";
  const preview_id = "a".repeat(64), request_id = "edition-step";
  const submitted: unknown[] = [];
  mock.mockImplementation(async (token, method, params, signal) => {
    if (method === "teams/compareResult") return { ...anchor, before: { result: source, action: "read", text: "初稿",
      files: [], references: [] }, current: null, status: "same", native_read: true, reread: null };
    if (method === "teams/resultLink") return { workspace, ...anchor, publisher: source, run_id: "run", current: true, reread: false };
    if (method === "teams/previewRevision") return { ...input, plan, preview_id, message, run_id: "run",
      current_id: source.result_id, current_turn: source.turn_id, previous: false, profile_id: "kei",
      model: { state: "ready", model: "test-gpt", protocol: "responses" } };
    if (method === "teams/reviseEdition") {
      submitted.push(params);
      return { accepted: true, preview_id, request_id, team: { ...team(publisher),
        events: [{ at, kind: "edition_revision", message: request_id, agent_id: publisher.agent_id }],
        messages: [{ id: request_id, source: "user", agent_id: publisher.agent_id, text: message, queued: false, cascade: false, at }] } };
    }
    return other(token, method, params, signal);
  });
  const click = async (name: RegExp) => fireEvent.click(await screen.findByRole("button", { name }, { timeout: 4000 }));
  await click(/^整理修订清单/);
  expect(screen.getAllByRole("checkbox", { name: /^选入/ })).toHaveLength(1);
  fireEvent.change(screen.getByLabelText(/^整稿要求/), { target: { value: instruction } });
  fireEvent.change(screen.getByLabelText(/^补充要求/), { target: { value: note } });
  expect(methods()).not.toContain("teams/compareResult");
  await click(/^预览修订清单$/);
  await screen.findByText(/模型档案.*test-gpt/);
  expect(mock.mock.calls.find(([, m]) => m === "teams/previewRevision")?.[2]).toEqual(input);
  expect(submitted).toHaveLength(0);
  fireEvent.change(screen.getByLabelText(/^补充要求/), { target: { value: note + "。" } });
  expect(screen.queryByRole("button", { name: "发送给原作者" })).toBeNull();
  fireEvent.change(screen.getByLabelText(/^补充要求/), { target: { value: note } });
  await click(/^预览修订清单$/);
  await click(/^发送给原作者$/);
  await screen.findByText(/已向.*财务.*发送 1 条意见/);
  expect(submitted).toEqual([{ ...input, preview_id }]);
  expect(sessionStorage.length).toBe(0);
  expect(JSON.stringify(submitted)).not.toContain(adopted.text);
  expect(methods().filter(m => /^(teams\/(message|admin|run)|usage\/|kei\/(?!config))/.test(m))).toEqual([]);
  expect(readDraft(draftKey)).toBe(originalDraft);
  expect(readDraft(composerDraftKey(workspace))).toBe("未发送的问题");
  await click(/^查看作者会话$/);
  await screen.findByText("原协商记录");
  expect(lastConversation(workspace)).toEqual({ team: publisher.team_id, agent: publisher.agent_id });
  expect(readDraft(draftKey)).toBe(originalDraft);
}, 25_000);

it("groups pending work locally, then rechecks the publisher when going to the question", async () => {
  await openEdition();
  expect(await screen.findByText("2 个读者团队 · 3 条协商 · 6 条消息")).toBeTruthy();
  expect(editionsRead()).toEqual([{ ...publication, tunnel_id, message_id: question.id }]);
  fireEvent.click(screen.getByRole("button", { name: "去答复" }));
  await screen.findByText("收件箱待办");
  await screen.findByText(question.text);
  expect(reads().at(-1)?.[2]).toEqual({ workspace, team_id: publisher.team_id, agent_id: publisher.agent_id,
    session_id: publisher.session_id, tunnel_id, message_id: question.id });
  expect(screen.getByRole("button", { name: "按稿件" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.queryByText(adopted.text)).toBeNull();
  checkLocal();
}, 15_000);

it("can pick the same edition from the author's list and open a reply for a different reader", async () => {
  const { peer, peerAnswer } = await openEdition();
  await screen.findByText(adopted.text);
  fireEvent.click(screen.getByRole("button", { name: "全部稿次" }));
  fireEvent.click(await screen.findByRole("button", { name: /稿次.*发布轮次/ }));
  fireEvent.click(await screen.findByRole("button", { name: "去确认" }));
  await screen.findByText("收件箱待办");
  expect(editionsRead().slice(1)).toEqual([catalog, publication]);
  expect(reads().at(-1)?.[2]).toEqual({ workspace, team_id: peer.team_id, agent_id: peer.agent_id,
    session_id: peer.session_id, tunnel_id: "waiting", message_id: peerAnswer.id });
  expect(await screen.findByText(peerAnswer.text)).toBeTruthy();
  checkLocal();
}, 15_000);

it("shows only the selected accepted discussion in the original author session, without a draft", async () => {
  await openEdition();
  fireEvent.click(await screen.findByRole("button", { name: "查看原协商" }));
  await screen.findByText("原协商记录");
  await screen.findByText(adopted.text);
  expect(editionsRead().at(-1)).toEqual({ ...publication, tunnel_id: "resolved", message_id: adopted.id });
  expect(lastConversation(workspace)).toEqual({ team: publisher.team_id, agent: publisher.agent_id });
  expect(screen.getByText("何时统计？")).toBeTruthy();
  expect(screen.queryByText(question.text)).toBeNull();
  expect(screen.queryByLabelText("给当前角色的补充意见")).toBeNull();
  expect(reads()).toHaveLength(0);
  checkLocal();
}, 15_000);

it("requires an explicit re-read of the edition when a stale link fails verification", async () => {
  await openEdition(true);
  const retry = await screen.findByRole("button", { name: "按原稿编号重新查看" });
  expect(screen.queryByText(adopted.text)).toBeNull();
  expect(editionsRead()).toHaveLength(1);
  fireEvent.click(retry);
  await screen.findByText(adopted.text);
  expect(editionsRead().at(-1)).toEqual(publication);
  expect(reads()).toHaveLength(0);
  checkLocal();
}, 15_000);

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
