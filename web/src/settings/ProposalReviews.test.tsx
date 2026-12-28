import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import type { ProposalReviewTarget } from "../proposalReviews";
import { MemoryNavigation } from "./MemoryNavigation";
import { MemoryProposals } from "./MemoryProposals";
import { MemoryTimeline } from "./MemoryTimeline";
import { ProposalReviews } from "./ProposalReviews";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
vi.mock("./DraftInvitation", () => ({
  DraftInvitation: ({ target }: { target: ProposalReviewTarget }) =>
    <button title={target.updated_at}>邀请审阅第 {target.version} 稿</button>,
}));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/research";
const at = (n: number) => `2026-12-05T00:00:00.00000${n}Z`;
const actor = { kind: "agent", via: "team", team_id: "team", agent_id: "writer", agent_name: "主笔",
  session_id: "author-session", turn_id: "submit" } as const;
const first = { actor, version: 1, title: "统计口径", content: "按签约日", updated_at: at(1) };
const second = { ...first, version: 2, content: "按到账日", updated_at: at(4) };
const current = { id: "note", source: "user", title: "统计口径", content: "按下单日", updated_at: at(0) };
const draft = { id: "draft", name: "财务口径", base_version: 1, base: current,
  versions: [second, first], preview: { ...current, conflicts: [] } };
const pending = { workspace, current, current_version: 1, proposals: [draft] };
const scope = { token: "token", workspace, memoryId: current.id, proposalId: draft.id, disabled: false,
  pendingVersions: draft.versions };
const props = { token: scope.token, workspace, id: current.id, onBack: vi.fn(), onChange: vi.fn(), onMerged: vi.fn() };
const directory = { conversations: [{ id: "team", kind: "team" }] };
const target = (v: typeof first) => ({ id: current.id, proposal_id: draft.id, version: v.version, updated_at: v.updated_at,
  author_id: actor.agent_id, author_session_id: actor.session_id });
const event = (v: typeof first, kind: string, value = {}) => ({
  agent_id: "reader", kind, at: at(v.version === 1 ? 2 : 5), message: JSON.stringify({
    ...target(v), session_id: "audit", turn_id: "read-" + v.version, ...value,
  }),
});
const opinion = "请改为实际到账日。\n核对跨月订单。";
const message = { id: "m", from: "reader", to: actor.agent_id, kind: "notice", session_id: "audit",
  turn_id: "read-1", text: opinion, at: at(3), data: { type: "aris.proposal_review", id: current.id,
    proposal_id: draft.id, version: first.version, updated_at: first.updated_at, verdict: "revise" } };
const team = { id: "team",
  agents: [{ id: actor.agent_id, session_id: actor.session_id, name: actor.agent_name },
    { id: "reader", session_id: "audit", name: "复核" }, { id: "backup", session_id: "other", name: "复核" }],
  events: [
    event(first, "proposal_read"),
    event(first, "proposal_review", { verdict: "revise", tunnel_id: "channel", message_id: "m" }),
    event(second, "proposal_read"),
    event(second, "proposal_read", { updated_at: at(7), turn_id: "same-version-wrong-time" }),
  ],
  tunnels: [{ id: "channel", participants: ["reader", actor.agent_id], messages: [message] }],
};
const button = (name: string) => screen.getByRole("button", { name });
const destination = { kind: "team", id: team.id, origin: { agent: "reader", session: "audit", tunnel: "channel", message: "m",
  proposalReview: { target: target(first), turn: "read-1" } } };

it("loads only the requested draft and separates a new read from the earlier opinion", async () => {
  const open = vi.fn();
  vi.mocked(rpc).mockResolvedValueOnce(pending).mockResolvedValueOnce({ team }).mockResolvedValueOnce({ team })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ team });
  render(<MemoryNavigation.Provider value={{ busy: false, open }}><MemoryProposals {...props} /></MemoryNavigation.Provider>);
  const latest = await screen.findByRole("button", { name: "第 2 稿审阅" });
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(latest);
  await screen.findByText("1 位队友查阅 · 0 条意见");
  expect(screen.getByText("复核（reader）")).toBeTruthy();
  expect(screen.getByText("暂无审阅意见")).toBeTruthy();
  expect(button("邀请审阅第 2 稿").title).toBe(second.updated_at);
  expect(screen.queryByText(/请改为/)).toBeNull();
  expect(rpc).toHaveBeenNthCalledWith(2, scope.token, "teams/inspect", { id: team.id, workspace }, expect.any(AbortSignal));
  fireEvent.click(screen.getByText("查看方案修改记录"));
  fireEvent.change(screen.getByLabelText("选择方案稿次"), { target: { value: "1" } });
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(button("第 1 稿审阅"));
  const old = within(screen.getByRole("region", { name: "第 1 稿审阅记录" }));
  await old.findByText("建议修改");
  expect(old.getByText(/请改为/).textContent).toBe(opinion);
  expect(old.queryByText(/邀请审阅/)).toBeNull();
  expect(old.getByText("1 位队友查阅 · 1 条意见")).toBeTruthy();
  fireEvent.click(old.getByText("查看审阅通道"));
  await waitFor(() => expect(open).toHaveBeenCalledWith(scope.token, workspace, destination, undefined, expect.any(AbortSignal)));
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual([
    "projectMemory/proposals", "teams/inspect", "teams/inspect", "projects/history", "teams/inspect",
  ]);
});

it("refuses to open a channel if a role was replaced between reading and navigation", async () => {
  const open = vi.fn();
  const replaced = { ...team, agents: team.agents.map(row => row.id === "reader" ? { ...row, session_id: "new" } : row) };
  vi.mocked(rpc).mockResolvedValueOnce({ team }).mockResolvedValueOnce(directory).mockResolvedValueOnce({ team: replaced });
  render(<MemoryNavigation.Provider value={{ busy: false, open }}><ProposalReviews scope={scope} version={first} /></MemoryNavigation.Provider>);
  fireEvent.click(button("第 1 稿审阅"));
  fireEvent.click(await screen.findByText("查看审阅通道"));
  await screen.findByText(/原审阅通道或角色会话已变化/);
  expect(open).not.toHaveBeenCalled();
  expect(screen.queryByText(/请改为/)).toBeNull();
});

it("keeps review evidence scoped to the selected proposal during a joint merge", async () => {
  const alternate = { ...draft, id: "other", name: "销售口径" };
  vi.mocked(rpc).mockResolvedValueOnce({ ...pending, proposals: [alternate, draft] }).mockResolvedValueOnce({ team });
  render(<MemoryProposals {...props} />);
  fireEvent.click(await screen.findByText("合并多个方案"));
  const other = screen.getByRole("checkbox", { name: "选择方案 · 销售口径" }).closest<HTMLElement>(".jp-pick")!;
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(within(other).getByText("第 2 稿审阅"));
  await within(other).findByText("本稿暂无可核对的查阅记录。");
  expect(screen.queryByText(/复核（reader）/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("never routes a new invitation to a replaced, archived, or mismatched author", async () => {
  const replaced = { ...team, agents: team.agents.map(row => row.id === "writer" ? { ...row, session_id: "new" } : row) };
  vi.mocked(rpc).mockResolvedValueOnce({ team: replaced }).mockResolvedValueOnce({ team: { ...team, archived: true } })
    .mockResolvedValueOnce({ team: { ...team, id: "other-team" } });
  render(<ProposalReviews scope={scope} version={second} />);
  fireEvent.click(button("第 2 稿审阅"));
  await screen.findByText(/原作者会话已变化/);
  expect(screen.queryByText(/邀请审阅/)).toBeNull();
  fireEvent.click(button("刷新第 2 稿审阅"));
  await screen.findByText(/来源会话已归档/);
  expect(screen.queryByText(/邀请审阅/)).toBeNull();
  fireEvent.click(button("刷新第 2 稿审阅"));
  await screen.findByText(/无法核对这份方案的原团队/);
  expect(screen.queryByText(/邀请审阅/)).toBeNull();
});

it("keeps mixed or incomplete draft histories read-only", async () => {
  const user = { ...first, actor: { kind: "user", via: "panel" } } as const;
  for (const pendingVersions of [[second, user], [second], [second, { ...first, actor: { ...actor, session_id: "previous" } }]]) {
    vi.mocked(rpc).mockResolvedValueOnce({ team });
    const view = render(<ProposalReviews scope={{ ...scope, pendingVersions }} version={second} />);
    fireEvent.click(button("第 2 稿审阅"));
    await screen.findByText("暂无审阅意见");
    expect(screen.queryByText(/邀请审阅/)).toBeNull();
    view.unmount();
  }
});

it("cancels in-flight reads on collapse and on a change of workspace", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  const view = render(<ProposalReviews scope={scope} version={first} />);
  const toggle = button("第 1 稿审阅");
  fireEvent.click(toggle);
  fireEvent.click(toggle);
  expect(vi.mocked(rpc).mock.calls[0][3]?.aborted).toBe(true);
  fireEvent.click(toggle);
  view.rerender(<ProposalReviews scope={{ ...scope, workspace: "/elsewhere" }} version={first} />);
  expect(vi.mocked(rpc).mock.calls[1][3]?.aborted).toBe(true);
  await act(async () => finish({ team }));
  expect(screen.queryByText(/请改为/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it.each([false, true])("uses each retained submission's own timestamp after merge and rollback (graph %s)", async initialGraph => {
  const open = vi.fn();
  const user = { kind: "user", via: "panel" };
  const entry = { ...current, content: "合并改定", updated_at: at(7) };
  const origin = { ...draft, creator: actor, author: actor, version: second.version, adjusted: true };
  const versions = [
    { entry: { ...entry, updated_at: at(9) }, version: 4, actor: user, action: "rollback", restored_from: 2 },
    { entry: { ...entry, content: "后续版本", updated_at: at(8) }, version: 3, actor: user, action: "edited" },
    { entry, version: 2, actor: user, action: "edited", proposal: origin },
    { entry: current, version: 1, actor: user, action: "created" },
  ];
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions });
  if (initialGraph) vi.mocked(rpc).mockResolvedValueOnce({ workspace, id: current.id,
    latest_version: 4, latest_updated_at: at(9), incomplete: false, deleted: false, rows: [] });
  vi.mocked(rpc).mockResolvedValueOnce({ team }).mockResolvedValueOnce({ team })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ team });
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>
    <MemoryTimeline token={scope.token} workspace={workspace} id={current.id} onUpdate={vi.fn()} onBack={vi.fn()}
      initialGraph={initialGraph} />
  </MemoryNavigation.Provider>);
  if (initialGraph) fireEvent.click(await screen.findByText("查看稿次和回执"));
  fireEvent.click(await screen.findByText("第 2 稿审阅"));
  await screen.findByText("暂无审阅意见");
  expect(screen.queryByText(/邀请审阅/)).toBeNull();
  fireEvent.click(screen.getByText("查看方案修改记录"));
  fireEvent.change(screen.getByLabelText("选择方案稿次"), { target: { value: "1" } });
  fireEvent.click(button("第 1 稿审阅"));
  fireEvent.click(await screen.findByText("查看审阅通道"));
  await waitFor(() => expect(open).toHaveBeenCalledWith(scope.token, workspace, destination, undefined, expect.any(AbortSignal)));
  expect(screen.queryByText(/邀请审阅/)).toBeNull();
});
