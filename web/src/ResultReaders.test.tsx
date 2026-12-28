import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { ProjectResultReceipt } from "./ProjectResultReceipt";
import { ResultReaders, type ResultReader, type ResultPublisher } from "./ResultReaders";
import { openResultReader } from "./resultNavigation";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import { TeamDelivery } from "./TeamDelivery";
import type { Team, TeamAgent } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
vi.mock("./resultNavigation", () => ({ openResultReader: vi.fn().mockResolvedValue(undefined) }));
const contact = vi.hoisted(() => vi.fn((_props: unknown) => <span>联系作者入口</span>));
vi.mock("./ResultContact", () => ({ ResultContact: contact }));

const token = "local", workspace = "D:/research", at = "2026-10-09T10:11:00Z";
const author: TeamAgent = { id: "writer", name: "主笔", session_id: "source", run_id: "task",
  delivery: "independent", role: "写作", prompt: "", files: [], status: "completed", profile_id: "p", depends_on: [] };
const team: Team = { id: "reports", name: "月报", created_at: at, status: "completed", goal: "整理",
  agents: [author], events: [], files: [], checkpoints: [], handoffs: [] };
const publisher: ResultPublisher = { team_id: "reports", team_name: "月报", agent_id: "writer", agent_name: "主笔",
  result_id: "latest", saved_at: at, files: [], session_id: "source", turn_id: "latest-turn" };
const reader: ResultReader = { kind: "chat", id: "chat", title: "简报", session_id: "chat", turn_id: "read",
  result_id: "original", current: false, at, reads: 3 };
const worker: ResultReader = { ...reader, kind: "team", id: "team", session_id: "assistant", agent_id: "edit",
  agent_name: "编辑", result_id: "latest", current: true };
const admin: ResultReader = { ...reader, kind: "team", id: "team", session_id: "admin", agent_name: "Admin" };
const report = { workspace, run_id: "task", publisher, readers: [reader, worker, admin], incomplete: false };
const before = { action: "read", result: { ...publisher, result_id: "original", turn_id: "old-turn" },
  text: "旧版数据 100 元", files: [], references: [] };
const current = { ...before, result: publisher, text: "新版数据 200 元" };
const anchor = { session_id: "chat", turn_id: "read", result_id: "original" };
const comparison = { ...anchor, status: "changed", before, current, reread: null };
const navigation = { busy: false, open: vi.fn() };
function fixture(agent = author, scope = workspace, data = { ...team, agents: [agent] }) {
  return <MemoryNavigation.Provider value={navigation}>
    <ResultReaders token={token} workspace={scope} team={data} agent={agent} />
  </MemoryNavigation.Provider>;
}
const toggle = () => fireEvent.click(screen.getByRole("button", { name: "谁读过" }));
const mock = vi.mocked(rpc);
afterEach(() => { cleanup(); mock.mockReset(); vi.clearAllMocks(); });

it("opens the exact current publication only on demand and routes reader types without waking them", async () => {
  mock.mockResolvedValueOnce(report);
  render(fixture());
  expect(mock).not.toHaveBeenCalled();
  toggle();
  expect(mock).toHaveBeenCalledWith(token, "teams/resultReaders", {
    workspace, team_id: "reports", agent_id: "writer", session_id: "source", run_id: "task",
  }, expect.any(AbortSignal));
  const chat = within(await screen.findByRole("listitem", { name: "简报 · 独立聊天" }));
  const agent = within(screen.getByRole("listitem", { name: "简报 · 编辑" }));
  const controller = within(screen.getByRole("listitem", { name: "简报 · ARIS 主会话" }));
  expect(chat.getByText("共读取 3 轮")).toBeTruthy();
  expect(agent.queryByText("起草复核消息")).toBeNull();
  expect(screen.getAllByText("旧稿")).toHaveLength(2);
  fireEvent.click(agent.getByText("查看读取回执"));
  await waitFor(() => expect(openResultReader).toHaveBeenLastCalledWith(
    token, workspace, worker, publisher, navigation, expect.any(AbortSignal), false));
  fireEvent.click(chat.getByText("起草复核消息"));
  await waitFor(() => expect(openResultReader).toHaveBeenLastCalledWith(
    token, workspace, reader, publisher, navigation, expect.any(AbortSignal), true));
  fireEvent.click(controller.getByText("起草复核消息"));
  await waitFor(() => expect(openResultReader).toHaveBeenLastCalledWith(
    token, workspace, admin, publisher, navigation, expect.any(AbortSignal), true));
  expect(mock).toHaveBeenCalledTimes(1);
  expect(navigation.open).not.toHaveBeenCalled();
});

it("offers the final author's readers next to feedback, never on another role's supporting file", async () => {
  mock.mockResolvedValueOnce({ delivery: { agent_id: "writer", session_id: "source", run_id: "task",
    status: "completed", stale: false, text: "本轮结论", artifacts: [], tunnel_ids: [],
    sources: [{ agent_id: "support", artifacts: [{ path: "资料.md", text: "调研" }] }] } });
  render(<TeamDelivery team={{ ...team, agents: [{ ...author, delivery: "final" }] }}
    workspace={workspace} token={token} onOpenTunnel={vi.fn()} />);
  await screen.findByText("谁读过");
  fireEvent.click(screen.getByText("资料.md"));
  expect(screen.queryByText("谁读过")).toBeNull();
  expect(mock).toHaveBeenCalledTimes(1);
});

it("excludes archived, admin, unfinished, supporting, ambiguous and legacy dependency roles", () => {
  const view = render(fixture({ ...author, delivery: "supporting" }));
  expect(screen.queryByText("谁读过")).toBeNull();
  const legacy = { ...author, delivery: undefined };
  for (const data of [{ ...team, archived: true }, { ...team, agents: [author, { ...author, id: "also" }] },
    { ...team, admin: { session_id: "source" } as Team["admin"] },
    { ...team, agents: [legacy, { ...author, id: "other", session_id: "final", depends_on: [author.id] }] }]) {
    view.rerender(fixture(data.agents[0], workspace, data));
    expect(screen.queryByText("谁读过")).toBeNull();
  }
  view.rerender(fixture({ ...author, status: "running" }));
  expect(screen.queryByText("谁读过")).toBeNull();
  view.rerender(fixture(legacy));
  expect(screen.getByText("谁读过")).toBeTruthy();
});

it("keeps only unambiguous sessions, marks partial counts, and distinguishes equal role labels", async () => {
  mock.mockResolvedValueOnce({ ...report, readers: [reader, { ...reader, turn_id: "contradictory" },
    { ...reader, session_id: "wrong" }, worker, { ...worker, session_id: "other", id: "another" }] });
  render(fixture());
  toggle();
  await screen.findByText(/部分记录无法核对/);
  expect(screen.queryByText("简报 · 独立聊天")).toBeNull();
  expect(screen.getByText("简报 · 编辑 · assistant")).toBeTruthy();
  expect(screen.getByText("简报 · 编辑 · other")).toBeTruthy();
  expect(screen.queryByText("起草复核消息")).toBeNull();
});

it("filters stale receivers locally across pages without hiding a newly refreshed version", async () => {
  const readers = Array.from({ length: 15 }, (_, i) => ({ ...worker, id: "team-" + i, session_id: "user-" + i }));
  mock.mockResolvedValueOnce({ ...report, readers: [...readers, reader] }).mockResolvedValueOnce({ ...report, readers: [worker] });
  render(fixture());
  toggle();
  fireEvent.click(await screen.findByLabelText("只看旧稿读者"));
  expect(screen.getAllByRole("listitem")).toHaveLength(1);
  expect(screen.getByText("简报 · 独立聊天")).toBeTruthy();
  expect(mock).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByText("刷新读者列表"));
  expect(await screen.findByText("简报 · 编辑")).toBeTruthy();
  expect(screen.queryByLabelText("只看旧稿读者")).toBeNull();
});

it("shows further readers from the same snapshot without another scan or any model request", async () => {
  const readers = Array.from({ length: 13 }, (_, i) => ({ ...worker, id: "team-" + i, session_id: "user-" + i }));
  mock.mockResolvedValueOnce({ ...report, readers });
  render(fixture());
  toggle();
  fireEvent.click(await screen.findByText(/显示更多读者/));
  expect(screen.getAllByRole("listitem")).toHaveLength(readers.length);
  expect(screen.queryByText(/显示更多读者/)).toBeNull();
  expect(mock).toHaveBeenCalledTimes(1);
});

it.each([{ workspace: "E:/copy" }, { run_id: "different" },
  { publisher: { ...publisher, session_id: "changed" } }, { publisher: { ...publisher, agent_id: "changed" } }])(
  "rejects an unrelated response and retries only on request %#", async patch => {
    mock.mockResolvedValueOnce({ ...report, ...patch }).mockResolvedValueOnce({ ...report, readers: [] });
    render(fixture());
    toggle();
    await screen.findByRole("alert");
    expect(screen.queryByText("查看读取回执")).toBeNull();
    fireEvent.click(screen.getByText("刷新读者列表"));
    await screen.findByText(/尚未找到其他会话/);
    expect(mock).toHaveBeenCalledTimes(2);
  });

it("aborts list reads across workspaces and ignores a late reply", async () => {
  let finish!: (value: unknown) => void;
  mock.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const view = render(fixture());
  toggle();
  const signal = mock.mock.calls[0][3]!;
  view.rerender(fixture(author, "E:/new"));
  expect(signal.aborted).toBe(true);
  await act(async () => finish(report));
  expect(screen.queryByText("简报 · 独立聊天")).toBeNull();
  expect(screen.getByText("谁读过").getAttribute("aria-expanded")).toBe("false");
});

it("compares the exact reading with one lookup and keeps the contact action on the reader side", async () => {
  mock.mockResolvedValueOnce({ ...report, readers: [reader] }).mockResolvedValueOnce(comparison);
  render(fixture());
  toggle();
  fireEvent.click(await screen.findByText("与当前稿对比"));
  await screen.findByText("正文已修改", {}, { timeout: 4000 });
  expect(mock).toHaveBeenCalledTimes(2);
  expect(mock).toHaveBeenLastCalledWith(token, "teams/compareResult", anchor, expect.any(AbortSignal));
  expect(contact).not.toHaveBeenCalled();
  expect(openResultReader).not.toHaveBeenCalled();
});

it("does not substitute a newer publication during a comparison", async () => {
  mock.mockResolvedValueOnce({ ...report, readers: [reader] }).mockResolvedValueOnce({ ...comparison,
    current: { ...current, result: { ...publisher, result_id: "changed-again" } } });
  render(fixture());
  toggle();
  fireEvent.click(await screen.findByText("与当前稿对比"));
  expect((await screen.findByRole("alert")).textContent).toContain("刷新读者列表");
  expect(document.body.textContent).not.toContain("200");
});

it("recognizes a renamed publication from the same turn without suggesting a recheck", async () => {
  mock.mockResolvedValueOnce({ ...report, readers: [{ ...reader, current: true }] }).mockResolvedValueOnce({
    ...comparison, before: { ...current, result: { ...publisher, team_name: "原名", result_id: "original" } },
  });
  render(fixture());
  toggle();
  fireEvent.click(await screen.findByText("读取明细与用量"));
  await screen.findByText("当时读取的就是当前交付。");
  expect(screen.queryByText("起草复核消息")).toBeNull();
  expect(screen.queryByText(/未查到接收会话后续读取/)).toBeNull();
});

it("rejects changed text disguised as a rename within the original turn", async () => {
  mock.mockResolvedValueOnce({ ...report, readers: [{ ...reader, current: true }] }).mockResolvedValueOnce({
    ...comparison, before: { ...before, result: { ...publisher, team_name: "原名", result_id: "original" } },
  });
  render(fixture());
  toggle();
  fireEvent.click(await screen.findByText("读取明细与用量"));
  await screen.findByRole("alert");
  expect(screen.queryByText("当时读取的就是当前交付。")).toBeNull();
  expect(screen.queryByText("读取轮次用量")).toBeNull();
});

it("keeps an inherited receipt inspectable without offering to contact the author", async () => {
  mock.mockResolvedValueOnce({ ...comparison, native_read: false });
  render(<ProjectResultReceipt token={token} workspace={workspace} sessionId={reader.session_id} turnId={reader.turn_id}
    args={{ action: "read", result_id: reader.result_id }} ok content={JSON.stringify(before)} />);
  fireEvent.click(screen.getByText("与当前稿对比"));
  await screen.findByText("正文已修改", {}, { timeout: 4000 });
  expect(contact).not.toHaveBeenCalled();
});

it("provides both exact versions to the author's contact action only after a proven read", async () => {
  mock.mockResolvedValueOnce({ ...comparison, native_read: true });
  render(<ProjectResultReceipt token={token} workspace={workspace} sessionId={reader.session_id} turnId={reader.turn_id}
    args={{ action: "read", result_id: reader.result_id }} ok content={JSON.stringify(before)} />);
  expect(contact).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText("与当前稿对比"));
  await screen.findByText("联系作者入口");
  expect(contact.mock.calls[0]?.[0]).toEqual({ token, workspace, publisher, before: before.result,
    reader: { session_id: reader.session_id, turn_id: reader.turn_id } });
});
