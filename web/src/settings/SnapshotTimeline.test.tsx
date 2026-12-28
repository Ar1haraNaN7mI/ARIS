import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryNavigation } from "./MemoryNavigation";
import { MemoryTimeline } from "./MemoryTimeline";
import type { Entry } from "./ProjectMemory";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const token = "local", workspace = "C:\\work", id = "launch";
const author = { kind: "agent", via: "team", agent_name: "主笔", agent_id: "writer", session_id: "s-1",
  team_id: "project", team_name: "运营", turn_id: "turn-1", model: "example-model" };
const user = { kind: "user", via: "panel" };
const first = { version: 1, action: "created", actor: author, entry: { id, title: "发布日期", content: "四月发布",
  source: "agent", updated_at: "2026-01-01T01:02:03.123456781Z" } };
const edited = { version: 2, action: "edited", actor: user, entry: { ...first.entry, title: "首发日期", content: "六月发布",
  source: "user", updated_at: "2026-01-01T01:02:03.123456782Z" } };
const pin = { version: 3, action: "rollback", actor: user, restored_from: 1, milestone: { id: "private", batch: "private-run" },
  entry: { ...first.entry, source: "user", updated_at: "2026-01-01T01:02:03.123456783Z" } };
const removed = { version: 4, action: "deleted", actor: user,
  entry: { ...pin.entry, updated_at: "2026-01-01T01:02:03.123456784Z" } };
const history = { workspace, versions: [removed, pin, edited, first], labels_supported: true,
  version_labels: [{ id, version: 3, updated_at: pin.entry.updated_at, labels: ["私人标签"] }] };
const unavailable = vi.fn(), back = vi.fn(), open = vi.fn();
const mock = vi.mocked(rpc);
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const show = (snapshot: Entry = pin.entry, path = workspace, version = 3) =>
  <MemoryNavigation.Provider value={{ busy: false, open }}>
    <MemoryTimeline token={token} workspace={path} id={id} onBack={back}
      reference={{ snapshot, version, updated_at: snapshot.updated_at, onUnavailable: unavailable }} />
  </MemoryNavigation.Provider>;

it("reads a pinned revision through a later deletion and opens only the exact original writer on demand", async () => {
  mock.mockResolvedValueOnce(history).mockResolvedValueOnce({ conversations: [{ kind: "team", id: author.team_id }] });
  render(show());
  const marker = await screen.findByText("快照中的版本");
  expect(marker.closest("button")?.getAttribute("aria-expanded")).toBe("true");
  expect(marker.closest("button")?.textContent).toContain("v3");
  expect(screen.getByText(/内容来自 v1 · 主笔/)).toBeTruthy();
  expect(screen.getByText("已删除")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /回滚到|永久清除|编辑标签|添加标签|查看同批恢复|关系图|影响范围|写入当轮模型回执/ })).toBeNull();
  expect(screen.queryByText(/私人标签|private-run|快照与恢复批次/)).toBeNull();
  expect(screen.queryByLabelText("搜索记忆历史")).toBeNull();
  for (const name of ["查看创建记录", "查看最新记录", "回到快照版本 v3"]) fireEvent.click(button(name));
  expect(marker.closest("button")?.getAttribute("aria-expanded")).toBe("true");
  expect(mock).toHaveBeenCalledExactlyOnceWith(token, "projectMemory/history", { id, references_only: true }, expect.any(AbortSignal));
  fireEvent.click(button("打开来源会话"));
  await waitFor(() => expect(open).toHaveBeenCalledExactlyOnceWith(token, workspace, {
    kind: "team", id: author.team_id, origin: { agent: author.agent_id, session: author.session_id,
      write: { id, turn: author.turn_id, updatedAt: first.entry.updated_at } },
  }, undefined, expect.any(AbortSignal)));
  expect(mock).toHaveBeenLastCalledWith(token, "projects/history", { path: workspace, all: true }, expect.any(AbortSignal));
  fireEvent.click(button("返回快照预览"));
  expect(back).toHaveBeenCalledTimes(1);
  expect(unavailable).not.toHaveBeenCalled();
});

it.each([
  ["workspace", { ...history, workspace: "D:\\other" }],
  ["foreign history row", { ...history, versions: [pin, edited, { ...first, entry: { ...first.entry, id: "foreign" } }] }],
  ["duplicate version", { ...history, versions: [pin, pin, edited, first] }],
  ["incomplete log", { ...history, versions: [pin, first] }],
  ["missing source", { ...history, unavailable_entries: 1 }],
  ["unreadable", { workspace, versions: null }],
  ["purged", { workspace, versions: [] }],
  ["tombstone", { workspace, versions: [{ ...pin, action: "deleted" }, edited, first] }],
  ["timestamp", { workspace, versions: [{ ...pin, entry: { ...pin.entry, updated_at: "2026-01-01T01:02:03.123456785Z" } }, edited, first] }],
  ["name", { workspace, versions: [{ ...pin, entry: { ...pin.entry, title: "同日" } }, edited, first] }],
  ["body", { workspace, versions: [{ ...pin, entry: { ...pin.entry, content: "四月发布 " } }, edited, first] }],
  ["owner", { workspace, versions: [{ ...pin, entry: { ...pin.entry, source: "agent" } }, edited, first] }],
])("rejects a mismatched snapshot or history before showing any source (%s)", async (_, reply) => {
  mock.mockResolvedValueOnce(reply);
  render(show());
  await waitFor(() => expect(unavailable).toHaveBeenCalledWith(expect.stringContaining("快照原版本已不可用")));
  expect(screen.queryByText(/快照中的版本|发布日期|主笔/)).toBeNull();
  expect(open).not.toHaveBeenCalled();
});

it("rejects a snapshot from a different note or timestamp before reading history", async () => {
  const view = render(show({ ...pin.entry, id: "different" }));
  await waitFor(() => expect(unavailable).toHaveBeenCalledTimes(1));
  view.rerender(<MemoryTimeline token={token} workspace={workspace} id={id} onBack={back}
    reference={{ snapshot: pin.entry, version: 3, updated_at: first.entry.updated_at, onUnavailable: unavailable }} />);
  await waitFor(() => expect(unavailable).toHaveBeenCalledTimes(2));
  expect(mock).not.toHaveBeenCalled();
});

it("withdraws an old disclosure when text changes at an identical stamp or a refreshed source disappears", async () => {
  let finish!: (value: unknown) => void;
  mock.mockResolvedValueOnce(history).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(history).mockRejectedValueOnce(new Error("read failed"));
  const view = render(show());
  await screen.findByText("快照中的版本");
  view.rerender(show({ ...pin.entry, content: "替换内容" }));
  expect(screen.queryByText(/快照中的版本|主笔/)).toBeNull();
  await act(async () => finish(history));
  expect(unavailable).toHaveBeenCalledTimes(1);
  view.rerender(show());
  await screen.findByText("快照中的版本");
  fireEvent.click(button("刷新时间线"));
  await waitFor(() => expect(unavailable).toHaveBeenCalledTimes(2));
  expect(screen.queryByText(/快照中的版本|主笔/)).toBeNull();
});

it("aborts an in-flight source lookup when leaving the project", async () => {
  let finish!: (value: unknown) => void;
  mock.mockResolvedValueOnce(history).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...history, workspace: "/next", versions: [] });
  const view = render(show());
  fireEvent.click(await screen.findByText("打开来源会话"));
  const signal = mock.mock.calls[1][3] as AbortSignal;
  view.rerender(show(pin.entry, "/next"));
  expect(signal.aborted).toBe(true);
  await act(async () => finish({ conversations: [{ id: author.team_id, kind: "team" }] }));
  expect(open).not.toHaveBeenCalled();
  expect(screen.queryByText(/快照中的版本|主笔/)).toBeNull();
});

it("retains the separate disclosure rules for ordinary conversation references", async () => {
  mock.mockResolvedValueOnce(history).mockResolvedValueOnce(history)
    .mockResolvedValueOnce({ workspace, versions: [pin, edited, first] });
  const view = render(show());
  await screen.findByText("快照中的版本");
  const normal = (stamp: typeof pin | typeof first) => <MemoryNavigation.Provider value={{ busy: false, open }}>
    <MemoryTimeline token={token} workspace={workspace} id={id} onBack={back}
      reference={{ version: stamp.version, updated_at: stamp.entry.updated_at, onUnavailable: unavailable }} />
  </MemoryNavigation.Provider>;
  view.rerender(normal(pin));
  await waitFor(() => expect(unavailable).toHaveBeenCalledWith(expect.stringContaining("回答时的记忆版本已不可用")));
  expect(screen.queryByText("快照中的版本")).toBeNull();
  view.rerender(normal(first));
  await screen.findByText("回答时的版本");
  expect(screen.queryByText("打开来源会话")).toBeNull();
  expect(button("返回回答")).toBeTruthy();
});
