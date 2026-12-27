import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ProcessChat } from "./ProcessChat";
import { TeamTimeline } from "./TeamConversation";
import { TeamTunnelThread } from "./TeamTunnel";
import { WorkspaceTrajectory } from "./WorkspaceTrajectory";
import { projectWorkspaceTrace } from "./workspaceTrace";
import { toolAction } from "./collaborationActions";
import { tunnelRequestState } from "./tunnelMessages";
import { resolveMemoryTunnel } from "./settings/MemoryNavigation";
import type { Team, TeamAgent, TeamTunnel, TunnelMessage } from "./teamTypes";
import type { SessionEvent, SessionResult } from "./types";

vi.mock("./vendor/lancer-light-ui/src/index", () => ({
  createLightLayer: () => ({ activeCount: 0, emit: vi.fn(() => ({ cancel: vi.fn() })), destroy: vi.fn() }),
}));
beforeEach(() => { vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} }); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const at = "2026-12-01T00:00:00Z";
const role = (id: string, name: string): TeamAgent => ({ id, name, session_id: id, profile_id: "m", role: name,
  prompt: "", depends_on: [], files: [], status: "completed" });
const source = { source_id: "doc", owner_id: "author", kind: "web", observed_at: at, tool: "web_fetch", url: "https://example.invalid/notes" } as const;
const question: TunnelMessage = { id: "q", seq: 1, kind: "question", turn_id: "turn", at, from: "reader", to: "author",
  text: "价格包含缓存吗？", data: { type: "aris.cross_review", ...source } };
const answer: TunnelMessage = { id: "a", seq: 2, kind: "answer", turn_id: "reply", reply_to: "q", at, from: "author", to: "reader",
  text: "只含普通输入。" };
const tunnel: TeamTunnel = { id: "room", participants: ["reader", "author"], topic: "核对单价", messages: [question, answer],
  status: "closed", created_at: at, updated_at: at };
const read = { at, kind: "peer_source_read", agent_id: "reader", message: JSON.stringify({ ...source, turn_id: "turn" }) };
const review = { at, kind: "peer_source_review", agent_id: "reader", message: JSON.stringify({ ...source,
  turn_id: "turn", tunnel_id: "room", message_id: "q" }) };
const team: Team = { id: "project", name: "核对", goal: "校对材料", created_at: at, status: "completed", events: [read, review],
  agents: [role("reader", "主笔"), role("author", "调研员"), role("third", "另一位")], files: [], handoffs: [], checkpoints: [], tunnels: [tunnel] };

it("opens a question from version history only for the same writing session, turn and recorded source", () => {
  const origin = { session: "reader", tunnel: tunnel.id, message: question.id, review: { turn: "turn", source } };
  const target = { kind: "team" as const, id: team.id, origin };
  const valid = { ...team, tunnels: [{...tunnel, messages: [{ ...question, session_id: "reader" }, answer]}] };
  expect(resolveMemoryTunnel(valid, target)).toEqual({ id: "room", focusMessageId: "q" });
  expect(resolveMemoryTunnel({ ...valid, events: [read] }, target)).toBeUndefined();
  expect(resolveMemoryTunnel({ ...valid, archived: true }, target)).toBeUndefined();
  expect(resolveMemoryTunnel({ ...valid, agents: [{ ...team.agents[0], session_id: "other" }, team.agents[1]] }, target)).toBeUndefined();
  expect(resolveMemoryTunnel(valid, { ...target, origin: { ...origin, review: { turn: "other", source } } })).toBeUndefined();
  expect(resolveMemoryTunnel(valid, { ...target, origin: { ...origin, review: { turn: "turn", source: { ...source, source_id: "new" } } } })).toBeUndefined();
});
function call(id: string, action: string, payload: unknown, args = {}, ok = true): SessionEvent[] {
  const meta = { at, name: "agent_tunnel", call_id: id };
  return [{ id, ...meta, type: "tool_call", arguments: { action, ...args } },
    { id: id + "-result", ...meta, type: "tool_result", ok, content: typeof payload === "string" ? payload : JSON.stringify(payload) }];
}
const snapshot = (id: string, turn: string, events: SessionEvent[]): SessionResult => ({
  session: { id, name: id, events: [{ type: "turn_start", at, id: turn }, ...events] }, task_id: null, state: "completed",
});
const content = { type: "aris.source", source, content: { text: "网页内部正文" } };
const receipt = { type: "aris.cross_review", source_id: "doc", tunnel_id: "room", message_id: "q", duplicate: false, blocking: false,
  tunnel: { id: "room", messages: [{ id: "q", kind: "question" }] } };
const sessions = {
  reader: snapshot("reader", "turn", [
    ...call("list", "sources", { type: "aris.sources", sources: [source] }),
    ...call("fetch", "read_source", content, { source_id: "doc" }),
    ...call("review", "review_source", receipt, { source_id: "doc", text: question.text }),
  ]),
  author: snapshot("author", "reply", call("reply", "send", { blocking: false,
    tunnel: { id: "room", messages: [{ id: "a", kind: "answer" }] } }, { reply_to: "q", text: answer.text })),
};

it("renders one source read and the actual review for both participants, with the original question and direct answer", () => {
  const props = { team, sessions, profiles: [], onSelectAgent: vi.fn(), onOpenTunnel: vi.fn() };
  const view = render(<ProcessChat {...props} />);
  for (const agentId of [undefined, "reader", "author"]) {
    view.rerender(<ProcessChat {...props} agentId={agentId} />);
    const card = view.container.querySelector<HTMLElement>('[data-peer-source="read_source"]')!;
    expect(card.textContent).toContain("主笔查阅了调研员的来源");
    expect(card.textContent).toContain(source.url);
    fireEvent.click(within(card).getByRole("button", { name: "调研员" }));
    expect(props.onSelectAgent).toHaveBeenCalledWith("author");
    expect(screen.getByText("已答复")).toBeTruthy();
    expect(screen.getByText(question.text, { selector: "p" })).toBeTruthy();
    expect(screen.getByText(answer.text, { selector: "p" })).toBeTruthy();
    expect(view.container.textContent).not.toMatch(/网页内部正文|aris\.cross_review|source_id|已采纳|双方已确认/);
    for (const action of ["read_source", "review_source", "source_answer"]) {
      expect(view.container.querySelectorAll(`[data-action-icon="${action}"]`)).toHaveLength(1);
    }
    const response = view.container.querySelector<HTMLElement>('[data-peer-kind="answer"]')!;
    expect(response.textContent).toContain(source.url);
    fireEvent.click(within(response).getByRole("button", { name: /打开审阅问答/ }));
    expect(props.onOpenTunnel).toHaveBeenCalledWith("room", "a");
  }
  view.rerender(<ProcessChat {...props} agentId="third" />);
  expect(view.container.textContent).not.toContain(source.url);
  view.rerender(<TeamTunnelThread team={team} tunnel={tunnel} onSelectActor={vi.fn()} onSelectTunnel={vi.fn()} focusMessageId="a" />);
  expect(view.container.querySelector('[data-highlighted=true]')?.getAttribute("data-message-id")).toBe("a");
  expect(screen.queryByText("记忆来源")).toBeNull();
});

it("connects material from author to reader, questions back to the author and answers to the reader, even after closure", () => {
  const select = vi.fn(), open = vi.fn();
  const { container } = render(<WorkspaceTrajectory teams={[team]} activeTeamId={team.id} sessions={sessions} profiles={[]}
    onSelectAgent={select} onOpenTunnel={open} />);
  const edge = container.querySelector('[data-edge-kind="source"]')!;
  expect(edge.getAttribute("data-edge-from-lane")).toBe("role/project/author");
  expect(edge.getAttribute("data-edge-to-lane")).toBe("role/project/reader");
  expect(edge.getAttribute("data-tunnel-id")).toBeNull();
  const icons = new Set<string>();
  for (const action of ["sources", "read_source", "review_source", "source_answer"]) {
    const markers = container.querySelectorAll(`.wt-node [data-action-icon="${action}"]`);
    expect(markers).toHaveLength(action === "sources" ? 1 : 2);
    icons.add(markers[0].querySelector("path")!.getAttribute("d")!);
    if (action !== "source_answer") expect(toolAction("agent_tunnel", { action })).toBe(action);
  }
  expect(icons.size).toBe(4);
  fireEvent.click(screen.getByRole("button", { name: "主笔 · 查阅 调研员 的来源" }));
  expect(select).toHaveBeenCalledWith("project", "reader");
  fireEvent.click(screen.getByRole("button", { name: "主笔 · 交叉审阅 → 调研员" }));
  expect(open).toHaveBeenCalledWith("project", "room", "q");
  fireEvent.click(screen.getByRole("button", { name: "主笔 · 审阅答复 ← 调研员" }));
  expect(open).toHaveBeenCalledWith("project", "room", "a");
});

it("keeps the full timeline readable without duplicating successful reads or turning a directory listing into a read", () => {
  const open = vi.fn();
  const { container } = render(<TeamTimeline team={team} sessions={sessions} onSelectAgent={vi.fn()} onOpenTunnel={open} />);
  expect(screen.getByText("主笔 查阅了 调研员 的网页来源")).toBeTruthy();
  expect(screen.getByText(/审阅答复 · 只含普通输入/)).toBeTruthy();
  expect(screen.getByText("仅列出来源信息", { exact: false })).toBeTruthy();
  expect(container.querySelectorAll('[data-action-icon="read_source"]')).toHaveLength(1);
  expect(container.textContent).not.toMatch(/网页内部正文|source_id|owner_id|tunnel_id|aris\./);
  fireEvent.click(screen.getByRole("button", { name: "查看审阅问答" }));
  expect(open).toHaveBeenCalledWith("room", "q");
});

it("does not confuse a notice, a different source, or an unrelated turn with an answer or a mirrored tool result", () => {
  const notice: TunnelMessage = { ...answer, kind: "notice" };
  const thread: TeamTunnel = { ...tunnel, status: "open", messages: [question, notice] };
  expect(tunnelRequestState(thread, question)).toBe("待答复");
  const mismatch = { ...review, message: JSON.stringify({ ...JSON.parse(review.message), source_id: "other" }) };
  const sample = { ...team, events: [read, mismatch, { ...read, message: '{"owner_id":"never-raw"' }], tunnels: [thread] };
  const history = { reader: snapshot("reader", "other", [...call("fetch", "read_source", content),
    ...call("problem", "review_source", "来源已更新", {}, false)]) };
  const trace = projectWorkspaceTrace([sample], [], team.id, history);
  const nodes = trace.lanes.flatMap(lane => lane.nodes);
  expect(nodes.some(node => node.action === "source_answer")).toBe(false);
  expect(nodes.find(node => node.eventId === "fetch-result")?.detail).toContain(source.url);
  expect(nodes.find(node => node.eventId === "problem-result")?.ok).toBe(false);
  const unmatched = nodes.filter(node => node.detail.includes("未找到与来源对应"));
  expect(unmatched).toHaveLength(2);
  expect(unmatched.every(node => !node.tunnelId)).toBe(true);
  expect(trace.teamEvents.get(team.id)?.[0]?.detail).toContain("来源记录不完整");
  const { container } = render(<TeamTimeline team={sample} sessions={history} onSelectAgent={vi.fn()} onOpenTunnel={vi.fn()} />);
  expect(container.textContent).not.toMatch(/never-raw|网页内部正文/);
  expect(screen.queryByText("查看审阅问答")).toBeNull();
});

it("keeps delivery paths and repeated requests visible without counting a duplicate question as a new review", () => {
  const delivery = { source_id: "report", owner_id: "author", kind: "delivery", observed_at: at, files: ["notes.md", "result.csv"] };
  const sample = { ...team, events: [...team.events, { ...read, message: JSON.stringify({ ...delivery, turn_id: "turn" }) }] };
  const history = { reader: snapshot("reader", "turn", [
    ...call("first", "read_source", content),
    ...call("again", "read_source", content),
    ...call("retry", "review_source", { ...receipt, duplicate: true }),
  ]) };
  const trace = projectWorkspaceTrace([sample], [], team.id, history);
  const nodes = trace.lanes.find(lane => lane.agent.id === "reader")!.nodes;
  expect(nodes.filter(node => node.kind === "peer_source")).toHaveLength(2);
  expect(nodes.find(node => node.detail.includes("notes.md"))?.detail).toContain("交付成果 · notes.md、result.csv");
  expect(nodes.find(node => node.eventId === "again-result")?.detail).toContain(source.url);
  expect(nodes.find(node => node.eventId === "retry-result")?.detail).toContain("沿用已有的审阅问题");
  expect(nodes.filter(node => node.tunnelMessageId === "q")).toHaveLength(1);
});
