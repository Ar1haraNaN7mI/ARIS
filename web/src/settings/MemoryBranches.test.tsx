import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { ProjectMemory } from "./ProjectMemory";
import { MemoryBranches } from "./MemoryBranches";
import { MemoryNavigation } from "./MemoryNavigation";
import { branchHeader, branchIntro } from "./branchTask";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/reports";
const name = "Growth A";
const note = { id: "a", title: "月报", content: "销量", updated_at: "2026-12-01T03:00:00Z", source: "agent" };
const other = { ...note, id: "b", title: "周报", content: "毛利" };
const outside = { ...note, id: "c", title: "KPI" };
const snapshot = { workspace, entries: [note, other, outside], inject: true, generate: true };
const props = { token: "p", workspace, entries: snapshot.entries, onBack: vi.fn(), onUpdate: vi.fn(), onHistory: vi.fn() };
function proposal(id: string, title: string, content: string) {
  const actor = { kind: "agent", via: "team", agent_name: id, team_name: "运营组", model: "model" };
  return { id, name: id, branch: name, base_version: 1,
    versions: [{ version: 2, updated_at: "2026-12-01T03:10:00Z", title, content, actor }] };
}
const literal = (text: string) => ({ text, choices: [] });
const first = { current: note, current_version: 2, proposals: [proposal("校对员", note.title, "国内销量"),
  proposal("研究员", note.title, "国内销量\r\n海外销量")], title: [literal(note.title)],
  content: [literal("国内销量\r\n"), literal("海外销量")] };
const second = { current: other, current_version: 1, proposals: [proposal("会计", other.title, "净利润")],
  title: [literal(other.title)], content: [literal("净利润")] };
const preview = { name, guard: "g", items: [first, second] };
const row = { name, count: 2, proposals: 3, deleted: 0 };
const list = { workspace, branches: [row] };
const task = { id: "team-1", name: "财务", branch: name, count: 1, status: "planning", peer: true };
const goal = [branchIntro, "修改目标：修改月报", branchHeader,
  JSON.stringify({ branch: name, notes: [{ id: note.id, title: note.title, updated_at: note.updated_at }], peer: true })].join("\n");
const published = preview.items.map(item => ({ ...item.current, source: "user", updated_at: "2026-12-01T03:30:00Z",
  content: item.content.map(p => p.text).join("") }));
const result = { ...snapshot, entries: [...published, outside], branch: { name, batch: "batch", entries: published } };
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string | RegExp) => fireEvent.click(button(name));
const input = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
const edit = (name: string, value: string) => fireEvent.change(input(name), { target: { value } });
const check = "核对合并清单";
const confirm = "确认合并 2 条记忆";
const openLabel = "预览分支 · " + name;
async function open(value: unknown = preview) {
  vi.mocked(rpc).mockResolvedValueOnce(list).mockResolvedValueOnce({ workspace, preview: value });
  const view = render(<MemoryBranches {...props} />);
  fireEvent.click(await screen.findByRole("button", { name: openLabel }));
  await screen.findByLabelText("合并后内容");
  return view;
}

it("checks planned coverage at publication against the exact originating team and proposal stamps", async () => {
  const author = { ...first.proposals[0].versions[0].actor, agent_id: "author", team_id: task.id, session_id: "session" };
  const version = { ...first.proposals[0].versions[0], version: 1, branch: name, actor: author };
  const mine = { ...first.proposals[0], versions: [version], base_version: 2 };
  const show = { ...preview, items: [{ ...first, proposals: [mine, first.proposals[1]] }, second] };
  const expected = [note, outside].map(({ id, title, updated_at }) => ({ id, title, updated_at }));
  const saved = { ...task, count: 2 };
  const team = { ...saved, goal: [branchIntro, branchHeader, JSON.stringify({ branch: name, notes: expected, peer: true })].join("\n"),
    agents: [{ id: "author", session_id: "session", name: "主笔" }], events: [] };
  const receipt = { workspace, team_id: task.id, branch: name, other_drafts: 2, notes: [
    { id: note.id, state: "current", current_version: 2, drafts: [mine] },
    { id: outside.id, state: "current", current_version: 1, drafts: [] },
  ] };
  vi.mocked(rpc).mockResolvedValueOnce({ ...list, tasks: [saved, { ...saved, id: "unrelated" }] })
    .mockResolvedValueOnce({ workspace, preview: show })
    .mockResolvedValueOnce({ team }).mockResolvedValueOnce(receipt);
  render(<MemoryBranches {...props} />);
  fireEvent.click(await screen.findByRole("button", { name: openLabel }));
  await screen.findByLabelText("合并后内容");
  click(check);
  await screen.findByText(/本次包含 1\/2 条计划记忆/);
  expect(screen.getByText(/KPI · 未交稿/)).toBeTruthy();
  expect(screen.getByText(/月报 · 待审阅/)).toBeTruthy();
  expect(screen.getByText(/团队仍在执行/)).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.filter(([, method]) => method === "teams/inspect").map(call => call[2]))
    .toEqual([{ workspace, id: task.id }]);
  vi.mocked(rpc).mockResolvedValueOnce({ team }).mockResolvedValueOnce({ ...receipt, notes: [
    { ...receipt.notes[0], drafts: [{ ...mine, versions: [{ ...version, updated_at: "2026-12-02T12:00:00Z" }] }] },
    receipt.notes[1],
  ] });
  click("重新核对投稿");
  await screen.findByText(/无法核对当前投稿/);
  expect(screen.queryByText(/本次包含 1\/2/)).toBeNull();
  expect(vi.mocked(rpc).mock.calls.some(([, method]) => method === "projectMemory/mergeBranch")).toBe(false);
});

it("saves the pre-merge heads only on request, then waits for separate approval", async () => {
  await open();
  click(check);
  click("保存合并前快照");
  expect(screen.queryByRole("button", { name: confirm })).toBeNull();
  expect(input("合并前快照名称").value).toBe(name + " · 合并前");
  edit("合并前快照名称", "  初稿快照 ");
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, milestone: {
    id: "mark-1", name: "初稿快照", count: 2, created_at: "2026-12-01T04:00:00Z",
  } }).mockResolvedValueOnce(result);
  click("保存快照");
  await screen.findByText(/已保存「初稿快照」/);
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/createMilestone", { workspace, name: "初稿快照",
    entries: [note, other].map(({ id, updated_at }) => ({ id, updated_at })),
  }, expect.any(AbortSignal));
  expect(props.onUpdate).not.toHaveBeenCalled();
  click("返回编辑");
  click(check);
  expect(screen.queryByText("保存合并前快照")).toBeNull();
  click(confirm);
  await screen.findByText("查看本次合并");
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/mergeBranch",
    expect.objectContaining({ workspace, name, guard: preview.guard }), expect.any(AbortSignal));
});

it("does not merge or replay a snapshot save on a mismatched receipt", async () => {
  await open();
  click(check);
  click("保存合并前快照");
  vi.mocked(rpc).mockResolvedValueOnce({ workspace: "/elsewhere", milestone: { id: "mark", count: 1 } });
  click("保存快照");
  await screen.findByText(/未能核对保存结果/);
  expect(screen.queryByText(confirm)).toBeNull();
  click("取消保存");
  click("返回编辑");
  await screen.findByLabelText("合并后内容");
  expect(props.onUpdate).not.toHaveBeenCalled();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("opens only by request and links the exact published batch back to the timeline", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(snapshot).mockResolvedValueOnce(list)
    .mockResolvedValueOnce({ workspace, preview }).mockResolvedValueOnce(result);
  render(<ProjectMemory token="p" workspace={workspace} />);
  await screen.findByText(note.title);
  expect(rpc).toHaveBeenCalledTimes(1);
  click("记忆分支");
  await screen.findByText(name);
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/branches", { workspace }, expect.any(AbortSignal));
  click(openLabel);
  await screen.findByText(/校对员 · 协作会话/, { selector: "summary" });
  expect(screen.getByText(/研究员 · 协作会话/, { selector: "summary" })).toBeTruthy();
  expect(screen.queryByText("确认合并到正式版")).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/previewBranch", { workspace, name }, expect.any(AbortSignal));
  click(check);
  expect(rpc).toHaveBeenCalledTimes(3);
  click(confirm);
  await screen.findByText("查看本次合并");
  expect(rpc).toHaveBeenCalledTimes(4);
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/mergeBranch", { workspace, name, guard: preview.guard,
    entries: published.map(({ id, title, content }) => ({ id, title, content })), confirm: true }, expect.any(AbortSignal));
  const actor = { kind: "user", via: "panel" };
  const versions = published.map((entry, i) => ({ entry, version: 3, action: "edited", actor,
    proposals: preview.items[i].proposals.map(p => ({ ...p, version: 2, creator: actor, author: actor,
      branch_batch: "batch", adjusted: false })) }));
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions }).mockResolvedValueOnce({ workspace, branches: [] });
  click("查看本次合并");
  await screen.findByText(/同批合并 · 匹配 2 条记忆/);
  click("返回记忆分支");
  await screen.findByText("当前没有待合并的分支。");
});

it("shows deleted and case-distinct branches and blocks preview of deleted notes", async () => {
  const deleted = name.toLowerCase();
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, branches: [row, { ...row, name: deleted, deleted: 1 }] });
  render(<MemoryBranches {...props} />);
  await screen.findByText(/1 条记忆已删除/);
  expect(button("预览分支 · " + deleted).disabled).toBe(true);
  expect(button(openLabel).disabled).toBe(false);
  expect(rpc).toHaveBeenCalledTimes(1);
});

const jump = vi.fn();
const taskPanel = (path = workspace) => <MemoryNavigation.Provider value={{ open: jump, busy: false }}>
  <MemoryBranches {...props} workspace={path} />
</MemoryNavigation.Provider>;

it("offers teams before the first draft and rechecks the exact team even when branch and name repeat", async () => {
  const second = { ...task, id: "team-2", status: "running" };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, branches: [], tasks: [task, second], tasks_incomplete: true })
    .mockResolvedValueOnce({ team: { id: second.id, name: "已改名", goal } });
  render(taskPanel());
  await screen.findByText("团队起草任务");
  expect(screen.getByText(/部分起草任务暂时无法读取/)).toBeTruthy();
  expect(screen.getByText(/计划 1 条记忆 · 交叉审阅 · 团队执行中/)).toBeTruthy();
  expect(screen.queryByText("预览分支")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
  click(/查看起草进度 .*team-2/);
  await waitFor(() => expect(jump).toHaveBeenCalledOnce());
  expect(rpc).toHaveBeenLastCalledWith("p", "teams/inspect", { workspace, id: second.id }, expect.any(AbortSignal));
  expect(jump).toHaveBeenCalledWith("p", workspace, { kind: "team", id: second.id, origin: {} },
    undefined, expect.any(AbortSignal));
  expect(rpc).toHaveBeenCalledTimes(2);
});

it.each([{ archived: true }, { id: "team-2" }, { goal: goal.replace(name, "其他分支") },
  { goal: goal.replace('"peer":true', '"peer":false') }, { goal: "普通任务" }])(
  "does not open an obsolete task %#", async change => {
    vi.mocked(rpc).mockResolvedValueOnce({ ...list, tasks: [task] })
      .mockResolvedValueOnce({ team: { id: task.id, goal, ...change } });
    render(taskPanel());
    fireEvent.click(await screen.findByText("查看起草进度"));
    await screen.findByText(/起草任务已变化或归档/);
    expect(jump).not.toHaveBeenCalled();
    expect(button(openLabel).disabled).toBe(false);
  });

it("retains valid branch previews when the extra team index is malformed", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...list, tasks: [task, task] });
  render(taskPanel());
  await screen.findByText(/未能核对团队起草任务/);
  expect(screen.queryByText("查看起草进度")).toBeNull();
  expect(button(openLabel).disabled).toBe(false);
});

it("drops a task navigation if the project changes before the team is verified", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce({ ...list, tasks: [task] })
    .mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ workspace: "/other", branches: [] });
  const view = render(taskPanel());
  fireEvent.click(await screen.findByText("查看起草进度"));
  const signal = vi.mocked(rpc).mock.calls.at(-1)?.[3];
  view.rerender(taskPanel("/other"));
  await act(async () => finish({ team: { id: task.id, goal } }));
  expect(signal?.aborted).toBe(true);
  expect(jump).not.toHaveBeenCalled();
});

it("requires every change, resolves conflicts, checks external titles and allows swaps", async () => {
  const conflict = { ...second, content: [{ text: other.content, choices: [{ text: "净利润", proposal_ids: ["会计"] }] }] };
  await open({ ...preview, items: [first, conflict] });
  expect(button(check).disabled).toBe(true);
  edit("合并后标题", "  周报  ");
  click(/周报 1 处冲突/);
  fireEvent.click(screen.getByRole("radio", { name: "内容冲突 1 · 当前正式版" }));
  expect(button(check).disabled).toBe(true);
  fireEvent.click(screen.getByRole("radio", { name: "内容冲突 1 · 会计" }));
  expect(screen.getByText(/合并后存在同名记忆/)).toBeTruthy();
  edit("合并后标题", " kpi ");
  expect(button(check).disabled).toBe(true);
  edit("合并后标题", "月报");
  edit("合并后内容", "精修正文");
  click(/月报 可合并/);
  expect(input("合并后标题").value).toBe("  周报  ");
  click(/周报 可合并/);
  expect(input("合并后内容").value).toBe("精修正文");
  click(check);
  const changed = [{ ...published[0], title: "周报" }, { ...published[1], title: "月报", content: "精修正文" }];
  let finish!: (data: unknown) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const save = button(confirm);
  fireEvent.click(save);
  fireEvent.click(save);
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/mergeBranch", { workspace, name, guard: "g",
    entries: changed.map(({ id, title, content }) => ({ id, title, content })), confirm: true }, expect.any(AbortSignal));
  const reply = { ...result, entries: [...changed, outside], branch: { ...result.branch, entries: changed } };
  await act(async () => finish(reply));
  expect(props.onUpdate).toHaveBeenCalledWith(reply);
  click("查看本次合并");
  expect(props.onHistory).toHaveBeenCalledWith({ name, batch: "batch", stamps: changed.map(({ id, updated_at }) => ({ id, updated_at })) });
});

it("keeps old drafts on failure, never silently applies them to a new preview or a removed member", async () => {
  await open();
  edit("合并后内容", "第一条精修");
  click(/周报 可合并/);
  edit("合并后内容", "第二条精修");
  click(check);
  vi.mocked(rpc).mockRejectedValueOnce(new Error("方案有更新"));
  click(confirm);
  await screen.findByText("方案有更新");
  expect(button(check).disabled).toBe(true);
  expect(input("合并后内容").value).toBe("第二条精修");
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, branches: [{ ...row, count: 1, proposals: 2 }] })
    .mockResolvedValueOnce({ workspace, preview: { name, guard: "new", items: [{ ...first, content: [literal("新版")] }] } })
    .mockResolvedValueOnce(snapshot);
  click("刷新预览");
  await screen.findByText("已移出分支 · 周报");
  expect(screen.getByText("第二条精修")).toBeTruthy();
  expect(input("合并后内容").value).toBe("新版");
  fireEvent.click(screen.getByText("查看之前的内容"));
  click("沿用之前的内容");
  expect(input("合并后内容").value).toBe("第一条精修");
  click("返回分支列表");
  click("继续编辑");
  click(check);
  vi.mocked(rpc).mockRejectedValueOnce(new Error("未完成"));
  click("确认合并 1 条记忆");
  await screen.findByText("未完成");
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/mergeBranch", { workspace, name, guard: "new",
    entries: [{ id: "a", title: "月报", content: "第一条精修" }], confirm: true }, expect.any(AbortSignal));
});

it("preserves the edited text when official notes change during refresh and waits for a matching read", async () => {
  await open();
  edit("合并后内容", "保留精修内容");
  const author = { ...note, content: "其他会话修改", updated_at: "2026-12-01T04:00:00Z" };
  const updated = { ...snapshot, entries: [author, other, outside] };
  vi.mocked(rpc).mockResolvedValueOnce(list).mockResolvedValueOnce({ workspace, preview }).mockResolvedValueOnce(updated);
  click("刷新预览");
  await screen.findByText(/核对期间正式记忆有变动/);
  expect(props.onUpdate).not.toHaveBeenCalled();
  expect(button(check).disabled).toBe(true);
  expect(input("合并后内容").value).toBe("保留精修内容");
  const next = { name, guard: "g2", items: [{ ...first, current: author, current_version: 3 }, second] };
  vi.mocked(rpc).mockResolvedValueOnce(list).mockResolvedValueOnce({ workspace, preview: next }).mockResolvedValueOnce(updated);
  click("刷新预览");
  await screen.findByText("查看之前的内容");
  expect(props.onUpdate).toHaveBeenCalledWith(updated);
  expect(screen.getByText("保留精修内容")).toBeTruthy();
  expect(button(check).disabled).toBe(false);
});

it.each([
  { workspace: "/other", preview },
  { workspace, preview: { ...preview, guard: " " } },
  { workspace, preview: { ...preview, name: name.toLowerCase() } },
  { workspace, preview: { ...preview, items: [{ ...first, workspace: "/other" }, second] } },
  { workspace, preview: { ...preview, items: [first, first] } },
  { workspace, preview: { ...preview, items: [first, { ...second, proposals: [{ ...second.proposals[0], branch: "other" }] }] } },
  { workspace, preview: { ...preview, items: [first, { ...second, content: [{ text: "?", choices: [{ text: "净利润",
    proposal_ids: ["校对员"] }] }] }] } },
])("rejects mismatched or incomplete previews before rendering any draft %#", async response => {
  vi.mocked(rpc).mockResolvedValueOnce(list).mockResolvedValueOnce(response);
  render(<MemoryBranches {...props} />);
  fireEvent.click(await screen.findByRole("button", { name: openLabel }));
  await screen.findByRole("alert");
  expect(screen.queryByLabelText("合并后标题")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it.each([
  { ...result, workspace: "/other" },
  { ...result, branch: { ...result.branch, entries: [published[0]] } },
  { ...result, branch: { ...result.branch, name: name.toLowerCase() } },
  { ...result, entries: [{ ...published[0], title: "被替换" }, published[1]] },
])("rejects an inconsistent publication receipt and blocks a second write %#", async response => {
  await open();
  vi.mocked(rpc).mockResolvedValueOnce(response);
  click(check);
  click(confirm);
  await screen.findByRole("alert");
  expect(button(check).disabled).toBe(true);
  expect(props.onUpdate).not.toHaveBeenCalled();
  expect(screen.queryByText("查看本次合并")).toBeNull();
});

it("aborts an in-flight merge on a project switch and drops its late reply", async () => {
  const panel = await open();
  let finish!: (reply: unknown) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ workspace: "/other", branches: [] });
  click(check);
  click(confirm);
  const signal = vi.mocked(rpc).mock.calls.at(-1)?.[3];
  panel.rerender(<MemoryBranches {...props} workspace="/other" />);
  await waitFor(() => expect(signal?.aborted).toBe(true));
  await act(async () => finish(result));
  expect(props.onUpdate).not.toHaveBeenCalled();
  expect(screen.queryByText("查看本次合并")).toBeNull();
  expect(screen.getByText("当前没有待合并的分支。")).toBeTruthy();
});
