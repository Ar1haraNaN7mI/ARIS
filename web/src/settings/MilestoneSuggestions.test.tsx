import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryMilestones } from "./MemoryMilestones";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const token = "local", workspace = "C:\\notes";
const at = "2026-05-01T10:22:33.123456Z";
const suggestion = { id: "review-1", name: "复盘留档", created_at: at, count: 3, reason: "发布前联合核对了三个口径。",
  kind: "before_batch", review_id: "source-review" };
const mark = { id: suggestion.id, name: suggestion.name, created_at: at, count: suggestion.count };
const saved = { ...mark, id: "old", name: "一月定稿" };
const list = { workspace, milestones: [saved], suggestions: [suggestion] };
const target = { id: "monthly", title: "月报日期", content: "以签收日统计", updated_at: at, source: "user" };
const current = { ...target, title: "月报范围", content: "以出库日统计", updated_at: "2026-05-03T10:22:33.123456Z" };
const deleted = { ...target, id: "year", title: "年份", content: "仅包含自然年" };
const conflict = { ...target, id: "team", title: "团队", content: "本部门" };
const preview = { milestone: mark, guard: "verified", restorable: false, items: [
  { status: "changed", version: 2, target, current, current_version: 5 },
  { status: "deleted", version: 1, target: deleted, current_version: 2 },
  { status: "conflict", version: 3, target: conflict, current: { ...conflict, title: "小组" }, current_version: 4,
    reason: "恢复后会与另一条记忆同名。" },
] };
const accepted = { workspace, milestone: { ...saved, name: "五月定稿", id: suggestion.id } };
const props = { token, workspace, entries: [current], onBack: vi.fn(), onRefresh: vi.fn(), onHistory: vi.fn(), onUpdate: vi.fn() };
const mock = vi.mocked(rpc);
const initialSuggestion = { id: suggestion.id, review_id: suggestion.review_id };
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const field = () => screen.getByLabelText<HTMLInputElement>("快照名称");
const rename = (value: string) => fireEvent.change(field(), { target: { value } });
const click = (text: string) => fireEvent.click(screen.getByText(text));

async function inspect(plan: unknown = preview) {
  mock.mockResolvedValueOnce(list).mockResolvedValueOnce({ workspace, preview: plan });
  const view = render(<MemoryMilestones {...props} />);
  const suggestions = within(await screen.findByRole("region", { name: "Reviewer 建议" }));
  expect(suggestions.getByText(suggestion.reason)).toBeTruthy();
  expect(suggestions.getByText(/3 条记忆/)).toBeTruthy();
  expect(screen.getByText(saved.name)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
  click(suggestion.name);
  await waitFor(() => expect(screen.getByLabelText("项目快照").getAttribute("aria-busy")).toBe("false"));
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/previewSuggestion", { workspace, id: suggestion.id }, expect.any(AbortSignal));
  return view;
}

it("shows the author of a pinned revision on demand without dropping the edited name or issuing a write", async () => {
  const actor = { kind: "agent", via: "team", team_name: "调研", session_id: "sid", agent_name: "资料整理" };
  const user = { kind: "user", via: "panel" };
  const original = { ...deleted, source: "agent" };
  const removed = { ...original, updated_at: "2026-05-07T10:22:33.123459Z" };
  const item = { status: "deleted", version: 1, target: original, current_version: 2 };
  await inspect({ ...preview, items: [preview.items[0], item, preview.items[2]] });
  rename("发布审阅稿");
  click(original.title);
  expect(mock).toHaveBeenCalledTimes(2);
  mock.mockResolvedValueOnce({ workspace, versions: [
    { version: 2, action: "deleted", actor: user, entry: removed },
    { version: 1, action: "created", actor, entry: original },
  ] });
  const source = button("查看 v1 的来源和修改记录");
  fireEvent.click(source);
  expect(await screen.findByText("快照中的版本")).toBeTruthy();
  expect(screen.getAllByText(/资料整理/).length).toBeGreaterThan(0);
  expect(screen.queryByRole("button", { name: "保存为快照" })).toBeNull();
  expect(mock).toHaveBeenLastCalledWith(token, "projectMemory/history", { id: original.id, references_only: true }, expect.any(AbortSignal));
  fireEvent.click(button("返回快照预览"));
  expect(field().value).toBe("发布审阅稿");
  expect(document.activeElement).toBe(source);
  expect(mock).toHaveBeenCalledTimes(3);
});

it("retires the save confirmation if a source became unavailable while the preview was open", async () => {
  await inspect();
  rename("待核对");
  click(deleted.title);
  mock.mockResolvedValueOnce({ workspace: "another-project", versions: [] });
  fireEvent.click(button("查看 v1 的来源和修改记录"));
  await screen.findByText("重新核对版本");
  expect(button("保存为快照").disabled).toBe(true);
  expect(field().value).toBe("待核对");
  expect(mock).toHaveBeenCalledTimes(3);
});

it("filters unchanged suggestions visually while retaining every pinned version for acceptance", async () => {
  await inspect({ ...preview, items: [
    preview.items[0], preview.items[1],
    { target: conflict, version: 3, current: conflict, current_version: 3, status: "unchanged" },
  ] });
  expect(screen.getByText("有修改 1 条 · 已删除 1 条 · 无变化 1 条")).toBeTruthy();
  fireEvent.click(screen.getByLabelText("隐藏无变化项"));
  expect(screen.queryByText(conflict.title)).toBeNull();
  expect(screen.getByText(deleted.title)).toBeTruthy();
  rename("五月定稿");
  mock.mockResolvedValueOnce(accepted);
  fireEvent.click(button("保存为快照"));
  await screen.findByText(/已将建议中的 3 条记忆保存/);
  expect(mock).toHaveBeenLastCalledWith(token, "projectMemory/acceptSuggestion",
    { workspace, id: suggestion.id, guard: preview.guard, name: accepted.milestone.name }, expect.any(AbortSignal));
});

it("opens the exact suggestion from its workflow only once, even after returning and reloading", async () => {
  const similar = { ...suggestion, id: "same-name", review_id: "other-review", reason: "另一场复盘" };
  const overview = { ...list, suggestions: [similar, suggestion] };
  mock.mockResolvedValueOnce(overview).mockResolvedValueOnce({ workspace, preview }).mockResolvedValueOnce(overview);
  const view = render(<MemoryMilestones {...props} initialSuggestion={initialSuggestion} />);
  await screen.findByText(target.title);
  expect(screen.getByText(suggestion.reason)).toBeTruthy();
  expect(screen.queryByText(similar.reason)).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/previewSuggestion",
    { workspace, id: suggestion.id }, expect.any(AbortSignal));
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(button("返回快照列表"));
  view.rerender(<MemoryMilestones {...props} initialSuggestion={{ ...initialSuggestion }} />);
  fireEvent.click(button("刷新快照列表"));
  await waitFor(() => expect(button("刷新快照列表").disabled).toBe(false));
  expect(screen.getByRole("region", { name: "Reviewer 建议" })).toBeTruthy();
  expect(screen.queryByText(target.title)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it.each([
  { suggestions: [] }, { suggestions: [{ ...suggestion, id: "other" }] },
  { suggestions: [{ ...suggestion, review_id: "another" }] },
])("never substitutes another suggestion for an unavailable workflow link", async partial => {
  mock.mockResolvedValueOnce({ ...list, ...partial });
  render(<MemoryMilestones {...props} initialSuggestion={initialSuggestion} />);
  await screen.findByText(/已保存、已忽略或已过期/);
  expect(screen.getByText(saved.name)).toBeTruthy();
  expect(screen.queryByText("保存为快照")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("recognizes a previously accepted and renamed suggestion by ID without opening a restore", async () => {
  mock.mockResolvedValueOnce({ workspace, milestones: [saved, accepted.milestone] });
  render(<MemoryMilestones {...props} initialSuggestion={initialSuggestion} />);
  await screen.findByText("这条建议已保存为「五月定稿」。");
  expect(screen.getByText(accepted.milestone.name)).toBeTruthy();
  expect(screen.queryByText("恢复预览")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each(["retired", "different versions", "offline"])("reconciles suggestions after a manual save of the same size (%s)", async state => {
  const manual = { ...saved, id: "manual", name: "手工留档" };
  mock.mockResolvedValueOnce(list).mockResolvedValueOnce({ workspace, milestone: manual });
  if (state === "offline") mock.mockRejectedValueOnce(new Error("刷新失败"));
  else mock.mockResolvedValueOnce({ workspace, milestones: [manual, saved],
    suggestions: state === "retired" ? [] : [suggestion] });
  render(<MemoryMilestones {...props} entries={[target, deleted, conflict]} />);
  await screen.findByText(suggestion.reason);
  click("新建快照");
  rename(manual.name);
  click("全选");
  click("保存快照");
  await screen.findByText(manual.name);
  await waitFor(() => expect(button("刷新快照列表").disabled).toBe(false));
  expect(screen.getByText(/已保存「手工留档」/)).toBeTruthy();
  expect(!!screen.queryByText(suggestion.reason)).toBe(state === "different versions");
  expect(!!screen.queryByText(/Reviewer 建议暂时无法读取/)).toBe(state === "offline");
  expect(mock.mock.calls.map(([, method]) => method)).toEqual([
    "projectMemory/milestones", "projectMemory/createMilestone", "projectMemory/milestones",
  ]);
});

it("keeps unmatched suggestions without another read when saving a different number of notes", async () => {
  const manual = { ...saved, id: "manual", name: "手工留档", count: 1 };
  mock.mockResolvedValueOnce(list).mockResolvedValueOnce({ workspace, milestone: manual });
  render(<MemoryMilestones {...props} />);
  await screen.findByText(suggestion.reason);
  click("新建快照");
  rename(manual.name);
  click("全选");
  click("保存快照");
  await screen.findByText(manual.name);
  expect(screen.getByText(suggestion.reason)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("isolates a failed suggestion lookup and aborts outstanding previews on navigation", async () => {
  let finish!: (value: unknown) => void;
  mock.mockResolvedValueOnce(list).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...list, suggestions_unavailable: true });
  const view = render(<MemoryMilestones {...props} initialSuggestion={initialSuggestion} />);
  await waitFor(() => expect(rpc).toHaveBeenCalledTimes(2));
  const signal = mock.mock.calls[1][3] as AbortSignal;
  view.rerender(<MemoryMilestones {...props} initialSuggestion={{ ...initialSuggestion, review_id: "next" }} />);
  await screen.findByText(/Reviewer 建议暂时无法读取/);
  expect(signal.aborted).toBe(true);
  await act(async () => finish({ workspace, preview }));
  expect(screen.getByText(saved.name)).toBeTruthy();
  expect(screen.queryByText(target.title)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("reviews historical changes and pins deleted or conflicting versions without restoring content", async () => {
  await inspect();
  expect(field().value).toBe(suggestion.name);
  expect(screen.queryByRole("button", { name: /恢复/ })).toBeNull();
  click(target.title);
  expect(screen.getByText("标题 · 改写前 v2")).toBeTruthy();
  expect(screen.getByText("正文 · 当前 v5")).toBeTruthy();
  click(deleted.title);
  expect(screen.getByText(deleted.content)).toBeTruthy();
  expect(screen.getByText(/恢复后会与另一条记忆同名/)).toBeTruthy();
  expect(button("保存为快照").disabled).toBe(false);
  rename("   ");
  expect(button("保存为快照").disabled).toBe(true);
  rename(saved.name);
  expect(button("保存为快照").disabled).toBe(true);
  rename("  五月定稿  ");
  expect(rpc).toHaveBeenCalledTimes(2);
  mock.mockResolvedValueOnce(accepted);
  click("保存为快照");
  await screen.findByText(accepted.milestone.name);
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/acceptSuggestion", { workspace, id: suggestion.id,
    guard: preview.guard, name: accepted.milestone.name }, expect.any(AbortSignal));
  expect(screen.queryByText(suggestion.reason)).toBeNull();
  expect(screen.getByText(saved.name)).toBeTruthy();
  expect(props.onUpdate).not.toHaveBeenCalled();
  expect(props.onHistory).not.toHaveBeenCalled();
});

it("allows saving when every recorded note still equals its review-time version", async () => {
  await inspect({ ...preview, items: [target, deleted, conflict].map(note => ({
    version: 1, target: note, current: note, current_version: 1, status: "unchanged",
  })) });
  expect(button("保存为快照").disabled).toBe(false);
  expect(screen.queryByRole("button", { name: /恢复/ })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("rejects an acceptance receipt from a different suggestion", async () => {
  await inspect();
  rename(accepted.milestone.name);
  mock.mockResolvedValueOnce({ workspace, milestone: { ...accepted.milestone, id: "not-this-suggestion" } });
  click("保存为快照");
  await screen.findByRole("alert");
  expect(button("保存为快照").disabled).toBe(true);
  expect(screen.queryByText(/已将建议中的/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it.each([
  { ...preview, guard: " " },
  { ...preview, items: [{ status: "unavailable", version: 2, reason: "已永久清除" }, ...preview.items.slice(1)] },
  { ...preview, items: [{ ...preview.items[2], target: undefined }, ...preview.items.slice(1)] },
  { ...preview, milestone: { ...mark, id: "other" } },
])("requires every historical note, a valid guard and matching suggestion metadata", async plan => {
  await inspect(plan);
  expect(button("保存为快照").disabled).toBe(true);
  fireEvent.click(button("保存为快照"));
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(screen.getByRole("alert")).toBeTruthy();
});

it("preserves a custom name after a stale acceptance and only retries with a new guard on demand", async () => {
  await inspect();
  rename(accepted.milestone.name);
  mock.mockRejectedValueOnce(new Error("建议已变化"))
    .mockResolvedValueOnce({ workspace, preview: { ...preview, guard: "rechecked" } }).mockResolvedValueOnce(accepted);
  click("保存为快照");
  await screen.findByText("建议已变化");
  expect(button("保存为快照").disabled).toBe(true);
  expect(rpc).toHaveBeenCalledTimes(3);
  fireEvent.click(button("刷新预览"));
  await waitFor(() => expect(button("保存为快照").disabled).toBe(false));
  expect(field().value).toBe(accepted.milestone.name);
  click("保存为快照");
  await screen.findByText(accepted.milestone.name);
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/acceptSuggestion",
    { workspace, id: suggestion.id, name: accepted.milestone.name, guard: "rechecked" }, expect.any(AbortSignal));
});

it.each([true, false])("dismisses a suggestion without changing a saved snapshot or the current project", async fromPreview => {
  if (fromPreview) await inspect();
  else {
    mock.mockResolvedValueOnce(list);
    render(<MemoryMilestones {...props} />);
    await screen.findByText(suggestion.name);
  }
  mock.mockResolvedValueOnce({ workspace, id: suggestion.id });
  fireEvent.click(button(fromPreview ? "忽略建议" : "忽略建议 " + suggestion.name));
  await screen.findByText(/已忽略/);
  expect(screen.queryByText(suggestion.reason)).toBeNull();
  expect(screen.getByText(saved.name)).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/dismissSuggestion",
    { workspace, id: suggestion.id }, expect.any(AbortSignal));
  expect(props.onUpdate).not.toHaveBeenCalled();
});

it.each([
  { suggestions_unavailable: true }, { suggestions: [suggestion, suggestion] }, { suggestions: null },
])("isolates broken suggestions and still opens saved snapshots", async partial => {
  mock.mockResolvedValueOnce({ ...list, ...partial }).mockResolvedValueOnce({
    workspace, preview: { ...preview, milestone: saved },
  });
  render(<MemoryMilestones {...props} />);
  await screen.findByText(/Reviewer 建议暂时无法读取/);
  expect(screen.queryByText(suggestion.reason)).toBeNull();
  click(saved.name);
  await screen.findByText("恢复预览");
  expect(rpc).toHaveBeenLastCalledWith(token, "projectMemory/previewMilestone",
    { workspace, id: saved.id }, expect.any(AbortSignal));
});

it("prevents duplicate submissions and discards late acceptance on project switch", async () => {
  const view = await inspect();
  let finish!: (value: unknown) => void;
  mock.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ workspace: "/next", milestones: [] });
  rename(accepted.milestone.name);
  const save = button("保存为快照");
  fireEvent.click(save);
  fireEvent.click(save);
  expect(rpc).toHaveBeenCalledTimes(3);
  const signal = mock.mock.calls[2][3] as AbortSignal;
  view.rerender(<MemoryMilestones {...props} workspace="/next" />);
  await screen.findByText(/暂无快照/);
  expect(signal.aborted).toBe(true);
  await act(async () => finish(accepted));
  expect(screen.queryByText(accepted.milestone.name)).toBeNull();
  expect(screen.queryByText(/已将建议中的/)).toBeNull();
});
