import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryNavigation } from "./MemoryNavigation";
import { ProjectMemory } from "./ProjectMemory";
import { MemoryDeliveries } from "./MemoryDeliveries";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:/workspace";
const current = { id: "policy", title: "时区", content: "UTC+8", source: "user", updated_at: "2026-12-08T12:11:00.000001Z" };
const props = { token: "one", workspace, current, busy: false, onRefresh: vi.fn() };
const head = { workspace, id: current.id, latest_version: 3, latest_updated_at: current.updated_at, deleted: false, incomplete: false };
const lane = { agent_id: "sales", name: "销售", session_id: "s1", files: ["sales.csv"], relation: "cited", status: "affected", version: 2 };
const downstream = { ...lane, agent_id: "editor", session_id: "s2", name: "主编", files: ["Q3.md"], relation: "downstream", version: null };
const group = { team_id: "q3", name: "第三季度", archived: false, lanes: [lane, downstream] };
const archived = { team_id: "q2", name: "第二季度", archived: true, lanes: [
  { ...lane, session_id: "s3", name: "数据分析", relation: "searched", files: ["notes.md"] },
  { ...downstream, session_id: "s4", name: "文案", relation: "provided", status: "review", version: 1, files: [] },
] };
const report = { ...head, teams: [group, archived] };
const directory = { conversations: [{ id: group.team_id, kind: "team", archived: false }] };
const roles = group.lanes.map(({ agent_id, session_id }) => ({ agent_id, session_id }));
const impact = { team_id: group.team_id, workspace, lanes: roles };

it.each([
  ["missing teams", { deliveries: [] }],
  ["missing lanes", { teams: [group, { ...archived, lanes: undefined }] }],
  ["invalid files", { teams: [{ ...group, lanes: [{ ...lane, files: null }] }] }],
  ["invalid result source", { teams: [{ ...group, lanes: [{ ...lane, via_results: [{}] }] }] }],
])("keeps the timeline usable and waits for an explicit retry with %s", async (_, broken) => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...head, ...broken }).mockResolvedValueOnce({ ...head, teams: [] });
  render(<MemoryDeliveries {...props} auto />);
  expect((await screen.findByRole("alert")).textContent).toContain("交付记录不完整");
  expect(screen.queryByRole("button", { name: "预估用量与费用" })).toBeNull();
  expect(screen.queryByText(/未发现需要核对/)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: "重新核对受影响的交付" }));
  await screen.findByText(/未发现需要核对/);
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("estimates only the saved memory snapshot and aborts an outstanding request on draft edits", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(report).mockImplementationOnce(() => new Promise(() => {}));
  const view = render(<MemoryDeliveries {...props} auto />);
  const button = await screen.findByRole("button", { name: "预估用量与费用" });
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(button);
  expect(rpc).toHaveBeenLastCalledWith("one", "teams/estimateRefresh",
    { memory_id: current.id, latest_updated_at: current.updated_at, with_billing: false }, expect.any(AbortSignal));
  view.rerender(<MemoryDeliveries {...props} auto dirty />);
  expect(vi.mocked(rpc).mock.calls[1][3]?.aborted).toBe(true);
  expect(screen.queryByRole("button", { name: "预估用量与费用" })).toBeNull();
});

it("keeps archived, blocked, active and review-only teams read-only", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...head, teams: [
    archived, { ...group, blocked: "需先确认" },
    { ...group, team_id: "review", lanes: [{ ...lane, status: "review" }] },
    { ...group, team_id: "active", lanes: [lane, { ...downstream, status: "active" }] },
  ] });
  render(<MemoryDeliveries {...props} auto />);
  await screen.findByText("需先确认");
  expect(screen.queryByRole("button", { name: "预估用量与费用" })).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("shows delivery evidence in the current project on demand and only opens a verified team preview", async () => {
  const open = vi.fn();
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, entries: [current], inject: true, generate: true })
    .mockResolvedValueOnce({ ...head, rows: [] })
    .mockResolvedValueOnce({ ...report, incomplete: true })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ impact });
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>
    <ProjectMemory token="one" workspace={workspace} />
  </MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText("时区"));
  fireEvent.click(screen.getByRole("button", { name: "影响范围" }));
  await screen.findByText("本项目暂无可查记录");
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(screen.getByRole("button", { name: "受影响的交付" }));
  expect(await screen.findByText("Q3.md")).toBeTruthy();
  expect(screen.getByText("明确引用 · v2")).toBeTruthy();
  expect(screen.getByText("主动检索 · v2")).toBeTruthy();
  expect(screen.getByText("仅系统提供 · v1")).toBeTruthy();
  expect(screen.getByText("连带影响")).toBeTruthy();
  expect(screen.getByText("建议核对")).toBeTruthy();
  expect(screen.getByText(/部分交付记录无法读取/)).toBeTruthy();
  const retired = screen.getByText("第二季度").closest<HTMLElement>(".mi-group")!;
  expect(within(retired).getByText("已归档 · 只读")).toBeTruthy();
  expect(within(retired).queryByRole("button")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看交付依赖 · 第三季度" }));
  await waitFor(() => expect(open).toHaveBeenCalledWith("one", workspace, {
    kind: "team", id: group.team_id, origin: { dependencies: { workspace, roles } },
  }, undefined, expect.any(AbortSignal)));
  expect(vi.mocked(rpc).mock.calls.map(call => call[1])).toEqual([
    "projectMemory/list", "projectMemory/impact", "projectMemory/deliveries", "projects/history", "teams/impact",
  ]);
});

it("rechecks the archive flag and every session, even when a role ID was reused", async () => {
  const open = vi.fn();
  vi.mocked(rpc).mockResolvedValueOnce(report)
    .mockResolvedValueOnce({ conversations: [{ ...directory.conversations[0], archived: true }] })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ impact: { ...impact, lanes: [lane, { ...downstream, session_id: "new" }] } })
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ impact: { ...impact, workspace: "C:/other" } });
  render(<MemoryNavigation.Provider value={{ open, busy: false }}><MemoryDeliveries {...props} auto /></MemoryNavigation.Provider>);
  const link = await screen.findByRole("button", { name: "查看交付依赖 · 第三季度" });
  fireEvent.click(link);
  await screen.findByText(/团队已移除或归档/);
  fireEvent.click(link);
  await screen.findByText(/交付对应的角色会话已变化/);
  fireEvent.click(link);
  await screen.findByText(/交付对应的角色会话已变化/);
  expect(open).not.toHaveBeenCalled();
});

it("rejects foreign or outdated results, refreshes on request and cancels a read on project switch", async () => {
  let resolve!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce({ ...report, workspace: "C:/other" })
    .mockResolvedValueOnce({ ...report, latest_updated_at: "2026-12-08T12:11:00.000002Z" })
    .mockImplementationOnce(() => new Promise(done => { resolve = done; }))
    .mockResolvedValueOnce({ ...head, workspace: "C:/third", teams: [] });
  const { rerender } = render(<MemoryDeliveries {...props} auto />);
  await screen.findByText(/项目或记忆已变化/);
  const reload = screen.getByRole("button", { name: "重新核对受影响的交付" });
  fireEvent.click(reload);
  await screen.findByText(/记忆已更新/);
  expect(screen.queryByText("Q3.md")).toBeNull();
  fireEvent.click(reload);
  const signal = vi.mocked(rpc).mock.calls[2][3];
  rerender(<MemoryDeliveries {...props} token="new" workspace="C:/third" auto />);
  expect(signal?.aborted).toBe(true);
  await act(async () => resolve(report));
  expect(await screen.findByText(/当前交付中未发现/)).toBeTruthy();
  expect(screen.queryByText("Q3.md")).toBeNull();
});

it("keeps an unsaved draft if a user starts typing while checking a delivery link", async () => {
  let resolve!: (value: unknown) => void;
  const open = vi.fn();
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, entries: [current], inject: true, generate: true })
    .mockResolvedValueOnce({ ...head, rows: [] }).mockResolvedValueOnce(report)
    .mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>
    <ProjectMemory token="one" workspace={workspace} />
  </MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(current.title));
  fireEvent.click(screen.getByText("编辑"));
  fireEvent.click(screen.getByRole("button", { name: "影响范围" }));
  await screen.findByText("本项目暂无可查记录");
  fireEvent.click(screen.getByRole("button", { name: "受影响的交付" }));
  const link = await screen.findByRole<HTMLButtonElement>("button", { name: "查看交付依赖 · 第三季度" });
  fireEvent.click(link);
  const signal = vi.mocked(rpc).mock.calls[3][3];
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: "UTC+9" } });
  expect(signal?.aborted).toBe(true);
  await act(async () => resolve(directory));
  expect(screen.getByDisplayValue("UTC+9")).toBeTruthy();
  expect(link.disabled).toBe(true);
  expect(open).not.toHaveBeenCalled();
});
