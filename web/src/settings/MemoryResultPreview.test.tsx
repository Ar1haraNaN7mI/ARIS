import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import type { ResultSource, SessionEvent } from "../types";
import { MemoryActivity, type ImpactRow } from "./MemoryImpact";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const token = "local";
const workspace = "/reports";
const stamp = "2026-12-20T12:00:00.000000001Z";
const current = { id: "denominator", updated_at: "2026-12-24T10:00:00Z" };
const at = "2026-12-21T09:00:00Z";
const result = {
  result_id: "metrics." + "ab".repeat(32), team_id: "metrics", team_name: "月报",
  agent_id: "analyst", agent_name: "数据分析", session_id: "author-session", turn_id: "old-publication",
  saved_at: "2026-12-20T13:00:00Z", files: ["统计口径.md"], reference_count: 1,
};
const source: ResultSource = { ...result, relation: "cited" };
const item: ImpactRow = {
  kind: "team", id: "readers", name: "运营周报", agent_id: "editor", agent_name: "主笔",
  version: 1, at, session_id: "editor-session", turn_id: "read-turn", assistant_id: "answer",
  archived: false, active: false, delivery: false, provided: false, cited: false, searched: false, via_results: [source],
};
const directory = { conversations: [{ kind: item.kind, id: item.id }] };
const publication = {
  action: "read", result, saved_at: result.saved_at, text: "首版签约转化率为 32%。",
  files: [{ path: result.files[0], text: "分母为当月签约客户。",
    sha256: "1b3e3bf8eb3a1b85036310a1334b26e0d11bee4d8e89c2ed86d32b8f2078df9e" }],
  references: [{ url: "https://example.org/original", tool: "web_fetch", event_id: "visit" }],
};
const name = "project_results";
const start: SessionEvent = { type: "turn_start", id: item.turn_id, at };
const call: SessionEvent = { type: "tool_call", id: "requested", call_id: "lookup", name,
  arguments: { action: "read", result_id: source.result_id }, at };
const receipt: SessionEvent = { type: "tool_result", id: "snapshot", call_id: call.call_id, name,
  ok: true, content: JSON.stringify(publication), at };
const answer: SessionEvent = { type: "assistant_message", id: item.assistant_id!, text: "已复核数据。", at };
const reference = { id: current.id, updated_at: stamp, provided: false, searched: false, cited: false, via_results: [source] };
const trace: SessionEvent = { type: "memory_trace", id: "proof", turn_id: item.turn_id,
  assistant_id: answer.id, references: [reference], at };
const session = { id: item.session_id, cwd: workspace, events: [start, call, receipt, answer, trace] };
const view = (row = item, deleted = false) => render(<MemoryActivity token={token} workspace={workspace}
  current={current} rows={[row]} disabled={false} stamp={stamp} deleted={deleted} />);
const expand = () => fireEvent.click(screen.getByText("经项目成果 · 1 份"));
const read = () => fireEvent.click(screen.getByRole("button", { name: /查看当时的成果/ }));

it("reads only the selected historical snapshot in the recipient's session, even after the same file was republished", async () => {
  const newer = { ...result, result_id: "metrics." + "cd".repeat(32), turn_id: "new-publication", saved_at: current.updated_at };
  const events = [...session.events, { type: "turn_end", id: "end", turn_id: start.id, at },
    { ...start, id: "later" }, { ...call, id: "another", arguments: { action: "read", result_id: newer.result_id } },
    { ...receipt, id: "later-read", content: JSON.stringify({ ...publication, result: newer, saved_at: newer.saved_at,
      text: "新版数据", files: [{ ...publication.files[0], text: "新版文件" }] }) }];
  vi.mocked(rpc).mockResolvedValueOnce(directory).mockResolvedValueOnce({ session: { ...session, events } });
  view();
  expand();
  expect(rpc).not.toHaveBeenCalled();
  expect(screen.queryByText(publication.text)).toBeNull();
  read();
  await screen.findByText("已读取项目成果");
  expect(vi.mocked(rpc).mock.calls.map(([key, method, params]) => [key, method, params])).toEqual([
    [token, "projects/history", { path: workspace, all: true }],
    [token, "sessions/get", { id: item.session_id }],
  ]);
  fireEvent.click(screen.getByText("成果原文"));
  fireEvent.click(screen.getByText("文件 · 统计口径.md", { selector: "summary" }));
  expect(screen.getByText(publication.text)).toBeTruthy();
  expect(screen.getByText(publication.files[0].text)).toBeTruthy();
  expect(screen.getByRole("link", { name: publication.references[0].url }).getAttribute("href")).toBe(publication.references[0].url);
  expect(screen.queryByText(/新版数据|新版文件/)).toBeNull();
  vi.mocked(rpc).mockResolvedValueOnce({ session_id: item.session_id, turn_id: item.turn_id, result_id: source.result_id,
    before: publication, status: "same", current: null, reread: null });
  fireEvent.click(screen.getByText("与当前稿对比"));
  await screen.findByText("当时读取的就是当前交付。");
  expect(vi.mocked(rpc).mock.calls.at(-1)?.slice(0, 3)).toEqual([token, "teams/compareResult",
    { session_id: item.session_id, turn_id: item.turn_id, result_id: source.result_id }]);
  fireEvent.click(screen.getByRole("button", { name: /收起当时的成果/ }));
  expect(screen.queryByText(publication.text)).toBeNull();
  expect(screen.queryByText("原始 JSON")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it.each([
  ["an archived recipient", { ...item, archived: true }, false],
  ["an active turn without a reply", { ...item, active: true, assistant_id: undefined }, false],
  ["a retained result without its answer", { ...item, assistant_id: undefined }, false],
  ["a deleted memory", item, true],
] satisfies [string, ImpactRow, boolean][])("keeps the preview unavailable for %s", (_, row, deleted) => {
  view(row, deleted);
  const summary = screen.queryByText("经项目成果 · 1 份");
  if (summary) fireEvent.click(summary);
  expect(screen.queryByRole<HTMLButtonElement>("button", { name: /查看当时的成果/ })?.disabled ?? true).toBe(true);
  expect(rpc).not.toHaveBeenCalled();
});

function withheld() {
  expect(screen.queryByText("已读取项目成果")).toBeNull();
  expect(screen.queryByText("原始 JSON")).toBeNull();
  expect(document.body.textContent).not.toMatch(/首版签约转化率|分母为当月签约客户|example\.org\/original|"action":/);
}

it.each([
  { conversations: [] }, { conversations: [{ ...directory.conversations[0], archived: true }] },
  { conversations: [{ ...directory.conversations[0], kind: "chat" }] },
])("checks project ownership and archive status before requesting a transcript %#", async response => {
  vi.mocked(rpc).mockResolvedValueOnce(response);
  view();
  expand();
  read();
  await screen.findByRole("alert");
  expect(vi.mocked(rpc).mock.calls.map(entry => entry[1])).toEqual(["projects/history"]);
  withheld();
});

const withEvents = (...events: SessionEvent[]) => ({ events });
const withBody = (content: string) => withEvents(start, call, { ...receipt, content }, answer, trace);
const withSource = (change: Partial<ResultSource>) =>
  withEvents(start, call, receipt, answer, { ...trace, references: [{ ...reference, via_results: [{ ...source, ...change }] }] });

it.each([
  ["a different recipient", { id: source.session_id }],
  ["a different project", { cwd: "/elsewhere" }],
  ["an archived transcript", { archived: true }],
  ["a compacted summary", withBody(JSON.stringify({ action: "read", saved_at: source.saved_at }))],
  ["a truncated body", withBody(receipt.content!.slice(0, -1))],
  ["missing files", withBody(JSON.stringify({ ...publication, files: [] }))],
  ["a forged source turn", withBody(JSON.stringify({ ...publication, result: { ...result, turn_id: "later" } }))],
  ["a failed result", withEvents(start, call, { ...receipt, ok: false }, answer, trace)],
  ["a mismatched call ID", withEvents(start, call, { ...receipt, call_id: "other" }, answer, trace)],
  ["a search presented as a read", withEvents(start, { ...call, arguments: { action: "search", query: "月报" } }, receipt, answer, trace)],
  ["a search response", withBody(JSON.stringify({ ...publication, action: "search", results: [result] }))],
  ["another requested result", withEvents(start, { ...call, arguments: { action: "read", result_id: "other" } }, receipt, answer, trace)],
  ["a previous turn", withEvents({ ...start, id: "old-turn" }, call, receipt, start, answer, trace)],
  ["a later read", withEvents(start, answer, trace, call, receipt)],
  ["a missing trace", withEvents(start, call, receipt, answer)],
  ["a detached trace", withEvents(start, call, receipt, answer, { ...answer, id: "later-answer" }, trace)],
  ["a different memory", withEvents(start, call, receipt, answer, { ...trace, references: [{ ...reference, id: "other" }] })],
  ["a different memory revision", withEvents(start, call, receipt, answer,
    { ...trace, references: [{ ...reference, updated_at: "2026-12-20T12:00:00.000000002Z" }] })],
  ["a different traced result", withSource({ result_id: "another" })],
  ["a different originating team", withSource({ team_id: "another" })],
  ["a different originating session", withSource({ session_id: "another" })],
] satisfies [string, object][])("withholds the publication and raw response for %s", async (_, change) => {
  vi.mocked(rpc).mockResolvedValueOnce(directory).mockResolvedValueOnce({ session: { ...session, ...change } });
  view();
  expand();
  read();
  await screen.findByRole("alert");
  withheld();
});
