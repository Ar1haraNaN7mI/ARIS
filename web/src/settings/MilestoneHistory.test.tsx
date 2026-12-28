import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { ProjectMemory } from "./ProjectMemory";
import { MemoryTimeline } from "./MemoryTimeline";
import { resolveRestore } from "./milestoneHistory";
import type { Revision } from "./memoryOrigins";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const token = "this-project", workspace = "/research";
const time = (v: number) => "2026-10-09T12:12:01.00000" + v + "Z";
const actor = { kind: "user", via: "panel" } as const;
const milestone = { id: "march", name: "投稿前", count: 2, created_at: time(1) };
const origin = { id: milestone.id, batch: "first-batch" };
const head = { workspace, inject: true, generate: false };
function revisions(id: string, title: string): Revision[] {
  const entry = { id, title, content: "原稿", updated_at: time(1), source: "agent" };
  return [
    { actor, action: "rollback", version: 5, restored_from: 1, entry: { ...entry, source: "user", updated_at: time(5) },
      milestone: { ...origin, batch: "later-batch" } },
    { actor, action: "edited", version: 4, entry: { ...entry, content: "复审", source: "user", updated_at: time(4) } },
    { actor, action: "rollback", version: 3, restored_from: 1, entry: { ...entry, source: "user", updated_at: time(3) },
      milestone: origin },
    { actor, action: "edited", version: 2, entry: { ...entry, content: "修订稿", source: "user", updated_at: time(2) } },
    { actor: { kind: "agent", via: "chat", agent_name: "分析员", session_name: "原始试验", session_id: id },
      action: "created", version: 1, entry },
  ];
}
const a = revisions("a", "分组规则"), b = revisions("b", "入组标准");
const initial = { ...head, entries: [a[3].entry, b[3].entry] };
const listing = { workspace, milestones: [milestone] };
const preview = { milestone, guard: "approved-stamps", restorable: true, items: [a, b].map(rows => ({
  status: "changed", target: rows[4].entry, current: rows[3].entry, current_version: 2, version: 1,
})) };
const restored = [a[2].entry, b[2].entry];
const feed = { workspace, versions: a.flatMap((row, i) => [row, b[i]]) };
const mock = vi.mocked(rpc);
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const summaries = () => document.querySelectorAll<HTMLButtonElement>(".mt-summary");

it("opens the exact restored batch from the project receipt even if the snapshot has been restored again", async () => {
  mock.mockResolvedValueOnce(initial).mockResolvedValueOnce(listing).mockResolvedValueOnce({ workspace, preview })
    .mockResolvedValueOnce({ ...head, restored, entries: restored }).mockResolvedValueOnce(feed).mockResolvedValueOnce(listing)
    .mockResolvedValueOnce({ ...head, entries: [a[0].entry, b[0].entry] });
  render(<ProjectMemory token={token} workspace={workspace} />);
  await screen.findByText("分组规则");
  expect(rpc).toHaveBeenCalledTimes(1);
  click("项目快照");
  fireEvent.click(await screen.findByText("投稿前"));
  fireEvent.click(await screen.findByText("恢复 2 条记忆"));
  click("确认恢复 2 条");
  fireEvent.click(await screen.findByText("查看本次恢复"));
  await screen.findByText(/同批快照恢复 · 匹配 2 条记忆/);
  expect(summaries()).toHaveLength(2);
  for (const row of summaries()) expect(within(row).getByText("v3")).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/history", {}, expect.any(AbortSignal));
  expect(screen.getByText(/批次 ID.*first-batch/)).toBeTruthy();
  click("只看这条记忆的版本");
  expect(summaries()).toHaveLength(5);
  click("返回项目时间线");
  expect(summaries()).toHaveLength(2);
  click("退出批次");
  expect(summaries()).toHaveLength(10);
  click("返回项目快照");
  await screen.findByText("投稿前");
  click("返回项目记忆");
  await waitFor(() => expect(document.querySelectorAll('time[datetime="' + time(5) + '"]')).toHaveLength(2));
  for (const title of ["分组规则", "入组标准"]) {
    fireEvent.click(screen.getByText(title));
    expect(screen.getByText("原稿")).toBeTruthy();
  }
  expect(rpc).toHaveBeenCalledTimes(7);
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/list", {}, expect.any(AbortSignal));
});

function delivery(id: string, name: string) {
  const role = { agent_id: id + "-review", session_id: id + "-session" };
  return { team_id: id, name, revision: id + "-revision", archived: false, plan: [role],
    lanes: [{ ...role, name: "复核人", files: [id + ".md"], status: "affected",
      memories: [{ id, version: 1, relation: "cited", change: "memory_updated" }] }] };
}
const currentNotes = [a[0].entry, b[0].entry];
const source = { ...head, entries: currentNotes };
const report = { workspace, generated_at: time(6), incomplete: false, warnings: [], readers: [],
  notes: [{ ...a[0].entry, version: 5, deleted: false },
    { ...b[0].entry, id: "external", title: "无关记忆", version: 5, deleted: false }],
  teams: [delivery("a", "统计组"), delivery("external", "无关团队")] };

async function openUpdates() {
  render(<ProjectMemory token={token} workspace={workspace} />);
  await screen.findByText("分组规则");
  click("时间线");
  await waitFor(() => expect(summaries()).toHaveLength(10));
  fireEvent.click(summaries()[0]);
  click("查看同批恢复");
  // A narrower display must not remove the second note from the batch check.
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: "分组规则" } });
  expect(summaries()).toHaveLength(1);
  click("核对整批影响 · 2 条");
  await screen.findByText("统计组");
}

it("estimates only teams using the restored versions and returns to this batch after checking unused notes once", async () => {
  mock.mockResolvedValueOnce(source).mockResolvedValueOnce(feed).mockResolvedValueOnce(report)
    .mockResolvedValueOnce(source).mockRejectedValueOnce(new Error("测试估算")).mockResolvedValueOnce(feed);
  await openUpdates();
  expect(screen.getByText(/已核对 2 条记忆的恢复版本/)).toBeTruthy();
  expect(screen.queryByText("无关团队")).toBeNull();
  expect(screen.queryByText("自动复核项目记忆")).toBeNull();
  const choices = within(screen.getByLabelText("按项目记忆筛选")).getAllByRole("option");
  expect(choices).toHaveLength(3);
  expect(choices.map(o => o.textContent).join(" ")).not.toContain("无关记忆");
  expect(mock.mock.calls.map(c => c[1])).toEqual(["projectMemory/list", "projectMemory/history",
    "projectMemory/updates", "projectMemory/list"]);
  click("全选当前结果 · 1");
  click("预估所选团队用量与费用");
  await screen.findByText("测试估算");
  expect(mock).toHaveBeenLastCalledWith(token, "teams/estimateInbox", {
    revisions: [{ team_id: "a", revision: "a-revision" }], with_billing: false,
  }, expect.any(AbortSignal));
  click("返回恢复批次");
  await screen.findByText(/同批快照恢复 · 匹配 2 条记忆/);
  for (const row of summaries()) expect(within(row).getByText("v5")).toBeTruthy();
  click("返回项目记忆");
  expect(screen.getByLabelText("长期记忆")).toBeTruthy();
  expect(mock).toHaveBeenCalledTimes(6);
});

it("withholds the entire batch quote if another note has moved on and restores global controls only by choice", async () => {
  mock.mockResolvedValueOnce(source).mockResolvedValueOnce(feed).mockResolvedValueOnce({
    ...report, notes: [...report.notes, { ...b[0].entry, version: 6, updated_at: time(6), deleted: false }],
  }).mockResolvedValueOnce(report);
  await openUpdates();
  expect(screen.getByText(/1 条记忆已变化/)).toBeTruthy();
  expect(screen.queryByRole("checkbox")).toBeNull();
  expect(mock).toHaveBeenCalledTimes(3);
  click("查看整个项目");
  await screen.findByText("无关团队");
  expect(screen.getByText("全选当前结果 · 2")).toBeTruthy();
  expect(screen.queryByText(/本次快照恢复 ·/)).toBeNull();
  expect(screen.getByLabelText("返回项目记忆")).toBeTruthy();
});

it("keeps a batch separate from individual rollbacks, including after a search for its ID", async () => {
  const single = { ...a[0], milestone: undefined };
  mock.mockResolvedValueOnce({ workspace, versions: [single, ...feed.versions.slice(1)] });
  render(<MemoryTimeline token={token} workspace={workspace} onUpdate={vi.fn()} onBack={vi.fn()} />);
  const action = await screen.findByLabelText("按操作筛选历史");
  fireEvent.change(action, { target: { value: "milestone" } });
  expect(summaries()).toHaveLength(3);
  fireEvent.change(screen.getByLabelText("搜索记忆历史"), { target: { value: "FIRST-BATCH" } });
  expect(summaries()).toHaveLength(2);
  fireEvent.click(summaries()[1]);
  click("查看同批恢复");
  expect(summaries()).toHaveLength(2);
  click("清除筛选");
  expect(summaries()).toHaveLength(10);
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("traces a batch from a single note and returns to that version without changing either note", async () => {
  mock.mockResolvedValueOnce({ workspace, versions: a }).mockResolvedValueOnce(feed);
  render(<MemoryTimeline token={token} workspace={workspace} id="a" onUpdate={vi.fn()} onBack={vi.fn()} />);
  await screen.findByText("查看同批恢复");
  fireEvent.click(summaries()[2]);
  click("查看同批恢复");
  await screen.findByText(/同批快照恢复 · 匹配 2 条记忆/);
  expect(summaries()).toHaveLength(2);
  expect(within(summaries()[1]).getByText("入组标准")).toBeTruthy();
  click("返回版本历史");
  expect(summaries()[2].getAttribute("aria-expanded")).toBe("true");
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("syncs label edits back to the original note without moving the open version or reloading", async () => {
  mock.mockResolvedValueOnce({ workspace, versions: a, labels_supported: true })
    .mockResolvedValueOnce({ ...feed, labels_supported: true })
    .mockResolvedValueOnce({ workspace, version_label: {
      id: "a", version: 3, updated_at: time(3), labels: ["审稿确认"],
    } });
  render(<MemoryTimeline token={token} workspace={workspace} id="a" onUpdate={vi.fn()} onBack={vi.fn()} />);
  await screen.findByText("查看同批恢复");
  fireEvent.click(summaries()[2]);
  click("查看同批恢复");
  await screen.findByText(/同批快照恢复 · 匹配 2 条记忆/);
  click("添加标签");
  fireEvent.change(screen.getByLabelText("新标签"), { target: { value: "审稿确认" } });
  click("保存标签");
  await screen.findByText(/标签已保存/);
  click("返回版本历史");
  expect(within(summaries()[2]).getByText("审稿确认")).toBeTruthy();
  expect(summaries()[2].getAttribute("aria-expanded")).toBe("true");
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("rejects incomplete, duplicate, cross-batch and ambiguous receipts without guessing the closest timestamp", () => {
  const link = { id: milestone.id, stamps: restored };
  expect(resolveRestore(feed.versions, link)?.mark).toEqual(origin);
  expect(resolveRestore(a, link)).toBeUndefined();
  expect(resolveRestore(feed.versions, { ...link, stamps: [restored[0]] })).toBeUndefined();
  expect(resolveRestore(feed.versions, { ...link, stamps: [restored[0], b[0].entry] })).toBeUndefined();
  expect(resolveRestore(feed.versions, { ...link, stamps: [restored[0], restored[0]] })).toBeUndefined();
  expect(resolveRestore([...feed.versions, a[2]], link)).toBeUndefined();
  expect(resolveRestore(feed.versions, { ...link, id: "other" })).toBeUndefined();
});

it("checks an affected note on demand and discards the pending confirmation on a stale comparison", async () => {
  mock.mockResolvedValueOnce(initial).mockResolvedValueOnce(listing).mockResolvedValueOnce({ workspace, preview })
    .mockResolvedValueOnce({ workspace, id: "a", latest_updated_at: time(4) })
    .mockResolvedValueOnce({ workspace, preview: { ...preview, guard: "new" } });
  render(<ProjectMemory token={token} workspace={workspace} />);
  await screen.findByText("分组规则");
  click("项目快照");
  fireEvent.click(await screen.findByText("投稿前"));
  fireEvent.click(await screen.findByText("分组规则"));
  expect(mock).toHaveBeenCalledTimes(3);
  click("恢复 2 条记忆");
  click("影响范围");
  fireEvent.click(await screen.findByText("刷新记忆"));
  await waitFor(() => expect(screen.getByText("恢复 2 条记忆")).toBeTruthy());
  expect(screen.queryByText("确认恢复 2 条")).toBeNull();
  expect(mock.mock.calls.map(call => call[1])).toEqual(["projectMemory/list", "projectMemory/milestones",
    "projectMemory/previewMilestone", "projectMemory/impact", "projectMemory/previewMilestone"]);
});

it("refreshes the pick list in the active panel without moving the name or silently selecting new notes", async () => {
  mock.mockResolvedValueOnce(initial).mockResolvedValueOnce(listing).mockResolvedValueOnce({ ...head, entries: restored });
  render(<ProjectMemory token={token} workspace={workspace} />);
  await screen.findByText("分组规则");
  click("项目快照");
  await screen.findByText("投稿前");
  click("新建快照");
  fireEvent.change(screen.getByLabelText("快照名称"), { target: { value: "交稿前" } });
  click("全选");
  click("刷新待选记忆");
  await screen.findByText(/2 条已选记忆已更新/);
  expect(screen.getByDisplayValue("交稿前")).toBeTruthy();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "保存快照" }).disabled).toBe(true);
});
