import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryNavigation } from "./MemoryNavigation";
import { ProjectMemory } from "./ProjectMemory";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/research";
const at = "2026-12-20T08:30:00.000000001Z";
const entry = { id: "note", title: "统计范围", content: "按签约日统计", source: "user", updated_at: at };
const initial = { workspace, entries: [entry], generate: true, inject: true };
const evidence = { kind: "decision", tunnel_id: "audit", topic: "如何统计订单", from_name: "运营",
  to_name: "核验", message_id: "proposal", related_id: "approval", at };
const user = { kind: "user", via: "panel" };
const created = { version: 1, action: "created", entry: { ...entry, updated_at: "2026-12-17T00:07:02Z" },
  actor: { ...user, via: "team", team_id: "original", team_name: "指标核对", session_id: "a",
    agent_id: "ops", agent_name: "运营", evidence } };
const edited = { version: 2, action: "edited", actor: user, entry: { ...entry, title: "统计时间",
  content: "按回款日统计", updated_at: "2026-12-18T00:07:02Z" } };
const restored = { version: 3, action: "rollback", restored_from: 1, actor: user,
  entry: { ...entry, updated_at: "2026-12-19T00:07:02Z" } };
const current = { ...restored, version: 4, restored_from: 3, entry };
const history = { workspace, versions: [current, restored, edited, created] };
const delivery = { kind: "team", id: "sales", name: "华南销售", session_id: "s1", agent_id: "writer",
  agent_name: "分析师", turn_id: "turn", assistant_id: "answer", at, archived: false, model_id: "sales-engine",
  active: false, version: 4, provided: false, searched: true, cited: true, delivery: true };
const old = { ...delivery, version: 1, provided: true, searched: false, cited: false, delivery: false };
const second = { ...delivery, id: "research", session_id: "s2", name: "区域调研", cited: false, delivery: false };
const anotherTurn = { ...second, turn_id: "followup", assistant_id: "reply" };
const standalone = { kind: "chat", id: "q", name: "普通对话", version: 4, session_id: "q", turn_id: "turn",
  assistant_id: "answer", archived: true, at, provided: true, delivery: false, searched: false, cited: false, active: false };
const admin = { ...second, session_id: "admin-session", agent_id: undefined, agent_name: "管理员",
  assistant_id: undefined, active: true, provided: true, searched: false };
const impact = { workspace, id: entry.id, latest_version: 4, latest_updated_at: at, deleted: false, incomplete: false,
  rows: [old, delivery, second, anotherTurn, standalone, admin] };
const changeVersion = (version: number) =>
  fireEvent.change(screen.getByLabelText("关系图版本"), { target: { value: String(version) } });
const node = (name: RegExp) => within(screen.getByRole("group", { name: "来源、记忆版本与接收者" }))
  .getByRole("button", { name });
const activity = () => Array.from(document.querySelectorAll<HTMLElement>(".mi-row"));
const publication = { result_id: "north." + "a".repeat(64), team_id: "north", team_name: "华北分部",
  agent_id: "stat", agent_name: "统计员", session_id: "stat-session", turn_id: "publish", saved_at: at,
  relation: "cited", files: [] };
const before = { action: "read", result: publication, text: "隐私原稿", files: [], references: [] };
const comparison = { session_id: "s1", turn_id: "turn", result_id: publication.result_id, status: "changed",
  before, current: { ...before, result: { ...publication, result_id: "north." + "b".repeat(64), turn_id: "revise" } },
  native_read: true, reread: null };
const receivers = { ...impact, rows: [old, ...[delivery, second].map(row => ({ ...row, via_results: [publication] }))] };
async function start(records: unknown = impact, versions: unknown = history) {
  const open = vi.fn().mockResolvedValue(undefined);
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce(versions).mockResolvedValueOnce(records);
  const view = render(<MemoryNavigation.Provider value={{ busy: false, open }}>
    <ProjectMemory token="token" workspace={workspace} />
  </MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(entry.title));
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: "关系图" }));
  await waitFor(() => expect(rpc).toHaveBeenCalledTimes(3));
  expect(rpc).toHaveBeenNthCalledWith(2, "token", "projectMemory/history", { id: entry.id }, expect.any(AbortSignal));
  expect(rpc).toHaveBeenNthCalledWith(3, "token", "projectMemory/impact", { id: entry.id }, expect.any(AbortSignal));
  return { open, view };
}

it("checks the whole selected revision on demand, filters by receipt, and jumps to the precise receiving answer", async () => {
  const { open } = await start(receivers);
  const panel = within(await screen.findByRole("region", { name: "本版稿件流转" }));
  expect(panel.getByText("1 份原稿 · 2 个接收会话")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("搜索接收者"), { target: { value: "华南" } });
  expect(rpc).toHaveBeenCalledTimes(3);
  vi.mocked(rpc).mockResolvedValueOnce(receivers).mockResolvedValueOnce(comparison)
    .mockResolvedValueOnce({ ...comparison, session_id: "s2", reread: { turn_id: "followup", at } });
  fireEvent.click(panel.getByText("核对本版稿次"));
  fireEvent.click(await panel.findByText("仅见旧稿 1"));
  expect(panel.getByText("后来补读 1")).toBeTruthy();
  expect(panel.queryByText("区域调研")).toBeNull();
  expect(node(/分析师.*华南销售/).textContent).toContain("仅见旧稿");
  expect(rpc).toHaveBeenCalledTimes(6);
  expect(rpc).toHaveBeenNthCalledWith(5, "token", "teams/compareResult",
    { session_id: "s1", turn_id: "turn", result_id: publication.result_id }, expect.any(AbortSignal));
  fireEvent.click(panel.getByRole("button", { name: /统计员.*华南销售/ }));
  expect(panel.getByText("原稿协商和修订")).toBeTruthy();
  expect(panel.getByText("当前稿")).toBeTruthy();
  expect(screen.queryByText(before.text)).toBeNull();
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [delivery] });
  fireEvent.click(panel.getByText("定位接收回答"));
  await waitFor(() => expect(open).toHaveBeenCalledWith("token", workspace,
    { kind: "team", id: "sales", origin: { session: "s1", agent: "writer", assistant: "answer" } },
    undefined, expect.any(AbortSignal)));
  changeVersion(1);
  expect(screen.queryByText("核对本版稿次")).toBeNull();
  expect(screen.queryByText("仅见旧稿")).toBeNull();
  changeVersion(4);
  expect(screen.queryByText("仅见旧稿")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(7);
});

it("drops late checks on cancel, collapse and version changes and hides actions for stale relations", async () => {
  await start(receivers);
  const panel = within(await screen.findByRole("region", { name: "本版稿件流转" }));
  for (const action of ["取消核对", "稿件流转", "切换"]) {
    let finish!: (value: unknown) => void;
    vi.mocked(rpc).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    fireEvent.click(panel.getByText("核对本版稿次"));
    const signal = vi.mocked(rpc).mock.calls.at(-1)![3];
    if (action === "切换") changeVersion(1);
    else fireEvent.click(panel.getByText(action));
    expect(signal?.aborted).toBe(true);
    await act(async () => finish(receivers));
  }
  expect(rpc).toHaveBeenCalledTimes(6);
  changeVersion(4);
  vi.mocked(rpc).mockResolvedValueOnce({ ...receivers, latest_version: 5 });
  fireEvent.click(screen.getByText("核对本版稿次"));
  expect(await screen.findByText("重新读取关系图")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /统计员.*华南销售/ })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(7);
});

it("separates a version's confirmation from the original writing turn in the graph", async () => {
  const draft = { ...created, entry: { ...created.entry, source: "agent" },
    actor: { kind: "agent", via: "chat", session_id: "writer", session_name: "草拟口径", turn_id: "draft" } };
  const confirmed = { ...edited, action: "confirmed", entry: { ...entry, updated_at: edited.entry.updated_at },
    actor: { kind: "user", via: "chat", session_id: "approval", session_name: "确认口径" } };
  const { open } = await start(impact, { workspace, versions: [current, { ...restored, restored_from: 2 }, confirmed, draft] });
  expect(await screen.findByText(/v2 确认 · 用户 · 独立聊天 · 确认口径/)).toBeTruthy();
  expect(screen.getByText(/智能体 · 独立聊天 · 草拟口径/)).toBeTruthy();
  const directory = { conversations: ["writer", "approval"].map(id => ({ kind: "chat", id })) };
  vi.mocked(rpc).mockResolvedValueOnce(directory).mockResolvedValueOnce(directory);
  fireEvent.click(node(/打开确认会话/));
  await waitFor(() => expect(open).toHaveBeenCalledWith("token", workspace,
    { kind: "chat", id: "approval", origin: { session: "approval" } }, undefined, expect.any(AbortSignal)));
  fireEvent.click(node(/打开来源会话/));
  await waitFor(() => expect(open).toHaveBeenLastCalledWith("token", workspace,
    { kind: "chat", id: "writer", origin: { session: "writer",
      write: { turn: "draft", id: entry.id, updatedAt: draft.entry.updated_at } } }, undefined, expect.any(AbortSignal)));
});

it("locates readers by originating team, author and filename without changing the destination to that publication", async () => {
  const source = { team_name: "华北分部", team_id: "north", agent_name: "统计员", agent_id: "statistician",
    session_id: "n1", turn_id: "original", result_id: "n-report", files: ["Orders.csv"], saved_at: at, relation: "cited" };
  const reader = { ...second, searched: false, via_results: [source] };
  const { open } = await start({ ...impact, rows: [old, delivery, reader, { ...standalone, via_results: [] }] });
  expect(await screen.findByText("3 个接收会话 · 3 条记录")).toBeTruthy();
  expect(node(/分析师.*区域调研/).textContent).toContain("经项目成果");
  expect(node(/分析师.*区域调研/).textContent).not.toMatch(/明确引用|检索命中/);
  fireEvent.change(screen.getByLabelText("筛选关系记录"), { target: { value: "result" } });
  expect(screen.getByText("1 个接收会话 · 1 条记录")).toBeTruthy();
  for (const value of ["华北分部", "统计员", "orders.csv", "n-report"]) {
    fireEvent.change(screen.getByLabelText("搜索接收者"), { target: { value } });
    expect(activity()).toHaveLength(1);
    expect(within(activity()[0]).getByText(reader.name)).toBeTruthy();
  }
  fireEvent.click(screen.getByText("经项目成果 · 1 份"));
  expect(screen.getByText("华北分部 · 统计员")).toBeTruthy();
  expect(screen.getByText("文件 · Orders.csv")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(3);
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [reader] });
  fireEvent.click(screen.getByText("查看回答"));
  await waitFor(() => expect(open).toHaveBeenCalledWith("token", workspace, {
    kind: "team", id: reader.id, origin: { session: reader.session_id, agent: reader.agent_id, assistant: reader.assistant_id },
  }, undefined, expect.any(AbortSignal)));
  changeVersion(1);
  expect(screen.queryByText(/华北分部/)).toBeNull();
});

it("separates same-name roles across teams, keeps independent Admin and chat branches, and links each version exactly", async () => {
  const { open } = await start();
  expect(await screen.findByText("4 个接收会话 · 5 条记录")).toBeTruthy();
  expect(node(/管理员.*区域调研/).textContent).toContain("执行中");
  expect(node(/普通对话/).textContent).toContain("已归档");
  expect(node(/分析师.*华南销售/).textContent).toContain("明确引用 1");
  fireEvent.click(node(/分析师.*区域调研/));
  expect(activity()).toHaveLength(2);
  expect(screen.getByText("1 个接收会话 · 2 条记录")).toBeTruthy();
  expect(screen.queryByText("查看最终稿")).toBeNull();
  fireEvent.click(screen.getByText("重置筛选"));
  fireEvent.change(screen.getByLabelText("筛选关系记录"), { target: { value: "delivery" } });
  expect(activity()).toHaveLength(1);
  expect(within(activity()[0]).getByText("明确引用")).toBeTruthy();
  changeVersion(1);
  expect(activity()).toHaveLength(1);
  expect(within(activity()[0]).getByText("系统提供")).toBeTruthy();
  expect(within(activity()[0]).queryByText("明确引用")).toBeNull();
  expect(screen.queryByText("查看最终稿")).toBeNull();
  changeVersion(2);
  expect(screen.getByText("本版暂无接收记录")).toBeTruthy();
  expect(screen.queryByText(evidence.topic)).toBeNull();
  changeVersion(4);
  expect(rpc).toHaveBeenCalledTimes(3);
  fireEvent.change(screen.getByLabelText("搜索接收者"), { target: { value: "s1" } });
  vi.mocked(rpc).mockResolvedValueOnce({ conversations: [delivery] });
  fireEvent.click(screen.getByText("查看回答"));
  await waitFor(() => expect(open).toHaveBeenCalledWith("token", workspace,
    { kind: "team", id: "sales", origin: { session: "s1", agent: "writer", assistant: "answer" } },
    undefined, expect.any(AbortSignal)));
});

it("traces nested rollbacks to a confirmed decision, verifies both participants and returns to the selected version", async () => {
  const { open } = await start();
  expect(await screen.findByText("运营 ⇄ 核验")).toBeTruthy();
  expect(screen.getByText("用户 · 项目记忆面板 · 回滚至 v3")).toBeTruthy();
  const directory = { conversations: [{ id: "original", kind: "team" }] };
  const thread = { id: "audit", decision: { proposal_id: "proposal" }, messages: [
    { kind: "proposal", id: "proposal", from: "a", to: "b" },
    { kind: "accept", id: "approval", from: "b", to: "a", reply_to: "proposal" },
  ] };
  vi.mocked(rpc).mockResolvedValueOnce(directory).mockResolvedValueOnce({ team: { id: "original", tunnels: [] } })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ team: { id: "original", tunnels: [thread] } });
  fireEvent.click(screen.getByText("查看协作原文"));
  expect(await screen.findByText(/找不到对应的协作通道/)).toBeTruthy();
  expect(open).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText("查看协作原文"));
  await waitFor(() => expect(open).toHaveBeenCalledWith("token", workspace,
    { kind: "team", id: "original", origin: { session: "a", agent: "ops", evidence: "decision",
      tunnel: "audit", message: "proposal", related: "approval" } }, undefined, expect.any(AbortSignal)));
  changeVersion(2);
  fireEvent.click(screen.getByText("查看本版与历史"));
  const selected = screen.getByText("v2").closest("button")!;
  expect(selected.getAttribute("aria-expanded")).toBe("true");
  expect(document.activeElement).toBe(selected);
  expect(screen.getByText("回滚到 v2")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(7);
});

it("shows every merged proposal after a rollback and follows its own draft even with matching role names", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  const proposals = ["华南", "华北"].map((name, i) => {
    const author = { kind: "agent", via: "team", team_id: "team-" + i, team_name: "统计",
      agent_id: "analysis", agent_name: "分析员", session_id: "session-" + i, turn_id: "submission-" + i };
    return { id: "p-" + i, name, version: 1, base_version: 1, author, creator: author, adjusted: true,
      versions: [{ version: 1, actor: author, title: name + "报表", content: name + "范围", updated_at: created.entry.updated_at }] };
  });
  const joint = { ...edited, entry: { ...entry, updated_at: edited.entry.updated_at }, proposals };
  const versions = [current, { ...restored, restored_from: 2 }, joint, created];
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions }).mockResolvedValueOnce(impact)
    .mockResolvedValueOnce({ conversations: [{ kind: "team", id: "team-1" }] });
  render(<MemoryNavigation.Provider value={{ busy: false, open }}>
    <ProjectMemory token="token" workspace={workspace} />
  </MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(entry.title));
  fireEvent.click(screen.getByRole("button", { name: "关系图" }));
  const south = within(await screen.findByRole("group", { name: "方案来源 · 华南" }));
  const north = within(screen.getByRole("group", { name: "方案来源 · 华北" }));
  expect(south.getByText("合并时有调整")).toBeTruthy();
  expect(north.getByText("合并时有调整")).toBeTruthy();
  expect(screen.getByText(/合并人 · 用户/)).toBeTruthy();
  fireEvent.click(south.getByText("查看稿次和回执"));
  const details = within(screen.getByRole("group", { name: "合并来源 · 华南" }));
  fireEvent.click(details.getByText("查看方案修改记录"));
  expect(details.getByText("标题 · 第 1 稿").nextElementSibling?.textContent).toBe("华南报表");
  expect(details.getByText("方案提交当轮模型回执")).toBeTruthy();
  fireEvent.click(north.getByText("查看稿次和回执"));
  expect(screen.queryByRole("group", { name: "合并来源 · 华南" })).toBeNull();
  expect(screen.getByRole("group", { name: "合并来源 · 华北" }).textContent).toContain("session-1");
  expect(rpc).toHaveBeenCalledTimes(3);
  fireEvent.click(north.getByText("打开方案提交会话"));
  await waitFor(() => expect(open).toHaveBeenCalledWith("token", workspace, {
    kind: "team", id: "team-1", origin: { session: "session-1", agent: "analysis",
      write: { turn: "submission-1", id: "note", updatedAt: joint.entry.updated_at, proposal: { id: "p-1", version: 1 } } },
  }, undefined, expect.any(AbortSignal)));
  changeVersion(1);
  expect(screen.queryByRole("group", { name: "方案来源 · 华北" })).toBeNull();
  expect(screen.getByText("运营 ⇄ 核验")).toBeTruthy();
});

it("opens a retained publication even when its answer has been compacted", async () => {
  await start({ ...impact, rows: [{ ...delivery, assistant_id: undefined }] });
  const pointer = { id: entry.id, version: 4, team_id: "sales", agent_id: "writer", session_id: "s1", turn_id: "turn" };
  vi.mocked(rpc).mockResolvedValueOnce({ ...pointer, at, workspace, text: "保留下来的最终成果" });
  fireEvent.click(await screen.findByText("查看最终稿"));
  expect(await screen.findByText("保留下来的最终成果")).toBeTruthy();
  expect(screen.queryByText("查看回答")).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith("token", "projectMemory/delivery", pointer, expect.any(AbortSignal));
});

it("reveals only the selected session's turn receipts and verifies the memory's exact revision", async () => {
  await start({ ...impact, rows: [delivery, old] });
  const session = { id: "s1", cwd: workspace, events: [
    { id: "turn", type: "turn_start", at },
    { type: "model_receipt", id: "event", turn_id: "turn", at, receipt: {
      call_id: "call", status: "success", attempt: 1, elapsed_ms: 80, stage: "worker", route: "primary",
      assigned_model: "sales-engine", kei_gateway: true, kei_request_id: "keilog4",
      usage: { protocol: "responses", requested_model: "sales-engine", reported_model: "observed", request_id: "keilog4" },
    } },
    { type: "assistant_message", id: "answer", text: "回答", at },
    { type: "memory_trace", id: "trace", turn_id: "turn", assistant_id: "answer", at,
      references: [{ id: entry.id, updated_at: at, searched: true, cited: true, provided: false }] },
  ] };
  vi.mocked(rpc).mockResolvedValue({ session });
  fireEvent.click(await screen.findByText("本轮模型回执"));
  const link = await screen.findByRole<HTMLAnchorElement>("link", { name: "查看 KEI 日志" });
  expect(new URL(link.href).searchParams.get("requestId")).toBe("keilog4");
  expect(rpc).toHaveBeenLastCalledWith("token", "sessions/get", { id: "s1" }, expect.any(AbortSignal));
  changeVersion(1);
  expect(screen.queryByText("observed")).toBeNull();
  fireEvent.click(screen.getByText("本轮模型回执"));
  expect(await screen.findByText(/无法核对这轮请求/)).toBeTruthy();
  expect(screen.queryByRole("link")).toBeNull();
});

it.each([
  { latest_version: 5 }, { latest_updated_at: "2026-12-20T08:30:00.000000002Z" },
  { deleted: true }, { workspace: "/elsewhere" }, { id: "other" },
])("prevents a graph from combining different snapshots %#", async mismatch => {
  await start({ ...impact, ...mismatch });
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByText(evidence.topic)).toBeNull();
  expect(activity()).toHaveLength(0);
  vi.mocked(rpc).mockResolvedValueOnce(history).mockResolvedValueOnce({ ...impact, incomplete: true });
  fireEvent.click(screen.getByText("重新读取"));
  expect(await screen.findByText(/部分记录未能读取/)).toBeTruthy();
  expect(activity()).toHaveLength(5);
});

it("cancels a late impact scan on project changes", async () => {
  let finish!: (v: unknown) => void;
  const pending = new Promise(resolve => { finish = resolve; });
  const { view } = await start(pending);
  const signal = vi.mocked(rpc).mock.calls[2][3];
  vi.mocked(rpc).mockResolvedValueOnce({ ...initial, workspace: "/other", entries: [] });
  view.rerender(<ProjectMemory token="token" workspace="/other" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(impact));
  expect(screen.queryByText(evidence.topic)).toBeNull();
  expect(screen.queryByText(delivery.name)).toBeNull();
});

it("keeps a deleted note's graph separate from identically numbered versions in the full timeline", async () => {
  const deletion = { ...current, action: "deleted", version: 5,
    entry: { ...entry, updated_at: "2026-12-21T08:30:00Z" } };
  const unrelated = { ...created, entry: { ...entry, id: "other", title: "其他项目规范" }, actor: user };
  const proposal = { ...created, actor: { ...created.actor, evidence: {
    ...evidence, kind: "cowork_result", topic: "核对交付口径",
  } } };
  vi.mocked(rpc).mockResolvedValueOnce({ ...initial, entries: [] })
    .mockResolvedValueOnce({ workspace, versions: [deletion, current, restored, edited, unrelated, proposal] })
    .mockResolvedValueOnce({ ...impact, latest_version: 5, latest_updated_at: deletion.entry.updated_at, deleted: true,
      rows: [{ ...old, via_results: [publication] }] });
  render(<ProjectMemory workspace={workspace} token="token" />);
  fireEvent.click(await screen.findByText("时间线", { selector: "button:enabled" }));
  fireEvent.change(await screen.findByLabelText("搜索记忆历史"), { target: { value: "核对交付口径" } });
  fireEvent.click(await screen.findByText("创建"));
  fireEvent.click(screen.getByRole("button", { name: "查看 v1 关系图" }));
  expect(await screen.findByText("这条记忆已删除，仅显示删除前的记录。")).toBeTruthy();
  expect(screen.queryByText("核对本版稿次")).toBeNull();
  expect(screen.getByText("运营 → 核验")).toBeTruthy();
  const versions = screen.getByLabelText<HTMLSelectElement>("关系图版本");
  expect(Array.from(versions.options, option => option.value)).toEqual(["4", "3", "2", "1"]);
  expect(versions.value).toBe("1");
  expect(screen.queryByText(/其他项目规范/)).toBeNull();
  changeVersion(2);
  fireEvent.click(screen.getByRole("button", { name: "返回时间线" }));
  expect(screen.getByLabelText<HTMLInputElement>("搜索记忆历史").value).toBe("");
  expect(screen.getByText("v2").closest("button")?.getAttribute("aria-expanded")).toBe("true");
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("can inspect additional recipients without losing records with a repeated role name", async () => {
  const rows = Array.from({ length: 13 }, (_, n) => ({
    ...second, id: "team-" + n, name: "调研 " + n, session_id: "session-" + n, model_id: "model-" + n,
  }));
  await start({ ...impact, rows });
  expect(await screen.findByText("13 个接收会话 · 13 条记录")).toBeTruthy();
  expect(activity()).toHaveLength(5);
  fireEvent.click(screen.getByText("更多接收者（剩余 8）"));
  fireEvent.click(screen.getByText("更多接收者（剩余 3）"));
  fireEvent.click(node(/调研 12/));
  expect(activity()).toHaveLength(1);
  expect(within(activity()[0]).getByText("指派模型 model-12")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("搜索接收者"), { target: { value: "model-6" } });
  expect(activity()).toHaveLength(1);
  expect(within(activity()[0]).getByText("调研 6")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(3);
});
