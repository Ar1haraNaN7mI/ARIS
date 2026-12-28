import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryProposals } from "./MemoryProposals";
import { ProjectMemory } from "./ProjectMemory";
import type { Proposal, Proposals } from "./ProposalDraft";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/reports";
const current = { id: "r", source: "user", title: "市场月报", content: "统计销量\n以元为单位", updated_at: "2026-12-04T00:00:00Z" };
const snapshot = { workspace, inject: true, generate: true, entries: [current], proposal_counts: { r: 2 } };
const base = { title: current.title, content: "统计销量\n以角为单位" };
const author = { kind: "agent", via: "team", agent_name: "研究员" } as const;
const draft = { version: 2, actor: author, updated_at: "2026-12-03T02:00:00Z", title: "销量月报", content: "统计国内销量\n以角为单位" };
const first: Proposal = {
  id: "p1", name: "国内", base, base_version: 1, versions: [
    draft, { ...draft, version: 1, actor: { ...author, agent_name: "策划" }, title: "销量初稿" },
  ],
  preview: { title: draft.title, content: "统计国内销量\n以元为单位", conflicts: [] },
};
const second: Proposal = { ...first, name: "海外", id: "p2", versions: [{ ...draft, title: "出海销量" }] };
const view: Proposals = { workspace, current, current_version: 3, proposals: [first, second] };
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const input = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
const enter = (name: string, value: string) => fireEvent.change(input(name), { target: { value } });
const props = { token: "t", workspace, id: current.id, onChange: vi.fn(), onMerged: vi.fn(), onBack: vi.fn() };
const choose = async () => {
  render(<MemoryProposals {...props} />);
  await screen.findByRole("button", { name: "编辑方案" });
};

it("checks only the chosen draft's original model turn before merging and clears it on switching drafts", async () => {
  const versions = first.versions.map(v => ({ ...v, actor: {
    ...v.actor, team_id: "team", session_id: "session-" + v.version, turn_id: "turn-" + v.version, model: "assigned-" + v.version,
  } }));
  const receipt = (id: string) => ({ id, at: draft.updated_at, type: "model_receipt", turn_id: id, receipt: {
    stage: "worker", call_id: id, attempt: 1, route: "primary", status: "success", elapsed_ms: 80,
    usage: { model: "model-" + id, protocol: "responses" },
  }});
  vi.mocked(rpc).mockResolvedValueOnce({ ...view, proposals: [{ ...first, versions }, second] })
    .mockResolvedValueOnce({ conversations: [{ id: "team", kind: "team" }] })
    .mockResolvedValueOnce({ session: { id: "session-1", cwd: workspace, events: [receipt("turn-1"), receipt("turn-2")] } });
  await choose();
  expect(button("第 2 稿模型回执")).toBeTruthy();
  fireEvent.click(screen.getByText("查看方案修改记录"));
  enter("选择方案稿次", "1");
  expect(rpc).toHaveBeenCalledTimes(1);
  click("第 1 稿模型回执");
  expect(await screen.findByText(/整轮共 1 次请求/)).toBeTruthy();
  expect(screen.getByText("assigned-1", { selector: "strong" })).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("t", "sessions/get", { id: "session-1" }, expect.any(AbortSignal));
  enter("选择备选方案", "p2");
  expect(screen.queryByText(/整轮共/)).toBeNull();
  expect(screen.queryByRole("button", { name: /稿模型回执/ })).toBeNull();
});

it("loads a single note only after selection, compares drafts and saves a named alternative without editing the official text", async () => {
  const third = { ...first, id: "p3", name: "Retail", versions: [{ ...draft, version: 1, title: "零售" }] };
  vi.mocked(rpc).mockResolvedValueOnce(snapshot).mockResolvedValueOnce(view)
    .mockResolvedValueOnce({ ...view, proposals: [...view.proposals, third] });
  render(<ProjectMemory token="t" workspace={workspace} />);
  fireEvent.click(await screen.findByText("2 个待合并方案"));
  expect(rpc).toHaveBeenCalledTimes(1);
  click("备选方案");
  await screen.findByText(/国内 · 第 2 稿/);
  expect(rpc).toHaveBeenNthCalledWith(2, "t", "projectMemory/proposals", { id: "r" }, expect.any(AbortSignal));
  expect(screen.getByText("标题 · 当前正式版 v3")).toBeTruthy();
  enter("选择对照版本", "base");
  expect(screen.getByText("内容 · 起草时原版 v1")).toBeTruthy();
  enter("选择对照版本", "other:p2");
  expect(screen.getByText("标题 · 海外 · 第 2 稿").nextElementSibling?.textContent).toBe("出海销量");
  fireEvent.click(screen.getByText("查看方案修改记录"));
  enter("选择方案稿次", "1");
  expect(screen.getByText("标题 · 第 1 稿").nextElementSibling?.textContent).toBe("销量初稿");
  expect(screen.getByText(/策划 · 协作会话/, { selector: "span" })).toBeTruthy();
  click("新建方案");
  expect(input("方案标题").value).toBe(current.title);
  expect(input("方案内容").value).toBe(current.content);
  enter("方案名称", "国内");
  enter("方案标题", "零售");
  expect(button("保存方案").disabled).toBe(true);
  enter("方案名称", " Retail ");
  click("保存方案");
  await screen.findByText(/已保存方案/);
  expect(input("选择备选方案").value).toBe("p3");
  expect(rpc).toHaveBeenNthCalledWith(3, "t", "projectMemory/propose", {
    workspace, id: "r", updated_at: current.updated_at, name: "Retail", title: "零售", content: current.content,
  }, expect.any(AbortSignal));
  click("新建方案");
  enter("方案名称", "retail");
  enter("方案标题", "其他");
  expect(button("保存方案").disabled).toBe(true);
  click("取消");
  click("返回项目记忆");
  expect(screen.getByText("3 个待合并方案")).toBeTruthy();
  expect(screen.getByText(current.title)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("guards edits with both revisions, retaining typed text for review after an intervening submission", async () => {
  const newer = { ...first, versions: [{ ...draft, title: "新投稿", version: 3 }, ...first.versions] };
  const refreshed = { ...view, current: { ...current, updated_at: "new-time" }, proposals: [newer] };
  vi.mocked(rpc).mockResolvedValueOnce(view).mockRejectedValueOnce(new Error("并发修改"))
    .mockResolvedValueOnce(refreshed).mockResolvedValueOnce(refreshed);
  await choose();
  click("编辑方案");
  expect(screen.queryByLabelText("方案名称")).toBeNull();
  enter("方案内容", "自己的草稿");
  click("保存方案");
  const expected = { workspace, id: "r", updated_at: current.updated_at, proposal_id: "p1", version: 2, name: first.name,
    title: draft.title, content: "自己的草稿" };
  await screen.findByText(/并发修改/);
  expect(rpc).toHaveBeenNthCalledWith(2, "t", "projectMemory/propose", expected, expect.any(AbortSignal));
  click("刷新并核对");
  await screen.findByText(/正式版或方案已更新/);
  expect(input("方案内容").value).toBe("自己的草稿");
  expect(button("保存方案").disabled).toBe(true);
  click("已核对，保留草稿继续编辑");
  click("保存方案");
  await screen.findByText(/已保存方案/);
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/propose",
    { ...expected, updated_at: "new-time", version: 3 }, expect.any(AbortSignal));
});

it("creates a branch without loading suggestions and keeps case and internal spaces intact", async () => {
  const branch = "Growth  Q1";
  const item = { ...first, id: "p3", name: "新增", branch, versions: [{ ...draft, version: 1, branch }] };
  vi.mocked(rpc).mockResolvedValueOnce(view).mockResolvedValueOnce({ ...view, proposals: [...view.proposals, item] });
  await choose();
  click("新建方案");
  enter("方案名称", item.name);
  enter("分支名（可选）", "  " + branch + "  ");
  expect(button("保存方案").disabled).toBe(true);
  enter("方案标题", draft.title);
  enter("方案内容", draft.content);
  click("保存方案");
  await screen.findByText(/已保存方案，加入分支/);
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/propose", {
    workspace, id: current.id, updated_at: current.updated_at, name: item.name,
    title: draft.title, content: draft.content, branch,
  }, expect.any(AbortSignal));
  expect(input("选择备选方案").value).toBe(item.id);
});

it("moves a draft into an existing branch and back without changing its text, keeping per-version attribution", async () => {
  const branch = "秋季调整";
  const joined = { ...first, branch, versions: [{ ...draft, branch, version: 3 }, ...first.versions] };
  const left = { ...first, versions: [{ ...draft, version: 4 }, ...joined.versions] };
  vi.mocked(rpc).mockResolvedValueOnce(view)
    .mockResolvedValueOnce({ workspace, branches: [{ name: branch, count: 2, proposals: 3, deleted: 0 }] })
    .mockResolvedValueOnce({ ...view, proposals: [joined] })
    .mockResolvedValueOnce({ ...view, proposals: [left] });
  await choose();
  click("编辑方案");
  expect(rpc).toHaveBeenCalledTimes(1);
  click("选择已有分支");
  await screen.findByRole("option", { name: "秋季调整 · 2 条记忆" });
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/branches", { workspace }, expect.any(AbortSignal));
  enter("选择已有分支", branch);
  expect(input("分支名（可选）").value).toBe(branch);
  expect(screen.getByText(/保存后会生成新稿/)).toBeTruthy();
  const expected = { workspace, id: current.id, updated_at: current.updated_at, proposal_id: first.id,
    name: first.name, title: draft.title, content: draft.content };
  click("保存方案");
  await screen.findByText("分支 · 秋季调整");
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/propose", { ...expected, branch, version: 2 }, expect.any(AbortSignal));
  click("编辑方案");
  enter("分支名（可选）", " 秋季调整 ");
  expect(button("保存方案").disabled).toBe(true);
  click("清空");
  click("保存方案");
  await screen.findByText(/已保存方案，移出分支/);
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/propose", { ...expected, branch: "", version: 3 }, expect.any(AbortSignal));
  fireEvent.click(screen.getByText("查看方案修改记录"));
  expect(screen.getByText("移出分支「秋季调整」")).toBeTruthy();
  enter("选择方案稿次", "1");
  expect(screen.getByText("加入分支「秋季调整」")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(4);
});

it("protects a concurrent edit during a branch-only move and ignores foreign project options", async () => {
  const incoming = { ...draft, version: 3, content: "新的统计范围" };
  const updated = { ...first, versions: [incoming, ...first.versions] };
  const branch = "第一批";
  const moved = { ...updated, branch, versions: [{ ...incoming, version: 4, branch }, ...updated.versions] };
  vi.mocked(rpc).mockResolvedValueOnce(view)
    .mockResolvedValueOnce({ workspace: "/other", branches: [{ name: "外部项目", count: 2 }] })
    .mockRejectedValueOnce(new Error("旧稿"))
    .mockResolvedValueOnce({ ...view, proposals: [updated] })
    .mockResolvedValueOnce({ ...view, proposals: [moved] });
  await choose();
  click("编辑方案");
  click("选择已有分支");
  await screen.findByText(/暂时无法读取当前项目的分支/);
  expect(screen.queryByText(/外部项目/)).toBeNull();
  enter("分支名（可选）", branch);
  click("保存方案");
  await screen.findByText(/旧稿/);
  click("刷新并核对");
  await screen.findByText(/正式版或方案已更新/);
  click("已核对，保留草稿继续编辑");
  expect(input("方案内容").value).toBe(incoming.content);
  expect(input("分支名（可选）").value).toBe(branch);
  click("保存方案");
  await screen.findByText(/已保存方案，加入分支/);
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/propose", expect.objectContaining({
    workspace, branch, version: 3, content: incoming.content,
  }), expect.any(AbortSignal));
});

it("shows the server's three-way preview and scans affected deliveries only after merging", async () => {
  const { title, content } = first.preview;
  const entry = { ...current, title, content, updated_at: "merged" };
  vi.mocked(rpc).mockResolvedValueOnce(snapshot).mockResolvedValueOnce(view)
    .mockResolvedValueOnce({ ...snapshot, entries: [entry], entry, proposal_counts: { r: 1 } })
    .mockResolvedValueOnce({ workspace, id: current.id, latest_updated_at: entry.updated_at, deleted: false, teams: [] });
  render(<ProjectMemory token="t" workspace={workspace} />);
  fireEvent.click(await screen.findByText(current.title));
  click("备选方案");
  fireEvent.click(await screen.findByRole("button", { name: "预览合并" }));
  expect(input("合并后内容").value).toBe(content);
  expect(screen.getByText(/已自动合并双方改动/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
  click("确认合并到正式版");
  await screen.findByText(/已将「国内」合并/);
  expect(screen.getByText("1 个待合并方案")).toBeTruthy();
  expect(rpc).toHaveBeenNthCalledWith(3, "t", "projectMemory/mergeProposal", {
    id: current.id, updated_at: current.updated_at, proposal_id: "p1", version: 2, title, content, confirm: true,
  }, expect.any(AbortSignal));
  await waitFor(() => expect(rpc).toHaveBeenNthCalledWith(4, "t", "projectMemory/deliveries", { id: "r" }, expect.any(AbortSignal)));
});

it("requires an explicit resolution per conflict and resets the preview on a stale merge without dropping the old input", async () => {
  const conflict = { ...first, preview: { ...current, conflicts: ["title", "content"] } };
  const source = { ...view, proposals: [conflict] };
  vi.mocked(rpc).mockResolvedValueOnce(source).mockRejectedValueOnce(new Error("旧版本"))
    .mockResolvedValueOnce({ ...source, current: { ...current, updated_at: "after" } })
    .mockResolvedValueOnce({ ...snapshot, entry: current });
  await choose();
  click("预览合并");
  expect(input("合并后标题").value).toBe("");
  expect(input("合并后内容").value).toBe("");
  click("选用正式版标题");
  expect(button("确认合并到正式版").disabled).toBe(true);
  click("选用正式版内容");
  expect(button("确认合并到正式版").disabled).toBe(true);
  click("选用方案标题");
  enter("合并后内容", "我核对的结果");
  click("确认合并到正式版");
  await screen.findByText(/旧版本/);
  click("刷新并核对");
  fireEvent.click(await screen.findByText("按新版重新预览"));
  expect(input("合并后内容").value).toBe("");
  expect(button("确认合并到正式版").disabled).toBe(true);
  click("选用方案标题");
  fireEvent.click(screen.getByText("查看刷新前填写的内容"));
  click("沿用之前的内容");
  click("确认合并到正式版");
  await waitFor(() => expect(props.onMerged).toHaveBeenCalledOnce());
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/mergeProposal", {
    id: "r", proposal_id: "p1", version: 2, updated_at: "after", title: draft.title, content: "我核对的结果", confirm: true,
  }, expect.any(AbortSignal));
});

it("asks for confirmation before discarding only the selected proposal and version", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(view).mockResolvedValueOnce({ ...view, proposals: [first] });
  await choose();
  enter("选择备选方案", second.id);
  click("放弃方案");
  click("取消");
  click("放弃方案");
  expect(rpc).toHaveBeenCalledTimes(1);
  click("确认放弃");
  await screen.findByText(/已放弃「海外」/);
  expect(rpc).toHaveBeenLastCalledWith("t", "projectMemory/discardProposal",
    { id: "r", proposal_id: "p2", version: 2, confirm: true }, expect.any(AbortSignal));
  expect(props.onChange).toHaveBeenLastCalledWith(current, 1);
});

it.each([{ workspace: "/other" }, { id: "another" }, { token: "new" }])("retires old proposal reads after a scope change %#", async change => {
  let finish!: (result: unknown) => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...view, workspace: "mismatched" });
  const panel = render(<MemoryProposals {...props} />);
  const signal = vi.mocked(rpc).mock.calls[0][3];
  panel.rerender(<MemoryProposals {...props} {...change} />);
  expect(signal?.aborted).toBe(true);
  await screen.findByRole("alert");
  await act(async () => finish(view));
  expect(screen.queryByText("编辑方案")).toBeNull();
  expect(props.onChange).not.toHaveBeenCalled();
});
