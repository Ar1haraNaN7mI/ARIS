import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ChatWorkspace } from "./ChatWorkspace";
import { composerDraftKey, readDraft, saveDraft } from "./workspaceConversations";
import type { ResultReadTarget } from "./resultNavigation";
import type { SessionEvent } from "./types";

const harness = vi.hoisted(() => vi.fn());
vi.mock("./useHarness", () => ({ useHarness: harness }));
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => null }));
vi.mock("./WorkflowReview", () => ({ WorkflowReview: () => null }));

const workspace = "D:/reports";
const id = "chat";
const at = "2026-09-01T10:30:00Z";
const target: ResultReadTarget = { workspace, id, kind: "chat", at, turn: "read-turn",
  resultId: "original", currentId: "new-result", prepare: true };
const key = composerDraftKey(workspace, "chat", id);
const existing = "已有草稿，发布前补上来源。";
const send = vi.fn();
const origin = (read = target) => <ChatWorkspace initialSession={id} onTeams={vi.fn()}
  initialOrigin={{ session: id, resultRead: read }} />;
const composer = () => screen.getByRole("textbox", { name: "任务内容" }) as HTMLTextAreaElement;

function receipt(turn: string, text: string): SessionEvent[] {
  const meta = { result_id: "original", team_id: "publication", team_name: "运营", agent_id: "author",
    agent_name: "作者", session_id: "source", turn_id: "draft", saved_at: at, files: [] };
  const tool = { name: "project_results", call_id: "reused", turn_id: turn, at };
  return [
    { type: "turn_start", id: turn, at },
    { ...tool, type: "tool_call", id: turn + "-call", arguments: { action: "read", result_id: meta.result_id } },
    { ...tool, type: "tool_result", id: turn + "-receipt", ok: true,
      content: JSON.stringify({ action: "read", result: meta, files: [], references: [], text }) },
    { type: "turn_end", id: turn, at },
  ];
}
const events = [...receipt("other-turn", "其他回执"), ...receipt(target.turn, "原稿敏感正文")];
function setup(state = "completed", overrides: Record<string, unknown> = {}) {
  harness.mockReturnValue({
    data: { token: "local", workspace, model: { name: "KEI", ready: true },
      profile: { username: "读者", badge_id: "AR" }, skills: [], plugins: [] },
    currentId: id, sessions: [{ id, name: "简报", archived: false }], approvals: [], notices: [], send,
    snapshot: { task_id: "task", state, session: { id, cwd: workspace, events } },
    ...overrides,
  });
}
beforeEach(() => {
  saveDraft(key, existing);
  setup();
});
afterEach(() => {
  cleanup();
  localStorage.clear();
  expect(send).not.toHaveBeenCalled();
  vi.clearAllMocks();
});

it("opens only the requested read in independent chat without changing a draft when inspecting", () => {
  const view = render(origin({ ...target, prepare: false }));
  const item = screen.getByText("项目成果读取回执").closest("[data-memory-answer]");
  expect(item?.textContent).toContain("原稿敏感正文");
  expect(item?.textContent).not.toContain("其他回执");
  expect(view.container.querySelectorAll("[data-memory-answer]")).toHaveLength(1);
  expect(composer().value).toBe(existing);
  fireEvent.click(screen.getByText("回到最新"));
  expect(screen.queryByText("项目成果读取回执")).toBeNull();
  expect(readDraft(key)).toBe(existing);
});

it("appends a recheck once after the receipt arrives, preserving edits made during and after loading", () => {
  setup("completed", { snapshot: undefined });
  const view = render(origin());
  const typed = existing + " 等待时补充。";
  fireEvent.change(composer(), { target: { value: typed } });
  setup();
  view.rerender(origin());
  expect(screen.getByText("项目成果读取回执")).toBeTruthy();
  const draft = composer().value;
  expect(draft.startsWith(typed + "\n\n")).toBe(true);
  expect(draft).toContain(target.turn);
  expect(draft).toContain('"result_id":"new-result"');
  expect(draft).not.toContain("原稿敏感正文");
  expect(readDraft(key)).toBe(draft);
  fireEvent.change(composer(), { target: { value: "手动改写" } });
  setup();
  view.rerender(origin());
  expect(composer().value).toBe("手动改写");
  expect(readDraft(key)).toBe("手动改写");
});

it.each([
  ["running", {}],
  ["waiting_event", {}],
  ["completed", { live: { running: true, entries: [] } }],
  ["completed", { submitting: true }],
  ["completed", { sessions: [{ id, archived: true }] }],
  ["completed", { snapshot: { state: "completed", session: { id, events, cwd: "E:/other" } } }],
] as const)("does not defer a blocked insertion until a later idle snapshot %#", (state, overrides) => {
  setup(state, overrides);
  const view = render(origin());
  expect(screen.getByText(/未写入复核草稿/)).toBeTruthy();
  expect(composer().value).toBe(existing);
  setup();
  view.rerender(origin());
  expect(composer().value).toBe(existing);
  expect(readDraft(key)).toBe(existing);
});

it.each([{ turn: "missing" }, { resultId: "other" }, { at: "2026-09-01T10:31:00Z" }])(
  "requires the complete matching read and ignores reused call IDs %#", patch => {
    render(origin({ ...target, ...patch }));
    expect(screen.getByText(/找不到这次读取的完整回执/)).toBeTruthy();
    expect(screen.queryByText("项目成果读取回执")).toBeNull();
    expect(readDraft(key)).toBe(existing);
  });

it("does not transfer a pending jump to another chat or replay it when returning", () => {
  setup("completed", { snapshot: undefined });
  const view = render(origin());
  setup("completed", { currentId: "other", snapshot: { state: "completed", session: { id: "other", events, cwd: workspace } } });
  view.rerender(origin());
  expect(composer().value).toBe("");
  expect(screen.queryByText("项目成果读取回执")).toBeNull();
  setup();
  view.rerender(origin());
  expect(composer().value).toBe(existing);
  expect(screen.queryByText("项目成果读取回执")).toBeNull();
});
