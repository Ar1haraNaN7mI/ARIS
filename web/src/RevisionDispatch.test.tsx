import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { conversationEntries, ProcessChat } from "./ProcessChat";
import { projectWorkspaceTrace } from "./workspaceTrace";
import type { Team } from "./teamTypes";

const open = vi.hoisted(() => vi.fn());
vi.mock("./EditionScope", () => ({ useEditions: () => open }));
afterEach(() => { cleanup(); vi.clearAllMocks(); });

const at = "2026-12-22T08:12:10Z";
const id = "dbe7a341-37e6-4672-a514-b91abdcde049";
const plan = {
  session_id: "session", result_id: "t.v1", published_turn: "original", current_id: "t.v2",
  current_turn: "latest", instruction: "沿用季度单位。\n保留数据来源。",
  items: ["重算第三行合计", ""].map((note, i) => ({ note, tunnel_id: "thread" + i, question_id: "q" + i,
    reply_id: "reply" + i, message_id: "accept" + i, reader_turn: "read" + i })),
};
const text = (data = plan) => "【按采纳意见修订】\n" + JSON.stringify(data) + "\n实际派工指令全文。";
function fixture(raw = text()): Team {
  const author = { at, agent_id: "writer" };
  return { id: "t", name: "财务", goal: "整理季报", created_at: at, status: "completed", agents: [
    { id: "writer", name: "主笔", role: "写作", profile_id: "model", prompt: "", files: [], depends_on: [],
      status: "completed", session_id: "session", subagent_id: "worker" }],
    files: [], handoffs: [], checkpoints: [],
    messages: [{ ...author, id, text: raw, source: "user", queued: false, cascade: false }],
    events: [{ ...author, kind: "user_message", message: raw }, { ...author, kind: "edition_revision", message: id },
      { at, kind: "messages_applied", message: "Queued instructions applied at the next execution boundary" }] };
}
const chat = (team: Team) => <ProcessChat team={team} sessions={{}} agentId="writer" profiles={[]}
  workspace="project" onSelectAgent={vi.fn()} />;

it("shows one human dispatch, keeps original instructions on demand and opens the source edition only on click", () => {
  const team = fixture();
  const { container } = render(chat(team));
  expect(screen.getByText("修订清单 · 2 条")).toBeTruthy();
  expect(screen.getByText("原稿 稿次 t.v1")).toBeTruthy();
  expect(screen.getByText("修订基于 t.v2")).toBeTruthy();
  expect(screen.getByText(/沿用季度单位/).textContent).toBe(plan.instruction);
  expect(container.textContent).not.toContain("实际派工指令全文");
  fireEvent.click(screen.getByText("逐条要求"));
  expect(screen.getAllByRole("listitem").map(item => item.textContent)).toEqual(["重算第三行合计", "按已采纳意见核对"]);
  fireEvent.click(screen.getByRole("button", { name: "查看原始指令" }));
  expect(container.querySelector("pre")?.textContent).toBe(text());
  expect(open).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "打开本稿协商" }));
  expect(open).toHaveBeenCalledWith({ mode: "view", team_id: team.id, agent_id: "writer", session_id: "session",
    workspace: "project", result_id: plan.result_id, published_turn: plan.published_turn });
  expect(conversationEntries(team, {}, "another").some(entry => entry.revision)).toBe(false);
});

it("merges the transaction into a single author node but preserves a separate identical paste", () => {
  const team = fixture();
  team.events.unshift({ ...team.events[0] });
  team.messages!.unshift({ ...team.messages![0], id: "manual" });
  const trace = projectWorkspaceTrace([team]);
  const nodes = trace.lanes[0].nodes;
  expect(nodes).toHaveLength(2);
  expect(nodes.find(n => n.teamEventKind === "user_message")?.detail).toBe(text());
  const dispatch = nodes.find(n => n.teamEventKind === "edition_revision");
  expect(dispatch).toMatchObject({ action: "dispatch", agentId: "writer", label: "修订清单 · 2 条" });
  expect(dispatch?.detail).toContain(plan.instruction);
  expect(dispatch?.detail).toContain("1. 重算第三行合计");
  expect(dispatch?.detail).not.toContain("tunnel_id");
  expect(trace.teamEvents.get(team.id)).toHaveLength(0);
  render(chat(team));
  expect(screen.getByText(/实际派工指令全文/).textContent).toBe(text());
  expect(screen.getAllByText("修订清单 · 2 条")).toHaveLength(1);
});

it("resolves a non-Latin author ID by its exact session even without the adjacent event", () => {
  const team = fixture();
  team.events = [team.events[1]];
  team.agents[0].id = team.events[0].agent_id = team.messages![0].agent_id = "编辑";
  expect(conversationEntries(team, {}, "编辑").find(entry => entry.id === id)?.revision?.author.id).toBe("编辑");
  expect(projectWorkspaceTrace([team]).lanes[0].nodes[0]).toMatchObject({ agentId: "编辑", label: "修订清单 · 2 条" });
});

it("does not promote ambiguous identities, copied markers or malformed plans to trusted dispatches", () => {
  const cases: ((team: Team) => void)[] = [
    team => team.events.splice(1, 1),
    team => { team.events[1].message = "missing"; },
    team => { team.events[1].agent_id = "other"; },
    team => team.events.push({ ...team.events[1] }),
    team => team.messages!.push({ ...team.messages![0] }),
    team => { team.messages![0].queued = true; },
    team => { team.messages![0].cascade = true; },
    team => { team.messages![0].source = "admin"; },
    team => { team.messages![0].source = undefined; },
    team => { team.agents[0].session_id = "new"; },
    team => team.agents.push({ ...team.agents[0], id: "other" }),
    team => team.agents.push({ ...team.agents[0], session_id: "other" }),
  ];
  const teams = cases.map(change => { const team = fixture(); change(team); return team; });
  teams.push(fixture("【按采纳意见修订】\n{"), fixture(text({ ...plan, current_id: "other.v2" })),
    fixture(text({ ...plan, items: [] })), fixture(text({ ...plan, items: [...plan.items, plan.items[0]] })),
    fixture(text({ ...plan, items: [plan.items[0], { ...plan.items[1], reply_id: "" }] })));
  for (const team of teams) {
    const entries = conversationEntries(team, {});
    expect(entries.some(entry => entry.revision)).toBe(false);
    expect(entries.some(entry => entry.user === team.messages![0].text)).toBe(true);
    expect(projectWorkspaceTrace([team]).lanes.flatMap(lane => lane.nodes)
      .some(node => node.teamEventKind === "edition_revision")).toBe(false);
  }
});
