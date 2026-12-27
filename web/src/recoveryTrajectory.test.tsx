import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Team } from "./teamTypes";
import type { SessionEvent } from "./types";
import type { RecoveryBinding } from "./recoveryTrace";
import { TeamTimeline, flowEventLabel } from "./TeamConversation";
import { WorkspaceTrajectory } from "./WorkspaceTrajectory";

vi.mock("./vendor/lancer-light-ui/src/index", () => ({
  createLightLayer: () => ({ activeCount: 0, destroy: vi.fn() }),
}));
// Assert the exact binding passed to the billing panel, including after
// switching tasks. Opening a disclosure here should never need a server.
vi.mock("./RecoveryDetails", () => ({
  RecoveryDetails: ({ team, run, lane, workspace, token }: RecoveryBinding & { team: Team; workspace?: string; token?: string }) => {
    expect(team.recoveries).toContain(run);
    expect(run.lanes).toContain(lane);
    expect(workspace).toBe("/project");
    expect(token).toBe("local");
    return <output>{team.name} · {lane.name} · {lane.turns.length} 轮</output>;
  },
}));

beforeEach(() => { vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} }); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const at = (second: number) => new Date(Date.UTC(2026, 11, 20, 1, 0, second)).toISOString();
function fixture(id: string, name: string, done = false): Team {
  const state = done ? "completed" : "running";
  const worker = { id:"editor", session_id:id + "-session", name:"编辑", role:"writer", profile_id:"draft" };
  return {
    id, name, created_at:at(0), status:state, goal:"整理资料", agents:[{...worker, depends_on:[], files:[], prompt:"", status:state}],
    files:[], handoffs:[], checkpoints:[],
    events:[
      { at:at(1), agent_id:"editor", kind:"agent_finished", message:"编辑: failed" },
      { at:at(2), agent_id:"editor", kind:"recovery_started", message:"opaque-run-id" },
    ],
    recoveries:[{id:"opaque-run-id", started_at:at(2), status:state, retained:[],
      lanes:[{agent_id:"editor", session_id:worker.session_id, name:"编辑", from_profile:"draft", to_profile:"draft",
        status:state, previous_status:"failed", started_at:at(4), ended_at:done ? at(9) : null, turns:done ? ["one","two"] : ["one"]}]}],
  };
}

it("jumps to the exact recovered turn and back, then to the peer from the same run", () => {
  const owner = fixture("one","报告",true);
  owner.agents.push({...owner.agents[0],id:"peer",session_id:"peer-session",name:"复核"});
  owner.events.push({...owner.events[1],agent_id:"peer"});
  const run = owner.recoveries![0];
  run.lanes.push({...run.lanes[0],agent_id:"peer",session_id:"peer-session",name:"复核"});
  const events = ["previous","two","later"].map((turn_id,i):SessionEvent=>({
    at:at(5+i),id:turn_id,type:"model_receipt",turn_id,
    receipt:{stage:"worker",assigned_model:"draft",status:"success",route:"primary",elapsed_ms:130,
      call_id:"id-"+i,attempt:1,usage:{model:"draft",protocol:"responses",requested_model:"draft",reported_model:"draft"}}
  }));
  const select = vi.fn();
  render(<WorkspaceTrajectory teams={[owner]} activeTeamId="one" selectedAgentId="editor" token="local" workspace="/project"
    sessions={{editor:{session:{name:null,id:"one-session",events},task_id:null,state:null}}} onSelectAgent={select} />);
  fireEvent.click(screen.getByRole("button",{name:"编辑 · 泳道续办 · 原档案重试 · 已完成"}));
  const nav = () => within(screen.getByRole("navigation",{name:"本次续办关联记录"}));
  expect(nav().getAllByRole("button")).toHaveLength(2);
  fireEvent.click(nav().getByRole("button",{name:"第 2 轮回执 · 1 次请求"}));
  expect(screen.getByLabelText("节点详情").getAttribute("data-kind")).toBe("receipt");
  fireEvent.click(nav().getByText("返回本轮续办详情"));
  expect(screen.getByLabelText("节点详情").getAttribute("data-kind")).toBe("recovery");
  fireEvent.click(nav().getByText("同批 · 复核 · 已完成"));
  expect(select).toHaveBeenLastCalledWith("one","peer");
});

it("keeps the original lane while updating its status, and clears details when the session changes", () => {
  const select = vi.fn();
  const other = fixture("other","另一项任务");
  const draw = (owner: Team) => <WorkspaceTrajectory teams={[other,owner]} activeTeamId={owner.id} selectedAgentId="editor"
    token="local" workspace="/project" onSelectAgent={select} />;
  const result = render(draw(fixture("one","报告")));
  const marker = screen.getByRole("button", {name:"编辑 · 泳道续办 · 原档案重试 · 执行中"});
  expect(marker.querySelector("svg.wt-recovery")).toBeTruthy();
  expect(result.container.querySelectorAll('.wt-legend .wt-recovery')).toHaveLength(1);
  expect(result.container.querySelectorAll('[data-edge-kind="recovery"]')).toHaveLength(1);
  fireEvent.mouseEnter(marker);
  expect(screen.getByRole("tooltip").textContent).not.toContain("opaque-run-id");
  fireEvent.click(marker);
  expect(select).toHaveBeenCalledWith("one","editor");
  expect(within(screen.getByLabelText("节点详情")).getByText("报告 · 编辑 · 1 轮")).toBeTruthy();
  const updated = fixture("one","报告",true);
  result.rerender(draw(updated));
  expect(screen.getByRole("button",{name:"编辑 · 泳道续办 · 原档案重试 · 已完成"})).toBe(marker);
  expect(marker.textContent).toContain("已完成 · 5 s");
  expect(screen.getByText("报告 · 编辑 · 2 轮")).toBeTruthy();
  result.rerender(draw({...updated, agents:[{...updated.agents[0],session_id:"replacement"}]}));
  expect(screen.queryByLabelText("节点详情")).toBeNull();
  expect(result.container.querySelector(".wt-node[data-trace-kind=recovery]")).toBeNull();
  expect(result.container.querySelector(".wt-legend .wt-recovery")).toBeNull();
});

it("opens a verified record only on demand from the full timeline and drops it on task switch", async () => {
  const current = fixture("one","报告");
  const draw = (team: Team) => <TeamTimeline team={team} onSelectAgent={vi.fn()} sessions={{}} token="local" workspace="/project" />;
  const result = render(draw(current));
  expect(flowEventLabel(current.events[1])).toBe("泳道续办");
  expect(result.container.textContent).not.toContain("opaque-run-id");
  expect(result.container.querySelectorAll(".aw-timeline-icon .wt-recovery")).toHaveLength(1);
  expect(screen.queryByRole("status")).toBeNull();
  fireEvent.click(screen.getByText("查看续办详情"));
  expect(await screen.findByText("报告 · 编辑 · 1 轮")).toBeTruthy();
  result.rerender(draw(fixture("other","另一项任务")));
  expect(screen.queryByRole("status")).toBeNull();
  result.rerender(draw({...current, recoveries:[]}));
  expect(screen.queryByText("查看续办详情")).toBeNull();
  expect(screen.getByText("泳道续办 · 原记录或会话无法核对")).toBeTruthy();
});
