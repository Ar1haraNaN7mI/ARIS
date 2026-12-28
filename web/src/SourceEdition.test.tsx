import { StrictMode } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { SourceEdition } from "./SourceEdition";
import { MemoryResultPreview } from "./settings/MemoryResultPreview";
import type { ResultSource } from "./types";

const open = vi.hoisted(() => vi.fn());
vi.mock("./EditionScope", () => ({ useEditions: () => open }));
vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const read = vi.mocked(rpc);
afterEach(() => { cleanup(); read.mockReset(); open.mockReset(); vi.useRealTimers(); });

const token = "local";
const workspace = "/reports";
const at = "2026-12-25T08:20:00Z";
const source: ResultSource = {
  team_id: "origin", agent_id: "author", session_id: "original-session", team_name: "月报", agent_name: "作者",
  result_id: "origin." + "a".repeat(64), turn_id: "posted", saved_at: at, files: [], relation: "cited",
};
const author = { mode: "list", workspace, team_id: source.team_id, agent_id: source.agent_id, session_id: source.session_id };
const counts = { teams: 2, threads: 6, messages: 21, pending_replies: 1, pending_confirmations: 2, accepted: 3, closed: 0 };
const exact = { result_id: source.result_id, published_turn: source.turn_id, counts, last_at: at };
const alias = { ...exact, result_id: "origin.b" + "a".repeat(63), counts: { ...counts, messages: 99 } };
const catalog = { ...author, incomplete: false, editions: [alias, exact] };
const panel = <SourceEdition token={token} workspace={workspace} source={source} />;
const button = (name: string) => screen.getByRole("button", { name }) as HTMLButtonElement;
const expand = () => fireEvent.click(button("原稿协商和修订"));

it("requests only the originating author's catalog and opens just the matched edition on explicit action", async () => {
  read.mockResolvedValueOnce({ ...catalog, incomplete: true });
  render(<StrictMode>{panel}</StrictMode>);
  expect(read).not.toHaveBeenCalled();
  expand();
  await screen.findByText("2 个读者团队 · 6 条协商 · 21 条消息");
  expect(screen.getByText(/部分记录无法核对/)).toBeTruthy();
  for (const count of ["待答复 1", "待确认 2", "已采纳 3", "已结束 0"]) expect(screen.getByText(count)).toBeTruthy();
  expect(screen.queryByText(/99 条消息/)).toBeNull();
  expect(open).not.toHaveBeenCalled();
  expect(read).toHaveBeenCalledWith(token, "teams/resultEditions", author, expect.any(AbortSignal));
  fireEvent.click(button("打开原稿协商"));
  fireEvent.click(button("作者其他稿次"));
  expect(open.mock.calls).toEqual([[{ ...author, mode: "view", result_id: source.result_id, published_turn: source.turn_id }], [author]]);
  expect(read).toHaveBeenCalledTimes(1);
});

it("distinguishes renamed copies, other turns, missing data and an empty catalog without substituting an edition", async () => {
  read.mockResolvedValueOnce({ ...catalog, editions: [alias] })
    .mockResolvedValueOnce({ ...catalog, editions: [{ ...exact, published_turn: "unrelated" }] })
    .mockResolvedValueOnce({ ...catalog, editions: [], incomplete: true })
    .mockResolvedValueOnce({ ...catalog, editions: [] });
  render(panel);
  expand();
  await screen.findByText(/同一发布轮次另有成果编号/);
  expect(screen.queryByText("打开原稿协商")).toBeNull();
  expect(button("作者其他稿次")).toBeTruthy();
  fireEvent.click(button("重新核对原稿"));
  await screen.findByText(/发布轮次不一致/);
  expect(screen.queryByText("打开原稿协商")).toBeNull();
  fireEvent.click(button("重新核对原稿"));
  await screen.findByText(/部分记录无法核对/);
  expect(screen.queryByText(/暂无协商记录/)).toBeNull();
  fireEvent.click(button("重新核对原稿"));
  await screen.findByText("这位作者暂无协商记录。");
  expect(screen.queryByText("作者其他稿次")).toBeNull();
  expect(open).not.toHaveBeenCalled();
});

it.each([{ workspace: "/elsewhere" }, { session_id: "another" }, { agent_id: "another" },
  { team_id: "another" }, { editions: [exact, exact] }, { editions: [{ ...exact, counts: { ...counts, threads: 1 } }] },
])("withholds mismatched or ambiguous edition counts %#", async change => {
  read.mockResolvedValueOnce({ ...catalog, ...change });
  render(panel);
  expand();
  await screen.findByRole("alert");
  expect(screen.queryByText(/已采纳/)).toBeNull();
  expect(screen.queryByText("打开原稿协商")).toBeNull();
  expect(screen.queryByText("作者其他稿次")).toBeNull();
});

it("cancels on disabling, folding or switching publisher sessions and ignores late catalog replies", async () => {
  const late: Array<(response: unknown) => void> = [];
  read.mockImplementation(() => new Promise(resolve => late.push(resolve)));
  const view = render(panel);
  expand();
  view.rerender(<SourceEdition token={token} workspace={workspace} source={source} disabled />);
  expect(button("原稿协商和修订").disabled).toBe(true);
  expect(read.mock.calls[0][3]?.aborted).toBe(true);
  view.rerender(panel);
  expand();
  expand();
  expect(read.mock.calls[1][3]?.aborted).toBe(true);
  expand();
  view.rerender(<SourceEdition token={token} workspace={workspace} source={{ ...source, session_id: "new" }} />);
  expect(read.mock.calls[2][3]?.aborted).toBe(true);
  await act(async () => { late.forEach(resolve => resolve(catalog)); });
  expect(read).toHaveBeenCalledTimes(3);
  expect(screen.queryByText("打开原稿协商")).toBeNull();
  expect(button("原稿协商和修订").getAttribute("aria-expanded")).toBe("false");
});

it("offers the original edition only after verifying the remembered read and hides it when provided by the outer row", async () => {
  const row = { kind: "team" as const, id: "readers", name: "运营组", version: 2, at,
    session_id: "read-session", turn_id: "read-turn", assistant_id: "answer", via_results: [source],
    archived: false, active: false, delivery: false, provided: false, cited: false, searched: false };
  const ref = { id: "note", updated_at: at, via_results: [source] };
  const payload = { action: "read", result: source, text: "历史稿", files: [], references: [] };
  const events = [
    { type: "turn_start", id: row.turn_id, at },
    { type: "tool_call", id: "call", call_id: "read", name: "project_results", at,
      arguments: { action: "read", result_id: source.result_id } },
    { type: "tool_result", id: "result", call_id: "read", name: "project_results", ok: true, content: JSON.stringify(payload), at },
    { type: "assistant_message", id: row.assistant_id, text: "结论", at },
    { type: "memory_trace", id: "trace", turn_id: row.turn_id, assistant_id: row.assistant_id, references: [ref], at },
  ];
  const directory = { conversations: [{ kind: row.kind, id: row.id }] };
  const session = { id: row.session_id, cwd: workspace, events };
  read.mockResolvedValueOnce(directory).mockResolvedValueOnce({ session }).mockResolvedValueOnce(catalog)
    .mockResolvedValueOnce(directory).mockResolvedValueOnce({ session });
  const preview = (hideEdition: boolean, stamp = at) => <MemoryResultPreview token={token} workspace={workspace}
    memoryId="note" row={row} source={source} stamp={stamp} disabled={false} hideEdition={hideEdition} />;
  const view = render(preview(true));
  fireEvent.click(button("查看当时的成果"));
  await screen.findByText("已读取项目成果");
  expect(screen.queryByText("原稿协商和修订")).toBeNull();
  view.rerender(preview(false));
  expect(read).toHaveBeenCalledTimes(2);
  expand();
  await screen.findByText("打开原稿协商");
  expect(read).toHaveBeenLastCalledWith(token, "teams/resultEditions", author, expect.any(AbortSignal));
  view.rerender(preview(false, "different-stamp"));
  fireEvent.click(button("查看当时的成果"));
  await screen.findByRole("alert");
  expect(screen.queryByText("原稿协商和修订")).toBeNull();
  expect(read).toHaveBeenCalledTimes(5);
});
