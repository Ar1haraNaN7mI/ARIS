import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { resolveDraftInvitation } from "./draftInvitation";
import type { Destination } from "./ProjectSidebar";
import { DraftInvitation } from "./settings/DraftInvitation";
import { MemoryNavigation, MemoryReading } from "./settings/MemoryNavigation";
import type { Team, TeamAgent } from "./teamTypes";
import { TeamWorkspace } from "./TeamWorkspace";
import { composerDraftKey, readDraft, saveDraft } from "./workspaceConversations";

const state = vi.hoisted(() => ({ data: {} as Record<string, unknown>, admin: vi.fn(), message: vi.fn() }));
vi.mock("./useTeams", () => ({ useTeams: () => state.data }));
vi.mock("./useHarness", () => ({ useHarness: () => ({ data: { token: "key", workspace: "/report" } }) }));
vi.mock("./useTeamActivity", () => ({ useTeamActivity: () => ({ sessions: {}, approvals: [], error: "" }) }));
vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => null }));
vi.mock("./WorkspaceTrajectory", () => ({ WorkspaceTrajectory: () => null }));
beforeAll(async () => { await import("./ProcessChat"); });
afterEach(() => { cleanup(); vi.resetAllMocks(); localStorage.clear(); });

const updated_at = "2026-09-07T09:17:00.001Z";
const target = { id: "note", proposal_id: "draft", version: 1, updated_at, author_id: "author", author_session_id: "author-session" };
const author = { kind: "agent", via: "team", agent_id: target.author_id, team_id: "team", session_id: target.author_session_id };
const submitted = { version: 1, updated_at, actor: author, title: "保密标题", content: "稿件正文" };
const workspace = "/report";
const versions = { workspace, current: { id: target.id }, proposals: [{ id: target.proposal_id, versions: [submitted] }] };
const role = (id: string, name: string, profile_id: string): TeamAgent => ({
  id, name, prompt: "", status: "completed", role: id, profile_id, session_id: id + "-session", subagent_id: "agent-" + id,
  files: [], depends_on: [],
});
const reviewer = role("reviewer", "复核", "peer");
const team: Team = { id: "team", name: "团队", status: "completed", files: [], goal: "调查", events: [], created_at: updated_at,
  checkpoints: [], handoffs: [], agents: [role("author", "作者", "default"), role("same", "核对", "default"),
    role("bad", "缺配置", "missing"), reviewer] };
const config = { configured: true, profiles: [{ id: "default", name: "默认", family: "gpt", model: "Model A" },
  { id: "peer", name: "复核模型", family: "gemini", model: "Model B" },
  { id: "missing", name: "未就绪", family: "gpt", model: "Model C" }],
  profile_status: { default: { state: "ready" }, peer: { state: "ready" }, missing: { state: "missing_key" } } };
const history = { conversations: [{ id: team.id, kind: "team" }] };
const open = vi.fn();
const props = { token: "key", workspace, team, target, disabled: false };
const button = (name: string) => screen.getByRole("button", { name });

beforeEach(() => {
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    switch (method) {
      case "teams/inspect": return { team };
      case "kei/config": return config;
      case "projects/history": return history;
      case "projectMemory/proposals": return versions;
      default: return { templates: [] };
    }
  });
  state.data = { teams: [team], team, config, select: vi.fn(), message: state.message, admin: state.admin,
    loading: false, error: "", busy: false };
});

async function invite() {
  const ui = render(<MemoryNavigation.Provider value={{ open, busy: false }}>
    <DraftInvitation {...props} />
  </MemoryNavigation.Provider>);
  expect(rpc).not.toHaveBeenCalled();
  fireEvent.click(button("邀请队友审阅"));
  const choice = await screen.findByLabelText("审阅角色") as HTMLSelectElement;
  expect(choice.value).toBe(reviewer.session_id);
  expect(choice.textContent).not.toContain("作者");
  expect(choice.options[choice.options.length - 1].disabled).toBe(true);
  expect(choice.selectedOptions[0].textContent).toContain("Model B");
  return ui;
}

it("prepares a draft for the selected reviewer only, retaining their unsent text and keeping the proposal private", async () => {
  const ui = await invite();
  fireEvent.change(screen.getByLabelText("审阅重点"), { target: { value: "请核对跨月口径。" } });
  fireEvent.click(button("前往会话起草"));
  await waitFor(() => expect(open).toHaveBeenCalledTimes(1));
  const destination: Destination = open.mock.calls[0][2];
  expect(destination.id).toBe(team.id);
  expect(JSON.stringify(destination)).not.toContain(submitted.content);
  expect(rpc).toHaveBeenCalledWith("key", "projectMemory/proposals", { id: "note", proposal_id: "draft" }, expect.any(AbortSignal));
  expect(rpc).toHaveBeenCalledWith("key", "teams/inspect", { id: "team", workspace }, expect.any(AbortSignal));
  ui.unmount();
  const key = composerDraftKey(workspace, team.id, reviewer.id);
  saveDraft(key, "已有草稿");
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={team.id} initialOrigin={destination.origin} />);
  const composer = await screen.findByLabelText("发送给 复核") as HTMLTextAreaElement;
  expect(composer.value).toContain("已有草稿\n\n请独立审阅");
  expect(composer.value).toContain("请核对跨月口径。");
  expect(composer.value).toContain('"id":"note","proposal_id":"draft","version":1');
  expect(composer.value).toContain("review_draft");
  expect(composer.value).not.toContain(submitted.title);
  expect(readDraft(key)).toEqual(composer.value);
  expect(readDraft(composerDraftKey(workspace, team.id, "author"))).toBe("");
  expect(state.admin).not.toHaveBeenCalled();
  expect(state.message).not.toHaveBeenCalled();
  expect(resolveDraftInvitation(team, destination.origin!, "/other")).toBeUndefined();
  expect(resolveDraftInvitation({ ...team, archived: true }, destination.origin!, workspace)).toBeUndefined();
  expect(resolveDraftInvitation({ ...team, agents: [...team.agents, reviewer] }, destination.origin!, workspace)).toBeUndefined();
  fireEvent.click(button("发送并继续执行"));
  expect(state.message).toHaveBeenCalledWith(team.id, composer.value, reviewer.id);
});

it.each(["changed draft", "archived", "replacement", "changed model"])("cancels before navigation on %s", async failure => {
  await invite();
  const mock = vi.mocked(rpc);
  mock.mockResolvedValueOnce(failure === "changed model" ? { profiles: [] } : config)
    .mockResolvedValueOnce(failure === "archived" ? { conversations: [{ ...history.conversations[0], archived: true }] } : history)
    .mockResolvedValueOnce(failure === "changed draft" ? { ...versions, proposals: [] } : versions)
    .mockResolvedValueOnce({ team: { ...team, agents: team.agents.map(a =>
      failure === "replacement" && a === reviewer ? { ...a, session_id: "new" } : a) } });
  fireEvent.click(button("前往会话起草"));
  await screen.findByRole("alert");
  expect(open).not.toHaveBeenCalled();
  expect(state.message).not.toHaveBeenCalled();
});

it("keeps invitations unavailable when agents cannot read project memory", () => {
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>
    <MemoryReading.Provider value={false}><DraftInvitation {...props} /></MemoryReading.Provider>
  </MemoryNavigation.Provider>);
  expect(screen.queryByText("邀请队友审阅")).toBeNull();
  expect(rpc).not.toHaveBeenCalled();
});
