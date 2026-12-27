import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import type { Team, TeamAgent, TeamTunnel, TunnelMessage } from "../teamTypes";
import { MemoryDispatch } from "./MemoryDispatch";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const props = {
  token: "local", workspace: "/reports", teamId: "weekly", agentId: "editor",
  sessionId: "writer-session", turnId: "assist", model: "writer-v1", disabled: false, onSource: vi.fn(),
};
const at = "2026-12-19T10:00:00Z";
const editor: TeamAgent = { id: props.agentId, session_id: props.sessionId, name: "编辑", profile_id: "model",
  role: "editor", status: "completed", prompt: "", files: [], depends_on: [] };
const peer = { ...editor, id: "research", name: "调研", session_id: "research-session" };
const invite: TunnelMessage = { id: "invite", at, seq: 1, kind: "cowork_invite", expects_reply: true,
  from: peer.id, to: editor.id, session_id: peer.session_id, turn_id: "ask", text: "请核对年度数据。" };
const tunnel: TeamTunnel = { id: "review", topic: "核对数字", participants: [peer.id, editor.id],
  status: "closed", created_at: at, updated_at: at, messages: [invite] };
const request = { tunnel_id: tunnel.id, message_id: invite.id };
const writer = { agent_id: editor.id, session_id: props.sessionId, selected: false, turns: [props.turnId],
  actions: { [props.turnId]: { kind: "cowork" as const, links: [request] } } };
const sender = { agent_id: peer.id, session_id: peer.session_id, selected: true, turns: ["ask"] };
const plan = { id: "plan", admin_session: "admin", admin_turn: "dispatch", roles: [writer, sender] };
const team: Team = { id: props.teamId, name: "每周简报", goal: "核实数字", status: "completed", created_at: at,
  files: [], checkpoints: [], events: [], handoffs: [], agents: [editor, peer], tunnels: [tunnel], followups: [plan] };
const button = "查看当轮分工";
const source = "查看与调研的协作 · 核对数字";
const open = () => fireEvent.click(screen.getByRole("button", { name: button }));
const hasSource = () => screen.queryByRole("button", { name: /查看与.*的协作/ });

async function inspect(data: Team) {
  vi.mocked(rpc).mockResolvedValueOnce({ team: data });
  const view = render(<MemoryDispatch {...props} />);
  expect(rpc).not.toHaveBeenCalled();
  await act(async () => { open(); });
  expect(vi.mocked(rpc).mock.calls.map(([token, method, params]) => [token, method, params]))
    .toEqual([[props.token, "teams/inspect", { id: props.teamId, workspace: props.workspace }]]);
  return view;
}

const assigned: TeamAgent = { ...editor, model_choice: {
  mode: "auto", category: "writing", reason: "route_load", model: props.model, profile_id: editor.profile_id,
  route_load: { active_key: 2, active_model: 1, parallel_key: 0, parallel_model: 0 },
} };

it("shows the original selection on first-round writes without requiring a follow-up plan", async () => {
  const view = await inspect({ ...team, agents: [assigned, peer], followups: [] });
  fireEvent.click(screen.getByRole("button", { name: "选模依据" }));
  expect(screen.getByText("创建角色时指派 writer-v1")).toBeTruthy();
  expect(screen.getByText(/当时有 2 个进行中的请求，其中 1 个使用此模型/)).toBeTruthy();
  expect(hasSource()).toBeNull();
  view.rerender(<MemoryDispatch {...props} model="writer-v2" />);
  expect(screen.queryByText(/创建角色时指派/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each([
  ["the same model in another session", [{ ...assigned, session_id: "elsewhere" }]],
  ["a replaced profile", [{ ...assigned, profile_id: "new" }]],
  ["a later model", [{ ...assigned, model_choice: { ...assigned.model_choice!, model: "writer-v2" } }]],
  ["a duplicated role", [assigned, { ...assigned, session_id: "old" }]],
  ["another role using the same session", [assigned, { ...peer, session_id: props.sessionId }]],
] satisfies [string, TeamAgent[]][])("omits the selection for %s", async (_, agents) => {
  await inspect({ ...team, agents });
  expect(screen.queryByRole("button", { name: "选模依据" })).toBeNull();
});

it("opens the exact incoming invitation for the writing turn only on request", async () => {
  // The latest dispatch is unrelated. Look up the actual turn rather than the latest matching role.
  const later = { ...plan, id: "latest", admin_turn: "new-dispatch",
    roles: [{ ...writer, turns: ["assist-again"], selected: true, actions: {} }] };
  const view = await inspect({ ...team, followups: [plan, later] });
  expect(view.container.textContent).toContain("第 1 次续办");
  expect(view.container.textContent).toContain("临时协作");
  expect(view.container.textContent).toContain("计划外开工");
  expect(props.onSource).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: source }));
  expect(props.onSource).toHaveBeenCalledExactlyOnceWith({
    kind: "team", id: props.teamId, origin: {
      agent: editor.id, session: props.sessionId, tunnel: tunnel.id, message: invite.id,
      dispatch: { id: plan.id, turn: props.turnId },
    },
  });
  expect(rpc).toHaveBeenCalledTimes(1);
  view.rerender(<MemoryDispatch {...props} agentId={peer.id} sessionId={peer.session_id} turnId="ask" />);
  expect(view.container.textContent).not.toMatch(/临时协作|计划外开工/);
  expect(hasSource()).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each([
  ["a different team", { ...team, id: "other" }],
  ["a replaced session", { ...team, agents: [{ ...editor, session_id: "replacement" }, peer] }],
  ["an older role binding", { ...team, followups: [{ ...plan, roles: [{ ...writer, session_id: "former" }, sender] }] }],
  ["the same turn in two dispatches", { ...team, followups: [plan, { ...plan, id: "repeated", admin_turn: "again" }] }],
  ["an older team with no dispatches", { ...team, followups: undefined }],
] satisfies [string, Team][])("never links the write to %s", async (_, data) => {
  await inspect(data);
  expect(hasSource()).toBeNull();
  expect(props.onSource).not.toHaveBeenCalled();
});

it.each([
  ["a different message ID", { ...invite, id: invite.id + "-later" }],
  ["an earlier sender turn", { ...invite, turn_id: "ask-old" }],
  ["a replaced sender session", { ...invite, session_id: "other-session" }],
  ["a message in the reverse direction", { ...invite, from: editor.id, to: peer.id }],
  ["a notification", { ...invite, kind: "notice", expects_reply: false }],
] satisfies [string, TunnelMessage][])("does not redirect the dispatch to %s", async (_, message) => {
  await inspect({ ...team, tunnels: [{ ...tunnel, messages: [message] }] });
  expect(hasSource()).toBeNull();
  expect(props.onSource).not.toHaveBeenCalled();
});

it("ignores a delayed team from the previous project even when every source ID matches", async () => {
  let resolve!: (data: { team: Team }) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise(done => { resolve = done; }));
  const view = render(<MemoryDispatch {...props} />);
  open();
  expect(rpc).toHaveBeenCalledTimes(1);
  view.rerender(<MemoryDispatch {...props} workspace="/other" />);
  await act(async () => { resolve({ team }); });
  expect(view.container.textContent).not.toMatch(/临时协作|计划外开工/);
  expect(hasSource()).toBeNull();
  expect(props.onSource).not.toHaveBeenCalled();
});
