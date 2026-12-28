import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { BranchTeamDraft } from "./BranchTeamDraft";
import { readBranchPlan } from "./branchTask";
import { MemoryNavigation, MemoryReading } from "./MemoryNavigation";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });
const request = vi.mocked(rpc);
const open = vi.fn();
const workspace = "C:\\project";
const a = { id: "n1", title: "计价币种", content: "美元原文", source: "user", updated_at: "2026-09-03T09:00:00.000001Z" };
const b = { ...a, id: "n2", title: "审批流", content: "签名规则" };
const c = { ...a, id: "n3", title: "无关条目" };
const entries = [a, b, c];
const snapshot = { entries, workspace, inject: true, generate: true };
const list = { workspace, branches: [{ name: "旧方案" }] };
const panel = (path = workspace, read = true) =>
  <MemoryNavigation.Provider value={{ open, busy: false }}>
    <MemoryReading.Provider value={read}>
      <BranchTeamDraft token="local" workspace={path} disabled={false} entries={entries} names={["旧方案"]} />
    </MemoryReading.Provider>
  </MemoryNavigation.Provider>;
const click = (label: string) => fireEvent.click(screen.getByText(label));
const submit = () => screen.getByRole<HTMLButtonElement>("button", { name: "前往新会话" });
const fill = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
function start() {
  click("让团队起草");
  fill("新分支名称", " 月报发布 ");
  fill("修改目标", "按财务意见改写");
  click(a.title);
}

it("hands off one editable Admin brief containing only selected version pointers after strict local reads", async () => {
  render(panel());
  start();
  fill("按标题筛选起草范围", "审批");
  click(b.title);
  expect(request).not.toHaveBeenCalled();
  request.mockResolvedValueOnce(snapshot).mockResolvedValueOnce(list);
  fireEvent.click(submit());
  await waitFor(() => expect(open).toHaveBeenCalledOnce());
  expect(request.mock.calls.map(call => call[1])).toEqual(["projectMemory/list", "projectMemory/branches"]);
  expect(open).toHaveBeenCalledWith("local", workspace, { kind: "team", id: null,
    origin: { branchDraft: { workspace, text: expect.any(String) } },
  }, undefined, expect.any(AbortSignal));
  const text = open.mock.calls[0][2].origin.branchDraft.text;
  expect(readBranchPlan(text)).toEqual({ branch: "月报发布", peer: true,
    notes: [a, b].map(({ id, title, updated_at }) => ({ id, title, updated_at })) });
  for (const included of ["按财务意见改写", '"branch":"月报发布"', a.id, b.id, a.title, b.title, a.updated_at, "project_memory_propose", "review_draft"])
    expect(text).toContain(included);
  for (const omitted of [a.content, b.content, c.title, c.id, workspace]) expect(text).not.toContain(omitted);
});

it("supports a single drafting pass and prevents accidental additions to an existing branch", async () => {
  render(panel());
  start();
  fill("新分支名称", "旧方案");
  expect(submit().disabled).toBe(true);
  expect(request).not.toHaveBeenCalled();
  fill("新分支名称", "快速调整");
  click("安排队友交叉审阅");
  request.mockResolvedValueOnce(snapshot).mockResolvedValueOnce(list);
  fireEvent.click(submit());
  await waitFor(() => expect(open).toHaveBeenCalledOnce());
  expect(open.mock.calls[0][2].origin.branchDraft.text).not.toContain("review_draft");
  expect(readBranchPlan(open.mock.calls[0][2].origin.branchDraft.text)?.peer).toBe(false);
});

it.each([
  ["other workspace", { ...snapshot, workspace: "other" }, list],
  ["permission removed", { ...snapshot, generate: false }, list],
  ["missing note", { ...snapshot, entries: [b] }, list],
  ["edited stamp", { ...snapshot, entries: [{ ...a, updated_at: "2026-09-03T09:00:00.000002Z" }] }, list],
  ["changed body", { ...snapshot, entries: [{ ...a, content: "替换" }] }, list],
  ["name taken", snapshot, { workspace, branches: [{ name: "月报发布" }] }],
  ["foreign branch list", snapshot, { ...list, workspace: "other" }],
])("retains the brief and blocks stale handoff on %s", async (_, data, names) => {
  render(panel());
  start();
  request.mockResolvedValueOnce(data).mockResolvedValueOnce(names);
  fireEvent.click(submit());
  await screen.findByRole("alert");
  expect(open).not.toHaveBeenCalled();
  expect(screen.getByDisplayValue("按财务意见改写")).toBeTruthy();
});

it("withdraws a pending transfer on project switch, and offers no send action while memory reading is off", async () => {
  let done!: (value: unknown) => void;
  request.mockReturnValueOnce(new Promise(resolve => { done = resolve; }));
  const view = render(panel());
  start();
  fireEvent.click(submit());
  view.rerender(panel("C:\\other", false));
  await act(async () => { done(snapshot); });
  expect(request.mock.calls[0][3]?.aborted).toBe(true);
  expect(request).toHaveBeenCalledTimes(1);
  expect(open).not.toHaveBeenCalled();
  start();
  expect(submit().disabled).toBe(true);
});
