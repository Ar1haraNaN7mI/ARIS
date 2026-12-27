import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { keiChanged } from "./keiSync";
import { canCopy, canRecover, previewRecovery, type RecoveryPlan, type RecoveryRequest } from "./laneRecovery";
import { TeamRecovery } from "./TeamRecovery";
import type { KeiConfig, ModelProfile, Team, TeamAgent } from "./teamTypes";
import { useTeams } from "./useTeams";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
vi.mock("./keiSync", () => ({ keiChanged: vi.fn(), readKei: vi.fn(async () => ({})), watchKei: () => () => {} }));

const profile = (id: string, vision = true): ModelProfile => ({
  id, name: "KEI", family: "gpt", model: "shared-model", vision,
});
const config: KeiConfig = {
  base_url: "https://kei-code.com/v1", configured: true, revision: "first",
  profiles: [profile("original"),profile("backup"),profile("text", false)],
  profile_status: {
    original: { state:"ready", key_source:"gateway" }, backup: {state:"ready",key_source:"profile"},
    text: {state:"ready",key_source:"profile"},
  },
};
const saved: KeiConfig = {
  ...config, revision:"second", profiles: [...config.profiles,profile("new-key")],
  profile_status: { ...config.profile_status, "new-key": { state:"ready", key_source:"profile" } },
};
function worker(id: string, status: TeamAgent["status"]): TeamAgent {
  return { id, name:id, role:"writer", status, session_id:id+"-session", run_id:id+"-r1",
    profile_id:"original", prompt:"draft", depends_on:[], files:[] };
}
const team: Team = {
  id: "report", name: "报告", goal:"写作", status: "failed", created_at:"2026-12-01T10:00:00Z",
  agents:[worker("admin","completed"),worker("author","completed"), { ...worker("review","failed"),requires_vision:true },
    worker("copy","pending"),worker("old","failed"),worker("inactive","failed")],
  admin:{session_id:"admin-session", profile_id:"original", model_id:"shared-model", family:"gpt", phase:"delegated", response:""},
  dispatch_agent_ids:["admin","author","review","copy","inactive"],
  execution_budget:{agent_ids:["admin","author","review","copy","old"], max_agent_runs:4, max_steps_per_agent:3,
    max_tokens_per_step:500,max_parallel:2,max_runtime_secs:60},
  events:[],files:[],handoffs:[],checkpoints:[],
};
const plan: RecoveryPlan = {
  workspace:"/reports",id:team.id,revision:"plan-1",retained:["author"],blocked:null,
  lanes: [{agent_id:"copy", session_id:"copy-session", profile_id:"original", status:"pending", requires_vision:false},
    {agent_id:"review", session_id:"review-session", profile_id:"original", status:"failed", requires_vision:true}],
};
const request: RecoveryRequest = { workspace:plan.workspace,id:team.id,revision:plan.revision,config_revision:"first",changes:[] };
const running = { ...team, status:"running" as const };
const props = { workspace:plan.workspace,token:"local",team,selected:"review",config,busy:false,
  configure:vi.fn(),recover:vi.fn() };
const button = (name:string | RegExp) => screen.getByRole<HTMLButtonElement>("button",{name});
const select = (id:string) => screen.getByLabelText<HTMLSelectElement>(id+" 的模型档案");
const click = (name:string | RegExp) => fireEvent.click(button(name));
const confirm = "确认继续 2 个角色";
async function show() {
  click(/修复并继续/);
  await screen.findByLabelText("review 的模型档案");
}
beforeEach(() => {
  vi.mocked(rpc).mockResolvedValue(plan);
  props.recover.mockResolvedValue(running);
});
afterEach(() => { cleanup(); vi.clearAllMocks(); });

it("previews only on demand, scopes membership, enforces vision, and sends a single explicit change", async () => {
  render(<TeamRecovery {...props} />);
  expect(rpc).not.toHaveBeenCalled();
  await show();
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local","teams/recovery",{workspace:plan.workspace,id:team.id},expect.any(AbortSignal));
  expect(screen.getByText(/保留已完成的工作 · author/)).toBeTruthy();
  expect(screen.getAllByRole("combobox")[0]).toBe(select("review"));
  expect(Array.from(select("review").options, x => x.value)).toEqual(["original","backup"]);
  expect(Array.from(select("copy").options, x => x.value)).toEqual(["original","backup","text"]);
  fireEvent.change(select("review"),{target:{value:"backup"}});
  expect(props.recover).not.toHaveBeenCalled();
  click(confirm);
  expect(props.recover).toHaveBeenCalledExactlyOnceWith({...request,changes:[{agent_id:"review",profile_id:"backup"}]});
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
});

it("shows only unfinished dependencies and discards order hints when the graph changes", async () => {
  const linked = { ...team, agents: team.agents.map(a =>
    a.id === "copy" ? { ...a, depends_on: ["author", "review"] } : a) };
  const view = render(<TeamRecovery {...props} team={linked} />);
  await show();
  expect(select("copy").closest("section")?.textContent).toContain("等待 review 交稿后继续");
  expect(select("review").closest("section")?.textContent).toContain("可优先执行");
  view.rerender(<TeamRecovery {...props} />);
  expect(screen.queryByText(/交稿后继续/)).toBeNull();
  expect(screen.queryByRole("button",{name:confirm})).toBeNull();
  expect(props.recover).not.toHaveBeenCalled();
});

it("retries without changes, ignores duplicate submit and permits preview after an outdated reply", async () => {
  let reject!: (e: Error) => void;
  props.recover.mockImplementationOnce(() => new Promise((_, r) => {reject = r;}));
  render(<TeamRecovery {...props} />);
  await show();
  click(confirm);
  expect(button("正在继续…").disabled).toBe(true);
  click("正在继续…");
  expect(props.recover).toHaveBeenCalledExactlyOnceWith(request);
  await act(async () => reject(new Error("已变更")));
  expect(screen.getByRole("alert").textContent).toContain("已变更");
  expect(screen.queryByRole("button",{name:confirm})).toBeNull();
  click("重新核对");
  await screen.findByRole("button",{name:confirm});
  expect(props.recover).toHaveBeenCalledTimes(1);
});

it("does not make admin planning errors, voluntary stops, or past workers eligible", () => {
  expect(canRecover(team)).toBe(true);
  expect(canRecover({ ...team, status:"cancelled" })).toBe(false);
  expect(canRecover({ ...team, status:"waiting_input" })).toBe(false);
  expect(canRecover({ ...team, archived:true })).toBe(false);
  expect(canRecover({ ...team, admin:{...team.admin!,phase:"failed"} })).toBe(false);
  expect(canRecover({ ...team, dispatch_agent_ids:["copy","inactive"] })).toBe(false);
});

it("rejects a wrong project, stale or duplicate lanes, incomplete scope and missing vision", async () => {
  for (const override of [
    { workspace:"/wrong" }, { id:"wrong" }, { revision:"" }, {retained:["old"]}, {retained:[]},
    {lanes:plan.lanes.slice(1)}, {lanes:[...plan.lanes,plan.lanes[0]]},
    ...[{session_id:"old"},{profile_id:"old"},{requires_vision:false},{status:"pending"}].map(part => ({
      lanes:[plan.lanes[0],{...plan.lanes[1],...part}],
    })),
  ]) {
    vi.mocked(rpc).mockResolvedValueOnce({...plan,...override});
    await expect(previewRecovery("local",plan.workspace,team,new AbortController().signal)).rejects.toThrow(/重新核对/);
  }
});

it("shows the server's stop reason even with no actionable lanes", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({...plan,lanes:[],retained:[],blocked:"请返回原队列继续"});
  render(<TeamRecovery {...props} />);
  click(/修复并继续/);
  expect((await screen.findByRole("alert")).textContent).toContain("请返回原队列继续");
  expect(screen.queryByRole("button",{ name:confirm })).toBeNull();
  click("从 KEI 导入或管理档案");
  expect(props.configure).toHaveBeenCalledOnce();
  expect(props.recover).not.toHaveBeenCalled();
});

it("keeps an expired budget visible and prevents a dispatch", async () => {
  const usage_budget = {revision:"r",started_at:team.created_at,limits:{max_requests:2},requests:2,in_flight:0,
    tokens:0,usd_high:0,unknown_tokens:0,unpriced:0,blocked:"团队请求数已达上限"};
  render(<TeamRecovery {...props} team={{...team,usage_budget}} />);
  await show();
  expect(screen.getByText(/任务预算 ·/).textContent).toContain("剩余 0");
  expect(screen.getByRole("alert").textContent).toContain("团队请求数已达上限");
  expect(screen.queryByRole("button",{ name:confirm })).toBeNull();
});

it("invalidates choices and typed secrets if the run or configuration changes", async () => {
  const view = render(<TeamRecovery {...props} />);
  await show();
  click("review 使用新 Key");
  fireEvent.change(screen.getByLabelText("KEI API Key"), {target:{value:"unsaved"}});
  view.rerender(<TeamRecovery {...props} config={saved} />);
  expect(screen.queryByLabelText("KEI API Key")).toBeNull();
  expect(screen.queryByRole("button",{name:confirm})).toBeNull();
  click("重新核对");
  await screen.findByRole("button",{name:confirm});
  const changed = { ...team, agents:team.agents.map(a => ({...a,run_id:"next"})) };
  view.rerender(<TeamRecovery {...props} config={saved} team={changed} />);
  expect(screen.getByRole("alert").textContent).toContain("任务或模型设置已变更");
  expect(props.recover).not.toHaveBeenCalled();
});

it("clones a missing-Key profile locally, publishes its revision and requires separate run confirmation", async () => {
  const missing: KeiConfig = { ...config,profile_status:{ ...config.profile_status, original:{state:"missing_key",key_source:"profile"} } };
  const view = render(<TeamRecovery {...props} config={missing} />);
  await show();
  expect(button(confirm).disabled).toBe(true);
  fireEvent.change(select("copy"),{target:{value:"text"}});
  click("review 使用新 Key");
  expect(screen.getByText(/所有项目都能使用/)).toBeTruthy();
  const field = screen.getByLabelText<HTMLInputElement>("KEI API Key");
  expect(field.type).toBe("password");
  fireEvent.change(field,{target:{value:" local-secret "}});
  vi.mocked(rpc).mockResolvedValueOnce({workspace:plan.workspace,profile_id:"new-key",config:saved});
  click("保存独立档案");
  expect(field.value).toBe("");
  await waitFor(() => expect(keiChanged).toHaveBeenCalledWith("local",saved));
  expect(rpc).toHaveBeenLastCalledWith("local","kei/recoveryKey",{
    workspace:plan.workspace,revision:"first",profile_id:"original",api_key:"local-secret",
  },expect.any(AbortSignal));
  expect(props.recover).not.toHaveBeenCalled();
  view.rerender(<TeamRecovery {...props} config={saved} />);
  expect(select("review").value).toBe("new-key");
  expect(select("copy").value).toBe("text");
  click(confirm);
  await waitFor(() => expect(props.recover).toHaveBeenCalledExactlyOnceWith({
    ...request,config_revision:"second",changes:[{agent_id:"copy",profile_id:"text"},{agent_id:"review",profile_id:"new-key"}],
  }));
});

it("never echoes a rejected secret or sends it to an unofficial endpoint", async () => {
  for (const base_url of ["https://kei-code.com.example/v1","https://kei-code.com/v1?key", "http://kei-code.com", "https://x@kei-code.com"]) {
    expect(canCopy({...profile("a"),base_url},config)).toBe(false);
  }
  render(<TeamRecovery {...props} />);
  await show();
  click("review 使用新 Key");
  const field = screen.getByLabelText<HTMLInputElement>("KEI API Key");
  fireEvent.change(field,{target:{value:"fixture-key"}});
  vi.mocked(rpc).mockRejectedValueOnce(new Error("fixture-key"));
  click("保存独立档案");
  await screen.findByRole("alert");
  expect(field.value).toBe("");
  expect(document.body.textContent).not.toContain("fixture-key");
  expect(localStorage.getItem("fixture-key")).toBeNull();
  expect(keiChanged).not.toHaveBeenCalled();
  expect(props.recover).not.toHaveBeenCalled();
});

it("aborts an old preview on project switch and reopens without a cached decision", async () => {
  let finish!: (value:unknown) => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(done => { finish = done; }));
  const view = render(<TeamRecovery {...props} />);
  click(/修复并继续/);
  const signal = vi.mocked(rpc).mock.calls[0][3];
  view.rerender(<TeamRecovery {...props} workspace="/other" token="other" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(plan));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(props.recover).not.toHaveBeenCalled();
});

it("reconciles the acknowledged team without returning to a conversation the user has already left", async () => {
  let latest = team;
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockImplementation(async (_, method) => {
    if (method === "teams/list") return {teams:[latest,{...team,id:"other"}]};
    if (method === "teams/recover") return new Promise(done => {finish=done;});
    throw Error(method);
  });
  const {result} = renderHook(() => useTeams("local"));
  await waitFor(() => expect(result.current.teams.length).toBe(2));
  act(() => {result.current.select(team.id); void result.current.recover(request);});
  act(() => { result.current.select("other"); });
  latest = running;
  await act(async () => { finish({accepted:true,team:latest}); });
  expect(result.current.selectedId).toBe("other");
  expect(result.current.teams[0].status).toBe("running");
  expect(vi.mocked(rpc).mock.calls.filter(([,m]) => m==="teams/recover")).toEqual([["local","teams/recover",request]]);
});

it("rejects a mismatched acknowledgement and a replaced worker session", async () => {
  vi.mocked(rpc).mockImplementation(async (_, method) => method==="teams/list" ? {teams:[team]} : {accepted:true,team:running});
  const {result} = renderHook(() => useTeams("local"));
  await waitFor(() => expect(result.current.teams.length).toBe(1));
  for (const invalid of [
    {accepted:false,team:running}, {accepted:true,team:{...running,id:"other"}},
    {accepted:true,team:{...running,agents:running.agents.map(a => ({...a,session_id:"other"}))}},
  ]) {
    vi.mocked(rpc).mockResolvedValueOnce(invalid);
    await act(async () => { await expect(result.current.recover(request)).rejects.toThrow(/续办确认/); });
  }
});
