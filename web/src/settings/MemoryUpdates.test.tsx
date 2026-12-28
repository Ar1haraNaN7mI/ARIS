import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import type { ImpactRow } from "./MemoryImpact";
import { MemoryNavigation } from "./MemoryNavigation";
import { ProjectMemory } from "./ProjectMemory";
import type { Delivery } from "./inboxItems";
import { selectUpdates, updateIndex, type Reader, type Updates } from "./updateIndex";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/project";
const at = "2026-12-01T14:30:07.000001Z";
const note = { id: "month", title: "月报口径", version: 3, updated_at: at, deleted: false };
const other = { ...note, id: "price", title: "定价规则" };
const role = { agent_id: "editor", session_id: "sid" };
const team: Delivery = {
  team_id: "monthly", name: "财务", archived: false, revision: "rev", plan: [role, { agent_id: "copy", session_id: "s2" }],
  lanes: [{ ...role, name: "主笔", files: ["report.md"], status: "affected",
    memories: [{ id: note.id, version: 1, relation: "cited", change: "memory_updated" }] },
    { agent_id: "copy", session_id: "s2", name: "校对", status: "affected", files: ["brief.md"],
      memories: [{ id: note.id, version: null, relation: "downstream", change: "downstream" }] }],
};
const old: ImpactRow = {
  kind: "team", ...role, agent_name: "主笔", name: team.name, id: team.team_id, version: 1, at, archived: false,
  turn_id: "old", assistant_id: "then", model_id: "kei-model", provided: false, searched: false, cited: true, active: false, delivery: false,
};
const head: ImpactRow = { ...old, version: 3, assistant_id: "fresh", turn_id: "new", searched: true, cited: false };
const direct: Reader = { note_id: note.id, status: "current", previous: old, latest: head, current: head };
const chat: ImpactRow = { ...head, kind: "chat", id: "chat", session_id: "chat", name: "一对一",
  agent_id: undefined, agent_name: undefined, searched: false, provided: true };
const shared = { ...chat, version: 2, turn_id: "via", assistant_id: "read", provided: false, via_results: [{
  team_name: "来源队", agent_name: "作者", agent_id: "a", turn_id: "t", session_id: "provider",
  team_id: "source", result_id: "doc", saved_at: at, relation: "searched" as const, files: ["prices.csv"],
}] };
const pending: Reader = { note_id: other.id, status: "pending", previous: shared, latest: chat, current: chat };
const report: Updates = { workspace, generated_at: at, incomplete: false, warnings: [],
  notes: [note, other], teams: [team], readers: [direct, pending] };
const snapshot = { workspace, entries: [], inject: true, generate: true };
const sameNames = { ...report, teams: [team, { ...team, team_id: chat.id, revision: "shared" }] };
const open = vi.fn();
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const search = () => screen.getByRole<HTMLInputElement>("searchbox", { name: "搜索查阅与交付记录" });
const change = (text: string) => fireEvent.change(search(), { target: { value: text } });
const chooseNote = (id: string) => fireEvent.change(screen.getByRole("combobox", { name: "按项目记忆筛选" }), { target: { value: id } });
const panel = (path = workspace) => <MemoryNavigation.Provider value={{ open, busy: false }}>
  <ProjectMemory workspace={path} token="t" /></MemoryNavigation.Provider>;
async function show(value = report) {
  vi.mocked(rpc).mockResolvedValueOnce(snapshot).mockResolvedValueOnce(value);
  const view = render(panel());
  fireEvent.click(await screen.findByText("更新中心", { selector: "button:enabled" }));
  await screen.findByRole("group", { name: "筛选更新记录" });
  return view;
}

it("limits counts, all-results selection and the estimate to the exact reminded team until cleared", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(sameNames);
  render(<ProjectMemory token="t" workspace={workspace}
    attention={{ workspace, page: "updates", conversation: { kind: "team", id: chat.id } }} />);
  await screen.findByRole("group", { name: "筛选更新记录" });
  expect(button("待核对 2").getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByRole("article", { name: "财务 · chat" })).toBeTruthy();
  expect(screen.queryByText("一对一")).toBeNull();
  expect(screen.queryByText("财务 · monthly")).toBeNull();
  expect(screen.queryByText("自动复核项目记忆")).toBeNull();
  click("全选当前结果 · 1");
  vi.mocked(rpc).mockRejectedValueOnce(new Error("测试估算"));
  await act(async () => { click("预估所选团队用量与费用"); });
  expect(rpc).toHaveBeenLastCalledWith("t", "teams/estimateInbox", {
    revisions: [{ team_id: chat.id, revision: "shared" }], with_billing: false,
  }, expect.any(AbortSignal));
  click("查看全部会话");
  expect(button("待核对 5").getAttribute("aria-pressed")).toBe("true");
  expect(button("全选当前结果 · 2")).toBeTruthy();
  expect(screen.queryByText(/估算清单/)).toBeNull();
  expect(screen.getByText("一对一")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("keeps chat scope after refresh, including when the pending receipt disappears and the team ID still matches", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(sameNames).mockResolvedValueOnce({ ...sameNames, readers: [direct] })
    .mockResolvedValueOnce({ ...snapshot, workspace: "/other" });
  const attention = { workspace, page: "updates", conversation: { kind: "chat", id: chat.id } } as const;
  const view = render(<ProjectMemory token="t" workspace={workspace} attention={attention} />);
  await screen.findByText("一对一");
  expect(button("待核对 1").getAttribute("aria-pressed")).toBe("true");
  expect(screen.queryByRole("checkbox")).toBeNull();
  click("刷新更新中心");
  await screen.findByText("此会话已无待处理事项。");
  expect(button("待核对 0")).toBeTruthy();
  expect(screen.queryByRole("article")).toBeNull();
  expect(screen.queryByRole("checkbox")).toBeNull();
  view.rerender(<ProjectMemory token="b" workspace="/other" attention={attention} />);
  expect(await screen.findByText("/other")).toBeTruthy();
  expect(screen.queryByText("查看全部会话")).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith("b", "projectMemory/list", {}, expect.any(AbortSignal));
});

it("keeps a new search separate from a stale delivery and shows a dependent role without inventing a receipt", async () => {
  await show();
  const group = within(screen.getByRole("article", { name: "财务" }));
  expect(group.getByText("已检索或引用当前版")).toBeTruthy();
  expect(group.getByText("v3 · 主动检索")).toBeTruthy();
  expect(group.getAllByText("交付 · 待更新")).toHaveLength(2);
  expect(group.getByText("report.md")).toBeTruthy();
  expect(group.getByText("连带影响")).toBeTruthy();
  expect(group.queryByRole("button", { name: /查看回执 · 校对/ })).toBeNull();
  expect(button("全部 3")).toBeTruthy();
  expect(button("待核对 3")).toBeTruthy();
  click("已查当前版 1");
  expect(screen.queryByText("一对一")).toBeNull();
  expect(screen.queryByText("brief.md")).toBeNull();
  expect(screen.getByText("report.md")).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual(["projectMemory/list", "projectMemory/updates"]);
});

it("offers one complete batch per team, clears choices on filter and never estimates archived or context-only work", async () => {
  await show({ ...report, teams: [team, team, { ...team, team_id: "archived", name: "旧队", archived: true }] });
  click("全选当前结果 · 1");
  expect(screen.getByText("估算清单 · 1 个团队 · 2 个角色")).toBeTruthy();
  expect(button("预估所选团队用量与费用")).toBeTruthy();
  chooseNote(other.id);
  expect(screen.queryByRole("checkbox")).toBeNull();
  expect(screen.queryByRole("region", { name: "批量更新交付" })).toBeNull();
  chooseNote("");
  expect(screen.getByRole<HTMLInputElement>("checkbox").checked).toBe(false);
  click("已归档 2");
  expect(screen.queryByRole("checkbox")).toBeNull();
  expect(screen.queryByRole("button", { name: /查看交付依赖/ })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("uses full role identities for joins and excludes stale or unrelated evidence from a matching team", () => {
  const replaced = { ...head, session_id: "recreated" };
  const another = { ...head, id: "second", session_id: "remote" };
  const data = updateIndex({ ...report, readers: [
    { ...direct, current: replaced, latest: replaced, previous: null },
    { ...direct, current: another, latest: another, previous: null },
    { ...direct, current: replaced },
  ] });
  expect(data.warnings).toHaveLength(1);
  expect(data.groups.map(g => g.name)).toEqual(["财务 · monthly", "财务 · second"]);
  expect(data.groups[0].items).toHaveLength(3);
  const current = selectUpdates(data, { filter: "current", query: "财务", note: "" });
  expect(current.groups.map(g => g.items[0].session)).toEqual(["recreated", "remote"]);
  expect(current.teams).toHaveLength(0);
  expect(current.groups.every(g => !g.items[0].lane)).toBe(true);
});

it("finds a prior publication, opens its exact answer and does not upgrade fresh prompt delivery to a read", async () => {
  await show();
  change("prices.csv");
  expect(button("待核对 1")).toBeTruthy();
  expect(button("已查当前版 0")).toBeTruthy();
  expect(screen.getByText("未见当前版查阅记录")).toBeTruthy();
  expect(screen.getByText("v3 · 仅系统提供")).toBeTruthy();
  click("查看回执 · 独立聊天 · 定价规则");
  fireEvent.click(screen.getByText("经项目成果 · 1 份"));
  expect(screen.getByText("来源队 · 作者")).toBeTruthy();
  expect(button("查看当时的成果")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [{ kind: "chat", id: "chat" }] });
  fireEvent.click(screen.getAllByRole("button", { name: "查看回答" })[0]);
  await waitFor(() => expect(open).toHaveBeenCalledWith("t", workspace, {
    kind: "chat", id: "chat", origin: { session: "chat", assistant: "read", agent: undefined },
  }, undefined, expect.any(AbortSignal)));
});

const author = { via: "panel", kind: "user" };
const entry = { id: note.id, title: note.title, content: "按出库日", source: "user", updated_at: at };
const history = { workspace, versions: [
  { version: 3, entry, action: "edited", actor: author },
  { version: 1, entry: { ...entry, content: "按签收日", updated_at: "2026-10-01T11:30:07Z" }, action: "created", actor: author },
] };
const sync = {
  workspace, revision: "r", profiles: [], can_review: true, scheduler_enabled: true,
  day: "2026-12-01", paused: false, spent_usd: 0.01, budget_usd: 1, model: "review", profile_id: "mock",
  notes: [{ ...note, enabled: true, after_version: 1, status: "complete", result: {
    at, version: 3, model: "review", estimated_usd: 0.01, reserved: false, summary: "复核交付日期",
    checks: [{ id: "D1", kind: "delivery", conversation: "财务", role: "校对", relation: "downstream",
      files: ["brief.md"], versions: [1, 2], agent_id: "copy", reason: "摘要口径过期", action: "核对出库日期" }],
  } }],
};

it.each(["reviews", "accepted", "sync"] as const)("opens %s once; returning to updates restores the normal view", async page => {
  vi.mocked(rpc).mockResolvedValueOnce(report).mockResolvedValueOnce(sync)
    .mockResolvedValueOnce(snapshot).mockResolvedValueOnce(report);
  render(<ProjectMemory token="t" workspace={workspace} attention={{ workspace, page }} />);
  if (page !== "sync") {
    const select = await screen.findByLabelText<HTMLSelectElement>("按处理状态筛选");
    expect(select.value).toBe(page === "accepted" ? "accepted" : "open");
    click("返回复核设置");
  }
  await screen.findByRole("group", { name: "逐条设置自动复核" });
  expect(button("自动复核项目记忆").getAttribute("aria-expanded")).toBe("true");
  click("自动复核项目记忆");
  click("返回项目记忆");
  fireEvent.click(await screen.findByText("更新中心", { selector: "button:enabled" }));
  await screen.findByRole("group", { name: "筛选更新记录" });
  expect(button("自动复核项目记忆").getAttribute("aria-expanded")).toBe("false");
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual([
    "projectMemory/updates", "projectMemory/sync", "projectMemory/list", "projectMemory/updates",
  ]);
});
async function selectComparison(versions = history.versions) {
  await show();
  change("report.md");
  vi.mocked(rpc).mockResolvedValueOnce(sync).mockResolvedValueOnce({ workspace, versions });
  click("自动复核项目记忆");
  fireEvent.click(await screen.findByText(/最近复核 · v3 · 1 条建议/));
  expect(button("对比 v2 与 v3 · D1")).toBeTruthy();
  click("对比 v1 与 v3 · D1");
}

it("compares a specific prior input of a downstream review and returns to that card", async () => {
  await selectComparison([history.versions[0], { ...history.versions[0], version: 2,
    entry: { ...entry, updated_at: "2026-11-01T11:30:07Z", content: "按发货日" } }, history.versions[1]]);
  expect((await screen.findByText("原稿依据")).closest("button")?.getAttribute("aria-expanded")).toBe("true");
  expect(screen.getByText("复核依据").closest("button")?.textContent).toContain("v3");
  expect(screen.getByText("内容 · v1").nextElementSibling?.textContent).toBe("按签收日");
  expect(screen.getByText("内容 · v3").nextElementSibling?.textContent).toBe("按出库日");
  expect(button("回滚到 v1")).toBeTruthy();
  vi.mocked(rpc).mockResolvedValueOnce(report).mockResolvedValueOnce(sync);
  click("返回更新中心");
  const target = await screen.findByRole("button", { name: "对比 v1 与 v3 · D1" });
  expect(target.closest("details")?.open).toBe(true);
  expect(document.activeElement).toBe(target);
  expect(search().value).toBe("report.md");
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual([
    "projectMemory/list", "projectMemory/updates", "projectMemory/sync", "projectMemory/history",
    "projectMemory/updates", "projectMemory/sync",
  ]);
});

it.each([
  [history.versions[0]], [...history.versions, history.versions[1]],
  [{ ...history.versions[0], version: 4 }, ...history.versions],
])("does not compare against changed or ambiguous KEI review inputs %#", async (...versions) => {
  await selectComparison(versions);
  expect((await screen.findByRole("alert")).textContent).toContain("复核时的记忆版本已不可用");
  expect(screen.queryByText("原稿依据")).toBeNull();
  expect(screen.queryByText("复核依据")).toBeNull();
});

it("opens a pinned historical publication revision and returns to the same filters with refreshed evidence", async () => {
  await show();
  chooseNote(note.id);
  change("report.md");
  click("交付受影响 1");
  vi.mocked(rpc).mockResolvedValueOnce(history).mockResolvedValueOnce({ ...report, teams: [] });
  click("交付依据 v1 · 月报口径 · 主笔 · 明确引用");
  expect(await screen.findByText("按签收日")).toBeTruthy();
  expect(button("与当前版本 v3 对比")).toBeTruthy();
  click("返回更新中心");
  await screen.findByRole("group", { name: "筛选更新记录" });
  expect(search().value).toBe("report.md");
  expect(button("交付受影响 0").getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByRole<HTMLSelectElement>("combobox", { name: "按项目记忆筛选" }).value).toBe(note.id);
  expect(screen.queryByText("report.md")).toBeNull();
  click("清除筛选");
  expect(screen.getByText(chat.name)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(4);
});

it("rejects changed heads and cross-project refreshes and never exposes the wrong body", async () => {
  await show();
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [{ ...history.versions[0], version: 4 }, history.versions[1]] })
    .mockResolvedValueOnce({ ...report, workspace: "/another" });
  click("会话记录 v1 · 月报口径 · 主笔 · 明确引用");
  expect((await screen.findByRole("alert")).textContent).toContain("记忆版本已变化");
  expect(screen.queryByText("按签收日")).toBeNull();
  click("返回更新中心");
  expect((await screen.findByRole("alert")).textContent).toContain("项目已切换");
  expect(screen.queryByText("财务")).toBeNull();
});

it("drops the old center and aborts a read in flight when switching projects", async () => {
  const view = await show();
  let finish!: (value: Updates) => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...snapshot, workspace: "/another" });
  click("刷新更新中心");
  const signal = vi.mocked(rpc).mock.calls.at(-1)?.[3];
  view.rerender(panel("/another"));
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(report));
  expect(screen.queryByText("主笔")).toBeNull();
  expect(screen.queryByRole("group", { name: "筛选更新记录" })).toBeNull();
});

it("marks mixed, deleted, indirect, and archived separately and keeps a partial report usable", async () => {
  const current = { ...shared, version: note.version, id: "via", session_id: "via" };
  const past = { ...chat, version: 1, archived: true };
  const absent = { ...other, id: "deleted", deleted: true };
  await show({ ...report, notes: [note, absent], incomplete: true, teams: [], readers: [
    { ...direct, status: "mixed" },
    { note_id: note.id, latest: current, current, status: "indirect", previous: null },
    { note_id: absent.id, latest: past, current: null, status: "deleted", previous: past },
  ] });
  expect(screen.getByRole("status").textContent).toContain("部分记录不完整");
  expect(button("待核对 1")).toBeTruthy();
  click("经成果收到 1");
  expect(screen.getByText("经成果收到当前版")).toBeTruthy();
  click("已归档 1");
  expect(screen.getByText("记忆已删除")).toBeTruthy();
  click("查看回执 · 独立聊天 · 定价规则");
  expect(screen.queryByRole("button", { name: "查看回答" })).toBeNull();
});

it("routes review to the earlier reader and never starts a request or sends the note body", async () => {
  await show();
  click("查看回执 · 独立聊天 · 定价规则");
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [{ kind: "chat", id: "chat" }] });
  click("回到原回答准备复核");
  await waitFor(() => expect(open).toHaveBeenCalledWith("t", workspace, {
    kind: "chat", id: "chat", origin: { session: "chat", assistant: "read", agent: undefined,
      memoryCheck: { id: other.id, version: 3, updated_at: at, turn_id: "via", seenVersion: 2 } },
  }, undefined, expect.any(AbortSignal)));
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual(["projectMemory/list", "projectMemory/updates", "projects/history"]);
});

const olderAt = "2026-11-06T01:02:03.006001Z";
const resolved = { workspace, references: [
  { id: note.id, title: "统计方式", updated_at: olderAt, version: 1, content: "以签约为准", current: false },
  { id: note.id, title: note.title, updated_at: at, version: 3, content: "以结算为准", current: true },
] };
const answer = (row: ImpactRow, text: string, date: string) => [
  { type: "turn_start", id: row.turn_id, at },
  { type: "assistant_message", id: row.assistant_id, text, at, reasoning: "内部内容" },
  { type: "memory_trace", id: "trace-" + row.turn_id, at, turn_id: row.turn_id, assistant_id: row.assistant_id,
    references: [{ id: note.id, updated_at: date, provided: false, searched: row.searched, cited: row.cited }] },
  { type: "assistant_message", id: "irrelevant-" + row.turn_id, at, text: "无关总结" },
  { type: "turn_end", id: row.turn_id, at },
];
const both = [...answer(old, "本月签约 32 家", olderAt), ...answer(head, "本月结算 28 家", at)];
const roster = { team: { id: team.team_id, agents: [{ id: role.agent_id, session_id: role.session_id }] } };
function local(events = both, versions = resolved) {
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [{ kind: "team", id: team.team_id }] })
    .mockResolvedValueOnce(roster).mockResolvedValueOnce({ session: { cwd: workspace, id: role.session_id, events } })
    .mockResolvedValueOnce(versions);
}

function bill(turn: string, input: number, amount?: number) {
  const totals = { turns: 1, calls: 1, attempts: 1, input_tokens: input, output_tokens: 40, cache_read_tokens: 0,
    incomplete: false, priced_attempts: 0, low_usd: null, high_usd: null, billing: amount == null ? "off" : "matched",
    matched_attempts: amount == null ? 0 : 1, billed_usd: amount ?? null };
  return { workspace, session_id: role.session_id, turn_id: turn, team_id: null, with_billing: amount != null, totals,
    lanes: [{ session_id: role.session_id, models: ["gpt"], totals }] };
}

it("compares only the exact earlier and current answers and reconciles both turns with KEI only by explicit action", async () => {
  await show();
  click("查看回执 · 主笔 · 月报口径");
  local();
  fireEvent.click(await screen.findByText("对比两次回答与用量", {}, { timeout: 5000 }));
  const diff = await screen.findByText("对应回答 · v1");
  expect(diff.nextElementSibling?.textContent).toBe("本月签约 32 家");
  expect(screen.getByText("对应回答 · v3").nextElementSibling?.textContent).toBe("本月结算 28 家");
  expect(screen.getByText("记忆标题 · v1").nextElementSibling?.textContent).toBe("统计方式");
  expect(screen.getByText("记忆正文 · v3").nextElementSibling?.textContent).toBe("以结算为准");
  expect(screen.queryByText(/无关总结|内部内容/)).toBeNull();
  expect(vi.mocked(rpc).mock.calls.at(-1)?.[2]).toEqual({ references: [
    { id: note.id, updated_at: olderAt }, { id: note.id, updated_at: at },
  ] });
  vi.mocked(rpc).mockResolvedValueOnce(bill("old", 170)).mockResolvedValueOnce(bill("new", 120));
  click("对比两轮用量");
  await screen.findByText(/输入 -50/);
  expect(vi.mocked(rpc).mock.calls.slice(-2).map(c => c[2])).toEqual(["old", "new"].map(turn_id =>
    ({ workspace, session_id: role.session_id, turn_id })));
  vi.mocked(rpc).mockResolvedValueOnce(bill("old", 170, 0.12)).mockResolvedValueOnce(bill("new", 120, 0.08));
  click("用 KEI Key 核对所列轮次");
  await screen.findByText(/KEI 额度折算 −\$0\.04/);
  expect(vi.mocked(rpc).mock.calls.slice(-2).map(c => c[2])).toEqual(["old", "new"].map(turn_id =>
    ({ workspace, session_id: role.session_id, turn_id, with_billing: true })));
});

it("keeps usage attached to one turn when two answers share the turn", async () => {
  const same = { ...head, turn_id: old.turn_id };
  await show({ ...report, readers: [{ ...direct, current: same, latest: same }] });
  click("查看回执 · 主笔 · 月报口径");
  local([...both.slice(0, 3), ...answer(same, "更新后的回答", at).slice(1)]);
  fireEvent.click(await screen.findByText("对比两次回答与用量"));
  vi.mocked(rpc).mockResolvedValueOnce(bill("old", 50));
  fireEvent.click(await screen.findByText("同一轮回答 · 查看本轮用量"));
  await screen.findByText("请求模型 · gpt");
  expect(vi.mocked(rpc).mock.calls.filter(c => c[1] === "usage/conversation")).toHaveLength(1);
});

it.each([
  ["结束记录缺失", both.slice(0, -1), resolved],
  ["旧记录位于新回答之后", [...both.slice(5), ...both.slice(0, 5)], resolved],
  ["重复回答编号", [...both, both[1]], resolved],
  ["旧版时间戳仅相差一微秒", both, { workspace, references: [{ ...resolved.references[0], updated_at: olderAt.replace("001Z", "002Z") }, resolved.references[1]] }],
  ["记忆再次更新", both, { workspace, references: [resolved.references[0], { ...resolved.references[1], current: false }] }],
] as const)("hides stale answers and blocks KEI comparisons for %s", async (_, events, revisions) => {
  await show();
  click("查看回执 · 主笔 · 月报口径");
  local([...events], { ...revisions, references: [...revisions.references] });
  fireEvent.click(await screen.findByText("对比两次回答与用量"));
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByText(/本月签约|本月结算/)).toBeNull();
  expect(screen.queryByText("对比两轮用量")).toBeNull();
  expect(vi.mocked(rpc).mock.calls.filter(c => c[1] === "usage/conversation")).toHaveLength(0);
});

it("opens a single note's readers and comes back to the selected entry", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...snapshot, entries: [entry] }).mockResolvedValueOnce(report);
  render(panel());
  fireEvent.click(await screen.findByText(entry.title));
  click("查阅情况");
  await screen.findByRole("group", { name: "筛选更新记录" });
  expect(screen.getByRole<HTMLSelectElement>("combobox", { name: "按项目记忆筛选" }).value).toBe(note.id);
  expect(screen.queryByText(chat.name)).toBeNull();
  expect(button("全部 2")).toBeTruthy();
  click("返回项目记忆");
  expect(screen.getByText(entry.content)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("quotes the full team once and rechecks the receipts only after a confirmed update completes", async () => {
  await show();
  const totals = { calls: 1, attempts: 1, input_tokens: 45, output_tokens: 20, cache_read_tokens: 10,
    matched_attempts: 0, billed_usd: null, low_usd: 0.01, high_usd: 0.02, priced_roles: 1, roles: 1, usage_roles: 1, billed_roles: 0 };
  const all = { ...totals, roles: 2, attempts: 2, calls: 2, priced_roles: 2, usage_roles: 2, low_usd: 0.02, high_usd: 0.04 };
  const memories = [{ id: note.id, updated_at: note.updated_at }];
  const revision = { team_id: team.team_id, revision: team.revision };
  const quoted = { ...revision, name: team.name, memories, totals: all,
    lanes: team.plan.map((lane, i) => ({ ...lane, ...totals, name: team.lanes[i].name, model: "gpt", previous_model: "gpt",
      turn_id: "reader-" + i, pricing: "token", billing_attempts: 1, billing: "not_requested" })) };
  const estimate = { workspace, generated_at: at, inbox: true, memory_id: null, latest_updated_at: null, incomplete: false,
    with_billing: false, skipped_teams: 0, pricing: "ready", teams: [quoted], totals: all };
  const queue = { workspace, inbox: true, memory_id: "", latest_updated_at: "", id: "q", created_at: at, updated_at: at,
    status: "completed", concurrency: 2, budget_usd: null, high_usd: 0.04,
    items: [{ ...revision, name: team.name, memories, roles: 2, high_usd: 0.04, message: "", status: "completed" }] };
  change("report.md");
  click("待核对 1");
  click("全选当前结果 · 1");
  vi.mocked(rpc).mockResolvedValueOnce(estimate).mockResolvedValueOnce({ queue }).mockResolvedValueOnce({ ...report, teams: [] });
  click("预估所选团队用量与费用");
  expect(await screen.findByText("本次派发名单 · 财务")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("t", "teams/estimateInbox", { revisions: [revision], with_billing: false }, expect.any(AbortSignal));
  fireEvent.click(screen.getByRole("button", { name: /开始更新所选/ }));
  await screen.findByText("暂无匹配的记录。");
  expect(search().value).toBe("report.md");
  expect(button("待核对 0").getAttribute("aria-pressed")).toBe("true");
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual([
    "projectMemory/list", "projectMemory/updates", "teams/estimateInbox", "teams/startInboxQueue", "projectMemory/updates",
  ]);
  expect(vi.mocked(rpc).mock.calls[3][2]).toEqual({ revisions: [revision], concurrency: 2, budget_usd: null });
});

it("rechecks the publication roster before jumping to a team with changed sessions", async () => {
  await show();
  const directory = { conversations: [{ id: team.team_id, kind: "team" }] };
  const impact = { workspace, team_id: team.team_id, revision: team.revision, lanes: team.plan };
  vi.mocked(rpc).mockResolvedValueOnce(directory).mockResolvedValueOnce({ impact: { ...impact,
    lanes: [role, { ...team.plan[1], session_id: "new-session" }] } }).mockResolvedValueOnce(directory).mockResolvedValueOnce({ impact });
  click("查看交付依赖 · 财务");
  expect((await screen.findByRole("alert")).textContent).toContain("角色会话已变化");
  expect(open).not.toHaveBeenCalled();
  click("查看交付依赖 · 财务");
  await waitFor(() => expect(open).toHaveBeenCalledWith("t", workspace, {
    kind: "team", id: team.team_id, origin: { dependencies: { workspace, revision: team.revision, roles: team.plan } },
  }, undefined, expect.any(AbortSignal)));
});
