import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { ProjectMemory } from "./ProjectMemory";
import { MemoryNavigation } from "./MemoryNavigation";
import { MemoryTimeline } from "./MemoryTimeline";
import type { DecisionLog } from "./reviewDecision";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:\\project";
const panel = <ProjectMemory token="current" workspace={workspace} />;
const agent = { kind: "agent", via: "team", agent_name: "视觉设计", agent_id: "art-4", team_name: "品牌升级", team_id: "team-7",
  session_id: "chat-2", session_name: "视觉规范", model: "example-model" };
const user = { kind: "user", via: "panel" };
const created = { version: 1, action: "created", actor: agent, entry: { id: "colour", source: "agent", title: "主题色",
  content: "默认天青色\n用于按钮", updated_at: "2026-10-08T07:20:05.000001Z" } };
const edited = { version: 2, action: "edited", actor: user, entry: { ...created.entry, title: "品牌色", source: "user",
  content: "默认墨蓝色\n用于按钮", updated_at: "2026-10-08T07:20:05.000002Z" } };
const deleted = { version: 3, action: "deleted", actor: user, entry: { ...edited.entry, updated_at: "2026-10-08T07:20:05.000003Z" } };
const legacy = { version: 1, action: "legacy", actor: { kind: "unknown", via: "legacy" },
  entry: { ...created.entry, title: "旧项目约定", id: "previous", content: "保留旧版原文" } };
const initial = { workspace, entries: [edited.entry], inject: true, generate: true };
const empty = { ...initial, entries: [] };
const evidence = { kind: "decision", topic: "供应商筛选", tunnel_id: "tunnel-04", message_id: "proposal-8",
  related_id: "accept-9", from_name: "资料整理", to_name: "采购审查", at: "2026-10-08T07:19:04Z" };
const directory = { conversations: [{ id: agent.team_id, kind: "team" }] };
const save = { ...created, actor: { ...agent, turn_id: "writer-turn" } };
const writeLabel = "写入当轮模型回执";
const detail = (path = workspace) => <MemoryTimeline token="current" workspace={path}
  id={created.entry.id} onBack={vi.fn()} onUpdate={vi.fn()} />;

const review = { id: created.entry.id, version: created.version, updated_at: created.entry.updated_at };
const reviewTimeline = (stamp = review) => <MemoryTimeline token="current" workspace={workspace}
  id={created.entry.id} delivery={{ review: stamp }} fromUpdates onBack={vi.fn()} onUpdate={vi.fn()} />;

const decision: DecisionLog = {
  id: edited.entry.id, version: 2, updated_at: edited.entry.updated_at, reviewed_at: "2026-10-08T08:00:00Z",
  model: "review-model", returned_model: "actual-model",
  check: { id: "D1", conversation: "秋季活动", role: "美术编辑", agent_id: "painter", kind: "delivery",
    versions: [1], files: ["poster.svg"], relation: "direct", reason: "海报仍用天青色。", action: "核对主视觉。" },
  events: [
    { sequence: 1, at: "2026-10-08T08:30:00.000001Z", status: "deferred", via: "cli", note: "等待美术反馈" },
    { sequence: 2, at: "2026-10-08T08:30:00.000002Z", status: "accepted", via: "panel", note: "门店物料同步更新" },
  ],
};
const sameText = { ...edited, version: 3, action: "rollback", restored_from: 2,
  entry: { ...edited.entry, updated_at: "2026-10-08T09:00:00Z" } };

const confirmed = { ...edited, action: "confirmed", actor: { ...user, via: "chat", session_id: "review-chat",
  session_name: "品牌定稿" }, entry: { ...created.entry, source: "user", updated_at: edited.entry.updated_at } };
const restoredConfirmation = { ...sameText, entry: { ...confirmed.entry, updated_at: sameText.entry.updated_at } };

it("keeps the confirming chat and agent's original write distinct through a rollback and writer filters", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restoredConfirmation, confirmed, save] })
    .mockResolvedValueOnce({ conversations: [{ kind: "chat", id: "review-chat" }] })
    .mockResolvedValueOnce(directory);
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{detail()}</MemoryNavigation.Provider>);
  expect(await screen.findByText(/内容来自 v1 · 视觉设计/)).toBeTruthy();
  expect(screen.getByText(/v2 确认 · 用户 · 独立聊天 · 品牌定稿/)).toBeTruthy();
  expect(screen.getByText(writeLabel)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByText("打开确认会话"));
  await waitFor(() => expect(open).toHaveBeenCalledWith("current", workspace,
    { kind: "chat", id: "review-chat", origin: { session: "review-chat" } }, undefined, expect.any(AbortSignal)));
  fireEvent.click(screen.getByText("打开来源会话"));
  await waitFor(() => expect(open).toHaveBeenLastCalledWith("current", workspace, {
    kind: "team", id: agent.team_id, origin: { session: agent.session_id, agent: agent.agent_id,
      write: { turn: save.actor.turn_id, id: save.entry.id, updatedAt: save.entry.updated_at } },
  }, undefined, expect.any(AbortSignal)));

  const search = screen.getByLabelText("搜索记忆历史");
  fireEvent.change(search, { target: { value: "review-chat" } });
  expect(screen.queryByText("创建")).toBeNull();
  expect(screen.getByText("回滚至 v2")).toBeTruthy();
  fireEvent.click(screen.getByText("用户确认"));
  expect(screen.getByText("打开确认会话")).toBeTruthy();
  expect(screen.getByText("打开来源会话")).toBeTruthy();
  fireEvent.change(search, { target: { value: agent.session_id } });
  expect(screen.getByText("创建")).toBeTruthy();
  expect(screen.getByText("用户确认")).toBeTruthy();
  expect(screen.getByText("回滚至 v2")).toBeTruthy();
  const writer = screen.getByLabelText("按修改人筛选历史");
  const agentOption = within(writer).getByRole<HTMLOptionElement>("option", { name: /视觉设计/ });
  fireEvent.change(writer, { target: { value: agentOption.value } });
  expect(screen.getByText("创建")).toBeTruthy();
  expect(screen.queryByText("用户确认")).toBeNull();
  expect(screen.queryByText("回滚至 v2")).toBeNull();
});

it("keeps the attribution offline when the confirming chat is missing and the writing team archived", async () => {
  const open = vi.fn();
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [confirmed, save] })
    .mockResolvedValueOnce({ conversations: [{ id: "other", kind: "chat", name: confirmed.actor.session_name }] })
    .mockResolvedValueOnce({ conversations: [{ ...directory.conversations[0], archived: true }] });
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{detail()}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText("打开确认会话"));
  await screen.findByText(/找不到来源会话/);
  fireEvent.click(screen.getByText(writeLabel));
  await screen.findByText(/来源会话已归档/);
  expect(screen.getByText(/内容来自 v1 · 视觉设计/)).toBeTruthy();
  expect(screen.getByText(/v2 确认 · 用户/)).toBeTruthy();
  expect(open).not.toHaveBeenCalled();
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual(["projectMemory/history", "projects/history", "projects/history"]);
});

it("keeps decision chronology, roles and model receipts with the exact reviewed version, never its rollback", async () => {
  const second = { ...decision, check: { ...decision.check, kind: "answer", id: "A1", role: "分析师",
    files: [], relation: "cited", reason: "旧回答引用了第一版。", action: "核对数据。" }, events: decision.events.slice(0, 1) };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [sameText, edited, created], decisions: [decision, second] });
  render(detail());
  const badge = await screen.findByText("复核记录 3 条");
  expect(badge.closest("button")?.textContent).toContain("v2");
  expect(screen.getByText("回滚至 v2").closest("button")?.textContent).not.toContain("复核记录");
  expect(screen.queryByText("等待美术反馈")).toBeNull();
  fireEvent.click(badge);
  const logs = within(screen.getByRole("region", { name: "KEI 复核记录" }));
  expect(logs.getByText(/回答 A1 · 秋季活动 · 分析师/)).toBeTruthy();
  const summary = logs.getByText(/交付 D1 · 秋季活动 · 美术编辑/);
  expect(summary.textContent).toContain("已采纳");
  fireEvent.click(summary);
  expect(logs.getByText("对比 v1 → v2 · poster.svg")).toBeTruthy();
  expect(logs.getByText("海报仍用天青色。")).toBeTruthy();
  expect(logs.getByText("核对主视觉。")).toBeTruthy();
  expect(summary.closest("details")?.textContent).toContain("指派 review-model · 回执 actual-model");
  const events = within(logs.getByRole("list", { name: "D1 处理顺序" })).getAllByRole("listitem");
  expect(events.map(item => item.querySelector("time")?.dateTime)).toEqual(decision.events.map(event => event.at));
  expect(events[0].textContent).toContain("暂缓");
  expect(events[0].textContent).toContain("用户 · 命令行");
  expect(events[1].textContent).toContain("已采纳");
  expect(events[1].textContent).toContain("用户 · 项目记忆面板");
  expect(events[1].textContent).toContain("门店物料同步更新");
  expect(screen.getByRole("button", { name: "回滚到 v2" })).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each([false, true])("jumps from history to the exact current suggestion and rejects a replacement (%s)", async replaced => {
  const at = replaced ? "2026-10-08T09:05:00Z" : decision.reviewed_at;
  const suggestion = (id: string) => ({
    ...edited.entry, id, version: 2, enabled: true, status: "complete", after_version: 1,
    result: { at, version: 2, model: decision.model, returned_model: decision.returned_model,
      estimated_usd: 0, checks: [decision.check], decisions: [{ ...decision, id, reviewed_at: at }] },
  });
  vi.mocked(rpc).mockResolvedValueOnce(initial)
    .mockResolvedValueOnce({ workspace, versions: [edited, created], decisions: [decision] })
    .mockResolvedValueOnce({ workspace, notes: [], readers: [], teams: [], warnings: [] })
    .mockResolvedValueOnce({ workspace, revision: "r", notes: [suggestion("other"), suggestion(decision.id)], profiles: [] });
  render(panel);
  await openTimeline();
  fireEvent.click(await screen.findByText("复核记录 2 条"));
  fireEvent.click(screen.getByText(/交付 D1 · 秋季活动 · 美术编辑/));
  fireEvent.click(screen.getByRole("button", { name: "在更新中心处理 · D1" }));
  if (replaced) {
    await screen.findByText(/这条处理记录已不属于当前复核/);
    expect(screen.queryByRole("article")).toBeNull();
  } else {
    const editor = await screen.findByLabelText<HTMLSelectElement>("处理方式 · D1");
    expect(document.activeElement).toBe(editor);
    expect(editor.value).toBe("accepted");
    expect(screen.getAllByRole("article")).toHaveLength(1);
    expect(screen.getByText("品牌色 · colour")).toBeTruthy();
  }
  fireEvent.click(screen.getByRole("button", { name: "查看全部建议" }));
  expect(screen.getAllByRole("article")).toHaveLength(2);
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual([
    "projectMemory/list", "projectMemory/history", "projectMemory/updates", "projectMemory/sync",
  ]);
});

it("searches decisions on their own revision and combines results with the actual change filters", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [sameText, edited, created], decisions: [decision] });
  render(<MemoryTimeline workspace={workspace} token="current" onUpdate={vi.fn()} onBack={vi.fn()} />);
  await screen.findByText("复核记录 2 条");
  for (const term of ["复核记录", "门店物料", "已采纳", "暂缓", "ACTUAL-MODEL", "美术编辑", "poster.svg", "秋季活动"]) {
    fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: term } });
    expect(screen.getAllByRole("listitem")).toHaveLength(1);
    expect(screen.getByText("复核记录 2 条").closest("button")?.textContent).toContain("v2");
  }
  fireEvent.change(screen.getByLabelText("按操作筛选历史"), { target: { value: "rollback" } });
  expect(screen.getByText("没有匹配的版本")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(screen.getAllByRole("listitem")).toHaveLength(3);
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("filters on the latest decision of current heads without inheriting acceptances on rollback", async () => {
  const head = { ...edited, entry: { ...edited.entry, id: "revenue", title: "月报口径" } };
  const active = { ...decision, id: "revenue" };
  const closed = { ...active, check: { ...active.check, id: "D2", files: ["complete.md"] },
    events: [...decision.events, { ...decision.events[1], sequence: 3, status: "completed", note: "完结备注" }] };
  const response = { workspace, versions: [sameText, head, edited, created], decisions: [active, closed, decision] };
  vi.mocked(rpc).mockResolvedValueOnce(response).mockResolvedValueOnce({ ...response, decisions: [closed, decision] });
  render(<MemoryTimeline workspace={workspace} token="current" onUpdate={vi.fn()} onBack={vi.fn()} />);
  const filter = await screen.findByRole("button", { name: "当前已采纳 · 1 条" });
  fireEvent.click(filter);
  expect(filter.getAttribute("aria-pressed")).toBe("true");
  expect(screen.getAllByRole("listitem")).toHaveLength(1);
  expect(screen.getByText("月报口径").closest("button")?.textContent).toContain("复核记录 2 条");
  const search = screen.getByLabelText("搜索记忆历史");
  fireEvent.change(search, { target: { value: "完结备注" } });
  expect(screen.getByText("没有匹配的版本")).toBeTruthy();
  fireEvent.change(search, { target: { value: "poster.svg" } });
  fireEvent.click(screen.getByText("月报口径"));
  expect(screen.getByText(/交付 D1 · 秋季活动/)).toBeTruthy();
  expect(screen.queryByText(/交付 D2 · 秋季活动/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "只看这条记忆的版本" }));
  expect(screen.getByText("完结备注")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "返回项目时间线" }));
  expect(screen.getByDisplayValue("poster.svg")).toBeTruthy();
  expect(screen.queryByText("完结备注")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "刷新时间线" }));
  await waitFor(() => expect(screen.getByRole<HTMLButtonElement>("button", { name: "当前已采纳 · 0 条" }).disabled).toBe(false));
  expect(screen.getByText("没有匹配的版本")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(screen.getAllByRole("listitem")).toHaveLength(4);
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("omits decision notes from answer references even if an older host returns them", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [edited, created], decisions: [decision] });
  render(<MemoryTimeline token="current" workspace={workspace} id={edited.entry.id} onBack={vi.fn()}
    reference={{ version: 2, updated_at: edited.entry.updated_at, onUnavailable: vi.fn() }} />);
  await screen.findByText("回答时的版本");
  expect(screen.queryByText(/复核记录/)).toBeNull();
  expect(screen.queryByText("门店物料同步更新")).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith("current", "projectMemory/history",
    { id: edited.entry.id, references_only: true }, expect.any(AbortSignal));
});

it("drops stale decision disclosures on refresh or project switch without disabling version history", async () => {
  const response = { workspace, versions: [edited, created], decisions: [decision] };
  vi.mocked(rpc).mockResolvedValueOnce(response)
    .mockResolvedValueOnce({ ...response, decisions_unavailable: true }).mockResolvedValueOnce(response);
  const view = render(detail());
  await screen.findByText("复核记录 2 条");
  fireEvent.click(screen.getByRole("button", { name: "刷新时间线" }));
  await screen.findByText(/暂时无法读取复核记录/);
  expect(screen.queryByText("门店物料同步更新")).toBeNull();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "回滚到 v1" }).disabled).toBe(false);
  view.rerender(detail("C:\\other"));
  await screen.findByRole("alert");
  expect(screen.queryByText(/复核记录/)).toBeNull();
  expect(screen.queryByText("门店物料同步更新")).toBeNull();
});

it("does not display mismatched, duplicate, or malformed decisions", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [edited, created], decisions: [
    { ...decision, id: "other" }, { ...decision, events: [] }, { ...decision, version: 3 },
    { ...decision, updated_at: created.entry.updated_at }, { ...decision, check: null },
  ] }).mockResolvedValueOnce({ workspace, versions: [edited, created], decisions: [decision, decision] })
    .mockResolvedValueOnce({ workspace, versions: [deleted, edited, created], decisions: [decision] });
  render(detail());
  await screen.findByText("当前版本");
  expect(screen.queryByText(/复核记录/)).toBeNull();
  for (let i = 0; i < 2; i++) {
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "刷新时间线" })); });
    expect(screen.queryByText(/复核记录/)).toBeNull();
  }
});

it("opens the reviewed revision and compares it with a later edit without inventing a search or dispatch", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [edited, created] });
  render(reviewTimeline());
  const badge = await screen.findByText("复核依据");
  expect(badge.closest("button")?.getAttribute("aria-expanded")).toBe("true");
  expect(badge.closest("button")?.textContent).toContain("v1");
  expect(screen.queryByText("派工依据")).toBeNull();
  expect(screen.queryByText("主动检索")).toBeNull();
  expect(screen.getByText("内容 · v1").nextElementSibling?.textContent).toBe(created.entry.content);
  expect(screen.getByText("内容 · v2").nextElementSibling?.textContent).toBe(edited.entry.content);
  fireEvent.click(screen.getByRole("button", { name: "返回 v1 详情" }));
  expect(screen.getByText("本版内容").nextElementSibling?.textContent).toBe(created.entry.content);
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [deleted, edited, created] });
  fireEvent.click(screen.getByRole("button", { name: "刷新时间线" }));
  expect((await screen.findByRole("alert")).textContent).toContain("复核时的记忆版本已不可用");
  expect(screen.queryByText("复核依据")).toBeNull();
  expect(screen.queryByText("本版内容")).toBeNull();
});

it.each([
  { stamp: { ...review, id: "other" }, versions: [edited, created] },
  { stamp: { ...review, version: 2 }, versions: [edited, created] },
  { stamp: { ...review, updated_at: edited.entry.updated_at }, versions: [edited, created] },
  { stamp: review, versions: [edited] },
  { stamp: review, versions: [edited, created, created] },
  { stamp: review, versions: [deleted, edited, created] },
])("refuses mismatched or unavailable review targets %#", async ({ stamp, versions }) => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions });
  render(reviewTimeline(stamp));
  expect((await screen.findByRole("alert")).textContent).toContain("复核时的记忆版本已不可用");
  expect(screen.queryByText("复核依据")).toBeNull();
  expect(screen.queryByText("当前版本")).toBeNull();
});

it.each([true, false])("opens the exact dispatch version after a title change (inbox %s)", async inbox => {
  const stamp = { id: created.entry.id, updated_at: created.entry.updated_at };
  const queue = {
    workspace, id: "dispatch", created_at: stamp.updated_at, status: "completed", concurrency: 1,
    inbox, memory_id: inbox ? "" : stamp.id, latest_updated_at: inbox ? "" : stamp.updated_at,
    high_usd: null, items: [{ team_id: "art", name: "设计", status: "completed", high_usd: null,
      roles: 1, memories: inbox ? [stamp] : undefined }],
  };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ queue })
    .mockResolvedValueOnce({ workspace, versions: [edited, created] });
  render(panel);
  await screen.findByText(edited.entry.title);
  fireEvent.click(screen.getByRole("button", { name: "最近更新队列" }));
  const link = await screen.findByRole("button", { name: "查看派工依据 · 品牌色" });
  expect(link.textContent).toContain("版本已变更");
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(link);
  const badge = await screen.findByText("派工依据");
  expect(badge.closest("button")?.getAttribute("aria-expanded")).toBe("true");
  expect(badge.closest("button")?.textContent).toContain("v1");
  expect(badge.closest("button")?.textContent).toContain(agent.agent_name);
  expect(screen.getByRole("button", { name: "回滚到 v1" })).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("current", "projectMemory/history", { id: stamp.id }, expect.any(AbortSignal));
});

it.each([[edited], [edited, created, created], [deleted, edited, created]])(
  "never substitutes the current version for a missing, ambiguous or deleted dispatch source %#", async (...versions) => {
    vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions });
    render(<MemoryTimeline token="current" workspace={workspace} id={created.entry.id}
      delivery={{ dispatch: created.entry }} onBack={vi.fn()} onUpdate={vi.fn()} />);
    expect((await screen.findByRole("alert")).textContent).toContain("派工时的记忆版本已不可用");
    expect(screen.queryByText("当前版本")).toBeNull();
    expect(screen.queryByText("派工依据")).toBeNull();
  });

const merged = { ...edited, actor: user, proposal: {
  name: "晴天方案", id: "draft", base_version: 1, version: 2, adjusted: true,
  author: save.actor, creator: { ...agent, agent_name: "初稿作者" },
  versions: [
    { ...created.entry, title: "最后投稿", version: 2, actor: save.actor },
    { ...created.entry, title: "最初投稿", version: 1, actor: { ...agent, agent_name: "初稿作者" } },
  ],
} };

const secondAuthor = { ...save.actor, team_id: "team-8", session_id: "chat-3", turn_id: "other-turn" };
const joint = { ...edited, proposals: [merged.proposal, {
  name: "夜间方案", id: "night", base_version: 1, version: 3, adjusted: true,
  author: secondAuthor, creator: { ...user, via: "cli" },
  versions: [
    { ...edited.entry, version: 3, actor: secondAuthor, title: "夜间定稿" },
    { ...edited.entry, version: 2, actor: { ...agent, agent_name: "夜间校对" }, title: "夜间修订" },
    { ...edited.entry, version: 1, actor: { ...user, via: "cli" }, title: "夜间原稿" },
  ],
}] };

const frozenChoice = {
  profile_id: "original", mode: "auto", category: "writing", model: agent.model, reason: "collaboration",
  collaboration: { category: "writing", inputs: [{ model: "historical-peer", category: "research" }], adopted: 3, revise: 1 },
};
const savedWriter = { ...save.actor, assignment: frozenChoice };
const recorded = { ...save, actor: savedWriter };

it("keeps the historical whole-turn cost reason and measurements without disclosing amounts", async () => {
  const assignment = { ...frozenChoice, reason: "partner_cost", reference_usd: 0.031,
    collaboration: { ...frozenChoice.collaboration, efficiency: { samples: 3, median_ms: 2400,
      median_requests: 4, median_tokens: 19490, median_cost_microusd: 23012 } } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [{ ...recorded, actor: { ...savedWriter, assignment } }] });
  render(detail());
  fireEvent.click(await screen.findByRole("button", { name: "选模依据" }));
  expect(screen.getByText(/整轮估价较低/)).toBeTruthy();
  expect(screen.getByText("下游整轮中位数 · 3/4 份交付有记录")).toBeTruthy();
  expect(screen.getByText("耗时 2.4 秒")).toBeTruthy();
  expect(screen.getByText("19,490 Token")).toBeTruthy();
  expect(screen.getByText("项目记忆不保存金额")).toBeTruthy();
  expect(screen.queryByText(/\$0\.0|整轮估价暂缺/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("opens the original assignment from a restored version offline and keeps it available after archival", async () => {
  const restored = { ...sameText, restored_from: 1, entry: { ...created.entry, source: "user" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restored, edited, recorded] })
    .mockResolvedValueOnce({ conversations: [{ ...directory.conversations[0], archived: true }] });
  render(detail());
  fireEvent.click(await screen.findByRole("button", { name: "选模依据" }));
  expect(screen.getByText(/内容来自 v1 · 视觉设计/)).toBeTruthy();
  expect(screen.getByText("写入时留存 · 本地自动推荐 · 写作")).toBeTruthy();
  expect(screen.getByText("计划上游 · 调研 historical-peer")).toBeTruthy();
  expect(screen.getByText(/直接上游组合相同.*采纳率更高/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByText(writeLabel));
  await screen.findByText(/来源会话已归档/);
  expect(screen.getByText("创建角色时指派 " + agent.model)).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual(["projectMemory/history", "projects/history"]);
});

it("does not substitute a newer team binding or repeat the saved choice in the dispatch inspector", async () => {
  const team = { id: agent.team_id, agents: [{ id: agent.agent_id, name: agent.agent_name, session_id: agent.session_id,
    profile_id: "new", model_choice: { ...frozenChoice, profile_id: "new", mode: "fixed" } }] };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [recorded] })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ session: { id: agent.session_id, cwd: workspace, events: [] } })
    .mockResolvedValueOnce({ team });
  render(detail());
  fireEvent.click(await screen.findByText(writeLabel));
  fireEvent.click(await screen.findByText("查看当轮分工"));
  await screen.findByText(/没有可核对的 Admin 续办记录/);
  fireEvent.click(screen.getByRole("button", { name: "选模依据" }));
  expect(screen.queryByText(/用户固定/)).toBeNull();
  expect(screen.getByText("计划上游 · 调研 historical-peer")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(4);
});

it("separates the submission and previous draft snapshots after a merge without opening either session", async () => {
  const older = { ...savedWriter, turn_id: "earlier", model: "draft-model",
    assignment: { ...frozenChoice, mode: "fixed", model: "draft-model", collaboration: undefined } };
  const submission = { ...merged, proposal: { ...merged.proposal, author: savedWriter, creator: older,
    versions: [{ ...merged.proposal.versions[0], actor: savedWriter }, { ...merged.proposal.versions[1], actor: older }] } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [sameText, submission, created] });
  render(detail());
  const group = within(await screen.findByRole("group", { name: "合并来源 · 晴天方案" }));
  fireEvent.click(group.getByRole("button", { name: "选模依据" }));
  expect(group.getByText("创建角色时指派 " + agent.model)).toBeTruthy();
  fireEvent.click(group.getByText("查看方案修改记录"));
  expect(group.getAllByRole("button", { name: "选模依据" })).toHaveLength(1);
  const drafts = group.getByLabelText("选择方案稿次");
  fireEvent.change(drafts, { target: { value: "1" } });
  fireEvent.click(group.getByText("写入时留存 · 用户固定 · 写作"));
  expect(group.getByText("创建角色时指派 draft-model")).toBeTruthy();
  fireEvent.change(drafts, { target: { value: "0" } });
  expect(group.queryByText("创建角色时指派 draft-model")).toBeNull();
  expect(group.getByText("创建角色时指派 " + agent.model)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each([
  { kind: "user" }, { via: "chat" }, { agent_id: " " }, { session_id: "" }, { turn_id: undefined }, { team_id: "" },
  { model: "another" }, { assignment: { ...frozenChoice, profile_id: "" } },
  { assignment: { ...frozenChoice, category: "constructor" } }, { assignment: { ...frozenChoice, mode: "unknown" } },
])("omits the saved choice for an incomplete or mismatched write %j", async changed => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [{ ...save, actor: { ...savedWriter, ...changed } }] });
  render(detail());
  await screen.findByText("本版内容");
  expect(screen.queryByRole("button", { name: "选模依据" })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("keeps joint sources separate across nested rollbacks, search and exact contributor sessions", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  const rollback = (version: number) => ({ ...edited, version, action: "rollback", restored_from: version - 1,
    entry: { ...edited.entry, updated_at: "2026-10-09T00:00:0" + version + "Z" } });
  const directory = { conversations: [agent, secondAuthor].map(actor => ({ kind: "team", id: actor.team_id })) };
  const session = { id: secondAuthor.session_id, cwd: workspace, events: [save.actor, secondAuthor].map(a => ({
    type: "model_receipt", at: created.entry.updated_at, id: a.turn_id, turn_id: a.turn_id,
    receipt: { call_id: a.turn_id, attempt: 1, elapsed_ms: 8,
      usage: { protocol: "responses", request_id: "request-" + a.turn_id } },
  })) };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [rollback(4), rollback(3), joint, created] })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ session })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce(directory);
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{detail()}</MemoryNavigation.Provider>);
  const search = await screen.findByLabelText("搜索记忆历史");
  for (const value of ["晴天方案", "初稿作者", "夜间方案", "夜间校对", "chat-3"]) {
    fireEvent.change(search, { target: { value } });
    expect(screen.getByText("合并方案「晴天方案」、「夜间方案」")).toBeTruthy();
    expect(screen.getByText("回滚至 v2")).toBeTruthy();
    expect(screen.getByText("回滚至 v3")).toBeTruthy();
  }
  expect(screen.getByText(/内容来自 v2 · 用户/)).toBeTruthy();
  const day = within(screen.getByRole("group", { name: "合并来源 · 晴天方案" }));
  const night = within(screen.getByRole("group", { name: "合并来源 · 夜间方案" }));
  expect(day.getByText("合并时有调整")).toBeTruthy();
  expect(night.getByText(/起草人 · 用户 · 命令行/)).toBeTruthy();
  fireEvent.click(day.getByText("查看方案修改记录"));
  fireEvent.click(night.getByText("查看方案修改记录"));
  fireEvent.change(night.getByLabelText("选择方案稿次"), { target: { value: "1" } });
  expect(night.getByText("标题 · 第 2 稿").nextElementSibling?.textContent).toBe("夜间修订");
  expect(day.getByText("标题 · 第 2 稿").nextElementSibling?.textContent).toBe("最后投稿");
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(night.getByText("方案提交当轮模型回执"));
  expect(await night.findByText("request-other-turn")).toBeTruthy();
  expect(screen.queryByText("request-writer-turn")).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith("current", "sessions/get", { id: "chat-3" }, expect.any(AbortSignal));
  fireEvent.click(night.getByText("打开方案提交会话"));
  await waitFor(() => expect(open).toHaveBeenCalledWith("current", workspace, {
    kind: "team", id: "team-8", origin: { session: "chat-3", agent: agent.agent_id,
      write: { turn: "other-turn", id: "colour", updatedAt: edited.entry.updated_at, proposal: { id: "night", version: 3 } } },
  }, undefined, expect.any(AbortSignal)));
  fireEvent.click(day.getByText("打开方案提交会话"));
  await waitFor(() => expect(open).toHaveBeenLastCalledWith("current", workspace, {
    kind: "team", id: agent.team_id, origin: { session: agent.session_id, agent: agent.agent_id,
      write: { turn: "writer-turn", id: "colour", updatedAt: edited.entry.updated_at, proposal: { id: "draft", version: 2 } } },
  }, undefined, expect.any(AbortSignal)));
  fireEvent.change(screen.getByLabelText("按操作筛选历史"), { target: { value: "merged" } });
  expect(screen.getByRole("listitem").textContent).toContain("合并方案「晴天方案」、「夜间方案」");
  expect(screen.getByRole("listitem").textContent).toContain("用户 · 项目记忆面板");
});

it("never exposes joint draft histories or receipt links in a read-only answer reference", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [joint, created] });
  render(<MemoryTimeline token="current" workspace={workspace} id={joint.entry.id} onBack={vi.fn()}
    reference={{ version: 2, updated_at: joint.entry.updated_at, onUnavailable: vi.fn() }} />);
  await screen.findByText("回答时的版本");
  expect(screen.queryByText("查看方案修改记录")).toBeNull();
  expect(screen.queryByText("方案提交当轮模型回执")).toBeNull();
  expect(screen.queryByText("打开方案提交会话")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("separates a user's merge from all original submissions and follows the final author through rollback", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  const restored = { ...edited, action: "rollback", restored_from: 2, version: 3 };
  const session = { id: agent.session_id, cwd: workspace, events: [{
    type: "model_receipt", at: created.entry.updated_at, id: "receipt", turn_id: save.actor.turn_id,
    receipt: { call_id: "m", attempt: 1, elapsed_ms: 8, usage: { protocol: "responses", request_id: "submission-request" } },
  }] };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restored, merged, created] })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ session }).mockResolvedValueOnce(directory);
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{detail()}</MemoryNavigation.Provider>);
  const search = await screen.findByLabelText("搜索记忆历史");
  for (const keyword of ["晴天方案", "初稿作者", agent.agent_name]) {
    fireEvent.change(search, { target: { value: keyword } });
    expect(screen.getByText("合并方案「晴天方案」")).toBeTruthy();
    expect(screen.getByText("回滚至 v2")).toBeTruthy();
  }
  expect(screen.getByText(/内容来自 v2 · 用户/)).toBeTruthy();
  expect(screen.getByText(/基于正式版 v1 · 第 2 稿/)).toBeTruthy();
  expect(screen.getByText(/起草人 · 初稿作者/)).toBeTruthy();
  expect(screen.getByText(/最后提交者 · 视觉设计/)).toBeTruthy();
  expect(screen.getByText("合并时有调整")).toBeTruthy();
  fireEvent.click(screen.getByText("查看方案修改记录"));
  expect(screen.getByText("标题 · 正式合并版 v2").nextElementSibling?.textContent).toBe(merged.entry.title);
  fireEvent.change(screen.getByLabelText("选择方案稿次"), { target: { value: "1" } });
  expect(screen.getByText("标题 · 第 1 稿").nextElementSibling?.textContent).toBe("最初投稿");
  expect(rpc).toHaveBeenCalledTimes(1);
  expect(screen.queryByText(writeLabel)).toBeNull();
  fireEvent.click(screen.getByText("方案提交当轮模型回执"));
  await screen.findByText("submission-request");
  expect(screen.getByText(/合并操作由用户完成/)).toBeTruthy();
  fireEvent.click(screen.getByText("打开方案提交会话"));
  await waitFor(() => expect(open).toHaveBeenCalledWith("current", workspace, {
    kind: "team", id: agent.team_id, origin: { session: agent.session_id, agent: agent.agent_id,
      write: { turn: "writer-turn", id: "colour", updatedAt: merged.entry.updated_at, proposal: { id: "draft", version: 2 } } },
  }, undefined, expect.any(AbortSignal)));
});

it("traces the writing turn of a restored version to the question and rechecks the exact dispatch before opening", async () => {
  const restored = { ...edited, entry: { ...created.entry, source: "user", updated_at: deleted.entry.updated_at },
    action: "rollback", restored_from: 1, version: 3 };
  const open = vi.fn().mockResolvedValue(undefined);
  const session = { id: agent.session_id, cwd: workspace, events: [] };
  const sender = { agent_id: "owner", session_id: "requester", turns: ["question"], selected: true };
  const writer = { agent_id: agent.agent_id, session_id: agent.session_id, turns: [save.actor.turn_id], selected: false,
    actions: { [save.actor.turn_id]: { kind: "consult", links: [{ tunnel_id: "room", message_id: "ask" }] } } };
  const plan = { id: "original", roles: [sender, writer] };
  const team = { id: agent.team_id, agents: [
    { id: sender.agent_id, session_id: sender.session_id, name: "主笔" },
    { id: writer.agent_id, session_id: writer.session_id, name: agent.agent_name, profile_id: "first",
      model_choice: { mode: "auto", category: "writing", model: agent.model, profile_id: "first", reason: "route_load",
        collaboration: { category: "writing", inputs: [{ model: "original-researcher", category: "research" }],
          adopted: 3, revise: 1 },
        route_load: { active_key: 0, active_model: 0, parallel_key: 0, parallel_model: 0 } } },
  ], followups: [plan], tunnels: [{ id: "room", topic: "品牌配色", participants: [sender.agent_id, writer.agent_id],
    messages: [{ id: "ask", kind: "question", from: sender.agent_id, to: writer.agent_id, session_id: sender.session_id,
      turn_id: "question", expects_reply: true }] }] };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restored, edited, save] })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ session }).mockResolvedValueOnce({ team })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ team: { ...team, followups: [{ ...plan, id: "different" }] } })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ team });
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{detail()}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(writeLabel));
  fireEvent.click(await screen.findByText("查看当轮分工"));
  const jump = await screen.findByText("查看与主笔的协作 · 品牌配色");
  fireEvent.click(screen.getByRole("button", { name: "选模依据" }));
  expect(screen.getByText("创建角色时指派 " + agent.model)).toBeTruthy();
  expect(screen.getByRole("region", { name: "本次计划的搭档记录" }).textContent).toContain("original-researcher");
  expect(screen.getByText("相同搭档的写作交付 · 采纳 3 份 · 需返工 1 份")).toBeTruthy();
  expect(screen.getByText("此 Key 当时没有进行中的请求。")).toBeTruthy();
  expect(screen.getByText(/第 1 次续办 · 计划外开工 · 讨论答复/)).toBeTruthy();
  fireEvent.click(jump);
  await screen.findByText(/找不到对应的协作通道或消息/);
  expect(open).not.toHaveBeenCalled();
  fireEvent.click(jump);
  await waitFor(() => expect(open).toHaveBeenCalledExactlyOnceWith("current", workspace, {
    kind: "team", id: agent.team_id, origin: { agent: agent.agent_id, session: agent.session_id, tunnel: "room",
      message: "ask", dispatch: { id: plan.id, turn: save.actor.turn_id } },
  }, undefined, expect.any(AbortSignal)));
  expect(vi.mocked(rpc).mock.calls.slice(1).map(call => call[1])).toEqual([
    "projects/history", "sessions/get", "teams/inspect", "projects/history", "teams/inspect", "projects/history", "teams/inspect",
  ]);
});

it("keeps private proposal versions out of answer and update references", async () => {
  const submission = { ...merged, proposal: { ...merged.proposal, author: savedWriter } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [submission, created] });
  render(<MemoryTimeline token="current" workspace={workspace} id={merged.entry.id} onBack={vi.fn()}
    reference={{ version: 2, updated_at: merged.entry.updated_at, onUnavailable: vi.fn() }} />);
  await screen.findByText("回答时的版本");
  expect(screen.queryByRole("button", { name: "选模依据" })).toBeNull();
  expect(screen.queryByText("查看方案修改记录")).toBeNull();
  expect(screen.queryByText("方案提交当轮模型回执")).toBeNull();
  expect(screen.queryByText("打开方案提交会话")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("traces a rollback through earlier rollbacks to the actual writing turn, on demand", async () => {
  const restore = (version: number, restored_from: number) => ({
    version, restored_from, action: "rollback", actor: user,
    entry: { ...created.entry, source: "user", updated_at: "2026-10-08T07:21:0" + version + "Z" },
  });
  const receipt = (id: string, turn_id: string) => ({
    id, turn_id, at: created.entry.updated_at, type: "model_receipt",
    receipt: { stage: "worker", call_id: id, attempt: 1, route: "primary", status: "success",
      elapsed_ms: 50, usage: { requested_model: "requested", reported_model: "actual", request_id: id, protocol: "responses" } },
  });
  const session = { id: agent.session_id, cwd: workspace, events: [
    receipt("stale", "other"), receipt("first", save.actor.turn_id), receipt("second", save.actor.turn_id),
    { type: "assistant_message", id: "private", text: "无关回答" },
  ] };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restore(4, 3), restore(3, 1), edited, save] })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ session });
  render(detail());
  const toggle = await screen.findByRole("button", { name: writeLabel });
  expect(screen.getByText(/内容来自 v1/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(toggle);
  expect(await screen.findByText(/整轮共 2 次请求 · 累计 100 ms/)).toBeTruthy();
  expect(screen.getByText(/开工指派模型/).textContent).toContain(agent.model);
  expect(screen.getByText(/包含该轮所有请求.*单次记忆写入/)).toBeTruthy();
  expect(await screen.findByText("first")).toBeTruthy();
  expect(screen.getByText("second")).toBeTruthy();
  expect(screen.queryByText(/stale|无关回答/)).toBeNull();
  expect(rpc).toHaveBeenNthCalledWith(2, "current", "projects/history", { path: workspace, all: true }, expect.any(AbortSignal));
  expect(rpc).toHaveBeenNthCalledWith(3, "current", "sessions/get", { id: agent.session_id }, expect.any(AbortSignal));
  fireEvent.click(screen.getByText("创建"));
  expect(screen.getByRole("button", { name: writeLabel }).getAttribute("aria-expanded")).toBe("false");
  expect(screen.queryByText("first")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it.each([
  { ...save, actor: { ...save.actor, kind: "user" } },
  { ...save, action: "legacy" },
  { ...save, actor: { ...save.actor, via: "legacy" } },
  { ...save, actor: { ...save.actor, session_id: "" } },
  { ...save, actor: { ...save.actor, team_id: "" } },
  created,
])("omits the writing receipt control for untraceable or manual versions %#", async row => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [row] });
  render(detail());
  await screen.findByText("本版内容");
  expect(screen.queryByText(writeLabel)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("does not expose writing receipts or log links inside an answer's read-only reference", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [save] });
  render(<MemoryTimeline token="current" workspace={workspace} id={save.entry.id} onBack={vi.fn()}
    reference={{ version: save.version, updated_at: save.entry.updated_at, onUnavailable: vi.fn() }} />);
  await screen.findByText("回答时的版本");
  expect(screen.queryByText(writeLabel)).toBeNull();
  expect(screen.queryByRole("link")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("drops a pending source check on a project switch before asking for a session", async () => {
  let finish!: (response: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [save] })
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ workspace: "/new", versions: [created] });
  const view = render(detail());
  fireEvent.click(await screen.findByRole("button", { name: writeLabel }));
  const signal = vi.mocked(rpc).mock.calls[1][3];
  view.rerender(detail("/new"));
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(directory));
  await screen.findByText("本版内容");
  expect(screen.queryByText(writeLabel)).toBeNull();
  expect(vi.mocked(rpc).mock.calls.some(call => call[1] === "sessions/get")).toBe(false);
});

async function openTimeline() {
  // The toolbar renders before the initial project snapshot is available.
  fireEvent.click(await screen.findByText("时间线", { selector: "button:enabled" }));
}

it("follows a renamed entry from a filtered timeline and returns to the original hit without loading another feed", async () => {
  const sameTitle = { ...legacy, entry: { ...legacy.entry, title: edited.entry.title } };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({
    workspace, versions: [sameTitle, edited, created],
  });
  render(panel);
  await openTimeline();
  await screen.findByText("旧版记录");
  const search = screen.getByLabelText("搜索记忆历史") as HTMLInputElement;
  fireEvent.change(search, { target: { value: created.entry.title } });
  fireEvent.click(screen.getByText("创建"));
  fireEvent.click(screen.getByText("只看这条记忆的版本"));
  expect(search.value).toBe("");
  expect(screen.getAllByRole("listitem")).toHaveLength(2);
  expect(screen.queryByText("旧版记录")).toBeNull();
  expect(screen.getByText(/创建于/).textContent).toContain(agent.agent_name);
  fireEvent.change(search, { target: { value: agent.agent_name } });
  fireEvent.click(screen.getByText("查看最新记录"));
  expect(search.value).toBe("");
  expect(screen.getByText("当前版本").closest("button")?.getAttribute("aria-expanded")).toBe("true");
  fireEvent.click(screen.getByText("查看创建记录"));
  expect(screen.getByText("创建").closest("button")?.getAttribute("aria-expanded")).toBe("true");
  fireEvent.click(screen.getByText("查看最新记录"));
  fireEvent.click(screen.getByLabelText("返回项目时间线"));
  expect(search.value).toBe(created.entry.title);
  expect(screen.getAllByRole("listitem")).toHaveLength(1);
  expect(screen.getByText("创建").closest("button")?.getAttribute("aria-expanded")).toBe("true");
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("finds the original session and agent even when a user-saved decision only names the team", async () => {
  const decision = { ...created, actor: { ...agent, kind: "user", evidence }, entry: { ...created.entry, source: "user" } };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [edited, decision, legacy] });
  render(panel);
  await openTimeline();
  expect(await screen.findByText("旧版记录")).toBeTruthy();
  const search = screen.getByLabelText("搜索记忆历史");
  for (const value of [agent.session_name, agent.agent_name]) {
    fireEvent.change(search, { target: { value } });
    const result = within(screen.getByRole("listitem"));
    expect(result.getByText(created.entry.title)).toBeTruthy();
    expect(result.getByText(/用户保存 · 双方确认的决定 · 供应商筛选 · 品牌升级/)).toBeTruthy();
  }
  fireEvent.click(screen.getByText("创建"));
  expect(screen.getByText(agent.session_id).parentElement?.textContent).toContain(agent.session_name);
  expect(screen.getByText(agent.agent_id).parentElement?.textContent).toContain(agent.agent_name);
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("finds a decision by participant and verifies the original proposal and acceptance in one thread", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  const row = { ...created, actor: { ...agent, kind: "user", evidence } };
  const thread = {
    id: evidence.tunnel_id, decision: { proposal_id: evidence.message_id },
    messages: [
      { kind: "proposal", id: evidence.message_id, from: "a", to: "b" },
      { kind: "accept", id: evidence.related_id, from: "b", to: "a", proposal_id: evidence.message_id },
    ],
  };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [row] })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ team: { id: agent.team_id, tunnels: [thread] } });
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{panel}</MemoryNavigation.Provider>);
  await openTimeline();
  fireEvent.change(await screen.findByLabelText("搜索记忆历史"), { target: { value: "采购审查" } });
  fireEvent.click(await screen.findByText(/用户保存 · 双方确认的决定 · 供应商筛选/));
  expect(screen.getByText("资料整理 ⇄ 采购审查")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "查看协作原文" }));
  await waitFor(() => expect(open).toHaveBeenCalledWith("current", workspace, {
    kind: "team", id: agent.team_id, origin: { session: agent.session_id, agent: agent.agent_id,
      tunnel: evidence.tunnel_id, message: evidence.message_id, related: evidence.related_id, evidence: "decision" },
  }, undefined, expect.any(AbortSignal)));
  expect(rpc).toHaveBeenLastCalledWith("current", "teams/inspect", { id: agent.team_id, workspace }, expect.any(AbortSignal));
});

it("drops a late collaboration lookup if the active project changes", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  let finish!: (response: unknown) => void;
  const row = { ...created, actor: { ...agent, evidence } };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [row] })
    .mockResolvedValueOnce(directory)
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...empty, workspace: "D:\\project" });
  const { rerender } = render(<MemoryNavigation.Provider value={{ busy: false, open }}>{panel}</MemoryNavigation.Provider>);
  await openTimeline();
  fireEvent.click(await screen.findByText(/双方确认的决定/));
  fireEvent.click(screen.getByText("查看协作原文"));
  await waitFor(() => expect(rpc).toHaveBeenCalledTimes(4));
  const signal = vi.mocked(rpc).mock.calls[3][3];
  rerender(<MemoryNavigation.Provider value={{ busy: false, open }}>
    <ProjectMemory workspace="D:\project" token="elsewhere" />
  </MemoryNavigation.Provider>);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish({ team: { id: agent.team_id, tunnels: [
    { id: evidence.tunnel_id, decision: { proposal_id: evidence.message_id }, messages: [
      { id: evidence.message_id, kind: "proposal", from: "a", to: "b" },
      { id: evidence.related_id, kind: "accept", from: "b", to: "a", proposal_id: evidence.message_id },
    ] },
  ] } }));
  expect(open).not.toHaveBeenCalled();
  expect(await screen.findByText("添加记忆")).toBeTruthy();
});

it("keeps a co-work citation in the timeline if the session is archived, thread changed or invite is unrelated", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  const citation = { ...evidence, kind: "cowork_result", message_id: "result-12", related_id: "invite-3" };
  const row = { ...created, actor: { ...agent, evidence: citation } };
  const response = (id: string, reply: string) => ({ team: { id: agent.team_id, tunnels: [{ id, messages: [
    { kind: "cowork_invite", id: citation.related_id, from: "b", to: "a" },
    { kind: "cowork_result", id: citation.message_id, from: "a", to: "b", reply_to: reply },
  ] }] } });
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [row] })
    .mockResolvedValueOnce({ conversations: [{ ...directory.conversations[0], archived: true }] })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce(response("tunnel-040", citation.related_id))
    .mockResolvedValueOnce(directory).mockResolvedValueOnce(response(citation.tunnel_id, "invite-30"))
    .mockResolvedValueOnce(directory).mockResolvedValueOnce(response(citation.tunnel_id, citation.related_id));
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{panel}</MemoryNavigation.Provider>);
  await openTimeline();
  fireEvent.click(await screen.findByText(/智能体引用 · 视觉设计 · 协作交付/));
  expect(screen.getByText("资料整理 → 采购审查")).toBeTruthy();
  const link = screen.getByRole("button", { name: "查看协作原文" });
  fireEvent.click(link);
  expect(await screen.findByText(/来源会话已归档/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(3);
  for (let retry = 0; retry < 2; retry++) {
    fireEvent.click(link);
    expect(await screen.findByText(/找不到对应的协作通道或消息/)).toBeTruthy();
    expect(open).not.toHaveBeenCalled();
  }
  fireEvent.click(link);
  await waitFor(() => expect(open).toHaveBeenCalledWith("current", workspace, expect.objectContaining({
    kind: "team", id: agent.team_id, origin: expect.objectContaining({
      tunnel: citation.tunnel_id, message: "result-12", related: "invite-3",
    }),
  }), undefined, expect.any(AbortSignal)));
});

it("opens the exact team and worker after verifying current project ownership, only once", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  let resolve!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [edited, created] })
    .mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText("品牌色"));
  fireEvent.click(screen.getByText("版本历史"));
  fireEvent.click(await screen.findByText("创建"));
  const link = screen.getByRole("button", { name: "打开来源会话" });
  fireEvent.click(link);
  fireEvent.click(link);
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith("current", "projects/history", { path: workspace, all: true }, expect.any(AbortSignal));
  expect(open).not.toHaveBeenCalled();
  await act(async () => resolve({ conversations: [{ kind: "team", id: agent.team_id }] }));
  expect(open).toHaveBeenCalledTimes(1);
  expect(open).toHaveBeenCalledWith("current", workspace, {
    kind: "team", id: agent.team_id, origin: { session: agent.session_id, agent: agent.agent_id },
  }, undefined, expect.any(AbortSignal));
  fireEvent.click(screen.getByText("修改标题、内容、归属"));
  expect(screen.queryByText("打开来源会话")).toBeNull();
});

it("keeps the timeline open for archived or missing chats and can retry after restoration", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  const chat = { ...created, actor: { kind: "user", via: "chat", session_id: "s1" } };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [chat] })
    .mockResolvedValueOnce({ conversations: [{ id: "s1", kind: "team" }] })
    .mockResolvedValueOnce({ conversations: [{ id: "s1", kind: "chat", archived: true }] })
    .mockResolvedValueOnce({ conversations: [{ id: "s1", kind: "chat" }] });
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>{panel}</MemoryNavigation.Provider>);
  await openTimeline();
  fireEvent.click(await screen.findByText("创建"));
  const link = screen.getByText("打开来源会话");
  fireEvent.click(link);
  expect(await screen.findByText(/找不到来源会话/)).toBeTruthy();
  fireEvent.click(link);
  expect(await screen.findByText(/来源会话已归档/)).toBeTruthy();
  expect(open).not.toHaveBeenCalled();
  fireEvent.click(link);
  await waitFor(() => expect(open).toHaveBeenCalledWith("current", workspace,
    expect.objectContaining({ kind: "chat", id: "s1" }), undefined, expect.any(AbortSignal)));
});

it("shows who changed the title and content, rolls back in one click and keeps all later versions", async () => {
  const restored = { version: 3, action: "rollback", actor: user, restored_from: 1,
    entry: { ...created.entry, source: "user", updated_at: "2026-10-08T07:20:05.000004Z" } };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [edited, created] })
    .mockResolvedValueOnce({ ...initial, entry: restored.entry, entries: [restored.entry] })
    .mockResolvedValueOnce({ workspace, versions: [restored, edited, created] })
    .mockResolvedValueOnce({ workspace, id: restored.entry.id, latest_updated_at: restored.entry.updated_at,
      latest_version: 3, incomplete: false, deleted: false, teams: [{ team_id: "report", name: "三季度综述", archived: false,
        lanes: [{ agent_id: "editor", session_id: "editor-1", name: "主编", files: ["Q3.md"], relation: "cited", status: "affected", version: 2 }] }] });
  render(panel);
  fireEvent.click(await screen.findByText("品牌色"));
  fireEvent.click(screen.getByText("版本历史"));
  expect(await screen.findByText("修改标题、内容、归属")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("current", "projectMemory/history", { id: created.entry.id }, expect.any(AbortSignal));
  expect(screen.getByText(/创建于/).textContent).toContain("视觉设计 · 协作会话 · 品牌升级 · example-model");
  expect(screen.getByText("用户 · 项目记忆面板")).toBeTruthy();
  const items = screen.getAllByRole("listitem");
  expect(within(items[0]).getByText("当前版本")).toBeTruthy();
  const changes = items[0].querySelectorAll(".mt-difference p");
  expect(Array.from(changes, element => element.textContent)).toEqual([
    created.entry.title, edited.entry.title, created.entry.content, edited.entry.content,
  ]);
  expect(changes[2].querySelector("mark")?.textContent).toBe("天青");
  expect(within(items[1]).getByText(created.entry.title)).toBeTruthy();
  expect(within(items[1]).getByText("回滚到 v1").title).toContain(created.entry.title);
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: agent.session_name } });
  expect(screen.getByRole("listitem")).toBe(items[1]);
  fireEvent.click(within(items[1]).getByText("创建"));
  expect(screen.getByText("chat-2")).toBeTruthy();
  expect(screen.getByText("team-7")).toBeTruthy();
  expect(screen.getByText("art-4")).toBeTruthy();
  fireEvent.click(screen.getByText("回滚到 v1"));
  expect(await screen.findByText("回滚至 v1")).toBeTruthy();
  expect(await screen.findByText("Q3.md")).toBeTruthy();
  expect(screen.getByText("明确引用 · v2")).toBeTruthy();
  expect(screen.getByText(/与当前记忆 v3 对照/)).toBeTruthy();
  expect(rpc).toHaveBeenNthCalledWith(5, "current", "projectMemory/deliveries", { id: created.entry.id }, expect.any(AbortSignal));
  expect(screen.getByText("回滚到 v2")).toBeTruthy();
  expect(within(screen.getAllByRole("listitem")[1]).getByText(edited.entry.title)).toBeTruthy();
  expect(screen.getAllByRole("listitem")).toHaveLength(3);
  expect(rpc).toHaveBeenNthCalledWith(3, "current", "projectMemory/rollback", {
    workspace, id: created.entry.id, version: 1, updated_at: edited.entry.updated_at,
  }, expect.any(AbortSignal));
  fireEvent.click(screen.getByRole("button", { name: "返回项目记忆" }));
  expect(screen.getByText("主题色")).toBeTruthy();
  expect(screen.queryByText("品牌色")).toBeNull();
});

it("compares a filtered creation with today's version and highlights only separated edits", async () => {
  const oldest = { ...created, entry: { ...created.entry, content: "每周二核对渠道📊，每月汇总到甲组。" } };
  const current = { ...edited, entry: { ...edited.entry, content: "每周五核对渠道📊，每月汇总到乙组。" } };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [legacy, current, oldest] });
  render(panel);
  await openTimeline();
  await screen.findByText("创建");
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: "每周二" } });
  fireEvent.click(screen.getByText("创建"));
  fireEvent.click(screen.getByRole("button", { name: "与当前版本 v2 对比" }));
  const old = screen.getByText("内容 · v1").nextElementSibling!;
  const latest = screen.getByText("内容 · v2").nextElementSibling!;
  expect(old.textContent).toBe(oldest.entry.content);
  expect(latest.textContent).toBe(current.entry.content);
  expect(Array.from(old.querySelectorAll("mark"), node => node.textContent)).toEqual(["二", "甲"]);
  expect(Array.from(latest.querySelectorAll("mark"), node => node.textContent)).toEqual(["五", "乙"]);
  fireEvent.click(screen.getByRole("button", { name: "返回 v1 详情" }));
  expect(screen.getByText("本版内容").nextElementSibling?.textContent).toBe(oldest.entry.content);
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("retains full originals on wholesale rewrites and does not compare a deleted head as current text", async () => {
  const oldest = { ...created, entry: { ...created.entry, content: "约定😀" + "甲".repeat(4096) + "尾注" } };
  const rewrite = { ...edited, entry: { ...edited.entry, content: "约定😀" + "乙".repeat(8192) + "尾注" } };
  vi.mocked(rpc).mockResolvedValueOnce(empty).mockResolvedValueOnce({ workspace, versions: [deleted, rewrite, oldest] });
  render(panel);
  await openTimeline();
  fireEvent.click(await screen.findByText("修改标题、内容、归属"));
  expect(screen.queryByRole("button", { name: /与当前版本/ })).toBeNull();
  expect(screen.getByText("内容 · 修改前").nextElementSibling?.textContent).toBe(oldest.entry.content);
  expect(screen.getByText("内容 · 修改后").nextElementSibling?.textContent).toBe(rewrite.entry.content);
});

it("compares any earlier live version of the same note and follows successive rollbacks to the original exchange", async () => {
  const first = { ...created, actor: { ...agent, evidence } };
  const restore = (version: number, restored_from: number) => ({
    version, restored_from, action: "rollback", actor: user, entry: {
      ...first.entry, source: "user", updated_at: "2026-10-08T07:20:0" + version + "Z",
    },
  });
  const latest = restore(5, 4);
  vi.mocked(rpc).mockResolvedValueOnce(initial)
    .mockResolvedValueOnce({ workspace, versions: [latest, restore(4, 1), deleted, edited, legacy, first] });
  render(<MemoryNavigation.Provider value={{ busy: false, open: vi.fn() }}>{panel}</MemoryNavigation.Provider>);
  await openTimeline();
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: "主题色" } });
  fireEvent.click(await screen.findByText("回滚至 v4"));
  const select = screen.getByLabelText("选择对比版本") as HTMLSelectElement;
  expect(Array.from(select.options, option => option.value)).toEqual(["4", "2", "1"]);
  expect(select.options[1].textContent).toContain(edited.entry.title);
  expect(screen.getByText(/内容来自 v1/).textContent).toContain("供应商筛选");
  expect(screen.getByRole("button", { name: "查看协作原文" })).toBeTruthy();
  fireEvent.change(select, { target: { value: "2" } });
  expect(screen.getByText("内容 · v2").nextElementSibling?.textContent).toBe(edited.entry.content);
  expect(screen.getByText("内容 · v5").nextElementSibling?.textContent).toBe(first.entry.content);
  fireEvent.change(select, { target: { value: "1" } });
  expect(screen.getByText("v1 和 v5 的标题与正文相同。")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("searches the full feed, attributes user followups and guards a filtered rollback by the latest deletion", async () => {
  const manual = { ...created, actor: { ...agent, kind: "user", model: undefined },
    entry: { ...created.entry, id: "guidelines", title: "工作标准", source: "user" } };
  vi.mocked(rpc).mockResolvedValueOnce(empty)
    .mockResolvedValueOnce({ workspace, versions: [deleted, edited, manual, created, legacy] })
    .mockRejectedValueOnce(new Error("该记忆已由其他会话更新"))
    .mockResolvedValueOnce({ workspace, versions: [deleted, edited, created] });
  render(panel);
  await openTimeline();
  expect(await screen.findByText("已删除")).toBeTruthy();
  expect(screen.getByText("用户 · 协作会话 · 品牌升级 · 发给 视觉设计")).toBeTruthy();
  expect(screen.getByText("旧版未记录创建会话和智能体")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("current", "projectMemory/history", {}, expect.any(AbortSignal));
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: "视觉设计" } });
  expect(screen.getAllByRole("listitem")).toHaveLength(2);
  expect(screen.queryByText("已删除")).toBeNull();
  fireEvent.click(screen.getByText("回滚到 v1"));
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("current", "projectMemory/rollback", {
    workspace, id: created.entry.id, version: 1, updated_at: deleted.entry.updated_at,
  }, expect.any(AbortSignal));
  expect((screen.getByText("回滚到 v1") as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByText("刷新历史"));
  await act(async () => {});
  expect(screen.queryByRole("alert")).toBeNull();
});

it("undoes only this rollback with a guarded new revision, keeping the draft and both restores", async () => {
  const restored = { ...sameText, restored_from: 1, entry: { ...created.entry, source: "user",
    updated_at: "2026-10-09T07:20:05.000001Z" } };
  const undo = { ...sameText, version: 4, entry: { ...edited.entry, updated_at: "2026-10-09T07:20:05.000002Z" } };
  const deliveries = (row: typeof restored) => ({ workspace, id: row.entry.id, latest_updated_at: row.entry.updated_at,
    latest_version: row.version, incomplete: false, deleted: false, teams: [] });
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [edited, created] })
    .mockResolvedValueOnce({ ...initial, entry: restored.entry, entries: [restored.entry] })
    .mockResolvedValueOnce({ workspace, versions: [restored, edited, created] })
    .mockResolvedValueOnce(deliveries(restored))
    .mockResolvedValueOnce({ ...initial, entry: undo.entry, entries: [undo.entry] })
    .mockResolvedValueOnce({ workspace, versions: [undo, restored, edited, created] })
    .mockResolvedValueOnce(deliveries(undo));
  render(detail());
  fireEvent.click(await screen.findByText("回滚到 v1"));
  await screen.findByText("当前交付中未发现需要核对的差异。");
  expect(screen.getByText("查看新版本 v3")).toBeTruthy();
  fireEvent.click(screen.getByText("撤销本次回滚 · 恢复 v2"));
  await screen.findByText("查看新版本 v4");
  expect(screen.getAllByRole("listitem")).toHaveLength(4);
  expect(screen.queryByText(/撤销本次回滚/)).toBeNull();
  expect(rpc).toHaveBeenNthCalledWith(5, "current", "projectMemory/rollback", {
    workspace, id: created.entry.id, version: 2, updated_at: restored.entry.updated_at,
  }, expect.any(AbortSignal));
});

it("withholds undo when another editor has already changed the restored note", async () => {
  const restored = { ...sameText, restored_from: 1, entry: { ...created.entry, source: "user",
    updated_at: "2026-10-09T07:20:05.000001Z" } };
  const other = { ...edited, version: 4, entry: { ...edited.entry, updated_at: "2026-10-09T07:20:05.000002Z" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [edited, created] })
    .mockResolvedValueOnce({ ...initial, entry: restored.entry, entries: [restored.entry] })
    .mockResolvedValueOnce({ workspace, versions: [other, restored, edited, created] });
  render(detail());
  fireEvent.click(await screen.findByText("回滚到 v1"));
  await screen.findByText(/当前记录已变化/);
  expect(screen.queryByText(/撤销本次回滚|查看新版本/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it.each(["edited", "deleted"])("returns to the project list with a concurrently %s head from history", async action => {
  const restored = { ...sameText, restored_from: 1, entry: { ...created.entry, source: "user",
    updated_at: "2026-10-09T07:20:05.000001Z" } };
  const other = { ...restored, version: 4, action, restored_from: undefined, entry: {
    ...(action === "deleted" ? restored.entry : { ...edited.entry, title: "新版品牌规范", content: "按钮改用深蓝色" }),
    updated_at: "2026-10-09T07:20:05.000002Z",
  } };
  const extra = { ...legacy, entry: { ...legacy.entry, updated_at: "2026-10-10T00:00:00Z" } };
  vi.mocked(rpc).mockResolvedValueOnce({ ...initial, entries: [edited.entry, extra.entry] })
    .mockResolvedValueOnce({ workspace, versions: [edited, created] })
    .mockResolvedValueOnce({ ...initial, entry: restored.entry, entries: [restored.entry, extra.entry] })
    .mockResolvedValueOnce({ workspace, versions: [other, restored, edited, created] });
  render(panel);
  fireEvent.click(await screen.findByText(edited.entry.title));
  fireEvent.click(screen.getByText("版本历史"));
  fireEvent.click(await screen.findByText("回滚到 v1"));
  await screen.findByText(/当前记录已变化/);
  expect(screen.queryByText(/撤销本次回滚/)).toBeNull();
  fireEvent.click(screen.getByLabelText("返回项目记忆"));
  expect(screen.getByText(extra.entry.title)).toBeTruthy();
  expect(screen.queryByText(restored.entry.title)).toBeNull();
  if (action === "edited") {
    expect(screen.getByText(other.entry.title)).toBeTruthy();
    expect(screen.getByText(other.entry.content)).toBeTruthy();
  } else {
    expect(screen.queryByText(edited.entry.title)).toBeNull();
  }
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual([
    "projectMemory/list", "projectMemory/history", "projectMemory/rollback", "projectMemory/history",
  ]);
});

it("names the restored note and hides undo while search shows only a different note with the same versions", async () => {
  const restored = { ...sameText, restored_from: 1, entry: { ...created.entry, source: "user",
    updated_at: "2026-10-09T07:20:05.000001Z" } };
  const other = { ...edited, entry: { ...edited.entry, id: legacy.entry.id, title: "排期约定", content: "每周一更新" } };
  vi.mocked(rpc).mockResolvedValueOnce({ ...initial, entries: [edited.entry, other.entry] })
    .mockResolvedValueOnce({ workspace, versions: [other, edited, legacy, created] })
    .mockResolvedValueOnce({ ...initial, entry: restored.entry, entries: [restored.entry, other.entry] })
    .mockResolvedValueOnce({ workspace, versions: [restored, other, edited, legacy, created] })
    .mockResolvedValueOnce({ workspace, id: restored.entry.id, latest_updated_at: restored.entry.updated_at,
      latest_version: 3, incomplete: false, deleted: false, teams: [] });
  render(panel);
  await openTimeline();
  const row = (await screen.findByText(created.entry.title)).closest("li")!;
  fireEvent.click(within(row).getByText("回滚到 v1"));
  await screen.findByText("当前交付中未发现需要核对的差异。");
  expect(screen.getByText(/「主题色」已回滚到 v1/)).toBeTruthy();
  const search = screen.getByLabelText("搜索记忆历史");
  fireEvent.change(search, { target: { value: other.entry.title } });
  expect(screen.getByRole("listitem").textContent).toContain(other.entry.title);
  expect(screen.queryByText(/撤销本次回滚/)).toBeNull();
  fireEvent.change(search, { target: { value: "" } });
  expect(screen.getByText("撤销本次回滚 · 恢复 v2").title).toContain(edited.entry.title);
  expect(rpc).toHaveBeenCalledTimes(5);
});

it("distinguishes unreadable histories from an empty project and clears the warning after a complete refresh", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(empty)
    .mockResolvedValueOnce({ workspace, versions: [], unavailable_entries: 2 })
    .mockResolvedValueOnce({ workspace, versions: [deleted, edited, created], unavailable_entries: 1 })
    .mockResolvedValueOnce({ workspace, versions: [deleted, edited, created, legacy] });
  render(panel);
  await openTimeline();
  expect(await screen.findByText(/有 2 条记忆的版本记录暂时无法读取/)).toBeTruthy();
  expect(screen.queryByText("暂无记忆历史")).toBeNull();
  expect(screen.queryByText(/回滚到 v/)).toBeNull();
  fireEvent.click(screen.getByLabelText("刷新时间线"));
  expect(await screen.findByText(/有 1 条记忆的版本记录暂时无法读取/)).toBeTruthy();
  expect(screen.getByText("回滚到 v2").closest("button")?.disabled).toBe(false);
  fireEvent.click(screen.getByLabelText("刷新时间线"));
  expect(await screen.findByText(legacy.entry.title)).toBeTruthy();
  expect(screen.queryByText(/版本记录暂时无法读取/)).toBeNull();
});

it("restores a deleted note with the selected version, leaving the deletion in the feed", async () => {
  const restored = { version: 4, action: "rollback", restored_from: 2, actor: user,
    entry: { ...edited.entry, updated_at: "2026-10-09T07:20:05Z" } };
  vi.mocked(rpc).mockResolvedValueOnce(empty).mockResolvedValueOnce({ workspace, versions: [deleted, edited, created], unavailable_entries: 1 })
    .mockResolvedValueOnce({ ...initial, entry: restored.entry, entries: [restored.entry] })
    .mockResolvedValueOnce({ workspace, versions: [restored, deleted, edited, created], unavailable_entries: 1 })
    .mockResolvedValueOnce({ workspace, id: restored.entry.id, latest_updated_at: restored.entry.updated_at,
      latest_version: 4, incomplete: false, deleted: false, teams: [] });
  render(panel);
  await openTimeline();
  fireEvent.click(await screen.findByText("回滚到 v2"));
  expect(await screen.findByText("回滚至 v2")).toBeTruthy();
  expect(await screen.findByText("当前交付中未发现需要核对的差异。")).toBeTruthy();
  expect(screen.getByText("删除")).toBeTruthy();
  expect(screen.queryByText("永久清除")).toBeNull();
  expect(screen.queryByText("回滚到 v3")).toBeNull();
  expect(screen.queryByText(/撤销本次回滚/)).toBeNull();
  fireEvent.click(screen.getByLabelText("返回项目记忆"));
  expect(screen.getByText(edited.entry.title)).toBeTruthy();
});

it("requires explicit confirmation to permanently purge only a currently deleted note", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(empty).mockResolvedValueOnce({ workspace, versions: [deleted, edited, created] })
    .mockResolvedValueOnce(empty).mockResolvedValueOnce({ workspace, versions: [] });
  render(panel);
  await openTimeline();
  fireEvent.click(await screen.findByText("永久清除"));
  expect(screen.getByText(/清除后无法再恢复/)).toBeTruthy();
  fireEvent.click(screen.getByText("取消"));
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(screen.getByText("永久清除"));
  fireEvent.click(screen.getByText("确认永久清除"));
  expect(await screen.findByText("暂无记忆历史")).toBeTruthy();
  expect(rpc).toHaveBeenNthCalledWith(3, "current", "projectMemory/purge", {
    id: created.entry.id, updated_at: deleted.entry.updated_at, confirm: true,
  }, expect.any(AbortSignal));
});

it("discards history from a different workspace and aborts requests on project switch", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace: "D:\\other", versions: [legacy] })
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...empty, workspace: "D:\\other" });
  const { rerender } = render(panel);
  await openTimeline();
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByText(legacy.entry.title)).toBeNull();
  fireEvent.click(screen.getByText("刷新历史"));
  const signal = vi.mocked(rpc).mock.calls[2][3];
  rerender(<ProjectMemory token="other" workspace="D:\other" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish({ workspace, versions: [edited] }));
  expect(await screen.findByText("添加记忆")).toBeTruthy();
  expect(screen.queryByText(edited.entry.title)).toBeNull();
});

it("traces a chosen model through confirmations and restored versions without changing who saved them", async () => {
  const other = { ...created, actor: { ...agent, model: "example-model-alt", session_id: "chat-3" },
    entry: { ...created.entry, id: "other", title: "活动色" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restoredConfirmation, other, confirmed, save] });
  render(<MemoryTimeline token="current" workspace={workspace} onBack={vi.fn()} onUpdate={vi.fn()} />);
  const model = await screen.findByLabelText<HTMLSelectElement>("按参与模型筛选历史");
  expect(within(model).getByRole("option", { name: "example-model · 3" })).toBeTruthy();
  fireEvent.change(model, { target: { value: agent.model } });
  expect(screen.queryByText("活动色")).toBeNull();
  expect(screen.getAllByText("v1 · 视觉设计写入")).toHaveLength(3);
  const action = screen.getByLabelText<HTMLSelectElement>("按操作筛选历史");
  fireEvent.change(action, { target: { value: "rollback" } });
  expect(screen.getByRole("listitem").textContent).toContain("用户 · 项目记忆面板");
  expect(screen.getByText(/匹配 1 个版本/)).toBeTruthy();
  const writer = screen.getByLabelText<HTMLSelectElement>("按修改人筛选历史");
  const author = within(writer).getByRole<HTMLOptionElement>("option", { name: /视觉设计.*chat-2/ });
  fireEvent.change(writer, { target: { value: author.value } });
  expect(screen.getByText("没有匹配的版本")).toBeTruthy();
  fireEvent.change(writer, { target: { value: "" } });
  fireEvent.click(screen.getByText("回滚至 v2"));
  fireEvent.click(screen.getByText("只看这条记忆的版本"));
  expect(screen.getAllByRole("listitem")).toHaveLength(3);
  fireEvent.click(screen.getByLabelText("返回项目时间线"));
  expect(model.value).toBe(agent.model);
  expect(action.value).toBe("rollback");
  expect(screen.getByText("v1 · 视觉设计写入")).toBeTruthy();
  fireEvent.click(screen.getByText("清除筛选"));
  expect(model.value).toBe("");
  expect(screen.getByText("活动色")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("shows every matching draft of a joint merge, including when the later author used another model", async () => {
  const saved = structuredClone(joint);
  const night = saved.proposals[1];
  night.versions[0].actor = { ...secondAuthor, model: "next-model" };
  night.author = { ...secondAuthor, model: "next-model" };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [sameText, saved, created] });
  render(detail());
  const model = await screen.findByLabelText<HTMLSelectElement>("按参与模型筛选历史");
  expect(within(model).getByRole("option", { name: "next-model · 2" })).toBeTruthy();
  fireEvent.change(model, { target: { value: agent.model } });
  fireEvent.change(screen.getByLabelText("按操作筛选历史"), { target: { value: "merged" } });
  fireEvent.click(screen.getByText("合并方案「晴天方案」、「夜间方案」"));
  const summary = screen.getByText(agent.model + " 的全部参与记录");
  fireEvent.click(summary);
  const details = summary.closest("details")!;
  expect(details.textContent).toContain("晴天方案第 2 稿 · 视觉设计");
  expect(details.textContent).toContain("晴天方案第 1 稿 · 初稿作者");
  expect(details.textContent).toContain("夜间方案第 2 稿 · 夜间校对");
  expect(details.textContent).not.toContain("夜间方案第 3 稿");
  fireEvent.change(model, { target: { value: "next-model" } });
  expect(screen.getByText("v2 · 夜间方案第 3 稿 · 视觉设计")).toBeTruthy();
  expect(screen.queryByText(agent.model + " 的全部参与记录")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("never carries a historical model filter into a newly opened project", async () => {
  const next = "C:\\other";
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [edited, created] })
    .mockResolvedValueOnce({ workspace: next, versions: [{ ...created, actor: { ...agent, model: "separate-model" } }] });
  const ui = render(detail());
  const model = await screen.findByLabelText<HTMLSelectElement>("按参与模型筛选历史");
  fireEvent.change(model, { target: { value: agent.model } });
  expect(screen.getByText("v1 · 视觉设计写入")).toBeTruthy();
  ui.rerender(detail(next));
  const other = await screen.findByLabelText<HTMLSelectElement>("按参与模型筛选历史");
  expect(other.value).toBe("");
  expect(other.textContent).not.toContain(agent.model);
  expect(other.textContent).toContain("separate-model");
  expect(screen.queryByText(/匹配 1 个版本/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("protects a filtered rollback against a newer head even when that version used no model", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [edited, created] })
    .mockRejectedValueOnce(new Error("其他人刚修改了这条记忆"));
  render(detail());
  const model = await screen.findByLabelText<HTMLSelectElement>("按参与模型筛选历史");
  fireEvent.change(model, { target: { value: agent.model } });
  expect(screen.getAllByRole("listitem")).toHaveLength(1);
  fireEvent.click(screen.getByText("回滚到 v1"));
  await screen.findByRole("alert");
  expect(rpc).toHaveBeenLastCalledWith("current", "projectMemory/rollback", {
    workspace, id: created.entry.id, version: 1, updated_at: edited.entry.updated_at,
  }, expect.any(AbortSignal));
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "回滚到 v1" }).disabled).toBe(true);
});

it("filters by stable writer and operation, distinguishes same names and restores both filters after a drill down", async () => {
  const other = { ...created, actor: { ...agent, session_id: "chat-3" },
    entry: { ...created.entry, id: "second", title: "另一条" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [edited, other, created] });
  render(<MemoryTimeline token="current" workspace={workspace} onBack={vi.fn()} onUpdate={vi.fn()} />);
  const writer = await screen.findByLabelText<HTMLSelectElement>("按修改人筛选历史");
  const action = screen.getByLabelText<HTMLSelectElement>("按操作筛选历史");
  const chosen = within(writer).getByRole<HTMLOptionElement>("option", { name: /视觉设计.*chat-2/ });
  expect(within(writer).getByRole("option", { name: /视觉设计.*chat-3/ })).toBeTruthy();
  fireEvent.change(writer, { target: { value: chosen.value } });
  fireEvent.change(action, { target: { value: "edited" } });
  expect(screen.getByText("没有匹配的版本")).toBeTruthy();
  fireEvent.change(action, { target: { value: "created" } });
  expect(screen.getByRole("listitem").textContent).toContain(created.entry.title);
  expect(screen.queryByText("另一条")).toBeNull();
  fireEvent.click(screen.getByText("创建"));
  fireEvent.click(screen.getByText("只看这条记忆的版本"));
  expect(screen.getAllByRole("listitem")).toHaveLength(2);
  fireEvent.click(screen.getByLabelText("返回项目时间线"));
  expect(action.value).toBe("created");
  expect(writer.value).toBe(chosen.value);
  expect(screen.getByRole("listitem").textContent).toContain("回滚到 v1");
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(screen.getAllByRole("listitem")).toHaveLength(3);
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("keeps proposal authors searchable while filtering rollbacks by the person who restored them", async () => {
  const restored = { ...edited, action: "rollback", restored_from: 2, version: 3 };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [restored, merged, created] });
  render(detail());
  const action = await screen.findByLabelText<HTMLSelectElement>("按操作筛选历史");
  fireEvent.change(action, { target: { value: "rollback" } });
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: "初稿作者" } });
  const writer = screen.getByLabelText<HTMLSelectElement>("按修改人筛选历史");
  fireEvent.change(writer, { target: { value: within(writer).getByRole<HTMLOptionElement>("option", { name: /用户/ }).value } });
  expect(screen.getByRole("listitem").textContent).toContain("回滚至 v2");
  expect(screen.getByText(/内容来自 v2/)).toBeTruthy();
  fireEvent.click(screen.getByText("查看创建记录"));
  expect(action.value).toBe("");
  expect(writer.value).toBe("");
  expect(screen.getAllByRole("listitem")).toHaveLength(3);
});
