import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { TeamWorkspace, templateDraft } from "./TeamWorkspace";
import { rpc } from "./api";
import { composerDraftKey, lastConversation, readDraft, saveDraft } from "./workspaceConversations";
import type { Team, TeamAgent, TeamTunnel } from "./teamTypes";

const mocks = vi.hoisted(() => ({ state: {} as Record<string, unknown>, harness: vi.fn(), admin: vi.fn(), message: vi.fn(), run: vi.fn(), create: vi.fn(), select: vi.fn() }));
vi.mock("./useTeams", () => ({ useTeams: () => mocks.state }));
vi.mock("./useHarness", () => ({ useHarness: mocks.harness }));
vi.mock("./useTeamActivity", () => ({ useTeamActivity: () => ({ sessions: mocks.state.sessions ?? {}, approvals: [], error: "" }) }));
vi.mock("./api", () => ({ rpc: vi.fn().mockResolvedValue({ templates: [] }) }));
vi.mock("./SettingsCenter", () => ({ SettingsCenter: () => null }));
vi.mock("./WorkspaceTrajectory", () => ({ WorkspaceTrajectory: () => null }));
// Keep cold Markdown module transformation outside the DOM assertion clock.
// Render the real lazy transcript in every test, including source navigation.
beforeAll(async () => { await import("./ProcessChat"); });
const worker: TeamAgent = { id: "research", name: "Research", profile_id: "astra", role: "research", prompt: "", files: [], depends_on: [], status: "completed", session_id: "worker-session" };
const base: Team = { id: "t", name: "Question", goal: "Original", created_at: "2026-11-19T00:00:00Z", status: "completed", agents: [worker], files: [], handoffs: [], events: [], checkpoints: [] };
beforeEach(() => {
  localStorage.clear();
  vi.mocked(rpc).mockResolvedValue({ templates: [] });
  mocks.harness.mockReturnValue({ data: { token: "test", workspace: "/workspace" } });
  mocks.admin.mockResolvedValue(base); mocks.message.mockResolvedValue(base);
  mocks.state = { teams: [base], team: base, config: { configured: true, profiles: [{ id: "astra", name: "Astra", model: "actual-astra", family: "gpt" }] }, select: mocks.select,
    admin: mocks.admin, message: mocks.message, run: mocks.run, create: mocks.create, loading: false, busy: false, error: "" };
});
it("restores the selected worker and its unsent message in the same project", async () => {
  const first = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(first.container.querySelector(".lp-session-row")!);
  fireEvent.change(screen.getByLabelText("发送给 Research"), { target: { value: "Check table 5 again" } });
  first.unmount();
  render(<TeamWorkspace onChat={vi.fn()} />);
  const composer = await screen.findByLabelText("发送给 Research");
  expect((composer as HTMLTextAreaElement).value).toBe("Check table 5 again");
  fireEvent.click(screen.getByRole("button", { name: "新建会话" }));
  expect((screen.getByLabelText("新消息") as HTMLTextAreaElement).value).toBe("");
});
afterEach(() => { cleanup(); vi.clearAllMocks(); });
it.each([true, false])("connects a rechecked batch to the verified downstream preview, matching=%s", async matching => {
  const editor: TeamAgent = { ...worker, id: "editor", name: "Editor", delivery: "final", session_id: "editor-session",
    depends_on: [worker.id], files: ["简报.md"] };
  const active = { ...base, agents: [worker, editor] };
  const refreshAffected = vi.fn();
  mocks.state = { ...mocks.state, team: active, teams: [active], refreshAffected };
  const receipt = { agent_id: worker.id, item_id: "i", review_id: "original", request_id: "r", batch_id: "b", turn_id: "draft" };
  const review = { id: "new", status: "completed", fix_rechecks: [{ ...receipt, state: "resolved" }] };
  const lane = { agent_id: editor.id, session_id: editor.session_id, name: editor.name, final_assembly: true };
  const revision = "1".repeat(64);
  vi.mocked(rpc).mockImplementation(async (_token, method, params) => {
    if (method === "reviewer/get") return { review, history: [review, { id: "original", status: "completed" }] };
    if (method === "teams/reviewFixes") return { ...params, blocked: null, preview_id: null,
      items: [{ ...receipt, id:"i", kind:"figure", agent_name: worker.name, session_id:worker.session_id, profile_id:"astra",
        model:"actual-astra", title:"核对订单", detail:"复查各项", status:"delivered", reason:null }],
      followups: { revision, additional:0, lanes:[lane] } };
    if (method === "teams/impact") return { impact: { workspace: "/workspace", team_id: active.id,
      revision: matching ? revision : "changed", waves: [[editor.id]], lanes: [
        { agent_id:worker.id, session_id:worker.session_id, status:"current", depends_on:[], files:[], reasons:[] },
        { ...lane, status:"affected", depends_on:[worker.id], files:editor.files, reasons:[{kind:"source_updated", source_id:worker.id}] },
      ] } };
    return { templates: [] };
  });
  const view = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(view.container.querySelector(".lp-session-row")!);
  fireEvent.click(await screen.findByText("工作流复盘"));
  expect(screen.getByText(/修订复查通过 1\/1/)).toBeTruthy();
  fireEvent.click(screen.getByText("查看第 1 次复盘的修订清单"));
  fireEvent.click(await screen.findByText("查看更新计划"));
  if (matching) {
    await screen.findByRole("button", { name: "只更新受影响角色" });
    expect(screen.getByText("本次复核").closest("li")?.textContent).toContain("Editor");
  } else {
    await screen.findByText(/团队交付版本已变化/);
    expect(screen.queryByRole("dialog", { name: "交付与回滚" })).toBeNull();
  }
  expect(refreshAffected).not.toHaveBeenCalled();
  expect(mocks.admin).not.toHaveBeenCalled();
});
it("continues an exact final document in the team draft without submitting or copying its body", async () => {
  await import("./TeamDelivery");
  const writer: TeamAgent = { ...worker, id: "author", name: "主笔", delivery: "final", session_id: "author-session",
    run_id: "published", depends_on: [worker.id], files: ["发布/简讯.md"] };
  const current: Team = { ...base, agents: [worker, writer] };
  mocks.state = { ...mocks.state, team: current, teams: [current] };
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "teams/impact") return { impact: {
      workspace: "/workspace", team_id: current.id, revision: "verified", waves: [],
      lanes: current.agents.map(a => ({agent_id:a.id,session_id:a.session_id,run_id:a.run_id,
        status:"current",files:a.files,depends_on:a.depends_on,reasons:[]})),
    } };
    if (method === "teams/deliverable") return { delivery: {
      agent_id:writer.id, session_id:writer.session_id, run_id:writer.run_id, status:"completed", stale:false, text:"",
      artifacts:[{path:writer.files[0], text:"终稿正文",sha256:"final",size_bytes:12}],
      sources:[{agent_id:worker.id,artifacts:[{path:"资料.md",text:"研究原文",sha256:"notes",size_bytes:12}]}], tunnel_ids:[],
    } };
    return { templates: [] };
  });
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={current.id} />);
  const composer = () => screen.findByLabelText("发送给整个团队") as Promise<HTMLTextAreaElement>;
  fireEvent.change(await composer(), { target: { value:"把第一段缩短。" } });
  fireEvent.click(screen.getByRole("button",{name:/查看最终交付/}));
  await screen.findByRole("button",{name:"继续改稿"});
  fireEvent.click(screen.getByRole("button",{name:"资料.md"}));
  expect(screen.queryByRole("button",{name:"继续改稿"})).toBeNull();
  fireEvent.click(screen.getByRole("button",{name:"简讯.md"}));
  fireEvent.click(screen.getByRole("button",{name:"继续改稿"}));
  const draft = await composer();
  expect(draft.value).toContain("把第一段缩短。");
  expect(draft.value).toContain("发布/简讯.md");
  expect(draft.value).not.toMatch(/终稿正文|研究原文/);
  expect(document.activeElement).toBe(draft);
  expect(mocks.admin).not.toHaveBeenCalled();
  expect(mocks.message).not.toHaveBeenCalled();
  const expected = draft.value.trim();
  fireEvent.click(screen.getByRole("button",{name:"发送并继续执行"}));
  await waitFor(() => expect(mocks.admin).toHaveBeenCalledWith(expected,current.id,undefined));
  expect(mocks.message).not.toHaveBeenCalled();
});
it("shows the creation-time model choice in its role conversation until that role is rebound", async () => {
  const agent: TeamAgent = { ...worker, model_choice: {
    profile_id: worker.profile_id, model: "assigned-model", mode: "admin", category: "research",
    suggested_model: "local-pick", history: { turns: 3, completed: 2, verified: 1, median_ms: 200 },
    reference_usd: .012,
  } };
  const active = { ...base, agents: [agent] };
  mocks.state = { ...mocks.state, team: active, teams: [active] };
  const view = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(view.container.querySelector(".lp-session-row")!);
  const disclosure = await screen.findByRole("button", { name: "选模依据" });
  expect(disclosure.textContent).toContain("Admin 指定 · 调研");
  expect(screen.queryByText(/创建角色时指派/)).toBeNull();
  fireEvent.click(disclosure);
  expect(screen.getByText("创建角色时指派 assigned-model")).toBeTruthy();
  expect(screen.getByText("当时本地推荐 local-pick")).toBeTruthy();
  expect(screen.getByText("同类任务完成 2/3 轮")).toBeTruthy();
  expect(screen.getByText("参考价 $0.012")).toBeTruthy();
  expect(screen.getByText(/实际请求见模型回执/)).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.some(call => call[1].startsWith("kei/routing"))).toBe(false);
  const rebound = { ...base, agents: [{ ...agent, profile_id: "other" }] };
  mocks.state = { ...mocks.state, team: rebound, teams: [rebound] };
  view.rerender(<TeamWorkspace onChat={vi.fn()} />);
  expect(screen.queryByText("选模依据")).toBeNull();
  expect(screen.queryByText(/assigned-model/)).toBeNull();
});
it("opens only a preview when following a memory change to a team without a final owner", async () => {
  const dependencies = { workspace: "/workspace", roles: [{ agent_id: worker.id, session_id: worker.session_id! }] };
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "teams/impact") return { impact: {
      workspace: "/workspace", team_id: base.id, revision: "check", waves: [[worker.id]],
      lanes: [{ ...dependencies.roles[0], status: "affected", files: ["Q3.md"], depends_on: [], reasons: [] }],
    } };
    return { templates: [] };
  });
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id} initialOrigin={{ dependencies }} />);
  await screen.findByRole("button", { name: "只更新受影响角色" });
  expect(screen.getByRole("dialog", { name: "交付与回滚" })).toBeTruthy();
  expect(screen.getByText(/Q3.md/)).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.filter(call => call[1] === "teams/impact")).toHaveLength(1);
  expect(mocks.run).not.toHaveBeenCalled();
  expect(mocks.admin).not.toHaveBeenCalled();
});
it("rejects an inbox plan that changed during navigation, without pinning a later manual preview", async () => {
  const dependencies = { workspace: "/workspace", revision: "inbox", roles: [{ agent_id: worker.id, session_id: worker.session_id! }] };
  vi.mocked(rpc).mockImplementation(async (_token, method) => method !== "teams/impact" ? { templates: [] } : { impact: {
    workspace: dependencies.workspace, team_id: base.id, revision: "newer", waves: [[worker.id]],
    lanes: [{ ...dependencies.roles[0], status: "affected", files: [], depends_on: [], reasons: [] }],
  } });
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id} initialOrigin={{ dependencies }} />);
  await screen.findByText(/团队交付版本已变化/);
  expect(screen.queryByRole("button", { name: "只更新受影响角色" })).toBeNull();
  expect(vi.mocked(rpc).mock.calls.filter(call => call[1] === "teams/impact")).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "交付与回滚" }));
  await screen.findByRole("button", { name: "只更新受影响角色" });
  expect(mocks.run).not.toHaveBeenCalled();
});
it.each([["/workspace", "reused"], ["/other", worker.session_id!]])(
  "rejects moved memory delivery targets from %s with session %s", async (workspace, session_id) => {
    const dependencies = { workspace, roles: [{ agent_id: worker.id, session_id }] };
    render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id} initialOrigin={{ dependencies }} />);
    await screen.findByText(/交付对应的角色会话已变化/);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(mocks.select).not.toHaveBeenCalled();
    expect(vi.mocked(rpc).mock.calls.some(call => call[1] === "teams/impact")).toBe(false);
  });
it("opens delivery dependencies from the file drawer without a final role and navigates back to the owner", async () => {
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "teams/impact") return { impact: {
      workspace: "/workspace", team_id: base.id, revision: "preview", blocked: "先核对来源文件。", waves: [],
      lanes: [{ agent_id: worker.id, session_id: worker.session_id, status: "affected", files: ["notes.md"],
        depends_on: [], reasons: [{ kind: "file_missing", path: "notes.md" }] }],
    } };
    return { templates: [] };
  });
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id} />);
  await screen.findByRole("button", { name: "交付与回滚" });
  expect(screen.queryByRole("button", { name: "最终交付" })).toBeNull();
  expect(vi.mocked(rpc).mock.calls.some(call => call[1] === "teams/impact")).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "交付与回滚" }));
  await screen.findByText("先核对来源文件。");
  expect(screen.getByText(/找不到文件/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "只更新受影响角色" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "打开Research的对话" }));
  await screen.findByLabelText("发送给 Research");
  expect(screen.queryByRole("dialog")).toBeNull();
});
it("only falls back for built-in family preferences and keeps custom bindings intact", () => {
  const usable = [{ id: "other", name: "Other", family: "gpt" as const, model: "alternative" }];
  const template = { id: "saved", name: "核查", goal: "核查", description: "", category: "调研", files: [], agents: [worker] };
  expect(templateDraft({ ...template, builtin: false }, "用户目标", usable).agents[0].profile_id).toBe("astra");
  expect(templateDraft({ ...template, builtin: true }, "用户目标", usable).agents[0].profile_id).toBe("other");
});
it.each([true, false])("applies a top-bar KEI selection only to a built-in template (builtin=%s)", async builtin => {
  const template = { id: "sample", name: "检查模板", goal: "核查", builtin, description: "", category: "调研",
    files: [], agents: [worker] };
  vi.mocked(rpc).mockResolvedValue({ templates: [template] });
  mocks.state = { ...mocks.state, config: { configured: true, profiles: [
    { id: "astra", name: "Astra", family: "gpt", model: "gpt-test" },
    { id: "gemini", name: "Gemini", family: "gemini", model: "" },
  ], profile_status: {
    astra: { state: "ready", key_source: "profile", model: "gpt-test" },
    gemini: { state: "ready", key_source: "profile", model: "gemini-from-kei" },
  } } };
  mocks.create.mockResolvedValueOnce(undefined);
  render(<TeamWorkspace onChat={vi.fn()} />);
  await screen.findByRole("option", { name: "检查模板" });
  fireEvent.change(screen.getByLabelText("当前模型"), { target: { value: "gemini" } });
  fireEvent.change(screen.getByLabelText("选择工作流模板"), { target: { value: template.id } });
  expect(!!screen.queryByText(/自建模板沿用各角色/)).toBe(!builtin);
  const composer = screen.getByLabelText("新消息");
  fireEvent.change(composer, { target: { value: "核查数据" } });
  fireEvent.keyDown(composer, { key: "Enter", code: "Enter" });
  await waitFor(() => expect(mocks.create).toHaveBeenCalledOnce());
  expect(mocks.create.mock.calls[0][0].agents[0].profile_id).toBe(builtin ? "gemini" : "astra");
  fireEvent.click(screen.getByText("自定义"));
  const assigned = await screen.findByLabelText<HTMLSelectElement>("负责模型");
  expect(assigned.value).toBe(builtin ? "gemini" : "astra");
});

it("uses a ready default when the chosen KEI profile is offline, respecting a vision requirement", () => {
  const usable = [
    { id: "other", name: "Other", family: "gpt" as const, model: "alternative" },
    { id: "astra", name: "Astra", family: "gpt" as const, model: "astra", vision: true },
  ];
  const template = { id: "sample", name: "检查", goal: "核查", builtin: true, description: "", category: "调研",
    files: [], agents: [worker, { ...worker, id: "scan", requires_vision: true }] };
  const plan = (selection: string) => templateDraft(template, "核查", usable, selection).agents.map(a => a.profile_id);
  expect(plan("unavailable")).toEqual(["astra", "astra"]);
  expect(plan("other")).toEqual(["other", "astra"]);
});
it("holds an unsent follow-up when the lane loses its private credential", async () => {
  const config = {
    configured: true, profiles: [
      { id: "astra", name: "Astra", family: "gpt", model: "actual-astra" },
      { id: "other", name: "Other", family: "gpt", model: "another" },
    ], profile_status: {
      astra: { state: "missing_key", key_source: "profile" },
      other: { state: "ready", key_source: "gateway" },
    },
  };
  mocks.state = { ...mocks.state, config };
  const view = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(view.container.querySelector(".lp-session-row")!);
  const input = screen.getByLabelText("发送给 Research") as HTMLTextAreaElement;
  fireEvent.change(input, { target: { value: "沿用原账号" } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect((await screen.findByRole("alert")).textContent).toContain("Astra · 缺少独立 Key");
  expect(input.value).toBe("沿用原账号");
  expect(mocks.message).not.toHaveBeenCalled();
  expect((screen.getByLabelText("当前模型") as HTMLSelectElement).value).toBe("astra");
  mocks.state = { ...mocks.state, config: { ...config, profile_status: {
    ...config.profile_status, astra: { state: "ready", key_source: "profile" },
  } } };
  view.rerender(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.keyDown(input, { key:"Enter" });
  await waitFor(() => expect(mocks.message).toHaveBeenCalledWith("t", "沿用原账号", "research"));
});
it("uses local profile readiness for direct choices and offers repair before running a custom template", async () => {
  const template = { id: "saved", name: "核查模板", goal: "核查", builtin:false, description: "", category: "调研", files: [], agents: [worker] };
  vi.mocked(rpc).mockResolvedValue({ templates: [template] });
  mocks.state = { ...mocks.state, config: { configured: false, profiles: [
    { id: "astra", name: "Astra", family: "gpt", model: "old-model" },
    { id: "ready", name: "Research Ready", family: "grok", model: "" },
  ], profile_status: {
    astra: { state:"missing_key", key_source:"profile" },
    ready: { state:"ready", key_source:"profile", model:"resolved-from-env" },
  } } };
  const view = render(<TeamWorkspace onChat={vi.fn()} />);
  expect(view.container.querySelector(".aw-connection.ready")).toBeTruthy();
  const picker = screen.getByLabelText("当前模型") as HTMLSelectElement;
  expect(Array.from(picker.options, p => p.value)).toEqual(["", "ready"]);
  expect(picker.options[1].textContent).toContain("resolved-from-env");
  await screen.findByRole("option", { name: "核查模板" });
  fireEvent.change(screen.getByLabelText("选择工作流模板"), { target: { value: "saved" } });
  const composer = screen.getByLabelText("新消息");
  fireEvent.change(composer, { target: { value: "请先核查本次发布材料" } });
  fireEvent.keyDown(composer, { key: "Enter", code: "Enter" });
  const assigned = await screen.findByLabelText("负责模型") as HTMLSelectElement;
  expect(assigned.value).toBe("astra");
  expect((screen.getByLabelText("团队目标") as HTMLTextAreaElement).value).toBe("请先核查本次发布材料");
  expect(mocks.create).not.toHaveBeenCalled();
  expect(mocks.admin).not.toHaveBeenCalled();
});
function withDecision() {
  const at = base.created_at;
  const thread: TeamTunnel = {
    id: "discussion", topic: "方案评审", created_at: at, updated_at: at, status: "closed",
    participants: ["research", "review"],
    messages: [
      { id: "proposed", seq: 1, kind: "proposal", from: "research", to: "review", text: "保留原始数据", at },
      { id: "agreed", seq: 2, kind: "accept", from: "review", to: "research", text: "核对完成", proposal_id: "proposed", at },
    ],
    decision: { proposal_id: "proposed", accepted_by: ["research", "review"], text: "保留原始数据", at },
  };
  const team: Team = { ...base, agents: [worker, { ...worker, id: "review", name: "Review", session_id: "s2" }],
    tunnels: [thread, { ...thread, id: "discussion-2", topic: "另一次评审", decision: null, messages: [] }] };
  mocks.state = { ...mocks.state, team, teams: [team] };
}
it("shows the saved proposal, not the last channel or its acceptance, and clears focus on normal navigation", async () => {
  withDecision();
  const view = render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id}
    initialOrigin={{ tunnel: "discussion", message: "proposed", related: "agreed", evidence: "decision" }} />);
  const chooser = await screen.findByLabelText("切换协商通道");
  const highlighted = () => view.container.querySelectorAll('article[data-highlighted="true"]');
  expect((chooser as HTMLSelectElement).value).toBe("discussion");
  expect(highlighted()).toHaveLength(1);
  expect(highlighted()[0].getAttribute("data-message-id")).toBe("proposed");
  fireEvent.change(chooser, { target: { value: "discussion-2" } });
  expect(highlighted()).toHaveLength(0);
  fireEvent.change(screen.getByLabelText("切换协商通道"), { target: { value: "discussion" } });
  expect(highlighted()).toHaveLength(0);
  fireEvent.click(screen.getByRole("button", { name: "对话" }));
  expect(screen.queryByLabelText("协商全文")).toBeNull();
});
it("checks the current team again after navigating and never opens a partial message ID", async () => {
  withDecision();
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id}
    initialOrigin={{ tunnel: "discussion", message: "propo", related: "agreed", evidence: "decision" }} />);
  expect(await screen.findByText(/协作原文已移除或发生变化/)).toBeTruthy();
  expect(screen.queryByLabelText("协商全文")).toBeNull();
  expect(lastConversation("/workspace")?.team).toBe(base.id);
});
it("follows a memory source to the original session, never a reused worker ID", async () => {
  const view = render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id}
    initialOrigin={{ session: worker.session_id!, agent: worker.id }} />);
  const composer = await screen.findByLabelText("发送给 Research");
  fireEvent.change(composer, { target: { value: "draft" } });
  view.unmount();
  const missing = render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id}
    initialOrigin={{ session: "old-worker-session", agent: worker.id }} />);
  await waitFor(() => expect(lastConversation("/workspace")).toEqual({ team: base.id, agent: "overview" }));
  expect(screen.queryByLabelText("发送给 Research")).toBeNull();
  missing.unmount();
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id}
    initialOrigin={{ session: worker.session_id!, agent: worker.id }} />);
  expect((await screen.findByLabelText("发送给 Research") as HTMLTextAreaElement).value).toBe("draft");
});
it("adds the requested edits to the actual publishing role, never a reused run or the whole team", async () => {
  const author = { ...worker, run_id: "publish" };
  const team = { ...base, agents: [author] };
  mocks.state = { ...mocks.state, team, teams: [team] };
  const key = composerDraftKey("/workspace", team.id, worker.id);
  saveDraft(key, "保留这句");
  const origin = { session: worker.session_id!, agent: worker.id, resultAuthor: {
    workspace: "/workspace", team: team.id, turn: "published", run: "publish", prior: "old", focus: "请检查附表",
  } };
  const view = render(<TeamWorkspace onChat={vi.fn()} initialTeam={team.id} initialOrigin={origin} />);
  const draft = await screen.findByLabelText("发送给 Research") as HTMLTextAreaElement;
  expect(draft.value).toMatch(/^保留这句\n\n.*published/);
  expect(draft.value).toContain("请检查附表");
  expect(draft.value).toContain("轮次 old");
  expect(readDraft(composerDraftKey("/workspace", team.id))).toBe("");
  expect(mocks.message).not.toHaveBeenCalled();
  view.unmount();
  saveDraft(key, "保留这句");
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={team.id} initialOrigin={{
    ...origin, resultAuthor: { ...origin.resultAuthor, run: "outdated" },
  }} />);
  expect(await screen.findByText(/交付或角色会话已变化/)).toBeTruthy();
  expect(readDraft(key)).toBe("保留这句");
  expect(mocks.admin).not.toHaveBeenCalled();
});
it.each([false, true])("opens a verified reader tool result and prepares one draft without sending (Admin=%s)", async admin => {
  const team: Team = { ...base, admin: {
    session_id: "controller", profile_id: "astra", model_id: "actual-astra", family: "gpt", phase: "delegated", response: "Done",
  } };
  const actor = admin ? "__aris_admin_conversation__" : worker.id;
  const session = admin ? team.admin!.session_id : worker.session_id!;
  const at = "2026-12-08T00:00:00Z", name = "project_results", call_id = "read";
  const content = JSON.stringify({ action: "read", result: { result_id: "original", team_id: "origin", team_name: "月报",
    agent_id: "writer", agent_name: "编辑", session_id: "author", turn_id: "origin-turn", saved_at: at, files: [] },
    files: [], references: [], text: "原始正文不得带进指令" });
  const snapshot = { session: { id: session, cwd: "/workspace", events: [
    { type: "turn_start", id: "read-turn", at },
    { type: "tool_call", id: "query", name, call_id, at, arguments: { action: "read", result_id: "original" } },
    { type: "tool_result", id: "receipt", name, call_id, at, ok: true, content },
    { type: "turn_end", id: "read-turn", at },
  ] }, task_id: null, state: "completed" };
  mocks.state = { ...mocks.state, team, teams: [team], sessions: { [actor]: snapshot } };
  const key = composerDraftKey("/workspace", team.id, admin ? undefined : actor);
  saveDraft(key, "保留草稿");
  const view = render(<TeamWorkspace onChat={vi.fn()} initialTeam={team.id}
    initialOrigin={{ session, agent: admin ? undefined : actor, resultRead: {
      workspace: "/workspace", kind: "team", id: team.id, turn: "read-turn", at,
      resultId: "original", currentId: "updated", prepare: true,
    } }} />);
  expect(await screen.findByText("项目成果读取回执")).toBeTruthy();
  expect(view.container.querySelector("[data-memory-answer] details[open]")).toBeTruthy();
  const composer = screen.getByLabelText(admin ? "发送给 ARIS" : "发送给 Research") as HTMLTextAreaElement;
  expect(composer.value).toMatch(/^保留草稿\n\n/);
  expect(composer.value.match(/"result_id":"updated"/g)).toHaveLength(1);
  expect(composer.value).not.toContain("原始正文");
  fireEvent.change(composer, { target: { value: "手工调整" } });
  expect(readDraft(key)).toBe("手工调整");
  expect(mocks.message).not.toHaveBeenCalled();
  expect(mocks.admin).not.toHaveBeenCalled();
});
it("restores the main conversation when its controller is stored separately from workers", async () => {
  const team: Team = { ...base, admin: {
    session_id: "admin-session", profile_id: "astra", model_id: "actual-astra", family: "gpt", phase: "delegated", response: "Review assigned",
  } };
  mocks.state = { ...mocks.state, team, teams: [team] };
  const first = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(first.container.querySelector(".lp-session-row")!);
  first.unmount();
  const second = render(<TeamWorkspace onChat={vi.fn()} />);
  await waitFor(() => expect(second.container.querySelector(".lp-session-row.selected")?.textContent).toContain("主会话"));
});
it("loads the whole team's review after completion while keeping the role conversation available", async () => {
  const review = { id: "r", status: "completed", summary: "已复核任务的派工与交付。", findings: [], changes: [] };
  vi.mocked(rpc).mockImplementation(async (_token, method) => method === "reviewer/get" ? { review } : { templates: [] });
  const view = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(view.container.querySelector(".lp-session-row")!);
  fireEvent.click(await screen.findByText("工作流复盘"));
  expect(screen.getByText(review.summary)).toBeTruthy();
  expect(screen.getByLabelText("发送给 Research")).toBeTruthy();
  expect(rpc).toHaveBeenCalledWith("test", "reviewer/get", { team_id: "t" }, expect.any(AbortSignal));
});
it("routes a no-role home message through admin exactly once without a second run", async () => {
  render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.change(screen.getByLabelText("新消息"), { target: { value: "Explain the result" } });
  fireEvent.keyDown(screen.getByLabelText("新消息"), { key: "Enter" });
  await waitFor(() => expect(mocks.admin).toHaveBeenCalledWith("Explain the result", undefined, undefined));
  expect(mocks.admin).toHaveBeenCalledTimes(1); expect(mocks.run).not.toHaveBeenCalled(); expect(mocks.create).not.toHaveBeenCalled();
  expect(mocks.harness).toHaveBeenCalledWith(undefined, undefined, false);
});
it.each(["new", "admin", "worker"])("previews only the selected %s target without submitting", async target => {
  const scope = target === "new" ? {} : target === "admin" ? { team_id: base.id }
    : { team_id: base.id, agent_id: worker.id, session_id: worker.session_id };
  vi.mocked(rpc).mockImplementation(async (_token, method) => method === "projectMemory/previewRecall"
    ? { ...scope, workspace: "/workspace", enabled: true, total: 0, items: [] } : { templates: [] });
  const view = render(<TeamWorkspace onChat={vi.fn()} initialTeam={target === "new" ? null : base.id} />);
  if (target === "worker") fireEvent.click(view.container.querySelector(".lp-session-row")!);
  const input = screen.getByLabelText<HTMLTextAreaElement>(
    target === "new" ? "新消息" : target === "admin" ? "发送给整个团队" : "发送给 Research");
  fireEvent.change(input, { target: { value: "  核对口径  " } });
  expect(vi.mocked(rpc).mock.calls.some(([, method]) => method === "projectMemory/previewRecall")).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "记忆预览" }));
  await screen.findByText("当前项目暂无可自动提供的记忆。");
  expect(rpc).toHaveBeenCalledWith("test", "projectMemory/previewRecall",
    { workspace: "/workspace", query: "核对口径", ...scope }, expect.any(AbortSignal));
  fireEvent.click(screen.getByRole("button", { name: "关闭记忆预览" }));
  expect(input.value).toBe("  核对口径  ");
  expect(mocks.admin).not.toHaveBeenCalled();
  expect(mocks.message).not.toHaveBeenCalled();
});
it.each(["running", "waiting_input"])("blocks directed memory preview during %s", status => {
  const team = { ...base, status };
  mocks.state = { ...mocks.state, team, teams: [team] };
  const view = render(<TeamWorkspace onChat={vi.fn()} initialTeam={base.id} />);
  fireEvent.click(view.container.querySelector(".lp-session-row")!);
  fireEvent.change(screen.getByLabelText("发送给 Research"), { target: { value: "核对口径" } });
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "记忆预览" }).disabled).toBe(true);
});
it("only passes the applied limits on creation of a blank admin task", async () => {
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={null} />);
  fireEvent.change(screen.getByLabelText("新消息"), { target: { value: "Review the market" } });
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "派工预览" }).disabled).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "任务预算" }));
  const limit = screen.getByLabelText("请求次数上限");
  fireEvent.change(limit, { target: { value: "16" } });
  fireEvent.keyDown(limit, { key: "Enter" });
  fireEvent.click(screen.getByRole("button", { name: "应用预算" }));
  expect(mocks.admin).not.toHaveBeenCalled();
  expect(screen.getByRole("button", { name: "任务预算" }).textContent).toContain("16 次");
  fireEvent.keyDown(screen.getByLabelText("新消息"), { key: "Enter" });
  await waitFor(() => expect(mocks.admin).toHaveBeenCalledExactlyOnceWith(
    "Review the market", undefined, undefined, { max_requests: 16 }));
  expect(mocks.run).not.toHaveBeenCalled();
});
it("attaches the budget to a template team before its first run", async () => {
  const template = { id: "launch", name: "发布模板", goal: "发布", description: "", category: "研究", files: [], agents: [worker] };
  vi.mocked(rpc).mockResolvedValue({ templates: [template] });
  mocks.create.mockResolvedValueOnce(base);
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={null} />);
  await screen.findByRole("option", { name: "发布模板" });
  fireEvent.change(screen.getByLabelText("选择工作流模板"), { target: { value: template.id } });
  expect(screen.queryByRole("button", { name: "派工预览" })).toBeNull();
  expect(screen.queryByRole("button", { name: "记忆预览" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "任务预算" }));
  fireEvent.change(screen.getByLabelText("Token 上限"), { target: { value: "12000" } });
  fireEvent.change(screen.getByLabelText("预估费用上限 USD"), { target: { value: "0.3" } });
  fireEvent.click(screen.getByRole("button", { name: "应用预算" }));
  expect(vi.mocked(rpc).mock.calls.some(([, method]) => method === "kei/routing/prices")).toBe(false);
  expect(mocks.create).not.toHaveBeenCalled();
  fireEvent.change(screen.getByLabelText("新消息"), { target: { value: "Review" } });
  fireEvent.keyDown(screen.getByLabelText("新消息"), { key: "Enter" });
  await waitFor(() => expect(mocks.run).toHaveBeenCalledWith(base.id));
  expect(mocks.create).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    goal: "Review", budget: { max_tokens: 12000, max_usd: 0.3 },
  }));
  expect(mocks.create.mock.invocationCallOrder[0]).toBeLessThan(mocks.run.mock.invocationCallOrder[0]);
  expect(mocks.admin).not.toHaveBeenCalled();
});
it("inherits launch limits in the custom team editor and allows removing them before creating", async () => {
  render(<TeamWorkspace onChat={vi.fn()} initialTeam={null} />);
  fireEvent.change(screen.getByLabelText("新消息"), { target: { value: "Write a report" } });
  fireEvent.click(screen.getByRole("button", { name: "任务预算" }));
  fireEvent.change(screen.getByLabelText("请求次数上限"), { target: { value: "18" } });
  fireEvent.click(screen.getByRole("button", { name: "应用预算" }));
  fireEvent.click(screen.getByRole("button", { name: "自定义" }));
  await screen.findByRole("button", { name: "创建团队" });
  fireEvent.click(screen.getByRole("button", { name: "任务预算" }));
  expect(screen.getByLabelText<HTMLInputElement>("请求次数上限").value).toBe("18");
  fireEvent.click(screen.getByRole("button", { name: "移除预算" }));
  expect(mocks.create).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "创建团队" }));
  await waitFor(() => expect(mocks.create).toHaveBeenCalledTimes(1));
  expect(mocks.create.mock.calls[0][0]).not.toHaveProperty("budget");
  expect(mocks.run).not.toHaveBeenCalled();
});
it("opens the coordinator conversation and gives each spawned worker a peer lane with its own target", async () => {
  const coordinator = { ...worker, id: "admin", name: "ARIS", role: "admin", session_id: "controller-session" };
  const writer = { ...worker, id: "writer", name: "Writer", session_id: "writer-session", subagent_id: "sub-writer", depends_on: [worker.id] };
  const team: Team = { ...base, agents: [coordinator, { ...worker, subagent_id: "sub-research" }, writer],
    admin: { session_id: coordinator.session_id, profile_id: "astra", model_id: "actual-astra", family: "gpt", phase: "delegated", response: "I assigned both workers." } };
  mocks.admin.mockImplementationOnce(async () => { mocks.state = { ...mocks.state, teams: [team], team }; return team; });
  const view = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.change(screen.getByLabelText("新消息"), { target: { value: "Delegate two tasks" } });
  fireEvent.keyDown(screen.getByLabelText("新消息"), { key: "Enter" });
  await waitFor(() => expect(view.container.querySelector('[data-relay-agent="admin"]')?.getAttribute("aria-pressed")).toBe("true"));
  const rows = view.container.querySelectorAll(".lp-relay-row");
  expect(rows).toHaveLength(3);
  expect(Array.from(rows).map((row) => row.getAttribute("data-relay-session"))).toEqual(["controller-session", "worker-session", "writer-session"]);
  expect(Array.from(rows).every((row) => row.querySelectorAll("[data-relay-agent]").length === 1)).toBe(true);
  fireEvent.click(rows[2].querySelector("button")!);
  expect(screen.getByLabelText("发送给 Writer")).toBeTruthy();
  expect(screen.queryByText("I assigned both workers.")).toBeNull();
});
it("sends a selected worker's continuation directly to its original session route", async () => {
  const view = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(view.container.querySelector(".lp-session-row")!);
  fireEvent.change(screen.getByLabelText("发送给 Research"), { target: { value: "Clarify your estimate" } });
  expect(screen.queryByRole("button", { name: "派工预览" })).toBeNull();
  fireEvent.keyDown(screen.getByLabelText("发送给 Research"), { key: "Enter" });
  await waitFor(() => expect(mocks.message).toHaveBeenCalledWith("t", "Clarify your estimate", "research"));
  expect(mocks.admin).not.toHaveBeenCalled(); expect(mocks.run).not.toHaveBeenCalled();
});
it("keeps a simple answer as one normal admin conversation without subroles", async () => {
  const simple: Team = { ...base, agents: [{ ...worker, id: "admin", role: "admin", session_id: "admin-session" }], admin: { session_id: "admin-session", profile_id: "astra", model_id: "actual-astra", family: "gpt", phase: "answered", response: "Direct answer" } };
  mocks.state = { ...mocks.state, team: simple, teams: [simple] };
  const view = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(view.container.querySelector(".lp-group-heading")!);
  expect(view.container.querySelectorAll(".lp-session-row")).toHaveLength(0);
  expect(screen.queryByText(/个子任务/)).toBeNull(); expect(await screen.findByText("Direct answer")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("发送给ARIS"), { target: { value: "Continue" } });
  fireEvent.keyDown(screen.getByLabelText("发送给ARIS"), { key: "Enter" });
  await waitFor(() => expect(mocks.admin).toHaveBeenCalledWith("Continue", "t", undefined));
  expect(mocks.message).not.toHaveBeenCalled();
});

it("opens the same recovery preview from the overview or a failed lane and preserves the recipient's draft", async () => {
  const failed: Team = { ...base, status:"failed", agents:[{...worker,status:"failed",run_id:"stopped"}] };
  const recover = vi.fn().mockResolvedValue({...failed,status:"running"});
  mocks.state = {...mocks.state,team:failed,teams:[failed],recover,
    config:{base_url:"https://kei-code.com/v1",revision:"models",configured:true,
      profiles:[{id:"astra",name:"Astra",family:"gpt",model:"actual-astra"}]}};
  vi.mocked(rpc).mockImplementation(async (_,method) => method==="teams/recovery" ? {
    workspace:"/workspace",id:failed.id,revision:"recovery",lanes:[{
      agent_id:worker.id,session_id:worker.session_id,profile_id:"astra",status:"failed",requires_vision:false,
    }],retained:[],blocked:null,
  } : {templates:[]});
  const view = render(<TeamWorkspace onChat={vi.fn()} initialTeam={failed.id} />);
  expect(await screen.findByRole("button",{name:/修复并继续/})).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.some(([,method]) => method==="teams/recovery")).toBe(false);
  fireEvent.click(screen.getByRole("button",{name:/▶ 继续/}));
  await screen.findByRole("button",{name:"确认继续 1 个角色"});
  fireEvent.click(screen.getByRole("button",{name:"关闭续办窗口"}));
  fireEvent.click(view.container.querySelector(".lp-session-row")!);
  const field = screen.getByLabelText<HTMLInputElement>("发送给 Research");
  fireEvent.change(field,{target:{value:"未发送的补充意见"}});
  fireEvent.click(screen.getByRole("button",{name:/修复并继续/}));
  fireEvent.click(await screen.findByRole("button",{name:"确认继续 1 个角色"}));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(recover).toHaveBeenCalledExactlyOnceWith({workspace:"/workspace",id:failed.id,
    revision:"recovery",config_revision:"models",changes:[]});
  expect(mocks.run).not.toHaveBeenCalled();
  expect(mocks.message).not.toHaveBeenCalled();
  expect(field.value).toBe("未发送的补充意见");
});

it("retries the same administrator after planning failed before any workers existed", async () => {
  const team: Team = { ...base, status: "failed", agents: [], admin: {
    session_id: "admin-session", profile_id: "astra", model_id: "actual-astra", family: "gpt", phase: "failed", response: "",
  } };
  mocks.state = { ...mocks.state, team, teams: [team] };
  const view = render(<TeamWorkspace onChat={vi.fn()} />);
  fireEvent.click(view.container.querySelector(".lp-group-heading")!);
  fireEvent.click(screen.getByRole("button", { name: /▶ 继续/ }));
  expect(mocks.admin).toHaveBeenCalledWith("继续完成上一次未完成的请求。", team.id, undefined);
  expect(mocks.run).not.toHaveBeenCalled();
});
