import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { Transcript } from "./chat/ChatTranscript";
import { ProcessChat } from "./ProcessChat";
import { TeamDelivery } from "./TeamDelivery";
import { TeamTimeline } from "./TeamConversation";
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
