import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryProposals } from "./MemoryProposals";
import type { Proposal, Proposals } from "./ProposalDraft";
import type { JointPreview } from "./JointProposalEditor";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/reports";
const current = { id: "report", source: "user", title: "月报", content: "销量\r\n整月\r\n元", updated_at: "2026-12-03T00:00:00Z" };
const props = { token: "p", workspace, id: current.id, onChange: vi.fn(), onMerged: vi.fn(), onBack: vi.fn() };
function draft(id: string, name: string, author: string, content: string, version: number): Proposal {
  return { id, name, base: current, base_version: 3, preview: { title: current.title, content, conflicts: [] },
    versions: [{ version, title: current.title, content, updated_at: "2026-12-03T00:01:00Z",
      actor: { kind: "agent", via: "team", agent_name: author, agent_id: "role-" + id, team_name: "运营组" } }] };
}
const sales = draft("a", "国内", "调研员", "国内销量\r\n整月\r\n元", 2);
const day = draft("b", "时间", "分析员", "销量\r\n按到账日\r\n元", 3);
const other = draft("c", "单位", "校对", "销量\r\n整月\r\n分", 1);
const view: Proposals = { workspace, current, current_version: 3, proposals: [sales, day, other] };
const literal = (text: string) => ({ text, choices: [] });
const combined = "国内销量\r\n按到账日\r\n元";
const preview: JointPreview = { ...view, proposals: [sales, day], title: [literal(current.title)],
  content: [literal("国内销量\r\n"), literal("按到账日\r\n元")] };
const picks = { id: current.id, updated_at: current.updated_at,
  picks: [{ proposal_id: "a", version: 2 }, { proposal_id: "b", version: 3 }] };
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const select = (name: string) => fireEvent.click(screen.getByRole("checkbox", { name: "选择方案 · " + name }));
const choose = (name: string) => fireEvent.click(screen.getByRole("radio", { name }));
const input = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
const edit = (name: string, value: string) => fireEvent.change(input(name), { target: { value } });
const confirm = "确认合并到正式版";
async function chooseTwo() {
  vi.mocked(rpc).mockResolvedValueOnce(view);
  const panel = render(<MemoryProposals {...props} />);
  fireEvent.click(await screen.findByRole("button", { name: "合并多个方案" }));
  select("国内");
  select("时间");
  return panel;
}
async function open(result = preview) {
  await chooseTwo();
  vi.mocked(rpc).mockResolvedValueOnce(result);
  click("预览所选方案");
  await screen.findByLabelText("合并后内容");
}

it("only offers a joint merge within the full list and with two or more drafts", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...view, proposals: [sales] }).mockResolvedValueOnce(view);
  const panel = render(<MemoryProposals {...props} />);
  await screen.findByText("编辑方案");
  expect(screen.queryByText("合并多个方案")).toBeNull();
  panel.rerender(<MemoryProposals {...props} target={{ id: sales.id, version: 2, updated_at: sales.versions[0].updated_at,
    base_version: 3, current_version: 3, current_updated_at: current.updated_at }} />);
  await screen.findByText("编辑方案");
  expect(screen.queryByText("合并多个方案")).toBeNull();
});

it("previews only explicitly selected drafts, then commits once with the original versions and verbatim line endings", async () => {
  await chooseTwo();
  expect(screen.getByText(/调研员 · 协作会话/)).toBeTruthy();
  expect(screen.getByText(/分析员 · 协作会话/)).toBeTruthy();
  expect(screen.getByText("时间 · 第 3 稿")).toBeTruthy();
  select("时间");
  expect(button("预览所选方案").disabled).toBe(true);
  expect(rpc).toHaveBeenCalledTimes(1);
  select("时间");
  vi.mocked(rpc).mockResolvedValueOnce(preview);
  click("预览所选方案");
  expect((await screen.findByLabelText<HTMLTextAreaElement>("合并后内容")).value).toBe(combined.replaceAll("\r\n", "\n"));
  expect(screen.getByText("内容 · 合并稿")).toBeTruthy();
  expect(screen.queryByText(/单位 · 第/)).toBeNull();
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/previewProposals", picks, expect.any(AbortSignal));
  expect(props.onMerged).not.toHaveBeenCalled();
  edit("合并后标题", "  月报修订  ");
  const entry = { ...current, title: "月报修订", content: combined, updated_at: "after" };
  const snapshot = { workspace, entries: [entry], entry, proposal_counts: { report: 1 } };
  vi.mocked(rpc).mockResolvedValueOnce(snapshot);
  click(confirm);
  await waitFor(() => expect(props.onMerged).toHaveBeenCalledWith(snapshot, entry, "国内、时间"));
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/mergeProposals",
    { ...picks, title: entry.title, content: combined, confirm: true }, expect.any(AbortSignal));
});

it("resolves conflicts independently, including official text and deletion, without losing manual edits", async () => {
  await open({ ...preview, title: [{ text: "月报", choices: [{ text: "季度简报", proposal_ids: ["a", "b"] }] }],
    content: [{ text: "销量\n", choices: [{ text: "国内销量\n", proposal_ids: ["a"] }, { text: "总销量\n", proposal_ids: ["b"] }] },
      literal("按到账日\n"), { text: "元", choices: [{ text: "", proposal_ids: ["b"] }] }] });
  expect(screen.getByText(/还有 3 处冲突/)).toBeTruthy();
  expect(button(confirm).disabled).toBe(true);
  expect(input("合并后内容").readOnly).toBe(true);
  choose("标题冲突 1 · 国内、时间");
  expect(input("合并后标题").value).toBe("季度简报");
  choose("内容冲突 1 · 当前正式版");
  expect(button(confirm).disabled).toBe(true);
  choose("内容冲突 2 · 时间");
  expect(input("合并后内容").value).toBe("销量\n按到账日\n");
  expect(button(confirm).disabled).toBe(false);
  edit("合并后内容", "人工核对");
  expect(screen.getByRole("radio", { name: "内容冲突 1 · 国内" }).closest("fieldset")?.disabled).toBe(true);
  choose("标题冲突 1 · 当前正式版");
  expect(input("合并后内容").value).toBe("人工核对");
  click("恢复自动拼合的内容");
  choose("内容冲突 1 · 国内");
  expect(input("合并后内容").value).toBe("国内销量\n按到账日\n");
  edit("合并后内容", "  ");
  expect(button(confirm).disabled).toBe(true);
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("rejects a no-op, keeps the draft after failed confirmation and pins a fresh preview before retry", async () => {
  await open({ ...preview, content: [literal(current.content)] });
  expect(button(confirm).disabled).toBe(true);
  edit("合并后内容", "用户精修稿");
  vi.mocked(rpc).mockRejectedValueOnce(new Error("方案版本已更新"));
  click(confirm);
  await screen.findByText(/方案版本已更新/);
  expect(button(confirm).disabled).toBe(true);
  const latest = draft("b", "时间", "分析员", "销量\n按收款日\n元", 4);
  const official = { ...current, updated_at: "new-head" };
  const fresh = { ...view, current: official, current_version: 4, proposals: [sales, latest] };
  vi.mocked(rpc).mockResolvedValueOnce(fresh);
  click("刷新并核对");
  await screen.findByRole("button", { name: "按新版重新预览" });
  expect(input("合并后内容").value).toBe("用户精修稿");
  expect(button(confirm).disabled).toBe(true);
  vi.mocked(rpc).mockResolvedValueOnce({ ...fresh, title: preview.title, content: [literal("按收款日")] });
  click("按新版重新预览");
  fireEvent.click(await screen.findByText("查看之前的内容"));
  expect(input("合并后内容").value).toBe("按收款日");
  click("沿用之前的内容");
  expect(input("合并后内容").value).toBe("用户精修稿");
  expect(button(confirm).disabled).toBe(false);
  expect(rpc).toHaveBeenLastCalledWith("p", "projectMemory/previewProposals",
    { ...picks, updated_at: "new-head", picks: [picks.picks[0], { proposal_id: "b", version: 4 }] }, expect.any(AbortSignal));
});

it.each([
  { workspace: "/other" }, { current: { ...current, id: "other" } },
  { current: { ...current, updated_at: "later" } }, { proposals: [day, day] },
  { proposals: [sales, other] }, { proposals: [sales, draft("b", "时间", "分析员", "new", 4)] },
  { proposals: [sales, { ...day, versions: [{ ...day.versions[0], actor: { ...day.versions[0].actor, turn_id: "wrong" } }] }] },
  { content: [{ text: "", choices: [{ text: "foreign", proposal_ids: ["c"] }] }] },
])("does not display or commit a mismatched preview %#", async patch => {
  await chooseTwo();
  vi.mocked(rpc).mockResolvedValueOnce({ ...preview, ...patch });
  click("预览所选方案");
  await screen.findByRole("alert");
  expect(screen.queryByText(confirm)).toBeNull();
  expect(screen.queryByText("foreign")).toBeNull();
  expect(props.onMerged).not.toHaveBeenCalled();
});

it("cancels the preview request on project changes", async () => {
  const panel = await chooseTwo();
  let finish!: (value: JointPreview) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise<JointPreview>(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...view, workspace: "/new" });
  click("预览所选方案");
  const signal = vi.mocked(rpc).mock.calls[1][3];
  panel.rerender(<MemoryProposals {...props} workspace="/new" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => { finish(preview); });
  expect(screen.queryByText(confirm)).toBeNull();
  expect(await screen.findByText("合并多个方案")).toBeTruthy();
});
