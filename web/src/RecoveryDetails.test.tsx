import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import type { RecoveryRecord, RecoveryRun, Team } from "./teamTypes";
import { RecoveryDetails } from "./RecoveryDetails";
import { matchesRecovery, type Usage } from "./recoveryUsage";
import type { Summary } from "./ConversationBreakdown";

vi.mock("./api", () => ({ rpc:vi.fn() }));
afterEach(() => {cleanup();vi.resetAllMocks();});

const at = (s:number) => new Date(Date.UTC(2026, 10, 1, 10, 20, s)).toISOString();
const lane: RecoveryRecord = { agent_id:"data", name:"研究", session_id:"one", previous_status:"failed", cause:"auth",
  from_profile:"gpt", to_profile:"import", turns:["t"], started_at:at(3), ended_at:at(6), status:"completed" };
const writer: RecoveryRecord = { ...lane, name:"写作", session_id:"two", agent_id:"write",
  cause:"dependency", from_profile:"import", started_at:at(6), ended_at:at(11) };
const run: RecoveryRun = { id:"r", started_at:at(1), ended_at:at(12), status:"completed", lanes:[lane,writer], retained:["source"] };
const team = {id:"report", agents:[{id:"source", name:"资料员"}], recoveries:[run]} as Team;
const props = {team,run,lane,workspace:"/docs",token:"token"};
function sample(billing=false): Usage {
  const totals = (n:number): Summary => ({turns:n,calls:n,attempts:n,priced_attempts:0,incomplete:false,
    input_tokens:110*n,output_tokens:15*n,cache_read_tokens:44*n,low_usd:null,high_usd:null,
    billing:billing?"matched":"off",billed_usd:billing ? 0.125*n : null,matched_attempts:billing?n:0});
  return {workspace:"/docs", team_id:"report", run:structuredClone(run),with_billing:billing,
    totals:totals(2),retry_totals:totals(1),prices_at:null,
    lanes:run.lanes.map(l => ({session_id:l.session_id,agent_id:l.agent_id,name:l.name,stage:"worker",
      totals:totals(1),models:[l.agent_id+"-model"]}))};
}

it("opens on local evidence and confirms one KEI request for the whole recovery on demand",async()=>{
  const lookup = vi.mocked(rpc).mockResolvedValueOnce(sample()).mockResolvedValueOnce(sample(true));
  const view = render(<RecoveryDetails {...props} />);
  expect(screen.getByText(/认证或权限异常/)).toBeTruthy();
  expect(screen.getByText(/gpt → import/)).toBeTruthy();
  expect(screen.getByText(/保留成果 · 资料员/)).toBeTruthy();
  expect(screen.getByText(/等待 2 s/)).toBeTruthy();
  expect(screen.getByText(/历时 3 s/)).toBeTruthy();
  const check = await screen.findByRole("button",{name:"用 KEI Key 核对本次续办"});
  expect(screen.getByText(/独立复盘和后台请求请看「项目用量」/)).toBeTruthy();
  const params = {workspace:"/docs",id:"report",run_id:"r"};
  expect(lookup).toHaveBeenCalledExactlyOnceWith("token","teams/recoveryUsage",params,expect.any(AbortSignal));
  expect(screen.getByText(/本泳道请求模型 · data-model/)).toBeTruthy();
  fireEvent.click(check);
  expect(lookup).toHaveBeenLastCalledWith("token","teams/recoveryUsage",{...params,with_billing:true},expect.any(AbortSignal));
  await screen.findByText(/KEI 额度折算可能含订阅额度/);
  expect(screen.getByText("其中重试").textContent).toContain("0.125");
  expect(screen.getByText("本次续办合计").textContent).toContain("0.25");
  view.rerender(<RecoveryDetails {...props} lane={writer} />);
  expect(screen.getByText(/本泳道请求模型 · write-model/)).toBeTruthy();
  expect(screen.getByText(/前置任务未完成/)).toBeTruthy();
  expect(lookup).toHaveBeenCalledTimes(2);
});

it("does not let a late billing reply follow the user into a different recovery",async()=>{
  let resolve!: (value: Usage) => void;
  vi.mocked(rpc).mockResolvedValueOnce(sample()).mockImplementationOnce(() => new Promise(done=>{resolve=done;}));
  const view = render(<RecoveryDetails {...props}/>);
  fireEvent.click(await screen.findByRole("button",{name:/核对本次续办/}));
  const signal = vi.mocked(rpc).mock.calls[1][3] as AbortSignal;
  view.rerender(<RecoveryDetails {...props} run={{...run,id:"new",status:"running",ended_at:null}} />);
  expect(signal.aborted).toBe(true);
  await act(async()=>resolve(sample(true)));
  expect(screen.queryByText(/0.125/)).toBeNull();
  expect(screen.getByRole("button",{name:"查看当前用量"})).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("retains interrupted metadata without guessing times or displaying raw errors",()=>{
  const interrupted = {...lane, status:"interrupted", ended_at:null, cause:"token body"};
  const view = render(<RecoveryDetails team={team} run={{...run,status:"interrupted",ended_at:null}} lane={interrupted}/>);
  expect(screen.getByText(/已中断/)).toBeTruthy();
  expect(view.container.textContent).not.toMatch(/token body|全程|历时|结束/);
  expect(rpc).not.toHaveBeenCalled();
});

it("rejects changed roles, active project, turns, mode, incomplete billing and dependent double-counting",()=>{
  const ok = (data:Usage) => matchesRecovery(data,"/docs","report",run,true);
  expect(ok(sample(true))).toBe(true);
  for (const edit of [
    (r:Usage)=>r.workspace="/other", (r:Usage)=>r.run.id="wrong", (r:Usage)=>r.run.lanes[0].turns.push("next"),
    (r:Usage)=>r.lanes.reverse(),(r:Usage)=>r.with_billing=false,(r:Usage)=>r.lanes[0].session_id="another",
    (r:Usage)=>r.retry_totals = r.totals, (r:Usage)=>r.totals.matched_attempts=1,
    (r:Usage)=>r.totals.billed_usd=0,(r:Usage)=>r.totals.incomplete=true
  ]) {
    const data = sample(true); edit(data); expect(ok(data)).toBe(false);
  }
});

it("shows partial matches as partial instead of the whole dispatch amount",async()=>{
  const result=sample(true);
  Object.assign(result.lanes[1].totals,{billing:"unmatched",matched_attempts:0,billed_usd:null});
  Object.assign(result.totals,{billing:"partial",matched_attempts:1,billed_usd:null});
  vi.mocked(rpc).mockResolvedValueOnce(sample()).mockResolvedValueOnce(result);
  render(<RecoveryDetails {...props}/>);
  fireEvent.click(await screen.findByRole("button",{name:/核对本次续办/}));
  await waitFor(()=>expect(screen.getByText(/本次已匹配 1\/2/)).toBeTruthy());
  expect(screen.getByText("本次续办合计").textContent).not.toContain("折算");
});
