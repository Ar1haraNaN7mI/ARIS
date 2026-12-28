import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryTimeline } from "./MemoryTimeline";
import { ProjectMemory } from "./ProjectMemory";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "D:/briefing";
const actor = { kind: "agent", via: "team", agent_name: "原始作者", agent_id: "writer",
  session_id: "writer-session", team_name: "调研组", team_id: "research" };
const user = { kind: "user", via: "panel" };
const entry = { id: "date", title: "报表时间", content: "按工作日", source: "agent",
  updated_at: "2026-02-03T00:00:00.000000001Z" };
const first = { action: "created", version: 1, actor, entry };
const head = { action: "edited", version: 2, actor: { ...actor, agent_name: "修订者" },
  entry: { ...entry, content: "按自然日", updated_at: "2026-02-03T00:00:00.000000002Z" } };
const restored = { action: "rollback", version: 3, actor: user, restored_from: 1,
  entry: { ...entry, source: "user", updated_at: "2026-02-03T00:00:00.000000003Z" } };
const pinned = { id: entry.id, updated_at: head.entry.updated_at, mode: "pinned", blocked: false, faded: false };
const feed = { workspace, versions: [head, first], recall_policy: { revision: "abc", fade_days: 90, items: [pinned] } };
const current = { ...pinned, updated_at: restored.entry.updated_at, mode: "auto" };
const fresh = { workspace, versions: [restored, head, first],
  recall_policy: { revision: "def", fade_days: 90, items: [current] } };
const mutation = { workspace, entries: [restored.entry], entry: restored.entry, inject: true, generate: true,
  recall_policy: fresh.recall_policy };
const deliveries = { workspace, id: entry.id, latest_updated_at: restored.entry.updated_at,
  latest_version: restored.version, incomplete: false, deleted: false, teams: [] };
const props = { token: "local", workspace, id: entry.id, onBack: vi.fn() };
const detail = <MemoryTimeline {...props} onUpdate={vi.fn()} />;

it.each([
  [pinned, "常驻", "常驻需重设"],
  [{ ...pinned, blocked: true }, "常驻暂停", "需核对后重新设为常驻"],
  [{ ...pinned, mode: "search_only" }, "仅检索", "保留仅检索"],
  [{ ...pinned, mode: "auto", faded: true }, "自动 · 已淡出", "解除淡出"],
] as const)("explains the current rule %s next to the guarded rollback, even if the head is filtered", async (rule, mode, hint) => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...feed, recall_policy: { ...feed.recall_policy, items: [rule] } });
  render(detail);
  const label = await screen.findByText("使用方式 · " + mode);
  expect(within(label.closest("li")!).getByText("v2")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: "原始作者" } });
  expect(screen.queryByText(/使用方式 ·/)).toBeNull();
  const rollback = screen.getByRole("button", { name: "回滚到 v1" });
  expect(screen.getByText("新版本由你维护 · " + hint).id).toBe(rollback.getAttribute("aria-describedby"));
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "projectMemory/history", { id: entry.id }, expect.any(AbortSignal));
});

it("isolates stale, duplicate and deleted heads without hiding a verified neighbor in the project timeline", async () => {
  const named = (id: string) => ({ ...head, entry: { ...head.entry, id, title: id } });
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [head, named("old"), named("copy"),
    { ...named("gone"), action: "deleted" }, first], recall_policy: { ...feed.recall_policy, items: [
    pinned, { ...pinned, id: "old", updated_at: entry.updated_at },
    { ...pinned, id: "copy" }, { ...pinned, id: "copy" }, { ...pinned, id: "gone" },
  ] } });
  render(<MemoryTimeline {...props} id={undefined} onUpdate={vi.fn()} />);
  const label = await screen.findByText("使用方式 · 常驻");
  expect(within(label.closest("li")!).getByText(entry.title)).toBeTruthy();
  expect(screen.getAllByText(/使用方式 ·/)).toHaveLength(1);
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("does not disclose management metadata or actions to a read-only reference", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed);
  render(<MemoryTimeline {...props} reference={{ version: 1, updated_at: entry.updated_at, onUnavailable: vi.fn() }} />);
  await screen.findByText("回答时的版本");
  expect(screen.queryByText(/使用方式 ·|常驻需重设|回滚到/)).toBeNull();
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "projectMemory/history",
    { id: entry.id, references_only: true }, expect.any(AbortSignal));
});

it("uses the verified history read for the receipt and undo, preserving the original author", async () => {
  const changed = { ...fresh, recall_policy: { ...fresh.recall_policy,
    revision: "new", items: [{ ...current, mode: "search_only" }] } };
  vi.mocked(rpc).mockResolvedValueOnce(feed).mockResolvedValueOnce(mutation)
    .mockResolvedValueOnce(changed).mockResolvedValueOnce(deliveries);
  render(detail);
  fireEvent.click(await screen.findByText("回滚到 v1"));
  await screen.findByText("新版本由你维护，当前使用方式为仅检索。");
  expect(screen.queryByText(/如需常驻/)).toBeNull();
  expect(screen.getByText(/内容来自 v1 · 原始作者/)).toBeTruthy();
  const undo = screen.getByRole("button", { name: "撤销本次回滚 · 恢复 v2" });
  expect(document.getElementById(undo.getAttribute("aria-describedby")!)?.textContent).toContain("保留仅检索");
  expect(rpc).toHaveBeenNthCalledWith(2, "local", "projectMemory/rollback", {
    workspace, id: entry.id, version: 1, updated_at: head.entry.updated_at,
  }, expect.any(AbortSignal));
  expect(vi.mocked(rpc).mock.calls.map(([, method]) => method)).toEqual([
    "projectMemory/history", "projectMemory/rollback", "projectMemory/history", "projectMemory/deliveries",
  ]);
});

it.each([
  undefined,
  { ...feed.recall_policy, items: [{ ...current, updated_at: "2026-02-03T00:00:00.000000004Z" }] },
])("does not infer a successful mode change from a write receipt when history cannot attest it %#", async recall_policy => {
  vi.mocked(rpc).mockResolvedValueOnce(feed).mockResolvedValueOnce(mutation)
    .mockResolvedValueOnce({ ...fresh, recall_policy }).mockResolvedValueOnce(deliveries);
  render(detail);
  fireEvent.click(await screen.findByText("回滚到 v1"));
  await screen.findByText("撤销本次回滚 · 恢复 v2");
  expect(screen.queryByText(/使用方式 ·|当前使用方式为|常驻需重设|保留自动匹配/)).toBeNull();
});

it("can explicitly pin the verified restored version without creating another revision", async () => {
  const result = { ...mutation, recall_policy: { ...fresh.recall_policy, revision: "ghi",
    items: [{ ...current, mode: "pinned" }] } };
  vi.mocked(rpc).mockResolvedValueOnce(feed).mockResolvedValueOnce(mutation)
    .mockResolvedValueOnce(fresh).mockResolvedValueOnce(deliveries).mockResolvedValueOnce(result);
  const onUpdate = vi.fn();
  render(<MemoryTimeline {...props} onUpdate={onUpdate} />);
  fireEvent.click(await screen.findByText("回滚到 v1"));
  const again = await screen.findByRole("button", { name: "重新常驻 v3" });
  expect(rpc).toHaveBeenCalledTimes(4);
  fireEvent.click(again);
  await screen.findByText("新版本由你维护，当前使用方式为常驻。");
  expect(rpc).toHaveBeenCalledTimes(5);
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/setRecallPolicy", {
    workspace, revision: fresh.recall_policy.revision, action: "mode", id: entry.id,
    updated_at: restored.entry.updated_at, mode: "pinned",
  }, expect.any(AbortSignal));
  expect(onUpdate).toHaveBeenLastCalledWith(result);
  expect(screen.queryByText("重新常驻 v3")).toBeNull();
  expect(screen.getByText("撤销本次回滚 · 恢复 v2")).toBeTruthy();
});

it("withdraws the pin action if the saved receipt refers to a different version", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed).mockResolvedValueOnce(mutation)
    .mockResolvedValueOnce(fresh).mockResolvedValueOnce(deliveries)
    .mockResolvedValueOnce({ ...mutation, recall_policy: { revision: "other", fade_days: 90, items: [pinned] } });
  const onUpdate = vi.fn();
  render(<MemoryTimeline {...props} onUpdate={onUpdate} />);
  fireEvent.click(await screen.findByText("回滚到 v1"));
  fireEvent.click(await screen.findByRole("button", { name: "重新常驻 v3" }));
  await screen.findByRole("alert");
  expect(onUpdate).toHaveBeenCalledTimes(1);
  expect(screen.queryByText("重新常驻 v3")).toBeNull();
  expect(screen.queryByText(/当前使用方式为常驻/)).toBeNull();
});

it.each([false, true])("returns to the list without mixing policy revisions, another note present=%s", async another => {
  const changed = { ...fresh, recall_policy: { revision: "new", fade_days: 90, items: [{ ...current, mode: "search_only" }] } };
  const receipt = another ? { ...mutation, entries: [restored.entry, { ...entry, id: "second", title: "行业" }],
    recall_policy: { ...mutation.recall_policy, items: [current, { ...pinned, id: "second", updated_at: entry.updated_at }] } } : mutation;
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, entries: [head.entry], inject: true, generate: true, recall_policy: feed.recall_policy })
    .mockResolvedValueOnce(feed).mockResolvedValueOnce(receipt).mockResolvedValueOnce(changed).mockResolvedValueOnce(deliveries);
  render(<ProjectMemory token="local" workspace={workspace} />);
  fireEvent.click(await screen.findByText(entry.title));
  fireEvent.click(screen.getByText("版本历史"));
  fireEvent.click(await screen.findByText("回滚到 v1"));
  await screen.findByText("新版本由你维护，当前使用方式为仅检索。");
  fireEvent.click(screen.getByLabelText("返回项目记忆"));
  if (another) {
    expect(screen.getByText(/记忆使用设置暂不可用/)).toBeTruthy();
    expect(screen.queryByLabelText("记忆使用方式")).toBeNull();
  } else {
    expect(screen.getByRole("button", { name: "仅检索" }).getAttribute("aria-pressed")).toBe("true");
  }
  expect(rpc).toHaveBeenCalledTimes(5);
});
