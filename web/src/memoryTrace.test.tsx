import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { Transcript } from "./chat/ChatTranscript";
import { ProcessChat } from "./ProcessChat";
import { TeamDelivery } from "./TeamDelivery";
import { MessageComposer, TeamTimeline } from "./TeamConversation";
import { ADMIN_VIEW } from "./teamConversationModel";
import { mergeSession } from "./sessionCache";
import type { Team } from "./teamTypes";
import type { MemoryReference, SessionEvent, SessionResult } from "./types";

vi.mock("./api", () => ({ rpc: vi.fn(), errorText: String }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const at = "2026-11-19T02:00:00Z";
const project = { token: "local", workspace: "/project" };
const reference = (id: string): MemoryReference => ({ id, updated_at: at, provided: true, searched: false, cited: true });
const answer: SessionEvent = { type: "assistant_message", at, id: "answer", text: "已完成核对。" };
const trace = (id: string): SessionEvent => ({
  type: "memory_trace", id: "trace", at, assistant_id: answer.id, turn_id: "turn", references: [reference(id)],
});
const snapshot = (id: string, events: SessionEvent[]): SessionResult => ({
  session: { id, name: null, events }, task_id: null, state: "completed",
});
const team: Team = {
  id: "team", name: "计划", created_at: at, goal: "核查计划", status: "completed",
  admin: { session_id: "lead", profile_id: "p", model_id: "m", family: "gpt", phase: "delegated", response: "管理员回复" },
  agents: [{ id: "writer", name: "主笔", role: "writer", profile_id: "q", prompt: "", depends_on: [], files: [],
    session_id: "draft", run_id: "r", status: "completed", delivery: "final" }],
  files: [], handoffs: [], checkpoints: [], events: [],
};

const previous = { id: "colour", updated_at: "2026-11-19T02:00:00.001Z" };
const current = { ...previous, updated_at: "2026-11-19T02:00:00.002Z" };
const refreshed: SessionEvent = { id: "refresh", at, type: "memory_update", turn_id: "turn", stage: "refreshed",
  changes: [{ kind: "updated", previous, current }] };
const late: SessionEvent = { ...refreshed, id: "late", stage: "late" };

it("prepares an editable review for the original worker, preserving drafts and never sending it automatically", async () => {
  vi.mocked(rpc).mockResolvedValue({ workspace: project.workspace, references: [
    { ...previous, title: "品牌主色", content: "旧正文" }, { ...current, title: "配色", content: "新正文" },
  ] });
  const onPrepareReview = vi.fn();
  const onSend = vi.fn();
  const props = { ...project, team, profiles: [], sessions: { writer: snapshot("draft", [answer, late]) },
    onSelectAgent: vi.fn(), onPrepareReview };
  const view = render(<ProcessChat {...props} />);
  fireEvent.click(screen.getByText(/记忆变更 · 待核对/));
  fireEvent.click(await screen.findByRole("button", { name: "起草复核消息" }));
  expect(onPrepareReview).toHaveBeenCalledTimes(1);
  const [actor, text] = onPrepareReview.mock.calls[0];
  expect(actor.session_id).toBe("draft");
  expect(text).toContain("品牌主色");
  expect(text).toContain("配色");
  expect(text).not.toMatch(/旧正文|新正文|colour/);
  const base = { agent: actor, busy: false, onSend, running: false, initialText: "保留手写内容" };
  view.rerender(<MessageComposer {...base} reviewDraft={{ session: "other", text }} />);
  const composer = screen.getByRole("textbox") as HTMLTextAreaElement;
  expect(composer.value).toBe("保留手写内容");
  for (let i = 0; i < 2; i++) {
    view.rerender(<MessageComposer {...base} reviewDraft={{ session: "draft", text }} />);
    expect(composer.value).toBe("保留手写内容\n\n" + text);
  }
  expect(document.activeElement).toBe(composer);
  expect(onSend).not.toHaveBeenCalled();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("offers review drafts only for actionable late updates in an idle conversation", async () => {
  vi.mocked(rpc).mockResolvedValue({ workspace: project.workspace, references: [
    { ...previous, title: "计价日期", content: "内部记录" }, { ...current, title: "结算日期", content: "修改记录" },
  ] });
  const onPrepareReview = vi.fn();
  const props = { ...project, onPrepareReview, events: [late] };
  const view = render(<Transcript {...props} running />);
  fireEvent.click(screen.getByText(/记忆变更 · 待核对/));
  await screen.findByText("计价日期");
  expect(screen.queryByText("起草复核消息")).toBeNull();
  view.rerender(<Transcript {...props} running={false} />);
  fireEvent.click(screen.getByText("起草复核消息"));
  expect(onPrepareReview).toHaveBeenCalledTimes(1);
  view.rerender(<Transcript {...props} events={[refreshed]} running={false} />);
  fireEvent.click(screen.getByText(/记忆变更 · 已同步/));
  await screen.findByText("计价日期");
  expect(screen.queryByText("起草复核消息")).toBeNull();
  const waiting: Team = { ...team, agents: [{ ...team.agents[0], status: "waiting_input" }] };
  view.rerender(<ProcessChat {...project} team={waiting} sessions={{ writer: snapshot("draft", [late]) }}
    profiles={[]} onSelectAgent={vi.fn()} onPrepareReview={onPrepareReview} />);
  fireEvent.click(screen.getByText(/记忆变更 · 待核对/));
  await screen.findByText("计价日期");
  expect(screen.queryByText("起草复核消息")).toBeNull();
});

it("keeps updates separate from citations, resolves only the exact version pair and labels late changes accurately", async () => {
  const v1 = { ...previous, title: "主色", content: "暮蓝", source: "agent" };
  const v2 = { ...current, title: "修订主色", content: "天青", source: "user" };
  const events: SessionEvent[] = [
    { type: "turn_start", id: "turn", at }, { ...late, turn_id: "unrelated" },
    { ...late, id: "no-receipt", changes: [] }, { ...late, id: "unknown", stage: undefined },
    answer, trace("seen"), late, late, { type: "turn_end", id: "turn", at }, refreshed,
  ];
  const view = render(<Transcript {...project} events={events} running={false} />);
  expect(screen.getAllByRole("article")).toHaveLength(1);
  expect(screen.getAllByText(/记忆变更/)).toHaveLength(1);
  expect(screen.getByText(/明确引用 1\/1/)).toBeTruthy();
  expect(rpc).not.toHaveBeenCalled();
  vi.mocked(rpc).mockResolvedValueOnce({ workspace: project.workspace, references: [
    { ...v2, version: 2 }, { ...v1, version: 1, current: false },
  ] }).mockResolvedValueOnce({ workspace: project.workspace, versions: [
    { entry: v2, version: 2, action: "edited", actor: { kind: "user", via: "panel" } },
    { entry: v1, version: 1, action: "created", actor: { kind: "agent", via: "chat", session_id: "source", agent_name: "设计师" } },
  ] });
  fireEvent.click(screen.getByText("记忆变更 · 待核对 1 条"));
  expect(await screen.findByText(v1.content)).toBeTruthy();
  expect(rpc).toHaveBeenCalledWith(project.token, "projectMemory/resolveReferences", {
    workspace: project.workspace, references: [previous, current], comparisons: [{ previous, current }],
  }, expect.any(AbortSignal));
  expect(screen.getByText(/本次请求未收到更新/)).toBeTruthy();
  expect(screen.queryByText("系统提供")).toBeNull();
  expect(screen.getByText("版本已更新 · 变更后").closest("li")?.textContent).toContain(v2.content);
  view.rerender(<Transcript {...project} events={events.map(event => ({ ...event }))} running={false} />);
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByText("版本历史 · v1"));
  const dialog = within(await screen.findByRole("dialog"));
  await dialog.findByText("变更记录中的版本");
  expect(dialog.getByText("source")).toBeTruthy();
  expect(dialog.queryByText("回答时的版本")).toBeNull();
  expect(dialog.queryByText(/回滚到/)).toBeNull();
  fireEvent.click(dialog.getByLabelText("返回变更记录"));
  view.rerender(<Transcript {...project} workspace="/other" events={events} running={false} />);
  expect(screen.queryByText(v1.content)).toBeNull();
  expect(screen.queryByText(v2.content)).toBeNull();
});

it("deduplicates status-only pointers, hides deleted text and rejects a response for another workspace", async () => {
  const events: SessionEvent[] = [{ ...refreshed, changes: [
    { kind: "flagged", previous, current: previous }, { kind: "withdrawn", previous: current },
  ] }];
  const hidden = { ...current, title: "已移除内容", deleted: true };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace: project.workspace, references: [hidden, { ...previous, title: "核对时间" }] })
    .mockResolvedValueOnce({ workspace: "/other", references: [{ ...previous, title: "外部项目" }] });
  render(<Transcript {...project} events={events} running />);
  fireEvent.click(screen.getByText("记忆变更 · 已同步 2 条"));
  expect(await screen.findByText("核对时间")).toBeTruthy();
  expect(screen.getAllByRole("listitem")).toHaveLength(2);
  expect(screen.getByText("记忆已删除")).toBeTruthy();
  expect(screen.queryByText(hidden.title)).toBeNull();
  expect(rpc).toHaveBeenCalledWith(project.token, "projectMemory/resolveReferences", { references: [previous, current] }, expect.any(AbortSignal));
  fireEvent.click(screen.getByText("刷新来源"));
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByText("外部项目")).toBeNull();
  expect(screen.queryByText("核对时间")).toBeNull();
});

it("keeps changes attached to their admin or worker without reviving stale sessions in other team views", () => {
  const sessions = { [ADMIN_VIEW]: snapshot("lead", [late]), writer: snapshot("draft", [refreshed, refreshed]) };
  const props = { ...project, team, sessions, profiles: [], onSelectAgent: vi.fn() };
  const view = render(<ProcessChat {...props} />);
  expect(screen.getAllByText(/记忆变更/)).toHaveLength(2);
  expect(screen.getByText(/记忆变更 · 待核对/).closest("[data-process-agent]")?.getAttribute("data-process-agent")).toBe(ADMIN_VIEW);
  expect(screen.getByText(/记忆变更 · 已同步/).closest("[data-process-agent]")?.getAttribute("data-process-agent")).toBe("writer");
  view.rerender(<ProcessChat {...props} agentId="writer" />);
  expect(screen.queryByText(/待核对/)).toBeNull();
  view.rerender(<TeamTimeline {...props} />);
  fireEvent.click(screen.getByRole("tab", { name: "流程" }));
  expect(screen.getAllByText(/记忆变更/)).toHaveLength(2);
  view.rerender(<TeamTimeline {...props} sessions={{ ...sessions, writer: sessions[ADMIN_VIEW] }} />);
  expect(screen.getAllByText(/记忆变更/)).toHaveLength(1);
  expect(rpc).not.toHaveBeenCalled();
});

it("attaches a delayed trace only to the persisted answer, even across a compacted log boundary", async () => {
  const initial = snapshot("chat", [answer]);
  const view = render(<Transcript {...project} events={initial.session.events} running />);
  expect(screen.queryByText(/项目记忆/)).toBeNull();
  const merged = mergeSession(initial, { ...snapshot("chat", [trace("v1")]),
    sync: { reset: false, cursor: "c", event_count: 2 } });
  view.rerender(<Transcript {...project} events={merged.session.events} running={false} />);
  expect(screen.getAllByRole("article")).toHaveLength(1);
  expect(rpc).not.toHaveBeenCalled();
  vi.mocked(rpc).mockResolvedValue({ workspace: project.workspace, references: [{ ...reference("v1"), title: "回答时的版本" }] });
  fireEvent.click(within(screen.getByRole("article")).getByRole("button", { name: /项目记忆/ }));
  await screen.findByText("回答时的版本");
  expect(rpc).toHaveBeenCalledWith(project.token, "projectMemory/resolveReferences",
    { references: [{ id: "v1", updated_at: at }] }, expect.any(AbortSignal));
  view.rerender(<Transcript token="other" workspace="/other" events={merged.session.events} running={false} />);
  expect(screen.queryByText("回答时的版本")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("keeps orphaned, empty, wrong-turn, user and duplicate records out of the answer transcript", () => {
  const events: SessionEvent[] = [
    trace("orphan"), { id: "turn", at, type: "turn_start" },
    { ...answer, id: "question", type: "user_message", text: "问题" }, { ...trace("bad"), assistant_id: "question" },
    { ...answer, id: "empty", text: " " }, { ...trace("bad"), assistant_id: "empty" },
    { ...answer, id: "other" }, trace("wrong id"),
    { ...answer, id: "unrelated" }, { ...trace("bad"), assistant_id: "unrelated", turn_id: "other turn" },
    answer, trace("right"), trace("duplicate"),
  ];
  render(<Transcript {...project} events={events} running={false} />);
  expect(screen.getAllByRole("article")).toHaveLength(4);
  expect(screen.getAllByText(/项目记忆/)).toHaveLength(1);
  expect(screen.queryByText(/memory_trace/)).toBeNull();
});

it("keeps admin and worker references scoped to their own session, including the team timeline", async () => {
  const sessions = {
    [ADMIN_VIEW]: snapshot("lead", [{ ...answer, text: "管理员回复" }, trace("lead-note")]),
    writer: snapshot("draft", [answer, trace("writer-note")]),
  };
  const props = { ...project, team, sessions, profiles: [], onSelectAgent: vi.fn() };
  const view = render(<ProcessChat {...props} />);
  expect(screen.getAllByText(/项目记忆/)).toHaveLength(2);
  for (const [text, id] of [["管理员回复", "lead-note"], [answer.text!, "writer-note"]]) {
    vi.mocked(rpc).mockResolvedValue({ workspace: project.workspace, references: [{ ...reference(id), title: id }] });
    const article = within(screen.getByText(text).closest("article")!);
    fireEvent.click(article.getByRole("button", { name: /项目记忆/ }));
    await article.findByText(id);
  }
  const mismatched = { ...props, sessions: { ...sessions, writer: sessions[ADMIN_VIEW] } };
  view.rerender(<ProcessChat {...mismatched} agentId="writer" />);
  expect(screen.queryByText(/项目记忆/)).toBeNull();
  view.rerender(<TeamTimeline {...mismatched} />);
  expect(screen.getAllByText(/项目记忆/)).toHaveLength(1);
  expect(screen.queryByText(/memory_trace/)).toBeNull();
});

it("shows the exact final chat draft's references only while that draft is selected", async () => {
  const draft = {
    agent_id: "writer", session_id: "draft", run_id: "r", status: "completed", stale: false,
    text: "最终文案", memory_references: [reference("final")], artifacts: [], tunnel_ids: [],
    sources: [{ agent_id: "research", artifacts: [{ path: "notes.md", text: "资料" }] }],
  };
  vi.mocked(rpc).mockResolvedValueOnce({ delivery: draft });
  const view = render(<TeamDelivery {...project} team={team} onOpenTunnel={vi.fn()} />);
  await screen.findByText("最终文案");
  expect(screen.getByText(/项目记忆/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "notes.md" }));
  expect(screen.queryByText(/项目记忆/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "最终稿" }));
  expect(screen.getByText(/项目记忆/)).toBeTruthy();
  vi.mocked(rpc).mockResolvedValueOnce({ delivery: { ...draft, session_id: "old" } });
  view.rerender(<TeamDelivery token="other" workspace="/other" team={team} onOpenTunnel={vi.fn()} />);
  await screen.findByRole("alert");
  expect(screen.queryByText("最终文案")).toBeNull();
  expect(screen.queryByText(/项目记忆/)).toBeNull();
});
