import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import type { Team } from "../teamTypes";
import { MemoryProposals } from "./MemoryProposals";
import { MemoryTimeline } from "./MemoryTimeline";
import type { Proposal } from "./ProposalDraft";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/revenue";
const at = (n: number) => `2026-12-05T09:00:00.${String(n).padStart(9, "0")}Z`;
const current = { id: "note", title: "月报", source: "user", content: "统计下单金额", updated_at: at(0) };
const props = { token: "local", workspace, id: current.id, onBack: vi.fn(), onChange: vi.fn(), onMerged: vi.fn() };
const author = { kind: "agent", via: "team", team_id: "finance", team_name: "财务组", agent_id: "writer",
  agent_name: "主笔", session_id: "writer-session", turn_id: "submit" } as const;
const first = { version: 1, updated_at: at(1), actor: author, title: current.title, content: "统计实际回款" };
const second = { ...first, version: 2, updated_at: at(6), actor: { ...author, turn_id: "clarify" }, content: "实际回款，退款另列" };
const draft: Proposal = { id: "cash", name: "回款", base_version: 1, base: current, versions: [first],
  preview: { title: first.title, content: first.content, conflicts: [] } };
const other: Proposal = { ...draft, id: "orders", name: "订单",
  versions: [{ ...first, content: "统计签约金额", actor: { kind: "user", via: "panel" } }] };
const view = { workspace, current, current_version: 1, proposals: [draft, other] };
const opinion = "跨月退款如何处理？";
const answer = "跨月退款在实际退款月份单列。";
const edit = "用户草稿，待确认结算时间";
const model = "kei-writing-test";
const writes = () => vi.mocked(rpc).mock.calls.filter(c => ["teams/message", "teams/answerProposal"].includes(c[1]));
const button = (name: string) => screen.getByRole("button", { name });

function setup(verdict: "question" | "revise" | "approve", lostResponse: boolean | "retry" = false) {
  const row = { id: current.id, proposal_id: draft.id, version: first.version, updated_at: first.updated_at };
  const read = { ...row, author_id: author.agent_id, author_session_id: author.session_id,
    session_id: "review-session", turn_id: "review-turn" };
  const review = { ...read, verdict, tunnel_id: "channel", message_id: "request-clarification" };
  const notice = { id: review.message_id, from: "reader", to: author.agent_id, kind: "notice" as const,
    seq: 1, session_id: read.session_id, turn_id: read.turn_id, text: opinion, at: at(3),
    data: { type: "aris.proposal_review", ...row, verdict } };
  const writer = { id: author.agent_id, session_id: author.session_id, name: author.agent_name, profile_id: "writer-profile",
    status: "completed" as const, subagent_id: "sub-writer", task_id: "task", run_id: "run", role: "主笔", prompt: "",
    delivery: "independent" as const, depends_on: [], files: [] };
  const team: Team = { id: author.team_id, name: author.team_name, goal: "编制月报", status: "completed", archived: false,
    created_at: at(0), messages: [], files: [], handoffs: [], checkpoints: [],
    agents: [writer, { ...writer, id: notice.from, name: "复核", session_id: read.session_id, subagent_id: "sub-reader" }],
    events: [
      { at: at(2), kind: "proposal_read", agent_id: notice.from, message: JSON.stringify(read) },
      { at: at(3), kind: "proposal_review", agent_id: notice.from, message: JSON.stringify(review) },
    ],
    tunnels: [{ id: review.tunnel_id, participants: [notice.from, writer.id], messages: [notice], topic: "核对",
      status: "closed", created_at: at(2), updated_at: at(3) }] };
  const user = { kind: "user", via: "panel" };
  const versions = [
    { version: 2, actor: user, action: "edited", entry: { ...current, content: first.content, updated_at: at(5) },
      proposal: { ...draft, version: 1, author, creator: author, adjusted: false } },
    { version: 1, actor: user, action: "created", entry: current },
  ];
  function reply(index = 0, turn_id = "clarify", partial = false) {
    const { id, source, text, at: sent } = team.messages![index];
    const brief = { type: "aris.brief", agent_id: writer.id, instructions: [{ id, source, text, at: sent, to: writer.id }],
      retry_of: team.messages![index - 1]?.id };
    const channel = { id: review.tunnel_id, participants: [notice.from, notice.to], status: "closed",
      messages: [{ id: notice.id, from: notice.from, to: notice.to, text: notice.text, kind: notice.kind, data: notice.data }] };
    const step = (id: string, ...rows: object[]) => [
      { type: "step_start", id, turn_id },
      { type: "model_receipt", id: id + "-rpc", turn_id, receipt: {
        stage: "worker", route: "primary", call_id: id, status: "success", attempt: 1,
        elapsed_ms: 10, usage: { model, protocol: "responses" },
      } },
      ...rows, { type: "step_end", id, turn_id },
    ];
    const tool = { name: "agent_tunnel", call_id: "tunnel-read" };
    const write = { name: "project_memory_propose", call_id: "new-draft" };
    const fields = { id: current.id, proposal_id: draft.id, name: draft.name, updated_at: current.updated_at };
    const events = [
      { type: "turn_start", id: turn_id },
      { type: "user_message", id: "request", text: "Use this brief.\n" + JSON.stringify(brief) },
      ...step("read",
        { ...tool, type: "tool_call", id: "call", arguments: { action: "read", tunnel_id: channel.id } },
        { ...tool, type: "tool_result", id: "result", ok: true, content: JSON.stringify({ blocking: false, tunnels: [channel] }) }),
      ...(verdict === "revise" ? step("submit",
        { ...write, type: "tool_call", id: "save", arguments: { ...fields, version: 1, title: second.title, content: second.content } },
        { ...write, type: "tool_result", id: "saved", ok: true, content: JSON.stringify({
          ...fields, status: "pending_user_review", official_changed: false, version: 2, base_version: 1,
        }) }) : []),
      ...(partial ? [] : [...step("answer", { type: "assistant_message", id: "answer-text", text: answer }),
        { type: "turn_end", id: turn_id }]),
    ].map(event => ({ ...event, at: at(5 + 4 * index) }));
    return { session: { id: writer.session_id, cwd: workspace, archived: false, events },
      sync: { reset: true, event_count: events.length, cursor: "end" } };
  }
  const loadSession = vi.fn(() => reply());
  const capabilities: { proposal_followup?: boolean; proposal_followup_retry?: boolean } = {
    proposal_followup: true, proposal_followup_retry: true,
  };
  function beginTurn(turn_id: string, task_id: string, run_id: string) {
    team.events.push({ kind: "proposal_followup_turn", at: at(1 + 4 * team.messages!.length), agent_id: writer.id,
      message: JSON.stringify({ message_id: team.messages!.at(-1)!.id, session_id: writer.session_id, task_id, run_id, turn_id }) });
  }
  function finish(status: "completed" | "cancelled" | "failed" | "interrupted", patch = {}) {
    // The restored team's status deliberately does not describe the follow-up.
    team.status = "completed";
    const data = { status, message_id: team.messages!.at(-1)!.id, team_id: team.id, subagent_id: writer.subagent_id, session_id: author.session_id,
      turn_id: status === "completed" ? "clarify" : null,
      task_id: status === "completed" ? "answer-task" : null, run_id: status === "completed" ? "answer-run" : null,
      task_state: status === "completed" ? "completed" : null, run_state: status === "completed" ? "completed" : null,
      retained_task_id: writer.task_id, retained_run_id: writer.run_id, ...patch };
    team.events.push({ kind: "proposal_retention_finished", at: at(3 + 4 * team.messages!.length),
      agent_id: writer.id, message: JSON.stringify(data) });
  }
  vi.mocked(rpc).mockImplementation(async (_, method, params) => {
    switch (method) {
      case "projectMemory/history": return { workspace, versions };
      case "projectMemory/proposals": return verdict === "revise" && team.messages?.length && team.status === "completed"
        ? { ...view, proposals: [{ ...draft, versions: [second, first], preview: { ...draft.preview, content: second.content } }, other] }
        : view;
      case "projectMemory/previewProposals": return { ...view, title: [{ text: current.title, choices: [] }],
        content: [{ text: current.content, choices: view.proposals.map(p => ({
          text: p.versions[0].content, proposal_ids: [p.id],
        })) }] };
      case "projects/history": return { workspace, conversations: [{ id: team.id, kind: "team", archived: false }] };
      case "settings/get": return { effective: { permissions: "auto", memory_inject: true, memory_generate: true } };
      case "kei/config": return { configured: true, revision: "config-v2", profiles: [{ id: writer.profile_id, name: "写作", family: "gpt", model }],
        profile_status: { [writer.profile_id]: { state: "ready", key_source: "gateway", model } } };
      case "teams/inspect": return { workspace, team: structuredClone(team), ...capabilities };
      case "sessions/get": return loadSession();
      case "teams/answerProposal": {
        const n = team.messages!.length + 1;
        const id = n === 1 ? "dispatch" : "dispatch-" + n;
        const stamp = at(n * 4);
        team.events.push({ kind: "proposal_retention_started", at: stamp, agent_id: writer.id, message: JSON.stringify({
          team_id: team.id, session_id: writer.session_id, subagent_id: writer.subagent_id, message_count: n - 1,
          task_id: writer.task_id, run_id: writer.run_id, dispatch_agent_ids: null, execution_budget: null,
        }) });
        team.messages!.push({ id, source: "user", at: stamp, agent_id: writer.id,
          text: String(params?.message), cascade: false, queued: false });
        if (params?.retry_of) team.events.push({ kind: "proposal_followup_retry", at: stamp, agent_id: writer.id,
          message: JSON.stringify({ message_id: id, retry_of: params.retry_of }) });
        team.events.push({ kind: "proposal_followup", at: stamp, agent_id: writer.id, message: id });
        team.status = "running";
        team.dispatch_agent_ids = [writer.id];
        if (lostResponse === true || (lostResponse === "retry" && params?.retry_of)) throw new Error("响应中断");
        return { accepted: true, team: structuredClone(team) };
      }
      default: throw new Error("Unexpected RPC: " + method);
    }
  });
  return { notice, review, team, loadSession, reply, finish, beginTurn, capabilities };
}

async function preview(joint = false) {
  render(<MemoryProposals {...props} />);
  if (joint) {
    fireEvent.click(await screen.findByText("合并多个方案"));
    for (const item of view.proposals)
      fireEvent.click(screen.getByRole("checkbox", { name: "选择方案 · " + item.name }));
    fireEvent.click(button("预览所选方案"));
    fireEvent.click(await screen.findByRole("radio", { name: "内容冲突 1 · 回款" }));
  } else fireEvent.click(await screen.findByText("预览合并"));
  fireEvent.change(screen.getByLabelText("合并后标题"), { target: { value: edit } });
  fireEvent.click(button("核对审阅意见"));
  fireEvent.click(await screen.findByRole("button", { name: "请原作者处理" }));
  const send = await screen.findByRole("button", { name: "发送给原作者" });
  const panel = screen.getByRole("region", { name: "合并审阅明细" });
  expect(panel.textContent).toContain(model);
  expect(panel.textContent).toContain(author.agent_name);
  expect(panel.textContent).toContain("原会话中单独处理");
  expect(panel.textContent).toContain("保留原交付");
  expect(writes()).toHaveLength(0);
  return send;
}

it.each(["question", "revise"] as const)("routes one %s to the original author and preserves the merge editor", async verdict => {
  const { review } = setup(verdict);
  const joint = verdict === "revise";
  const send = await preview(joint);
  fireEvent.click(send);
  fireEvent.click(send);
  const progress = () => screen.findByRole("button", { name: "查看处理进度" });
  await progress();
  expect(writes()).toHaveLength(1);
  const params = writes()[0][2];
  expect(writes()[0][1]).toBe("teams/answerProposal");
  expect(params).toEqual({ workspace, team_id: author.team_id, agent_id: author.agent_id, session_id: author.session_id,
    profile_id: "writer-profile", subagent_id: "sub-writer", task_id: "task", run_id: "run",
    message: expect.any(String), review_text: opinion, review_read_at: at(2), model, revision: "config-v2" });
  for (const id of [review.message_id, review.tunnel_id, first.updated_at, current.updated_at, author.session_id])
    expect(params?.message).toContain(id);
  for (const text of [edit, opinion, first.content]) expect(params?.message).not.toContain(text);
  fireEvent.click(button("刷新审阅"));
  await progress();
  fireEvent.click(button("核对审阅意见"));
  fireEvent.click(button("核对审阅意见"));
  await progress();
  expect(screen.queryByRole("button", { name: "请原作者处理" })).toBeNull();
  expect(screen.queryByRole("button", { name: "发送给原作者" })).toBeNull();
  expect(screen.getByLabelText<HTMLInputElement>("合并后标题").value).toBe(edit);
  if (joint) expect(screen.getByRole<HTMLInputElement>("radio", { name: "内容冲突 1 · 回款" }).checked).toBe(true);
  expect(writes()).toHaveLength(1);
  expect(props.onMerged).not.toHaveBeenCalled();
});

it("drops the old project's pending confirmation when switching workspaces", async () => {
  setup("question");
  const ui = render(<MemoryProposals {...props} />);
  fireEvent.click(await screen.findByRole("button", { name: "第 1 稿审阅" }));
  fireEvent.click(await screen.findByRole("button", { name: "请原作者处理" }));
  const send = await screen.findByRole("button", { name: "发送给原作者" });
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  const api = vi.mocked(rpc);
  api.mockImplementationOnce(async () => {
    await pending;
    return { workspace, conversations: [{ id: author.team_id, kind: "team" }] };
  });
  fireEvent.click(send);
  const confirmation = api.mock.calls.at(-1)!;
  expect(confirmation[1]).toBe("projects/history");
  const next = "/other-project";
  api.mockResolvedValueOnce({ ...view, workspace: next, proposals: [] });
  ui.rerender(<MemoryProposals {...props} workspace={next} />);
  await screen.findByText(/暂无待合并的方案/);
  expect(confirmation[3]?.aborted).toBe(true);
  const count = api.mock.calls.length;
  await act(async () => { release(); await pending; });
  expect(api.mock.calls).toHaveLength(count);
  expect(writes()).toHaveLength(0);
  expect(screen.queryByText(opinion)).toBeNull();
});

it("rechecks the exact opinion when sending even if its message ID has not changed", async () => {
  const { notice } = setup("question");
  const send = await preview();
  notice.text = "核对发票日期。";
  fireEvent.click(send);
  await within(screen.getByRole("region", { name: "合并审阅明细" })).findByRole("alert");
  expect(writes()).toHaveLength(0);
  expect(screen.getByLabelText<HTMLInputElement>("合并后标题").value).toBe(edit);
});

it("asks for a kernel update if preservation support disappears after the preview", async () => {
  const { capabilities } = setup("question");
  const send = await preview();
  delete capabilities.proposal_followup;
  fireEvent.click(send);
  await screen.findByText(/更新 ARIS 内核/);
  expect(screen.queryByRole("button", { name: "发送给原作者" })).toBeNull();
  expect(writes()).toHaveLength(0);
  expect(screen.getByLabelText<HTMLInputElement>("合并后标题").value).toBe(edit);
});

it.each([
  ["failed", "本次处理失败"], ["cancelled", "本次处理已取消"], ["interrupted", "本次处理中断"],
] as const)("shows %s even if the restored team completed and no author turn started", async (status, label) => {
  const { finish, loadSession, reply } = setup("question");
  fireEvent.click(await preview());
  const progress = await screen.findByRole("button", { name: "查看处理进度" });
  finish(status);
  const snapshot = reply();
  snapshot.session.events = [];
  snapshot.sync.event_count = 0;
  loadSession.mockReturnValueOnce(snapshot);
  fireEvent.click(progress);
  await screen.findByText(new RegExp(label + " · 原交付已保留"));
  expect(button("预览续办")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "确认续办" })).toBeNull();
  expect(screen.queryByText(/本次处理已完成|开工后可刷新/)).toBeNull();
  expect(screen.queryByText(answer)).toBeNull();
  expect(writes()).toHaveLength(1);
});

const interrupted = { task_id: "failed-task", run_id: "failed-run", task_state: "failed", run_state: "failed",
  error: "模型请求中断，保留已读取的意见。" };

function expectLocalUsage(turn_id: string) {
  const totals = { turns: 1, calls: 1, attempts: 1, priced_attempts: 0, matched_attempts: 0,
    input_tokens: 42, output_tokens: 3, cache_read_tokens: 0, low_usd: null, high_usd: null,
    incomplete: false, billing: "off", billed_usd: null };
  const target = { workspace, session_id: author.session_id, turn_id };
  vi.mocked(rpc).mockResolvedValueOnce({ ...target, team_id: null, with_billing: false, totals, lanes: [{
    stage: "worker", agent_id: null, session_id: author.session_id, models: [model], totals,
  }] });
  return target;
}

async function inspectUsage(label: string, turn_id: string) {
  const target = expectLocalUsage(turn_id);
  fireEvent.click(button(label));
  await within(screen.getByRole("region", { name: label + "明细" })).findByText("完整回执 1/1 轮");
  expect(rpc).toHaveBeenLastCalledWith(props.token, "usage/conversation", target, expect.any(AbortSignal));
}

it.each([false, "retry"] as const)("confirms a linked retry once and reads both attempts' own usage with lost response %s", async lost => {
  const { team, finish, loadSession, reply, beginTurn } = setup("question", lost);
  loadSession.mockImplementation(() => {
    const snapshot = reply(0, "first-turn", true);
    if (team.messages!.length > 1) snapshot.session.events.push(...reply(1).session.events);
    snapshot.sync.event_count = snapshot.session.events.length;
    return snapshot;
  });
  fireEvent.click(await preview());
  const progress = await screen.findByRole("button", { name: "查看处理进度" });
  beginTurn("first-turn", interrupted.task_id, interrupted.run_id);
  finish("interrupted", interrupted);
  expect(screen.queryByRole("button", { name: "预览续办" })).toBeNull();
  fireEvent.click(progress);
  fireEvent.click(await screen.findByRole("button", { name: "预览续办" }));
  const confirm = await screen.findByRole("button", { name: "确认续办" });
  expect(screen.getByText(interrupted.error)).toBeTruthy();
  expect(screen.getByText(/从第 1 次转交续办/)).toBeTruthy();
  expect(screen.getByText(/发送会调用模型并产生用量/)).toBeTruthy();
  expect(screen.getByText(new RegExp(model))).toBeTruthy();
  expect(writes()).toHaveLength(1);
  fireEvent.click(confirm);
  fireEvent.click(confirm);
  await waitFor(() => expect(button("查看处理进度").hasAttribute("disabled")).toBe(false));
  expect(!!screen.queryByText(/转交回执暂时无法核对/)).toBe(!!lost);
  const check = button("查看处理进度");
  expect(screen.queryByRole("button", { name: "预览续办" })).toBeNull();
  expect(screen.queryByRole("button", { name: "确认续办" })).toBeNull();
  expect(writes()).toHaveLength(2);
  expect(writes()[1][2]).toEqual({ ...writes()[0][2], retry_of: "dispatch" });
  beginTurn("clarify", "answer-task", "answer-run");
  finish("completed");
  fireEvent.click(check);
  await screen.findByText(answer);
  expect(screen.getByText(/第 2 次转交 ·/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "预览续办" })).toBeNull();
  fireEvent.click(screen.getByText("此前处理记录 · 1 次"));
  expect(screen.getByText(interrupted.error)).toBeTruthy();
  expect(screen.getAllByText(answer)).toHaveLength(1);
  const reads = () => vi.mocked(rpc).mock.calls.filter(call => call[1] === "usage/conversation").map(call => call[2]);
  expect(reads()).toEqual([]);
  const targets = [expectLocalUsage("first-turn"), expectLocalUsage("clarify")];
  fireEvent.click(button("历次处理用量"));
  const ledger = within(screen.getByRole("region", { name: "历次处理用量明细" }));
  await ledger.findByText("完整回执 2/2 轮");
  expect(ledger.getByText(/输入 84 · 输出 6/)).toBeTruthy();
  expect(ledger.getByText(/第 1 次转交 · 中断/)).toBeTruthy();
  expect(ledger.getByText(/第 2 次转交 · 已完成/)).toBeTruthy();
  expect(ledger.getByText(/不含原交付/)).toBeTruthy();
  fireEvent.click(ledger.getByRole("button", { name: "按请求模型" }));
  expect(ledger.getByText(/2 轮 · 2 次请求/)).toBeTruthy();
  expect(reads()).toEqual(targets);
  await inspectUsage("第 1 次处理用量", "first-turn");
  await inspectUsage("原作者处理用量", "clarify");
  expect(screen.getByLabelText<HTMLInputElement>("合并后标题").value).toBe(edit);
  expect(writes()).toHaveLength(2);
});

it("exposes usage without inferring a reply when cancellation precedes the first model receipt", async () => {
  const { beginTurn, finish, loadSession, reply } = setup("question");
  fireEvent.click(await preview());
  const progress = await screen.findByRole("button", { name: "查看处理进度" });
  beginTurn("cancelled-turn", "cancelled-task", "cancelled-run");
  finish("cancelled", { task_id: "cancelled-task", task_state: "cancelled", run_id: "cancelled-run", run_state: "cancelled" });
  const snapshot = reply(0, "cancelled-turn", true);
  snapshot.session.events.splice(3);
  snapshot.sync.event_count = snapshot.session.events.length;
  loadSession.mockReturnValueOnce(snapshot);
  fireEvent.click(progress);
  await screen.findByText(/本次处理已取消/);
  expect(screen.queryByText(/已取回意见|同轮答复/)).toBeNull();
  await inspectUsage("原作者处理用量", "cancelled-turn");
  expect(writes()).toHaveLength(1);
});

it("resumes only the latest interruption after reopening the review and keeps both prior attempts", async () => {
  const { finish, loadSession, reply } = setup("question");
  fireEvent.click(await preview());
  await screen.findByRole("button", { name: "查看处理进度" });
  const empty = reply();
  empty.session.events = [];
  empty.sync.event_count = 0;
  loadSession.mockReturnValue(empty);
  for (const status of ["failed", "cancelled"] as const) {
    finish(status);
    fireEvent.click(button("刷新审阅"));
    fireEvent.click(await screen.findByRole("button", { name: "查看处理进度" }));
    fireEvent.click(await screen.findByRole("button", { name: "预览续办" }));
    fireEvent.click(await screen.findByRole("button", { name: "确认续办" }));
    await waitFor(() => expect(button("查看处理进度").hasAttribute("disabled")).toBe(false));
  }
  expect(writes().map(call => call[2]?.retry_of)).toEqual([undefined, "dispatch", "dispatch-2"]);
  finish("completed");
  loadSession.mockReturnValueOnce(reply(2));
  fireEvent.click(button("查看处理进度"));
  await screen.findByText(answer);
  fireEvent.click(screen.getByText("此前处理记录 · 2 次"));
  expect(screen.getByText(/本次处理失败 · 原交付已保留/)).toBeTruthy();
  expect(screen.getByText(/本次处理已取消 · 原交付已保留/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "预览续办" })).toBeNull();
  await inspectUsage("历次处理用量", "clarify");
  expect(screen.getByText(/另有 2 次转交未匹配到轮次，未计入合计/)).toBeTruthy();
  expect(screen.getByText(/回执不完整，仅展示可确认的记录/)).toBeTruthy();
});

it("retires the retry preview when a refresh recovers the author's answer", async () => {
  const { finish, loadSession, reply } = setup("question");
  fireEvent.click(await preview());
  const progress = await screen.findByRole("button", { name: "查看处理进度" });
  finish("failed", interrupted);
  loadSession.mockImplementation(() => reply(0, "clarify", true));
  fireEvent.click(progress);
  fireEvent.click(await screen.findByRole("button", { name: "预览续办" }));
  await screen.findByRole("button", { name: "确认续办" });
  loadSession.mockImplementation(() => reply());
  fireEvent.click(button("刷新处理进度"));
  await screen.findByText(answer);
  expect(screen.queryByRole("button", { name: "确认续办" })).toBeNull();
  expect(screen.queryByRole("button", { name: "预览续办" })).toBeNull();
  expect(writes()).toHaveLength(1);
});

it("shows the saved draft after an interruption instead of offering another write", async () => {
  const { finish, loadSession, reply } = setup("revise");
  fireEvent.click(await preview());
  const progress = await screen.findByRole("button", { name: "查看处理进度" });
  finish("interrupted", interrupted);
  loadSession.mockReturnValueOnce(reply(0, "clarify", true));
  fireEvent.click(progress);
  await screen.findByText(/同轮提交第 2 稿/);
  expect(screen.queryByText(answer)).toBeNull();
  expect(screen.queryByRole("button", { name: "预览续办" })).toBeNull();
  expect(button("载入最新版本并保留编辑")).toBeTruthy();
  expect(writes()).toHaveLength(1);
});

it("ignores unrelated terminal events and never treats duplicate or mismatched receipts as success", async () => {
  const { team, finish } = setup("question");
  fireEvent.click(await preview());
  const progress = await screen.findByRole("button", { name: "查看处理进度" });
  finish("completed", { message_id: "earlier-dispatch" });
  fireEvent.click(progress);
  await screen.findByText(/等待本次处理结果/);
  expect(screen.queryByText(/原交付已保留/)).toBeNull();
  finish("completed", { session_id: "other" });
  fireEvent.click(button("刷新处理进度"));
  await screen.findByText(/处理回执不一致/);
  team.events.pop();
  finish("completed", { turn_id: "unrelated" });
  fireEvent.click(button("查看处理进度"));
  await screen.findByText(/与原作者轮次不符/);
  expect(screen.queryByText(answer)).toBeNull();
  team.events.pop();
  finish("completed");
  finish("failed");
  fireEvent.click(button("查看处理进度"));
  await screen.findByText(/处理回执不一致/);
  expect(screen.queryByText(/原交付已保留/)).toBeNull();
  expect(writes()).toHaveLength(1);
});

it("keeps the failed status visible if the session log is unavailable", async () => {
  const { finish, loadSession } = setup("question");
  fireEvent.click(await preview());
  const progress = await screen.findByRole("button", { name: "查看处理进度" });
  finish("failed");
  loadSession.mockImplementationOnce(() => { throw new Error("session unavailable"); });
  fireEvent.click(progress);
  await screen.findByText(/本次处理失败/);
  expect(screen.getByText(/轮次记录不完整/)).toBeTruthy();
  expect(screen.queryByText(answer)).toBeNull();
  expect(writes()).toHaveLength(1);
});

it("reconciles a lost acknowledgement from the team log without resending", async () => {
  const { finish } = setup("revise", true);
  fireEvent.click(await preview());
  await screen.findByRole("button", { name: "查看处理进度" });
  fireEvent.click(button("刷新审阅"));
  finish("completed");
  fireEvent.click(await screen.findByRole("button", { name: "查看处理进度" }));
  await screen.findByText(/同轮提交第 2 稿/);
  expect(screen.getByText(/本次处理已完成 · 原交付已保留/)).toBeTruthy();
  fireEvent.click(button("载入最新版本并保留编辑"));
  await screen.findByRole("button", { name: "按新版重新预览" });
  expect(screen.getByLabelText<HTMLInputElement>("合并后标题").value).toBe(edit);
  expect(screen.queryByRole("button", { name: "发送给原作者" })).toBeNull();
  expect(writes()).toHaveLength(1);
});

it("keeps both review surfaces in the published timeline read-only", async () => {
  setup("question");
  render(<MemoryTimeline token={props.token} workspace={workspace} id={current.id} onBack={vi.fn()} onUpdate={vi.fn()} />);
  fireEvent.click(await screen.findByRole("button", { name: "核对审阅意见" }));
  await screen.findByText(opinion);
  fireEvent.click(button("第 1 稿审阅"));
  await within(screen.getByRole("region", { name: "第 1 稿审阅记录" })).findByText(opinion);
  expect(screen.queryByRole("button", { name: "请原作者处理" })).toBeNull();
  expect(screen.queryByRole("button", { name: "发送给原作者" })).toBeNull();
  expect(writes()).toHaveLength(0);
});

it("keeps approvals informational on a pending draft", async () => {
  setup("approve");
  render(<MemoryProposals {...props} />);
  fireEvent.click(await screen.findByRole("button", { name: "第 1 稿审阅" }));
  await screen.findByText("建议采纳");
  expect(screen.queryByRole("button", { name: "请原作者处理" })).toBeNull();
  expect(writes()).toHaveLength(0);
});

it("still links the author's legacy reply to the reviewed draft in the published timeline", async () => {
  const { team, capabilities } = setup("question");
  fireEvent.click(await preview());
  await screen.findByRole("button", { name: "查看处理进度" });
  cleanup();
  team.status = "completed";
  team.events.pop();
  team.events.pop();
  delete capabilities.proposal_followup;
  render(<MemoryTimeline token={props.token} workspace={workspace} id={current.id} onBack={vi.fn()} onUpdate={vi.fn()} />);
  fireEvent.click(await screen.findByRole("button", { name: "第 1 稿审阅" }));
  fireEvent.click(await screen.findByRole("button", { name: "查看处理进度" }));
  await screen.findByText(answer);
  expect(screen.queryByText(/原交付已保留/)).toBeNull();
  expect(rpc).toHaveBeenCalledWith(props.token, "sessions/get", { id: author.session_id }, expect.any(AbortSignal));
  expect(screen.queryByRole("button", { name: "发送给原作者" })).toBeNull();
  expect(writes()).toHaveLength(1);
});

it("traces the previous request from a newer draft without treating it as a new review or starting a new run", async () => {
  const { team, loadSession } = setup("revise");
  render(<MemoryProposals {...props} />);
  fireEvent.click(await screen.findByRole("button", { name: "第 1 稿审阅" }));
  fireEvent.click(await screen.findByRole("button", { name: "请原作者处理" }));
  fireEvent.click(await screen.findByRole("button", { name: "发送给原作者" }));
  await screen.findByRole("button", { name: "查看处理进度" });
  team.status = "completed";
  fireEvent.click(button("刷新备选方案"));
  fireEvent.click(await screen.findByRole("button", { name: "第 2 稿审阅" }));
  fireEvent.click(await screen.findByText(/上一稿的转交记录/));
  expect(screen.getByText(opinion)).toBeTruthy();
  expect(screen.getByText("本稿暂无可核对的查阅记录。")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "请原作者处理" })).toBeNull();
  expect(loadSession).not.toHaveBeenCalled();
  fireEvent.click(button("查看处理进度"));
  await screen.findByText(/同轮提交第 2 稿/);
  expect(screen.getByText(answer)).toBeTruthy();
  expect(writes()).toHaveLength(1);
});

it("requires the original workspace, intact turn log, unchanged opinion and unique dispatch on every progress refresh", async () => {
  const { team, notice, loadSession, reply } = setup("question");
  fireEvent.click(await preview());
  await screen.findByRole("button", { name: "查看处理进度" });
  const snapshot = reply();
  for (const invalid of [
    { ...snapshot, session: { ...snapshot.session, cwd: "/other" } },
    { ...snapshot, session: { ...snapshot.session, archived: true } },
    { ...snapshot, sync: { ...snapshot.sync, reset: false } },
    { ...snapshot, sync: { ...snapshot.sync, event_count: 0 } },
  ]) {
    loadSession.mockReturnValueOnce(invalid);
    fireEvent.click(button("查看处理进度"));
    await screen.findByText(/轮次记录不完整/);
    expect(screen.queryByText(answer)).toBeNull();
  }
  fireEvent.click(button("查看处理进度"));
  await screen.findByText(answer);
  team.messages!.push({ ...team.messages![0], id: "another" });
  fireEvent.click(button("刷新处理进度"));
  await screen.findByText(/无法唯一匹配/);
  expect(screen.queryByText(answer)).toBeNull();
  team.messages!.pop();
  notice.text = "内容已改";
  fireEvent.click(button("查看处理进度"));
  await screen.findByText(/审阅意见已变化/);
  expect(loadSession).toHaveBeenCalledTimes(5);
  expect(writes()).toHaveLength(1);
});
