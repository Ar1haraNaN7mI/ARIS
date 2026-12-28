import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { BranchProgress } from "./BranchProgress";
import type { BranchNote, BranchProgress as Report, BranchSubmission } from "./settings/branchProgressModel";
import type { Team, TeamAgent } from "./teamTypes";

vi.mock("./api", async original => ({ ...await original<typeof import("./api")>(), rpc: vi.fn() }));
const request = vi.mocked(rpc);
afterEach(() => { cleanup(); request.mockReset(); });

const stamp = "2026-11-25T18:20:00.103891Z";
const at = "2026-11-26T18:20:00.103893Z";
const branch = "月报";
const notes = ["汇率", "结算日", "费用", "说明", "折扣"].map((title, i) => ({
  title, id: "note-" + i, updated_at: stamp,
}));
const plan = { branch, notes, peer: true };
const worker = (id: string, name: string): TeamAgent => ({
  id, name, session_id: "s-" + id, role: name, profile_id: "profile", prompt: "", status: "completed",
  files: [], depends_on: [],
});
const record = { id: notes[0].id, proposal_id: "p1", version: 1, updated_at: at, author_id: "a", author_session_id: "s-a",
  session_id: "s-b", turn_id: "reader" };
const review = { ...record, message_id: "msg", tunnel_id: "tunnel", verdict: "revise" };
const team: Team = {
  id: "one", name: "独立任务", goal: "原任务的私密说明", status: "completed", created_at: stamp,
  agents: [worker("a", "财务"), worker("b", "审校")], handoffs: [], files: [], checkpoints: [],
  events: [
    { at, kind: "proposal_read", agent_id: "b", message: JSON.stringify(record) },
    { at, kind: "proposal_review", agent_id: "b", message: JSON.stringify(review) },
  ],
  tunnels: [{ id: "tunnel", status: "closed", topic: "审阅", participants: ["a", "b"], created_at: at, updated_at: at,
    messages: [{ id: "msg", kind: "notice", from: "b", to: "a", seq: 1, text: "请补充汇率依据",
      session_id: "s-b", turn_id: "reader", at, data: { ...review, type: "aris.proposal_review" } }] }],
};
const draft: BranchSubmission = { id: "p1", name: "财务方案", base_version: 2,
  versions: [{ version: 1, updated_at: at, actor: { kind: "agent", via: "team", team_id: team.id,
    session_id: "s-a", agent_id: "a", model: "KEI 分配模型" } }] };
function note(i: number, state: BranchNote["state"] = "current", drafts: BranchSubmission[] = []): BranchNote {
  return { id: notes[i].id, state, current_version: 2, drafts };
}
const report: Report = {
  workspace: "/repo", team_id: "one", branch, other_drafts: 2,
  notes: [note(0, "current", [draft]), note(1), note(2), note(3, "changed"), note(4, "withdrawn")],
};
const props = () => ({
  workspace: "/repo", token: "local", team, plan, paused: false, disabled: false,
  onTunnel: vi.fn(), onAgent: vi.fn(), onPrepare: vi.fn(),
});
function click(name: string | RegExp) { fireEvent.click(screen.getByRole("button", { name })); }
function toggle() { click(/分支投稿 · 月报/); }
async function open() { await screen.findByText("已交 1/5"); toggle(); }

it("counts notes once, shows verified reviews and narrows the list before navigating to a lane or tunnel", async () => {
  const panel = props();
  request.mockResolvedValue(report);
  render(<BranchProgress {...panel} />);
  await open();
  expect(screen.getByText("指派模型 KEI 分配模型")).toBeTruthy();
  expect(screen.getByText("请补充汇率依据")).toBeTruthy();
  expect(screen.getByText(/另有 2 份待合并/)).toBeTruthy();
  expect(screen.getByText("已移出或放弃")).toBeTruthy();
  click("待核对 2");
  expect(screen.getAllByRole("listitem")).toHaveLength(2);
  expect(screen.queryByText("汇率")).toBeNull();
  expect(screen.queryByText(/准备补交/)).toBeNull();
  click("审阅跟进 1");
  click("查看角色 · 财务");
  expect(panel.onAgent).toHaveBeenCalledWith("a");
  toggle();
  click("查看审校对第 1 稿的审阅对话");
  expect(panel.onTunnel).toHaveBeenCalledWith("tunnel", "msg");
  expect(panel.onPrepare).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledOnce();
});

it("separates older opinions from a newer pending draft and keeps the author jump specific", async () => {
  const next = { ...draft, versions: [{ ...draft.versions[0], version: 2, updated_at: "2026-12-04T01:00:00Z" }, ...draft.versions] };
  request.mockResolvedValue({ ...report, notes: [note(0, "current", [next]), ...report.notes.slice(1)] });
  render(<BranchProgress {...props()} />);
  await open();
  expect(screen.getByText("新稿待复审")).toBeTruthy();
  const previous = screen.getByText("旧稿审阅 · 1 条");
  expect(screen.getByText("请补充汇率依据").closest("details")).toBe(previous.closest("details"));
  expect(screen.queryByText("审阅跟进 1")).toBeNull();
});

it("distinguishes merged versions from a fully submitted branch, including parallel drafts for the same note", async () => {
  const panel = props();
  const selected = { ...plan, notes: notes.slice(0, 1) };
  const both = [draft, { ...draft, id: "p2", name: "汇率方案" }];
  const merged = both.map(d => ({ ...d, branch_batch: "batch", merged_version: 3 }));
  request.mockResolvedValueOnce({ ...report, notes: [note(0, "current", both)] })
    .mockResolvedValueOnce({ ...report, notes: [{ ...note(0, "changed", merged), current_version: 3 }] });
  render(<BranchProgress {...panel} plan={selected} />);
  await screen.findByText("已交 1/1");
  expect(screen.queryByText("全部已合并")).toBeNull();
  click("刷新投稿进度");
  await screen.findByText("全部已合并");
  toggle();
  expect(screen.getAllByText("已合并至 v3")).toHaveLength(2);
  expect(screen.queryByText(/准备补交/)).toBeNull();
});

it("checks once more and drafts only omissions valid in both snapshots, without sending", async () => {
  const panel = props();
  request.mockResolvedValueOnce(report).mockResolvedValueOnce({ ...report, notes: [
    note(0, "current", [draft]), note(1, "current", [{ ...draft, id: "p2" }]), note(2), note(3), note(4, "withdrawn"),
  ] });
  render(<BranchProgress {...panel} />);
  await open();
  click("准备补交 2 条");
  await waitFor(() => expect(panel.onPrepare).toHaveBeenCalledOnce());
  const text = panel.onPrepare.mock.calls[0][0] as string;
  expect(JSON.parse(text.split("\n")[1])).toEqual({ branch, notes: [notes[2]] });
  expect(text).toContain("review_draft");
  for (const part of [notes[0].id, notes[1].id, notes[3].id, notes[4].id, team.goal, "请补充汇率依据", "/repo"])
    expect(text).not.toContain(part);
  expect(request.mock.calls.map(call => call[1])).toEqual(["projectMemory/branchProgress", "projectMemory/branchProgress"]);
});

it("keeps a no-review request unchanged and never includes stale, removed or unavailable notes", async () => {
  const panel = props();
  request.mockResolvedValue({ ...report, notes: [note(0, "deleted"), note(1), note(2, "unavailable"),
    note(3, "changed"), note(4, "withdrawn")] });
  render(<BranchProgress {...panel} plan={{ ...plan, peer: false }} />);
  await screen.findByText("已查到 0/5");
  toggle();
  click("准备补交 1 条");
  await waitFor(() => expect(panel.onPrepare).toHaveBeenCalledOnce());
  const text = panel.onPrepare.mock.calls[0][0] as string;
  expect(JSON.parse(text.split("\n")[1])).toEqual({ branch, notes: [notes[1]] });
  expect(text).not.toContain("review_draft");
});

it("reports a changed checklist without triggering a follow-up when no displayed note remains missing", async () => {
  const panel = props();
  request.mockResolvedValueOnce(report).mockResolvedValueOnce({ ...report, notes: [
    note(0, "current", [draft]), note(1, "changed"), note(2, "deleted"), ...report.notes.slice(3),
  ] });
  render(<BranchProgress {...panel} />);
  await open();
  click("准备补交 2 条");
  await screen.findByText(/待交清单已变化/);
  expect(panel.onPrepare).not.toHaveBeenCalled();
  expect(screen.queryByText(/准备补交/)).toBeNull();
});

it.each(["workspace", "disabled", "closed", "paused"] as const)("discards a late preparation on %s", async change => {
  const panel = props();
  let finish!: (report: Report) => void;
  request.mockResolvedValueOnce(report).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const view = render(<BranchProgress {...panel} />);
  await open();
  click("准备补交 2 条");
  if (change === "closed") toggle();
  else view.rerender(<BranchProgress {...panel} {...(change === "workspace" ? { workspace: "/other" } : { [change]: true })} />);
  await act(async () => finish(report));
  expect(panel.onPrepare).not.toHaveBeenCalled();
});

it("never drafts during a live run and clears counts on a mismatched report", async () => {
  const panel = props();
  request.mockResolvedValueOnce(report).mockResolvedValueOnce({ ...report, team_id: "another" });
  const view = render(<BranchProgress {...panel} team={{ ...team, status: "running" }} />);
  await open();
  expect(screen.queryByText(/准备补交/)).toBeNull();
  click("刷新投稿进度");
  await screen.findByRole("alert");
  expect(screen.queryByText(/已交 1/)).toBeNull();
  expect(screen.queryByText("汇率")).toBeNull();
  view.rerender(<BranchProgress {...panel} team={{ ...team, archived: true }} />);
  expect(screen.queryByLabelText("分支投稿进度")).toBeNull();
});
