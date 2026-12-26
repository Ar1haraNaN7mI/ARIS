import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { SessionTimeline } from "./AgentTranscript";
import { Transcript, ToolActivity } from "./chat/ChatTranscript";
import { reduceEvent } from "./events";
import { ProcessChat } from "./ProcessChat";
import { ProjectResultReceipt } from "./ProjectResultReceipt";
import { TeamTimeline } from "./TeamConversation";
import type { Team } from "./teamTypes";
import type { Envelope, SessionEvent, SessionResult } from "./types";

afterEach(cleanup);

const at = "2026-12-23T08:30:00Z";
const name = "project_results";
const search = { action: "search", query: "客户调研" };
const read = { action: "read", result_id: "verified" };
const result = { result_id: read.result_id, team_id: "other-team", team_name: "去年的调研", agent_id: "another-agent",
  agent_name: "原作者", session_id: "other-session", turn_id: "other-turn", saved_at: at, files: ["报告.md"], reference_count: 1 };
const match = { action: "search", results: [result], incomplete: true };
const content = { action: "read", result, text: "成果正文", files: [{ path: "报告.md", text: "完整文件", sha256: "digest" }],
  references: [{ url: "https://example.org/report", tool: "web_crawl", event_id: "visit" }, { url: "javascript:alert(1)" },
    { url: "https://user:password@example.org/" }, null] };
const events: SessionEvent[] = [
  { id: "search", at, type: "tool_call", call_id: "pair", name, arguments: search },
  { id: "match", at, type: "tool_result", call_id: "pair", name, content: JSON.stringify(match), ok: true },
  { id: "read", at, type: "tool_call", call_id: "pair", name, arguments: read },
  { id: "snapshot", at, type: "tool_result", call_id: "pair", name, content: JSON.stringify(content), ok: true },
];
const team: Team = { id: "current", name: "新调研", goal: "核对材料", created_at: at, status: "completed", files: [],
  events: [], handoffs: [], checkpoints: [], messages: [], agents: [{ id: "me", name: "编辑", role: "编辑", profile_id: "p",
    session_id: "current-session", files: [], depends_on: [], prompt: "", status: "completed" }] };
const session: SessionResult = { session: { id: "current-session", name: "本次任务", events }, task_id: null, state: "completed" };
const props = { team, sessions: { me: session }, onSelectAgent: vi.fn() };

it.each([
  ["chat", <Transcript events={events} running={false} />],
  ["worker", <SessionTimeline events={events} agentName="编辑" />],
  ["process", <ProcessChat {...props} profiles={[]} />],
  ["timeline", <TeamTimeline {...props} />],
] as const)("shows separate matches and exact read receipts in the %s", (_, ui) => {
  const { container } = render(ui);
  expect(container.querySelector('[data-tool-icon="resultSearch"][data-tool-state="success"]')).toBeTruthy();
  expect(container.querySelector('[data-tool-icon="resultRead"][data-tool-state="success"]')).toBeTruthy();
  expect(screen.getByText("找到 1 项候选成果")).toBeTruthy();
  expect(screen.getByText("部分记录未能读取。")).toBeTruthy();
  expect(screen.getByText("资料来源 1 条")).toBeTruthy();
  expect(screen.getAllByText(result.team_name)).toHaveLength(2);
  expect(screen.getAllByText(result.agent_name)).toHaveLength(2);
  expect(container.querySelectorAll(".prr-origin time[datetime]")).toHaveLength(2);
  expect(screen.getAllByText("已读取项目成果")).toHaveLength(1);
  expect(screen.getByText(content.text)).toBeTruthy();
  expect(screen.getByText("文件 · 报告.md")).toBeTruthy();
  expect(screen.getByText("完整文件")).toBeTruthy();
  expect(container.querySelectorAll(".prr-links a")).toHaveLength(1);
  expect(container.querySelector("a")?.getAttribute("href")).toBe("https://example.org/report");
  expect(screen.getByText(JSON.stringify(content))).toBeTruthy();
  expect(screen.getByText(JSON.stringify(match))).toBeTruthy();
});

it("never labels candidates as a successful read and keeps errors or unverified bodies verbatim", () => {
  const raw = JSON.stringify(content);
  for (const props of [
    { ok: false, args: read, content: "已过期" }, { args: read, content: raw },
    { ok: true, args: read, content: raw.slice(0, -1) }, { ok: true, content: raw },
    { ok: true, args: { ...read, result_id: "another" }, content: raw },
    { ok: true, args: read, content: JSON.stringify({ ...content, files: [] }) },
    { ok: true, args: read, content: JSON.stringify({ ...content, files: [{ ...content.files[0], path: "错配.md" }] }) },
    { ok: true, args: search, content: raw },
  ]) {
    const view = render(<ProjectResultReceipt {...props} />);
    expect(view.container.textContent).toBe(props.content);
    expect(view.container.querySelector(".project-result-receipt")).toBeNull();
    view.unmount();
  }
});

it("keeps the action from the live start even when the finish is a preview; never infers it from text", () => {
  const event = (sequence: number, event_type: string, payload: Record<string, unknown>): Envelope => ({
    sequence, event_type, task_id: "task", turn_id: "turn", occurred_at: at, payload: { name, call_id: "call", ...payload },
  });
  let live = reduceEvent(undefined, event(1, "agent.tool_started", { action: "read" }));
  const view = render(<ToolActivity item={live.entries[0]} running />);
  expect(screen.getByText("读取项目成果")).toBeTruthy();
  expect(view.container.querySelector('[data-tool-icon="resultRead"][data-tool-state="running"]')).toBeTruthy();
  live = reduceEvent(live, event(2, "agent.tool_finished", { ok: false, preview: "成果不再可用" }));
  view.rerender(<ToolActivity item={live.entries[0]} running={false} />);
  expect(view.container.querySelector('[data-tool-icon="resultRead"][data-tool-state="failed"]')).toBeTruthy();
  expect(screen.getByText("成果不再可用")).toBeTruthy();
  live = reduceEvent(live, event(3, "agent.tool_started", {}));
  live = reduceEvent(live, event(4, "agent.tool_finished", { ok: true, preview: JSON.stringify(content) }));
  view.rerender(<ToolActivity item={live.entries[1]} running={false} />);
  expect(screen.getByText("项目成果")).toBeTruthy();
  expect(screen.queryByText("已读取项目成果")).toBeNull();
});
