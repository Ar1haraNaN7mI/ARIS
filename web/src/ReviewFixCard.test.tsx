import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { conversationEntries, ProcessChat } from "./ProcessChat";
import { TeamTimeline } from "./TeamConversation";
import { projectWorkspaceTrace } from "./workspaceTrace";
import { latestFixReview, reviewFixDispatches } from "./reviewFixDispatch";
import type { Team } from "./teamTypes";

afterEach(cleanup);

const at = "2026-12-24T12:00:02.000Z";
const uuid = (n: number) => `dfdb0222-9c3c-4e54-9912-c74c909bb3b${n}`;
const packet = {
  review_id: "a".repeat(64), batch_id: uuid(1), agent_id: "编辑", session_id: "writer",
  profile_id: "original", model: "original-model",
  items: [
    { id: "1".repeat(64), kind: "figure", title: "核对上月收入", detail: "预算表第 3 行 · 300 元", evidence: null },
    { id: "2".repeat(64), kind: "discussion", title: "补充对研究员的答复",
      detail: "请确认统计时间。", evidence: { tunnel_id: "tunnel", message_id: "question" } },
  ],
};
const instruction = (value: unknown) => "【按复盘清单修订】\n" + JSON.stringify(value) + "\n本次实际执行指令。";
const raw = instruction(packet);

function fixture(text = raw): Team {
  const author = { at, agent_id: packet.agent_id };
  return {
    id: "team", name: "项目", goal: "核对月报", status: "completed", created_at: at,
    agents: [{ id: packet.agent_id, session_id: packet.session_id, name: "月报主笔", subagent_id: "worker",
      status: "completed", role: "撰写", profile_id: "new-profile", files: [], depends_on: [], prompt: "" }],
    handoffs: [], files: [], checkpoints: [],
    messages: [{ ...author, id: uuid(2), text, source: "user", queued: false, cascade: false }],
    events: [{ ...author, kind: "user_message", message: text },
      { ...author, kind: "review_followup", message: uuid(2) },
      { at, kind: "messages_applied", message: "Queued instructions applied at the next execution boundary" }],
  };
}

it("shows the original author's issues and dispatch-time model without rendering the packet until requested", () => {
  const team = fixture();
  const { container } = render(<ProcessChat team={team} sessions={{}} profiles={[]} agentId="编辑" onSelectAgent={vi.fn()} />);
  expect(screen.getByText("复盘修订 · 2 项")).toBeTruthy();
  expect(screen.getByText("月报主笔")).toBeTruthy();
  expect(screen.getByText("original-model")).toBeTruthy();
  expect(screen.getByText("补充对研究员的答复")).toBeTruthy();
  expect(container.querySelector('[data-action-icon="review_followup"]')).toBeTruthy();
  expect(container.textContent).not.toContain("review_id");
  expect(container.textContent).not.toContain("本次实际执行指令");
  fireEvent.click(screen.getByText("核对上月收入"));
  expect(screen.getByText(packet.items[0].detail).closest("details")?.open).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "查看原始指令" }));
  expect(container.querySelector("pre")?.textContent).toBe(raw);
  fireEvent.click(screen.getByRole("button", { name: "收起原始指令" }));
  expect(container.textContent).not.toContain("batch_id");
  expect(conversationEntries(team, {}, "其他").some(entry => entry.fix)).toBe(false);
});

it("projects one trace and one timeline event, retaining an exact chat anchor and the receipt's author", () => {
  const team = fixture();
  const trace = projectWorkspaceTrace([team]);
  expect(trace.teamEvents.get(team.id)).toHaveLength(0);
  const nodes = trace.lanes[0].nodes;
  expect(nodes).toHaveLength(1);
  expect(nodes[0]).toMatchObject({ teamEventKind: "review_followup", agentId: "编辑",
    action: "review_followup", label: "复盘修订 · 2 项", anchorEventId: uuid(2) });
  expect(nodes[0].detail).toContain("核对上月收入");
  expect(nodes[0].detail).toContain(packet.items[1].detail);
  expect(nodes[0].detail).not.toContain("tunnel_id");
  const select = vi.fn();
  const { container } = render(<TeamTimeline team={team} sessions={{}} onSelectAgent={select} />);
  expect(screen.getByText("1 条记录")).toBeTruthy();
  expect(container.querySelectorAll('[data-action-icon="review_followup"]')).toHaveLength(1);
  expect(screen.getByText("核对上月收入")).toBeTruthy();
  expect(container.textContent).not.toContain("review_id");
  expect(container.textContent).not.toContain(uuid(2));
  fireEvent.click(screen.getByRole("button", { name: /月报主笔/ }));
  expect(select).toHaveBeenCalledWith("编辑");
});

it("preserves unrelated pastes and reads the last verified review after another task", () => {
  const team = fixture();
  team.events.unshift({ ...team.events[0] });
  team.messages!.unshift({ ...team.messages![0], id: uuid(3) });
  const other = { ...packet, agent_id: "analyst", session_id: "analysis",
    items: [{ ...packet.items[0], id: "3".repeat(64) }] };
  const add = (id: string, value: typeof other) => {
    const text = instruction(value);
    team.messages!.push({ ...team.messages![0], agent_id: value.agent_id, id, text });
    team.events.push({ at, agent_id: value.agent_id, kind: "user_message", message: text },
      { at, agent_id: value.agent_id, kind: "review_followup", message: id });
  };
  team.agents.push({ ...team.agents[0], name: "分析师", id: other.agent_id, session_id: other.session_id, subagent_id: "worker2" });
  add(uuid(4), other);
  expect(reviewFixDispatches(team).plans.size).toBe(2);
  expect(projectWorkspaceTrace([team]).lanes[0].nodes.filter(n => n.teamEventKind === "user_message")).toHaveLength(1);
  const latest = "b".repeat(64);
  add(uuid(5), { ...other, batch_id: uuid(6), review_id: latest, items: [{ ...other.items[0], id: "4".repeat(64) }] });
  team.events.push({ at, agent_id: other.agent_id, kind: "user_message", message: "开始其他任务" },
    { at, agent_id: other.agent_id, kind: "review_followup", message: uuid(7) });
  expect(latestFixReview(team)).toBe(latest);
  expect(reviewFixDispatches(team).plans.size).toBe(3);
});

it("leaves unverified instructions as ordinary messages and never links them to a review", () => {
  const changes: ((team: Team) => void)[] = [
    team => team.events.splice(1, 1),
    team => team.events.push({ ...team.events[1] }),
    team => team.events.push({ ...team.events[1], kind: "edition_revision" }),
    team => { team.events[1].agent_id = "other"; },
    team => { team.messages![0].source = undefined; },
    team => { team.messages![0].cascade = true; },
    team => { team.messages![0].queued = true; },
    team => { team.messages![0].at = "2026-12-24T13:00:02Z"; },
    team => team.messages!.push({ ...team.messages![0] }),
    team => team.agents.push({ ...team.agents[0], id: "other" }),
    team => team.agents.push({ ...team.agents[0], id: "other", session_id: "new" }),
    team => { team.agents[0].session_id = "another"; },
    team => { team.admin = { session_id: "writer", model_id: "admin", profile_id: "admin",
      phase: "delegated", response: "", family: "gpt" }; },
  ];
  const teams = changes.map(change => { const team = fixture(); change(team); return team; });
  for (const invalid of [{ review_id: "bad" }, { batch_id: "bad" }, { model: "" }, { profile_id: "" },
    { agent_id: "someone-else" }, { session_id: "wrong" }, { items: [] },
    { items: [packet.items[0], packet.items[0]] }, { items: [{ ...packet.items[0], kind: "other" }] }])
    teams.push(fixture(instruction({ ...packet, ...invalid })));
  teams.push(fixture("【按复盘清单修订】\n{"));
  for (const team of teams) {
    expect(latestFixReview(team)).toBeUndefined();
    expect(conversationEntries(team, {}).some(row => row.fix)).toBe(false);
    expect(conversationEntries(team, {}).some(row => row.user === team.messages![0].text)).toBe(true);
    expect(projectWorkspaceTrace([team]).lanes.flatMap(lane => lane.nodes)
      .some(node => node.teamEventKind === "review_followup")).toBe(false);
  }
});
