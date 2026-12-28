import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { RevisionDesk } from "./RevisionDesk";
import { marker, dispatchRevision, type RevisionPreview } from "./revisionPlan";
import { openRevision, revisionKey, saveRevision } from "./revisionScratch";
import type { ResultThread } from "./resultThreadModel";
import { verifyRevision } from "./revisionVerify";

vi.mock("./api", async original => ({ ...await original<typeof import("./api")>(), rpc: vi.fn() }));
vi.mock("./revisionVerify", async original => ({ ...await original<typeof import("./revisionVerify")>(), verifyRevision: vi.fn() }));
const author = { team_id: "edit", team_name: "编辑部", agent_id: "writer", agent_name: "作者", session_id: "as" };
const reader = { ...author, team_id: "review", team_name: "复核", agent_name: "审阅人", session_id: "rs" };
const at = "2026-12-27T12:00:00Z";
const result_id = "edit.source", published_turn = "turn";
const workspace = "/arch", token = "local";
const base = { at, scientific_workflow: false };
const row: ResultThread = { id: "pair", side: "publisher",
  binding: { publisher: author, reader, result_id, published_turn, reader_turn: "read" }, messages: [
    { ...base, from: "reader", id: "q", turn_id: "read", kind: "question", text: "来自其他会话的原话" },
    { ...base, from: "publisher", id: "a", turn_id: "answer", kind: "reply", text: "保留年初口径", reply_to: "q" },
    { ...base, from: "reader", id: "accept", turn_id: "agreed", kind: "accept", text: "同意", reply_to: "a" },
  ] };
const input = { workspace, id: "edit", agent_id: "writer", session_id: "as", result_id, published_turn,
  items: [{ message_id: "accept", note: "" }], instruction: "" };
const current = { current_id: "edit.newer", current_turn: "live" };
const plan = { result_id, published_turn, session_id: "as", ...current, instruction: "",
  items: [{ ...input.items[0], tunnel_id: row.id, question_id: "q", reply_id: "a", reader_turn: "read" }] };
const preview_id = "a".repeat(64);
const message = marker + "\n" + JSON.stringify(plan) + "\n确认修改";
const response = { ...input, ...current, previous: true, profile_id: "kei", run_id: "run",
  model: { state: "ready", model: "local-model", protocol: "responses" }, preview_id, plan, message };
const preview: RevisionPreview = { input, currentId: current.current_id, currentTurn: current.current_turn, previous: true,
  id: preview_id, message, profile: "kei" };
const receipt = { accepted: true, request_id: "req", preview_id, team: { id: "edit",
  agents: [{ id: "writer", session_id: "as", profile_id: "kei" }],
  messages: [{ id: "req", agent_id: "writer", source: "user", text: message, queued: false, cascade: false }],
  events: [{ kind: "edition_revision", message: "req", agent_id: "writer" }] } };
const props = { workspace, token, threads: [row], onOpen: vi.fn(), onSubmitting: vi.fn(), disabled: false };
const mock = vi.mocked(rpc);
beforeEach(() => {
  vi.mocked(verifyRevision).mockResolvedValue({ run: "run", previous: true,
    publisher: { ...author, result_id: current.current_id, turn_id: current.current_turn, saved_at: at, files: [] } });
});
afterEach(() => { cleanup(); vi.resetAllMocks(); sessionStorage.clear(); });
function show() {
  const node = render(<RevisionDesk {...props} />);
  fireEvent.click(screen.getByRole("button", { name: /整理修订清单/ }));
  return node;
}
const prepare = () => fireEvent.click(screen.getByText("预览修订清单"));

it("saves only selection keys and hand-written notes, never automatically adding new sources on reopen", () => {
  const key = revisionKey(workspace, row);
  const other = { ...row, id: "other" };
  const choice = { items: [{ thread: row, note: "备注" }], instruction: "整稿" };
  expect(saveRevision(key, choice)).toBe(true);
  const text = sessionStorage.getItem(key)!;
  expect(text).toContain("备注");
  for (const raw of row.messages) expect(text).not.toContain(raw.text);
  expect(openRevision(key, [other, row]).choice).toEqual(choice);
  expect(openRevision(key, [other]).choice.items).toEqual([]);
  expect(openRevision(revisionKey("/other", row), [row]).choice.instruction).toBe("");
  const changed = { ...row, binding: { ...row.binding, published_turn: "new" } };
  expect(revisionKey(workspace, changed)).not.toBe(key);
  const replaced = { ...row, binding: { ...row.binding, reader: { ...reader, session_id: "new" } } };
  expect(openRevision(key, [replaced]).choice.items).toEqual([]);
  expect(openRevision(key, [replaced]).status).toMatch(/来源已变化/);
});

it("reopens with the human notes but never keeps the old send permission or performs a lookup on edit", () => {
  const node = show();
  fireEvent.change(screen.getByLabelText(/^补充要求/), { target: { value: "留脚注" } });
  fireEvent.change(screen.getByLabelText(/^整稿要求/), { target: { value: "保持风格" } });
  node.unmount();
  show();
  expect(screen.getByDisplayValue("留脚注")).toBeTruthy();
  expect(screen.getByDisplayValue("保持风格")).toBeTruthy();
  expect(screen.queryByText("发送给原作者")).toBeNull();
  expect(mock).not.toHaveBeenCalled();
  expect(verifyRevision).not.toHaveBeenCalled();
});

it("shows earlier edition feedback and offers a way to check a missing KEI binding", async () => {
  mock.mockResolvedValueOnce({ ...response, model: { state: "missing_key" } });
  show(); prepare();
  await screen.findByText(/意见来自旧稿/);
  expect(screen.getByRole("alert").textContent).toContain("缺少 Key");
  expect(screen.queryByText("发送给原作者")).toBeNull();
  fireEvent.click(screen.getByText("前往作者会话"));
  expect(props.onOpen).toHaveBeenCalledWith(row);
  expect(mock).toHaveBeenCalledTimes(1);
});

it("rejects a substituted acceptance in the actual message even when the displayed metadata matches", async () => {
  mock.mockResolvedValueOnce({ ...response, message: message.replace('"accept"', '"someone-else"') });
  show(); prepare();
  expect((await screen.findByRole("alert")).textContent).toMatch(/预览与选定/);
  expect(screen.queryByText("发送给原作者")).toBeNull();
});

it("ignores double clicks, releases the lock after an ambiguous send and never resends automatically", async () => {
  let reply!: (data: unknown) => void;
  mock.mockResolvedValueOnce(response).mockImplementationOnce(() => new Promise(resolve => { reply = resolve; }));
  show(); prepare();
  const send = await screen.findByText("发送给原作者");
  fireEvent.click(send);
  fireEvent.click(send);
  await act(async () => reply({ ...receipt, preview_id: "wrong" }));
  expect((await screen.findByRole("alert")).textContent).toMatch(/派工回执/);
  expect(screen.queryByText("发送给原作者")).toBeNull();
  expect(props.onSubmitting.mock.calls).toEqual([[true], [false]]);
  expect(mock.mock.calls.map(c => c[1])).toEqual(["teams/previewRevision", "teams/reviseEdition"]);
});

it("accepts a unique matching server receipt and rejects forged, queued, admin or duplicate deliveries", async () => {
  const team = receipt.team;
  const instruction = team.messages[0];
  const send = () => dispatchRevision(token, preview, new AbortController().signal);
  for (const variant of [
    { id: "another" }, { agents: [...team.agents, ...team.agents] }, { events: [] }, { admin: { session_id: "as" } },
    { messages: [instruction, instruction] }, { messages: [{ ...instruction, source: "admin" }] },
    { messages: [{ ...instruction, queued: true }] }, { messages: [{ ...instruction, text: "other" }] },
    { messages: [{ ...instruction, cascade: true }] }, { events: [...team.events, ...team.events] },
  ]) {
    mock.mockResolvedValueOnce({ ...receipt, team: { ...team, ...variant } });
    await expect(send()).rejects.toThrow(/派工回执/);
  }
  mock.mockResolvedValueOnce(receipt);
  expect(await send()).toBe("req");
});
