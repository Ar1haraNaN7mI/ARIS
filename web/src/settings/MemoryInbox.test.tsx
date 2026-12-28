import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryNavigation } from "./MemoryNavigation";
import { ProjectMemory } from "./ProjectMemory";
import type { Delivery, Inbox, InboxAuthorReview } from "./inboxItems";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/market";
const at = "2026-12-05T11:22:33Z";
const entry = { id: "a", title: "渠道口径", content: "只统计自然流量", updated_at: at, source: "user" };
const related = { ...entry, id: "b", title: "营销口径" };
const removed = { ...entry, id: "c", title: "旧预算" };
const issue = { id: "conflict", kind: "conflict" as const, entry_id: entry.id, related_id: related.id, reason: "是否统计付费流量" };
const snapshot = { workspace, entries: [entry, related], review: { issues: [issue] }, inject: true, generate: true };
const author = { kind: "agent", via: "chat", agent_name: "分析师" } as const;
const candidate = { id: "p", entry_id: "a", name: "普通建议", base_version: 1, version: 2,
  updated_at: at, creator: author, author, conflicts: [] };
const conflict = { ...candidate, id: "p2", name: "更新口径", conflicts: ["content" as const] };
const firstRole = { agent_id: "r", session_id: "s" };
const extra = { agent_id: "writer", session_id: "other" };
const team: Delivery = {
  team_id: "t", name: "渠道复盘", archived: false, revision: "rev", plan: [firstRole, extra],
  lanes: [{ ...firstRole, name: "调研", files: ["report.md"], status: "affected",
    memories: [{ id: entry.id, version: 1, relation: "cited", change: "memory_updated" }] }],
};
const supplied: Delivery = { ...team, team_id: "u", name: "仅供对照", plan: [],
  lanes: [{ ...team.lanes[0], files: [], status: "review",
    memories: [{ id: "c", version: 2, relation: "provided", change: "memory_provided" }] }] };
const inbox: Inbox = { workspace, generated_at: at, incomplete: false, warnings: [],
  notes: [entry, related, removed].map(row => ({ ...row, version: 3, deleted: row.id === "c" })),
  proposals: [candidate, conflict], issues: [issue, issue],
  teams: [team, team, supplied, { ...team, name: "待补参", team_id: "v", blocked: "待人工补充" },
    { ...team, name: "终止投放", team_id: "w", archived: true }],
};
const panel = <ProjectMemory token="t" workspace={workspace} />;
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const search = () => screen.getByRole<HTMLInputElement>("searchbox", { name: "搜索待审事项" });
const find = (term: string) => fireEvent.change(search(), { target: { value: term } });
const open = vi.fn();
async function show(value: Inbox = inbox) {
  vi.mocked(rpc).mockResolvedValueOnce(snapshot).mockResolvedValueOnce(value);
  const result = render(<MemoryNavigation.Provider value={{ open, busy: false }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText("待审中心", { selector: "button:enabled" }));
  await screen.findByRole("group", { name: "筛选待审事项" });
  return result;
}

const previous = { action: "created", actor: author, version: 1, entry: { ...entry, updated_at: "old", content: "全部流量" } };
const head = { action: "edited", actor: { kind: "user", via: "panel" }, version: 3, entry };
const history = { workspace, versions: [head, previous] };
const deliveries = { ...inbox, issues: [], proposals: [], teams: [team] };

const owner = { kind: "agent", via: "team", team_id: "t", session_id: "writer", agent_id: "w", agent_name: "主笔" } as const;
const submission: InboxAuthorReview = {
  team_id: "t", team_name: "渠道复盘", author_name: "主笔", author_id: "w", author_session_id: "writer",
  reviewer_name: "预算复核", reviewer_id: "r", tunnel_id: "first", message_id: "review", dispatch_id: "dispatch",
  archived: false, attempts: 2, at, updated_at: at, official_updated_at: at, verdict: "question", status: "failed", version: 2,
};
const transferred = (author_reviews: InboxAuthorReview[]) => ({ ...deliveries, proposals: [
  { ...candidate, creator: owner, author: owner, author_reviews },
] });

it("counts one proposal and one affected team while filtering each notice separately", async () => {
  await show(transferred([
    submission,
    { ...submission, tunnel_id: "next", dispatch_id: "new", version: 1, reviewer_name: "质量复核",
      updated_at: "2026-11-01T00:00:00Z", verdict: "revise", status: "cancelled" },
    { ...submission, message_id: "third", dispatch_id: "older", official_updated_at: "2026-11-01T00:00:00Z" },
  ]));
  expect(screen.getByText(/共 2 项 · 涉及 1 个团队/)).toBeTruthy();
  click("审阅跟进 3");
  expect(button("备选方案 1")).toBeTruthy();
  expect(screen.queryByRole("region", { name: "批量更新交付" })).toBeNull();
  click("未完成 1");
  expect(screen.getAllByText("处理失败")).toHaveLength(1);
  expect(screen.queryByText("已取消")).toBeNull();
  click("已有新稿 1");
  expect(screen.getByText("已有第 2 稿")).toBeTruthy();
  expect(screen.getByText("已取消")).toBeTruthy();
  click("正式版已更新 1");
  expect(screen.getByText("正式版已更新")).toBeTruthy();
  click("全部意见 3");
  find("质量复核");
  expect(button("审阅跟进 1")).toBeTruthy();
  expect(screen.getByText("质量复核 → 主笔")).toBeTruthy();
  expect(screen.queryByText("预算复核 → 主笔")).toBeNull();
  find("dispatch");
  expect(screen.getByText("预算复核 → 主笔")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("keeps an archived team's review visible without offering a dispatch or a transcript lookup", async () => {
  await show(transferred([{ ...submission, archived: true }]));
  click("审阅跟进 1");
  click("团队已归档 1");
  expect(screen.getByText(/请先在项目栏恢复会话/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "查看意见与进度" })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("isolates a forked chain and a malformed receipt without suppressing another review", async () => {
  await show(transferred([submission, { ...submission, dispatch_id: "fork" },
    { ...submission, at: "broken", message_id: "bad" },
    { ...submission, reviewer_name: "校对", message_id: "ok", dispatch_id: "valid", status: "completed" }]));
  expect(screen.getByText(/部分作者转交记录不完整/)).toBeTruthy();
  click("审阅跟进 1");
  expect(screen.getByText("校对 → 主笔")).toBeTruthy();
  expect(screen.queryByText("预算复核 → 主笔")).toBeNull();
  expect(button("对照方案 · 普通建议")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("keeps two publication receipts under one selectable project memory change", async () => {
  const lane = team.lanes[0];
  const source = { result_id: "read-1", team_id: "upstream", team_name: "渠道统计", agent_id: "a",
    agent_name: "原稿作者", turn_id: "turn", session_id: "s", saved_at: at, files: ["metrics.csv"], relation: "cited" as const };
  const linked = (result: typeof source) => ({ ...team, lanes: [{ ...lane, memories: [
    { ...lane.memories[0], relation: "result" as const, via_results: [result] },
  ] }] });
  await show({ ...deliveries, teams: [linked(source), linked({ ...source, result_id: "read-2", team_name: "外部渠道" }), linked(source)] });
  for (const term of ["经项目成果", "渠道统计", "外部渠道", "原稿作者", "metrics.csv", "read-1"]) {
    find(term);
    expect(button("查看 v1 · 渠道口径 · 经项目成果")).toBeTruthy();
  }
  fireEvent.click(screen.getByText("经项目成果 · 2 份"));
  expect(screen.getByText("渠道统计 · 原稿作者")).toBeTruthy();
  expect(screen.getByText("外部渠道 · 原稿作者")).toBeTruthy();
  expect(screen.getByRole("region", { name: "批量更新交付" })).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it.each([
  ["cited", "明确引用"], ["searched", "主动检索"], ["provided", "仅系统提供"], ["result", "经项目成果"],
] as const)("opens exactly the %s version, focuses it and returns to the same inbox filter", async (relation, label) => {
  const lane = team.lanes[0];
  const value = { ...deliveries, teams: [{ ...team,
    lanes: [{ ...lane, memories: [{ ...lane.memories[0], relation }] }] }] };
  await show(value);
  vi.mocked(rpc).mockResolvedValueOnce(history).mockResolvedValueOnce(value);
  find("report.md");
  click("可更新 1");
  click("查看 v1 · 渠道口径 · " + label);
  const compare = await screen.findByRole("button", { name: "与当前版本 v3 对比" });
  const selected = screen.getByText("v1").closest("button");
  expect(selected?.getAttribute("aria-expanded")).toBe("true");
  expect(selected?.textContent).toContain(label);
  expect(document.activeElement).toBe(selected);
  expect(screen.getByText(previous.entry.content)).toBeTruthy();
  fireEvent.click(compare);
  expect(screen.getByText("内容 · v3").nextElementSibling?.textContent).toBe(entry.content);
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/history", { id: "a" }, expect.any(AbortSignal));
  click("返回待审中心");
  await screen.findByText(team.name);
  expect(search().value).toBe("report.md");
  expect(button("可更新 1").getAttribute("aria-pressed")).toBe("true");
});

it.each([
  { ...history, workspace: "/another" },
  { workspace, versions: [head, { ...previous, entry: related }] },
  { workspace, versions: [{ ...head, version: 4 }, previous] },
  { workspace, versions: [{ ...head, action: "deleted" }, previous] },
  { workspace, versions: [{ ...head, entry: { ...entry, updated_at: "other" } }, previous] },
  { workspace, versions: [head, { ...previous, version: 2 }] },
  { workspace, versions: [head, { ...previous, action: "deleted" }] },
  { workspace, versions: [head, previous, previous] },
])("does not open a different version or enable rollback for stale delivery history %#", async stale => {
  await show(deliveries);
  vi.mocked(rpc).mockResolvedValueOnce(stale);
  click("查看 v1 · 渠道口径 · 明确引用");
  expect((await screen.findByRole("alert")).textContent).toContain("返回待审中心刷新");
  expect(screen.queryByRole("button", { name: /回滚到/ })).toBeNull();
  expect(screen.queryByText(entry.content)).toBeNull();
  expect(screen.queryByText(previous.entry.content)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("omits version jumps for indirect links, unknown notes and invalid version numbers", async () => {
  const lane = team.lanes[0];
  const link = lane.memories[0];
  await show({ ...deliveries, teams: [{ ...team, lanes: [{ ...lane, memories: [
    { ...link, relation: "downstream", version: null, change: "downstream" },
    { ...link, version: 0 }, { ...link, version: 4 }, { ...link, id: "missing" }, { ...link, id: "c", version: 3 },
  ] }] }] });
  expect(screen.queryByRole("button", { name: /查看 v/ })).toBeNull();
  expect(button("版本历史 · 渠道口径")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("restores a live historical version of a deleted note using the observed head, then displays the new revision", async () => {
  await show({ ...deliveries, teams: [supplied] });
  const old = { ...previous, version: 2, entry: { ...removed, updated_at: "earlier" } };
  const deleted = { ...head, action: "deleted", entry: removed };
  const restored = { ...removed, updated_at: "restored" };
  const next = { ...head, action: "rollback", restored_from: 2, version: 4, entry: restored };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [deleted, old] })
    .mockResolvedValueOnce({ ...snapshot, entries: [restored], entry: restored })
    .mockResolvedValueOnce({ workspace, versions: [next, deleted, old] })
    .mockResolvedValueOnce({ workspace, id: removed.id, latest_version: 4, latest_updated_at: restored.updated_at, teams: [] });
  click("查看 v2 · 旧预算 · 仅系统提供");
  fireEvent.click(await screen.findByRole("button", { name: "回滚到 v2" }));
  const top = (await screen.findByText("v4")).closest("button");
  expect(top?.getAttribute("aria-expanded")).toBe("true");
  expect(screen.queryByText(/返回待审中心刷新/)).toBeNull();
  expect(rpc).toHaveBeenNthCalledWith(4, "t", "projectMemory/rollback",
    { workspace, id: "c", version: 2, updated_at: removed.updated_at }, expect.any(AbortSignal));
});

it("only scans after clicking, prioritizes conflicting submissions and counts each issue and team once", async () => {
  await show();
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual(["projectMemory/list", "projectMemory/inbox"]);
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/inbox", {}, expect.any(AbortSignal));
  expect(screen.getByText(/共 7 项 · 涉及 4 个团队/)).toBeTruthy();
  expect(screen.getAllByRole("article")[0].textContent).toContain("更新口径");
  expect(screen.getByText(issue.reason)).toBeTruthy();
  expect(screen.getByText("全队 2 个角色待更新")).toBeTruthy();
  expect(screen.getByText(/仅系统提供表示/)).toBeTruthy();
  expect(button("预估用量与费用")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "查看交付依赖 · 终止投放" })).toBeNull();
  click("只核对 2");
  expect(screen.getAllByRole("article")).toHaveLength(2);
  expect(screen.queryByText("预估用量与费用")).toBeNull();
  find("仅系统提供");
  expect(screen.getAllByRole("article")).toHaveLength(1);
  expect(screen.getByText("仅供对照")).toBeTruthy();
  find("report.md");
  click("可更新 1");
  expect(screen.getByText("渠道复盘")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

const plan = {
  id: conflict.id, name: conflict.name, base_version: 1, base: entry,
  versions: [{ ...entry, title: "新投稿", actor: author, version: 2 }],
  preview: { ...entry, conflicts: ["content"] },
};
const view = { workspace, current: entry, current_version: 3, proposals: [plan] };
it("targets exactly one proposal without replacing its note count and returns to the same search", async () => {
  await show();
  vi.mocked(rpc).mockResolvedValueOnce(view).mockResolvedValueOnce(inbox);
  click("备选方案 2");
  find("更新口径");
  click("对照方案 · 更新口径");
  await screen.findByText("更新口径 · 第 2 稿");
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/proposals", { id: "a", proposal_id: "p2" }, expect.any(AbortSignal));
  click("返回待审中心");
  expect(await screen.findByText("更新口径")).toBeTruthy();
  expect(search().value).toBe("更新口径");
  expect(button("备选方案 1").getAttribute("aria-pressed")).toBe("true");
  click("返回项目记忆");
  expect(screen.queryByText("1 个待合并方案")).toBeNull();
});

it.each([
  { ...view, proposals: [{ ...plan, id: "p" }] },
  { ...view, current_version: 4 },
  { ...view, current: { ...entry, updated_at: "different" } },
  { ...view, proposals: [{ ...plan, versions: [{ ...plan.versions[0], version: 3 }] }] },
])("never replaces a stale inbox target with another draft or revision %#", async invalid => {
  await show();
  vi.mocked(rpc).mockResolvedValueOnce(invalid);
  click("对照方案 · 更新口径");
  await screen.findByText(/方案或正式版已更新/);
  expect(screen.queryByText("预览合并")).toBeNull();
  expect(screen.queryByText("编辑方案")).toBeNull();
});

it("checks both revisions before opening a review issue and restores the filter after handling it", async () => {
  await show();
  vi.mocked(rpc).mockResolvedValueOnce({ ...snapshot, entries: [entry, { ...related, updated_at: "newer" }] })
    .mockResolvedValueOnce(snapshot).mockResolvedValueOnce(inbox);
  click("整理提醒 1");
  click("处理记忆 · 渠道口径");
  await screen.findByText(/记忆或整理提醒已变化/);
  click("处理记忆 · 营销口径");
  await screen.findByText("忽略提醒");
  expect(screen.getByRole<HTMLInputElement>("searchbox", { name: "搜索项目记忆" }).value).toBe("营销口径");
  click("返回待审中心");
  await screen.findByText(issue.reason);
  expect(button("整理提醒 1").getAttribute("aria-pressed")).toBe("true");
});

it("offers only history for deleted records and no note controls for missing ones", async () => {
  await show({ ...inbox, proposals: [], issues: [], teams: [supplied], warnings: ["部分交付暂不可读"], incomplete: true });
  expect(screen.getByText("部分交付暂不可读")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /处理记忆/ })).toBeNull();
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [
    { version: 3, action: "deleted", actor: { kind: "user", via: "panel" }, entry: removed },
  ] }).mockResolvedValueOnce({ ...inbox, proposals: [], issues: [], teams: [supplied], notes: [] });
  click("版本历史 · 旧预算");
  await screen.findByText("删除前的内容");
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/history", { id: "c" }, expect.any(AbortSignal));
  click("返回待审中心");
  await screen.findByText(/部分记忆已缺失/);
  expect(screen.queryByRole("button", { name: /版本历史|处理记忆/ })).toBeNull();
});

it("requests the whole team estimate on click and rejects a quote omitting an unrelated planned role", async () => {
  await show();
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, with_billing: false,
    teams: [{ team_id: "t", revision: "rev", lanes: [firstRole] }] });
  click("预估用量与费用");
  await screen.findByText(/估算与当前交付不一致/);
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith("t", "teams/estimateRefresh", {
    id: "t", revision: "rev", with_billing: false,
  }, expect.any(AbortSignal));
});

it("verifies workspace, full plan sessions, archive status and revision before passing the preview to the team", async () => {
  await show();
  const directory = { conversations: [{ kind: "team", id: "t" }] };
  const impact = { workspace, team_id: "t", revision: "rev", lanes: [firstRole, extra] };
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [{ kind: "team", id: "t", archived: true }] })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ impact: { ...impact, revision: "other" } })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ impact: { ...impact, lanes: [firstRole, { ...extra, session_id: "moved" }] } })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ impact });
  const inspect = () => click("查看交付依赖 · 渠道复盘");
  inspect();
  await screen.findByText(/团队已移除或归档/);
  inspect();
  await screen.findByText(/团队交付版本已变化/);
  inspect();
  await screen.findByText(/交付对应的角色会话已变化/);
  expect(open).not.toHaveBeenCalled();
  inspect();
  await waitFor(() => expect(open).toHaveBeenCalledExactlyOnceWith("t", workspace, {
    kind: "team", id: "t", origin: { dependencies: { workspace, revision: "rev", roles: [firstRole, extra] } },
  }, undefined, expect.any(AbortSignal)));
});

it("aborts the pending project scan and ignores a late response from the old workspace", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(snapshot).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ workspace: "/next", entries: [] }).mockResolvedValueOnce(inbox);
  const view = render(panel);
  fireEvent.click(await screen.findByText("待审中心", { selector: "button:enabled" }));
  const signal = vi.mocked(rpc).mock.calls[1][3];
  view.rerender(<ProjectMemory token="next" workspace="/next" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(inbox));
  fireEvent.click(await screen.findByText("待审中心", { selector: "button:enabled" }));
  await screen.findByText(/项目已切换/);
  expect(screen.queryByText("渠道复盘")).toBeNull();
});
