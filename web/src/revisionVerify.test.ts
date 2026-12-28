import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { verifyRevision } from "./revisionVerify";
import type { ResultThread } from "./resultThreadModel";

vi.mock("./api", () => ({ rpc: vi.fn() }));
const mock = vi.mocked(rpc);
afterEach(() => vi.resetAllMocks());
const token = "local", workspace = "/report", at = "2026-12-26T01:00:00Z";
const author = { team_id: "edit", team_name: "编辑组", agent_id: "lead", agent_name: "主笔", session_id: "writer" };
const original = { ...author, result_id: "edit.v1", turn_id: "publish", saved_at: at, files: ["月报.md"] };
const before = { result: original, action: "read", text: "汇总表", references: [],
  files: [{ path: "月报.md", text: "旧稿", sha256: "digest" }] };

function accepted(id: string): ResultThread {
  const reader = { ...author, session_id: "reader-" + id, team_id: "team-" + id };
  const base = { at, scientific_workflow: false };
  return { id, binding: { reader, publisher: author, result_id: original.result_id, published_turn: original.turn_id,
    reader_turn: "read-" + id }, side: "publisher", messages: [
    { ...base, id: "q-" + id, from: "reader", kind: "question", turn_id: "read-" + id, text: "含续签吗？" },
    { ...base, id: "a-" + id, from: "publisher", kind: "reply", turn_id: "explain", text: "含续签", reply_to: "q-" + id },
    { ...base, id: "ok-" + id, from: "reader", kind: "accept", turn_id: "adopt", text: "已采纳", reply_to: "a-" + id },
  ] };
}

const selected = [accepted("one"), accepted("two")];
const scope = { workspace, ...author, result_id: original.result_id, published_turn: original.turn_id };
const edition = { ...scope, last_at: at, incomplete: false, threads: selected,
  counts: { teams: 2, threads: 2, pending_replies: 0, pending_confirmations: 0, accepted: 2, closed: 0, messages: 6 } };
const anchor = { session_id: "reader-one", turn_id: "read-one", result_id: original.result_id };
const other = { ...anchor, session_id: "reader-two", turn_id: "read-two" };
const comparison = { ...anchor, before, current: null, status: "same", native_read: true, reread: null };
const link = { ...anchor, workspace, publisher: original, run_id: "run", current: true, reread: false };
const verify = (rows = selected, controller = new AbortController()) => verifyRevision(token, workspace, rows, controller.signal);
const commands = () => mock.mock.calls.map(call => [call[1], call[2]]);

it("rechecks the whole selection once and locates its author from one read without transferring the transcript", async () => {
  mock.mockResolvedValueOnce({ ...edition, incomplete: true, threads: [...selected].reverse() })
    .mockResolvedValueOnce(comparison).mockResolvedValueOnce(link);
  expect(await verify()).toEqual({ publisher: original, run: link.run_id, previous: false });
  expect(commands()).toEqual([
    ["teams/resultEditions", { workspace, team_id: "edit", agent_id: "lead", session_id: "writer",
      mode: "view", result_id: "edit.v1", published_turn: "publish", tunnel_id: "one", message_id: "ok-one" }],
    ["teams/compareResult", anchor], ["teams/resultLink", { ...anchor, workspace, current_id: original.result_id }],
  ]);
});

it("allows a later publication from this exact author even after the reader re-read it", async () => {
  const publisher = { ...original, result_id: "edit.v2", turn_id: "second", saved_at: "2026-12-26T10:00:00Z" };
  const current = { ...before, result: publisher, text: "改版" };
  mock.mockResolvedValueOnce(edition).mockResolvedValueOnce({ ...comparison, current, status: "changed" })
    .mockResolvedValueOnce({ ...link, publisher, current: false, reread: true, run_id: "new" });
  expect(await verify()).toEqual({ publisher, run: "new", previous: true });
  expect(commands().at(-1)).toEqual(["teams/resultLink", { ...anchor, workspace, current_id: publisher.result_id }]);
});

it("keeps a rename in the same turn after verifying the complete publication", async () => {
  const publisher = { ...original, team_name: "月报组", result_id: "edit.renamed" };
  const renamed = selected.map(t => ({ ...t, binding: { ...t.binding, publisher } }));
  mock.mockResolvedValueOnce({ ...edition, threads: renamed })
    .mockResolvedValueOnce({ ...comparison, status: "changed", current: { ...before, result: publisher } })
    .mockResolvedValueOnce({ ...link, publisher });
  expect(await verify()).toEqual({ publisher, run: "run", previous: false });
});

it.each(["compacted", "imported"])("uses the next selected reader after a %s read", async kind => {
  mock.mockResolvedValueOnce(edition);
  if (kind === "compacted") mock.mockRejectedValueOnce(new Error("这一轮没有对应的成功读取记录，请从原会话中选择已读取的项目成果"));
  else mock.mockResolvedValueOnce({ ...comparison, native_read: false });
  mock.mockResolvedValueOnce({ ...comparison, ...other }).mockResolvedValueOnce({ ...link, ...other });
  expect((await verify()).run).toBe("run");
  expect(commands().slice(2)).toEqual([["teams/compareResult", other],
    ["teams/resultLink", { ...other, workspace, current_id: original.result_id }]]);
});

it("never borrows an unselected reader or retries a different error", async () => {
  mock.mockResolvedValueOnce(edition).mockResolvedValueOnce({ ...comparison, native_read: false });
  await expect(verify([selected[0]])).rejects.toThrow("读取回执");
  expect(mock).toHaveBeenCalledTimes(2);
  mock.mockResolvedValueOnce(edition).mockRejectedValueOnce(new Error("读取记录存在冲突"));
  await expect(verify()).rejects.toThrow("存在冲突");
  expect(mock).toHaveBeenCalledTimes(4);
});

it("rejects duplicates, other editions, reader-side views and unresolved or closed entries before lookup", async () => {
  const [first, second] = selected;
  const closed = accepted("close");
  closed.messages[2].kind = "close";
  const cases: ResultThread[][] = [[], [first, first], [first, closed], [first, { ...second, side: "reader" }],
    [first, { ...second, messages: second.messages.slice(0, 2) }],
    [first, { ...second, binding: { ...second.binding, result_id: "edit.else" } }],
    [first, { ...second, binding: { ...second.binding, published_turn: "other" } }],
    [first, { ...second, binding: { ...second.binding, publisher: { ...author, session_id: "reused" } } }]];
  for (const rows of cases) await expect(verify(rows)).rejects.toThrow();
  expect(mock).not.toHaveBeenCalled();
});

it("requires every selected thread and each intermediate message to still match", async () => {
  const modified = accepted("two");
  modified.messages[1].text = "不含续签";
  for (const change of [{ workspace: "other" }, { threads: [selected[0], modified] },
    { threads: [selected[0], accepted("replacement")], incomplete: true }]) {
    mock.mockResolvedValueOnce({ ...edition, ...change });
    await expect(verify()).rejects.toThrow();
  }
  expect(commands().map(c => c[0])).toEqual(Array(3).fill("teams/resultEditions"));
});

const alias = { ...original, result_id: "edit.other" };
it.each([
  { session_id: "wrong" }, { turn_id: "wrong" }, { result_id: "other" },
  { status: "unavailable", reason: "missing_snapshot" }, { status: "unavailable" },
  { before: { ...before, truncated: true } }, { before: { ...before, result: { ...original, turn_id: "wrong" } } },
  { status: "changed", current: { ...before, result: { ...alias, session_id: "other" } } },
  { status: "changed", current: { ...before, result: alias, files: [{ ...before.files[0], text: "改动" }] } },
  { status: "changed", current: { ...before, result: alias, text: "替换" } },
])("fails on stale or unavailable historical context %# before linking", async change => {
  mock.mockResolvedValueOnce(edition).mockResolvedValueOnce({ ...comparison, ...change });
  await expect(verify()).rejects.toThrow();
  expect(mock).toHaveBeenCalledTimes(2);
});

it.each([{ workspace: "/moved" }, { current: false }, { publisher: alias }, { run_id: " " }])(
  "rechecks the live link before returning an author %#", async change => {
    mock.mockResolvedValueOnce(edition).mockResolvedValueOnce(comparison).mockResolvedValueOnce({ ...link, ...change });
    await expect(verify()).rejects.toThrow();
    expect(mock).toHaveBeenCalledTimes(3);
  });

it("stops between lookups when the draft closes", async () => {
  const controller = new AbortController();
  mock.mockResolvedValueOnce(edition).mockImplementationOnce(async () => {
    controller.abort();
    return comparison;
  });
  await expect(verify(selected, controller)).rejects.toMatchObject({ name: "AbortError" });
  expect(mock).toHaveBeenCalledTimes(2);
});
