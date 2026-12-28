import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryTimeline } from "./MemoryTimeline";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:\\project", id = "colour", token = "local";
const first = { version: 1, action: "created",
  actor: { kind: "agent", via: "team", session_id: "c1", session_name: "首发", agent_name: "设计师", agent_id: "d1", model: "sky-model" },
  entry: { id, title: "品牌主色", content: "天青色", source: "agent", updated_at: "2026-10-08T07:20:05Z" } };
const second = { version: 2, action: "edited", actor: { kind: "user", via: "panel" },
  entry: { ...first.entry, content: "深蓝色", source: "user", updated_at: "2026-10-08T08:00:00Z" } };
const other = { ...first, entry: { ...first.entry, id: "other", title: "旧款主色" } };
const mark = (labels: string[], row = first) => ({
  id: row.entry.id, version: row.version, updated_at: row.entry.updated_at, labels,
});
const feed = (labels: string[] = []) => ({ workspace, versions: [second, first], labels_supported: true,
  version_labels: labels.length ? [mark(labels)] : [] });
const update = vi.fn();
const view = (path = workspace) => <MemoryTimeline token={token} workspace={path} onBack={vi.fn()} onUpdate={update} />;
const summaries = () => document.querySelectorAll<HTMLButtonElement>(".mt-summary");
const change = (title: string, value: string) => fireEvent.change(screen.getByLabelText(title), { target: { value } });
const click = (title: string) => fireEvent.click(screen.getByText(title));
const filter = "按标签筛选历史";
const method = "projectMemory/setVersionLabels";
const history = "projectMemory/history";

it("reuses a label from another note, filters stamped versions and rolls back against the hidden head", async () => {
  const notes = { ...feed(), versions: [second, first, other], version_labels: [mark(["上线前-2"], other)] };
  vi.mocked(rpc).mockResolvedValueOnce(notes)
    .mockResolvedValueOnce({ workspace, version_label: mark(["上线前-2", "上线前"]) });
  render(view());
  await screen.findByLabelText(filter);
  fireEvent.click(summaries()[1]);
  click("添加标签");
  fireEvent.click(within(screen.getByLabelText("项目已有标签")).getByText("上线前-2"));
  change("新标签", " 上线前 ");
  click("保存标签");
  await screen.findByText(/标签已保存/);
  expect(rpc).toHaveBeenLastCalledWith(token, method, { workspace, ...mark(["上线前-2", "上线前"]), expected: [] }, expect.any(AbortSignal));
  expect(update).not.toHaveBeenCalled();
  expect(summaries()).toHaveLength(3);
  expect(screen.getByText("有标签 · 2")).toBeTruthy();
  change(filter, "*");
  expect(summaries()).toHaveLength(2);
  change(filter, "#上线前");
  expect(summaries()).toHaveLength(1);
  change("搜索记忆历史", "上线前-2");
  const models = screen.getByLabelText("按参与模型筛选历史");
  change("按参与模型筛选历史", within(models).getByRole<HTMLOptionElement>("option", { name: /sky-model/ }).value);
  expect(summaries()).toHaveLength(1);
  click("只看这条记忆的版本");
  expect(summaries()).toHaveLength(2);
  expect(screen.getByText("有标签 · 1")).toBeTruthy();
  fireEvent.click(screen.getByLabelText("返回项目时间线"));
  expect((screen.getByLabelText(filter) as HTMLSelectElement).value).toBe("#上线前");
  expect(summaries()).toHaveLength(1);
  expect(rpc).toHaveBeenCalledTimes(2);

  const restored = { ...second, version: 3, action: "rollback", restored_from: 1,
    entry: { ...second.entry, content: first.entry.content, updated_at: "2026-10-08T09:00:00Z" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, entry: restored.entry, entries: [restored.entry] })
    .mockResolvedValueOnce({ ...notes, versions: [restored, ...notes.versions],
      version_labels: [...notes.version_labels, mark(["上线前-2", "上线前"])] })
    .mockResolvedValueOnce({ workspace, id, latest_updated_at: restored.entry.updated_at,
      latest_version: 3, incomplete: false, deleted: false, teams: [] });
  click("回滚到 v1");
  await waitFor(() => expect(summaries()).toHaveLength(4));
  expect(rpc).toHaveBeenNthCalledWith(3, token, "projectMemory/rollback",
    { workspace, id, version: 1, updated_at: second.entry.updated_at }, expect.any(AbortSignal));
  expect(summaries()[0].querySelector(".mt-labels")).toBeNull();
  expect(within(summaries()[2]).getByText("上线前")).toBeTruthy();
});

async function startEdit() {
  render(view());
  await screen.findByLabelText(filter);
  fireEvent.click(summaries()[1]);
  click("编辑标签");
  change("新标签", "复审");
  click("保存标签");
}

it("recovers a lost response by reading only this note once and never submitting twice", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed(["初审"])).mockRejectedValueOnce(new Error("offline"))
    .mockResolvedValueOnce(feed(["初审", "复审"]));
  await startEdit();
  await screen.findByText(/标签已保存/);
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith(token, history, { id }, expect.any(AbortSignal));
  expect(within(summaries()[1]).getByText("复审")).toBeTruthy();
});

it("rebases on a concurrent edit and waits for explicit confirmation before a second write", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed(["初审"])).mockRejectedValueOnce(new Error("stale"))
    .mockResolvedValueOnce(feed(["签字"])).mockResolvedValueOnce({ workspace, version_label: mark(["签字", "复审"]) });
  await startEdit();
  fireEvent.click(await screen.findByText("合并我的改动"));
  expect(screen.getByLabelText("移除标签 签字")).toBeTruthy();
  expect(screen.queryByLabelText("移除标签 初审")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
  click("保存标签");
  await screen.findByText(/标签已保存/);
  expect(rpc).toHaveBeenLastCalledWith(token, method,
    { workspace, ...mark(["签字", "复审"]), expected: ["签字"] }, expect.any(AbortSignal));
  expect(screen.queryByText("初审 · 1")).toBeNull();
});

it("adopts the remote labels in the list and filters without writing the discarded draft", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed(["初审"])).mockRejectedValueOnce(new Error("stale"))
    .mockResolvedValueOnce(feed(["发布"]));
  await startEdit();
  fireEvent.click(await screen.findByText("采用最新标签"));
  expect(screen.getByText("发布 · 1")).toBeTruthy();
  change(filter, "#发布");
  expect(summaries()).toHaveLength(1);
  expect(screen.queryByText("复审")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("isolates broken annotation files and excludes deletion events, private references and unsupported servers", async () => {
  const removed = { ...second, version: 3, action: "deleted", entry: { ...second.entry, updated_at: "2026-10-09T01:00:00Z" } };
  vi.mocked(rpc).mockResolvedValueOnce({ ...feed(["私有"]), versions: [removed, second, first, other],
    labels_unavailable: [other.entry.id] }).mockResolvedValueOnce(feed(["私有"]))
    .mockResolvedValueOnce({ ...feed(["私有"]), labels_supported: undefined });
  const { rerender } = render(view());
  await screen.findByText("标签不可用");
  expect(screen.getByText("私有 · 1")).toBeTruthy();
  fireEvent.click(summaries()[0]);
  expect(screen.queryByText("添加标签")).toBeNull();
  fireEvent.click(summaries()[3]);
  expect(screen.queryByText("添加标签")).toBeNull();
  fireEvent.click(summaries()[2]);
  expect(screen.getByText("编辑标签")).toBeTruthy();
  rerender(<MemoryTimeline token={token} workspace={workspace} id={id} onBack={vi.fn()}
    reference={{ version: 1, updated_at: first.entry.updated_at, onUnavailable: vi.fn() }} />);
  await screen.findByText("回答时的版本");
  expect(rpc).toHaveBeenLastCalledWith(token, history, { id, references_only: true }, expect.any(AbortSignal));
  expect(screen.queryByText("私有")).toBeNull();
  expect(screen.queryByText("编辑标签")).toBeNull();
  rerender(view());
  await screen.findByText("创建");
  fireEvent.click(summaries()[1]);
  expect(screen.queryByLabelText(filter)).toBeNull();
  expect(screen.queryByText("添加标签")).toBeNull();
});

it("keeps a draft on manual refresh even when another window removed the active filter", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(feed(["初审"])).mockResolvedValueOnce(feed(["复核"]))
    .mockResolvedValueOnce({ workspace, version_label: mark(["复核", "可发布"]) });
  render(view());
  await screen.findByLabelText(filter);
  change(filter, "#初审");
  change("搜索记忆历史", "初审");
  fireEvent.click(summaries()[0]);
  click("编辑标签");
  change("新标签", "可发布");
  fireEvent.click(screen.getByLabelText("刷新时间线"));
  await screen.findByText("合并我的改动");
  expect((screen.getByLabelText("新标签") as HTMLInputElement).value).toBe("可发布");
  expect(rpc).toHaveBeenCalledTimes(2);
  click("合并我的改动");
  click("保存标签");
  await screen.findByText(/标签已保存/);
  expect(rpc).toHaveBeenLastCalledWith(token, method, {
    workspace, ...mark(["复核", "可发布"]), expected: ["复核"],
  }, expect.any(AbortSignal));
});

it("does not attach mismatched timestamps or treat an unavailable label set as empty", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...feed(), versions: [second, first, other],
    version_labels: [{ ...mark(["错位标签"]), updated_at: second.entry.updated_at }, mark(["正确"], other)] });
  render(view());
  await screen.findByText("正确 · 1");
  expect(screen.queryByText(/错位标签/)).toBeNull();
  fireEvent.click(summaries()[0]);
  expect(screen.queryByText("添加标签")).toBeNull();
  change(filter, "*");
  expect(summaries()).toHaveLength(1);
  expect(within(summaries()[0]).getByText("正确")).toBeTruthy();
});

it("cancels a pending change on project switch even when ids and timestamps coincide", async () => {
  let resolve!: (result: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(feed(["草稿"])).mockReturnValueOnce(new Promise(done => { resolve = done; }))
    .mockResolvedValueOnce({ ...feed(["其他项目"]), workspace: "/next" });
  const { rerender } = render(view());
  await screen.findByLabelText(filter);
  fireEvent.click(summaries()[1]);
  click("编辑标签");
  change("新标签", "机密稿件");
  click("保存标签");
  const signal = vi.mocked(rpc).mock.calls[1][3] as AbortSignal;
  rerender(view("/next"));
  expect(signal.aborted).toBe(true);
  await screen.findByText("其他项目 · 1");
  await act(async () => resolve({ workspace, version_label: mark(["草稿", "机密稿件"]) }));
  expect(screen.queryByText(/机密稿件|草稿|标签已保存/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});
