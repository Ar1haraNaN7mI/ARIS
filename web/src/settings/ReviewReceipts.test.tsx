import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { ReviewReceipts } from "./ReviewReceipts";
import { MemoryTimeline } from "./MemoryTimeline";
import type { DecisionLog } from "./reviewDecision";
import type { ReviewBatch } from "./reviewReceiptApi";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/reports";
const stamp = { id: "date", version: 2, updated_at: "2026-07-01T11:01:00.000001Z" };
const pointer = { ...stamp, check_id: "D1", reviewed_at: "2026-07-01T12:00:00.000001Z" };
const log: DecisionLog = { ...stamp, reviewed_at: pointer.reviewed_at, model: "review",
  check: { id: "D1", kind: "delivery", agent_id: "copy editor", role: "编辑", conversation: "月报",
    files: ["report.md"], relation: "direct", versions: [1], reason: "交付引用 v1", action: "更新报告" },
  events: [
    { status: "accepted", via: "panel", sequence: 1, at: "2026-07-01T12:10:00Z", note: "私密备注" },
    { status: "completed", via: "cli", sequence: 2, at: "2026-07-02T15:40:00Z" },
  ],
};
const batch: ReviewBatch = {
  id: "batch", resumed_from: "initial", team_id: "team", team_name: "月报", agent_id: log.check.agent_id!,
  role: "编辑", created_at: "2026-07-01T12:15:00Z", updated_at: "2026-07-01T12:18:00Z",
  roles: 2, sequence: 1, status: "partial", team_status: "completed", before_available: true, after_available: true,
};
const list = { workspace, pointer, batches: [batch], incomplete: false };
const publication = (text: string) => ({ text, at: "2026-07-01T12:17:00Z", files: [], artifacts: [] });
const delivery = { workspace, pointer, batch, before: publication("四月按签收日统计"), after: publication("四月按出库日统计") };
const view = (path = workspace, decision = log) => <ReviewReceipts token="t" workspace={path} log={decision} />;
const button = (name: string) => screen.getByRole("button", { name });
const show = () => fireEvent.click(button("查看派工记录 · D1"));
const compare = async () => fireEvent.click(await screen.findByRole("button", { name: "对比原稿与更新稿" }));

it("opens an older completed decision through version history with no dispatch, text preload or paid lookup", async () => {
  const entry = { id: stamp.id, updated_at: stamp.updated_at, title: "结算", source: "user", content: "按出库日统计" };
  const row = { entry, version: 2, action: "edited", actor: { kind: "user", via: "panel" } };
  const head = { ...row, version: 3, entry: { ...entry, updated_at: "2026-08-01T10:02:00Z" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, decisions: [log], versions: [head, row] })
    .mockResolvedValueOnce(list).mockResolvedValueOnce(delivery);
  render(<MemoryTimeline token="t" workspace={workspace} id={stamp.id} onBack={vi.fn()} onUpdate={vi.fn()} />);
  fireEvent.click(await screen.findByText("复核记录 2 条"));
  fireEvent.click(screen.getByText(/交付 D1 · 月报/));
  expect(rpc).toHaveBeenCalledTimes(1);
  show();
  const group = within(await screen.findByRole("region", { name: "批次 · batch" }));
  expect(group.getByText(/续办自/).textContent).toContain("initial");
  expect(group.getByText(/已完成 · 计划 2 个角色/)).toBeTruthy();
  expect(group.getByRole("button", { name: "查看本队用量" })).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(2);
  await compare();
  await screen.findByText("正文已修改");
  expect(vi.mocked(rpc).mock.calls.map(c => [c[1], c[2]])).toEqual([
    ["projectMemory/history", { id: stamp.id }], ["projectMemory/reviewBatches", pointer],
    ["projectMemory/reviewDelivery", { pointer, batch_id: "batch" }],
  ]);
  expect(JSON.stringify(vi.mocked(rpc).mock.calls)).not.toContain("私密备注");
  fireEvent.click(button("查看派工记录 · D1"));
  expect(screen.queryByText("正文已修改")).toBeNull();
});

it("waits for a terminal batch before offering comparisons and usage, and keeps verified sides separate", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...list, incomplete: true, batches: [{ ...batch, status: "running" }] })
    .mockResolvedValueOnce({ queue: { workspace } })
    .mockResolvedValueOnce(list).mockResolvedValueOnce({ ...delivery, batch: { ...batch, after_available: false }, after: null });
  render(view());
  show();
  expect(await screen.findByText(/部分批次无法核对/)).toBeTruthy();
  expect(screen.queryByText("查看本队用量")).toBeNull();
  expect(screen.queryByText("对比原稿与更新稿")).toBeNull();
  fireEvent.click(button("刷新派工记录"));
  await compare();
  expect(await screen.findByText("更新稿回执缺失，仅显示原稿")).toBeTruthy();
  expect(screen.queryByText("四月按出库日统计")).toBeNull();
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual([
    "projectMemory/reviewBatches", "teams/refreshQueue", "projectMemory/reviewBatches", "projectMemory/reviewDelivery",
  ]);
});

it("keeps an unrelated damaged receipt from hiding a verified batch", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...list, batches: [batch, { ...batch, id: "other", team_status: "unknown" }] });
  render(view());
  show();
  expect(await screen.findByText(/部分批次无法核对/)).toBeTruthy();
  expect(screen.getByRole("region", { name: "批次 · batch" })).toBeTruthy();
  expect(screen.queryByRole("region", { name: "批次 · other" })).toBeNull();
});

it.each([{ workspace: "/elsewhere" }, { pointer: { ...pointer, reviewed_at: stamp.updated_at } },
  { batches: [batch, batch] }, { batches: [{ ...batch, sequence: 2 }] },
  { batches: [{ ...batch, agent_id: "same name" }] }, { batches: [{ ...batch, team_status: "running" }] },
])("refuses a list outside the exact acceptance %#", async invalid => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...list, ...invalid });
  render(view());
  show();
  expect((await screen.findByRole("alert")).textContent).toContain("不一致");
  expect(screen.queryByText("查看本队用量")).toBeNull();
});

it.each([{ batch: { ...batch, id: "other" } }, { batch: { ...batch, team_id: "other" } },
  { after: null }, { before: { ...publication("保密"), files: ["file"] } }, { workspace: "/elsewhere" },
])("rejects a changed receipt and never shows stale content %#", async invalid => {
  vi.mocked(rpc).mockResolvedValueOnce(list).mockResolvedValueOnce({ ...delivery, ...invalid });
  render(view());
  show();
  await compare();
  expect((await screen.findByRole("alert")).textContent).toContain("不一致");
  expect(screen.queryByText("四月按出库日统计")).toBeNull();
});

it("retires a pending delivery on project change, and skips unaccepted reviews", async () => {
  let done!: (data: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(list).mockImplementationOnce(() => new Promise(resolve => { done = resolve; }));
  const root = render(view());
  show();
  await compare();
  const signal = vi.mocked(rpc).mock.calls[1][3];
  root.rerender(view("/different"));
  expect(signal?.aborted).toBe(true);
  await act(async () => done(delivery));
  expect(screen.queryByText("正文已修改")).toBeNull();
  root.rerender(view(workspace, { ...log, events: [{ ...log.events[0], status: "dismissed" }] }));
  expect(screen.queryByRole("button")).toBeNull();
});
