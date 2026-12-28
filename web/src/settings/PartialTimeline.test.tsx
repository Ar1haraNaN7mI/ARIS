import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryTimeline } from "./MemoryTimeline";
import type { Revision } from "./memoryOrigins";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "D:/team";
const stamp = (n: number) => "2026-10-21T15:00:00.00000000" + n + "Z";
const user = { kind: "user", via: "panel" } as const;
const author = { kind: "agent", via: "team", agent_name: "定价员", session_id: "first", team_id: "plan",
  team_name: "调研", agent_id: "analyst", model: "research-model" } as const;
const id = "entry";
const old: Revision = { version: 1, action: "created", actor: author, entry: {
  id, title: "原始投放", source: "agent", updated_at: stamp(1), content: "预算：10\n渠道：甲" } };
const head: Revision = { version: 2, action: "edited", actor: { ...author, agent_name: "运营", session_id: "second" },
  entry: { ...old.entry, title: "当前投放", updated_at: stamp(2), content: "预算：20\n渠道：乙" } };
const restored: Revision = { action: "edited", version: 3, actor: user,
  entry: { ...head.entry, content: "预算：10\n渠道：乙", source: "user", updated_at: stamp(3) },
  partial_restore: { from_version: 1, base_version: 2, title: false, parts: [1] } };
const undo: Revision = { action: "rollback", version: 4, actor: user,
  entry: { ...head.entry, source: "user", updated_at: stamp(4) }, restored_from: 2 };
const digest = "ab".repeat(32);
const preview = { workspace, preview: {
  id, version: 1, base_version: 2, updated_at: stamp(2), current_title: head.entry.title,
  previous_title: old.entry.title, digest, segments: [
    { current: "预算：20", previous: "预算：10", part: 1 }, { current: "\n" },
    { current: "渠道：乙", previous: "渠道：甲", part: 2 },
  ],
} };
function feed(...versions: Revision[]) {
  const top = versions[0];
  return { workspace, versions, recall_policy: {
    revision: "policy", fade_days: 90, items: [{ id, updated_at: top.entry.updated_at,
      mode: "search_only", blocked: false, faded: false }],
  } };
}
const result = ({ entry }: Revision) => ({ workspace, entries: [entry], entry, inject: true, generate: true });
const deliveries = (n: number) => ({ workspace, id, latest_updated_at: stamp(n), latest_version: n,
  incomplete: false, deleted: false, teams: [] });
const props = { token: "token", workspace, id, onBack: vi.fn() };
const button = () => screen.findByRole("button", { name: "局部回滚 · 从 v1 选择内容" });
async function apply() {
  fireEvent.click(await button());
  fireEvent.click(await screen.findByRole("checkbox", { name: /第 1 处/ }));
  const text = screen.getByRole("region", { name: "保存结果预览" }).textContent;
  expect(text).toContain(restored.entry.content);
  expect(text).toContain(head.entry.title);
  expect((screen.getByText("回滚到 v1") as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByText("保存为新版本"));
}

it("uses the hidden head for the preview, saves only numbered selections and undoes to the real base", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed(head, old)).mockResolvedValueOnce(preview)
    .mockResolvedValueOnce(result(restored)).mockResolvedValueOnce(feed(restored, head, old))
    .mockResolvedValueOnce(deliveries(3)).mockResolvedValueOnce(result(undo))
    .mockResolvedValueOnce(feed(undo, restored, head, old)).mockResolvedValueOnce(deliveries(4));
  const onUpdate = vi.fn();
  render(<MemoryTimeline {...props} onUpdate={onUpdate} />);
  await button();
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: "定价员" } });
  expect(screen.queryByText("v2")).toBeNull();
  await apply();
  const line = await screen.findByRole("group", { name: "v3 局部回滚来源" });
  expect(line.textContent).toContain("底稿 · 运营");
  expect(line.textContent).toContain("来源 · 定价员");
  expect(line.textContent).toContain("正文第 1 处");
  expect(screen.queryByText(/内容来自 v1/)).toBeNull();
  expect(screen.getByText(/当前使用方式为仅检索/)).toBeTruthy();
  const base = { workspace, id, updated_at: head.entry.updated_at, version: 1 };
  expect(rpc).toHaveBeenNthCalledWith(2, "token", "projectMemory/previewPartial", base, expect.any(AbortSignal));
  expect(rpc).toHaveBeenNthCalledWith(3, "token", "projectMemory/restorePartial",
    { ...base, digest, title: false, parts: [1] }, expect.any(AbortSignal));
  expect(onUpdate).toHaveBeenCalledWith(result(restored), restored.entry);
  fireEvent.click(screen.getByText("撤销本次回滚 · 恢复 v2"));
  await screen.findByText("查看新版本 v4");
  expect(rpc).toHaveBeenNthCalledWith(6, "token", "projectMemory/rollback",
    { workspace, id, updated_at: stamp(3), version: 2 }, expect.any(AbortSignal));
  expect(onUpdate).toHaveBeenLastCalledWith(result(undo), undo.entry);
});

it("follows both inputs from the operation filter without changing the signed author", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed(restored, head, old));
  render(<MemoryTimeline {...props} id={undefined} onUpdate={vi.fn()} />);
  const operations = await screen.findByLabelText("按操作筛选历史");
  fireEvent.change(operations, { target: { value: "partial" } });
  expect(screen.queryByText("v1")).toBeNull();
  fireEvent.click(screen.getByText("局部回滚 · 取自 v1"));
  const line = screen.getByRole("group", { name: "v3 局部回滚来源" });
  fireEvent.click(within(line).getByText("查看来源 v1"));
  expect(screen.getByText("v1").closest("button")?.getAttribute("aria-expanded")).toBe("true");
  fireEvent.click(screen.getByText("v3"));
  fireEvent.click(screen.getByText("查看底稿 v2"));
  expect(screen.getByText("v2").closest("button")?.getAttribute("aria-expanded")).toBe("true");
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("will not attach an undo or a pin to a different selection even with identical text", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed(head, old)).mockResolvedValueOnce(preview)
    .mockResolvedValueOnce(result(restored)).mockResolvedValueOnce(feed({ ...restored,
      partial_restore: { ...restored.partial_restore!, parts: [2] } }, head, old));
  render(<MemoryTimeline {...props} onUpdate={vi.fn()} />);
  await apply();
  await screen.findByText(/当前记录已变化/);
  expect(screen.queryByText(/撤销本次回滚|查看新版本|重新常驻/)).toBeNull();
});

it("does not publish a different write receipt or retry a stale selection as a full restore", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed(head, old)).mockResolvedValueOnce(preview)
    .mockResolvedValueOnce(result({ ...restored, entry: { ...restored.entry, content: old.entry.content } }));
  const onUpdate = vi.fn();
  render(<MemoryTimeline {...props} onUpdate={onUpdate} />);
  await apply();
  await screen.findByText(/无法核对本次局部回滚/);
  expect(onUpdate).not.toHaveBeenCalled();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("does not offer partial restoration of a deleted note, identical text, or a chat reference", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed({ ...head, action: "deleted" }, old))
    .mockResolvedValueOnce(feed({ ...head, entry: { ...old.entry, updated_at: stamp(2) } }, old))
    .mockResolvedValueOnce(feed(head, old));
  for (const view of [
    <MemoryTimeline {...props} onUpdate={vi.fn()} />, <MemoryTimeline {...props} onUpdate={vi.fn()} />,
    <MemoryTimeline {...props} reference={{ version: 1, updated_at: stamp(1), onUnavailable: vi.fn() }} />,
  ]) {
    const { unmount } = render(view);
    await screen.findByText("v1");
    expect(screen.queryByRole("button", { name: /局部回滚/ })).toBeNull();
    unmount();
  }
  expect(rpc).toHaveBeenCalledTimes(3);
});
