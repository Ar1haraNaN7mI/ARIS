import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { compareDispatch } from "./revisionComparison";
import type { Dispatch } from "./revisionHistoryModel";
import { mismatch, revisionTurns } from "./revisionLookup";
import type { ResultThread } from "./resultThreadModel";

vi.mock("./api", () => ({ rpc: vi.fn() }));
const mock = vi.mocked(rpc);
afterEach(() => vi.resetAllMocks());

const token = "local", workspace = "C:/reports", delivered_turn = "publish3";
const publisher = { team_id: "sales", agent_id: "lead", team_name: "销售", agent_name: "主笔", session_id: "writer" };
const scope = { workspace, team_id: "sales", agent_id: "lead", session_id: "writer", request_id: "dispatch" };
const at = "2026-12-11T09:00:00Z";
function accepted(id: string): ResultThread {
  const reader = { ...publisher, team_name: "运营", team_id: "ops", session_id: "reader-" + id, agent_id: id };
  const messages = (["question", "reply", "followup", "reply", "accept"] as const).map((kind, n) => ({
    kind, id: id + n, turn_id: id + "-turn" + n, reply_to: n ? id + (n - 1) : null,
    at: "2026-12-10T10:00:00Z", text: "意见 " + id + n, scientific_workflow: false,
    from: kind === "reply" ? "publisher" as const : "reader" as const,
  }));
  return { id, messages, side: "publisher", binding: { reader, publisher, reader_turn: id + "-turn0",
    result_id: "sales.v1", published_turn: "publish1" } };
}
const items = ["c", "b", "d", "a", "e"].map(id => ({ thread: accepted(id), note: "核对 " + id }));
const heading = "## 修订说明 · fedcba012345";
const basePlan = {
  result_id: "sales.v1", published_turn: "publish1", session_id: publisher.session_id,
  current_id: "sales.v2", current_turn: "publish2", instruction: "沿用月报格式",
  items: items.map(({ thread: { id }, note }) => ({ tunnel_id: id, reader_turn: id + "-turn0",
    question_id: id + 2, reply_id: id + 3, message_id: id + 4, note })),
};
const plan = { ...basePlan, review_heading: heading };
const instruction = (value: unknown) => "【按采纳意见修订】\n" + JSON.stringify(value) + "\n请交付修订稿。";
const request: Dispatch = { id: scope.request_id, at, sentAt: at, items, instruction: plan.instruction,
  currentId: plan.current_id, currentTurn: plan.current_turn, message: instruction(plan) };
const file = "输出/明细.md", removed = "备注.txt";
const oldNotes = "## 修订说明 · 000abc123456\r\n1. 待确认 · 审批时限为 2 天";
const oldBody = "# 月报\r\n审批时限为 3 天。\r\n按自然月汇总。";
const newBody = "# 月报\r\n审批时限为 2 天。\r\n按自然月汇总。";
const entries = [
  { number: 1, state: "located", side: "after", line: 2, status: "已修改", quote: "审批时限为 2 天",
    statement: "已修改 · 正文 · 「审批时限为 2 天」 · 按新规" },
  { number: 2, state: "located", side: "after", line: 2, status: "已修改", path: file, quote: "退款 10 单",
    statement: "已修改 · `" + file + "` · 「退款 10 单」 · 核对流水" },
  { number: 3, state: "located", side: "before", line: 1, status: "已删除", path: removed, quote: "内部批注",
    statement: "已删除 · 备注.txt · 「内部批注」 · 移除草稿备注" },
  { number: 4, state: "retained", side: "after", line: 3, status: "已符合", quote: "按自然月汇总",
    statement: "已符合 · 正文 · 「按自然月汇总」 · 保留统计口径" },
  { number: 5, state: "pending", statement: "待确认 · 补充复核人" },
];
const notes = [heading, ...entries.map(e => e.number + ". " + e.statement)].join("\r\n");
const before = {
  action: "read", text: oldBody + "\r\n\r\n" + oldNotes, references: [],
  result: { ...publisher, result_id: request.currentId, turn_id: request.currentTurn,
    saved_at: "2026-12-10T11:00:00Z", files: [file, removed] },
  files: [{ path: file, text: "## 结算\r\n退款 7 单。\r\n", sha256: "old" },
    { path: removed, text: "内部批注", sha256: "private" }],
};
const after = {
  action: "read", text: newBody + "\r\n\r\n" + notes, references: [],
  result: { ...publisher, result_id: "sales.v3", turn_id: delivered_turn,
    saved_at: "2026-12-11T11:00:00Z", files: [file] },
  files: [{ path: file, text: "## 结算\r\n退款 10 单。\r\n", sha256: "new" }],
};
const review = { before_header: 5, after_header: 5, entries };
const pair = { ...scope, plan, delivered_turn, before, after, review };
const turns = (signal = new AbortController().signal) => revisionTurns(token, workspace, request, signal);
function compare(value: unknown, dispatch = request, signal = new AbortController().signal) {
  mock.mockResolvedValueOnce(value);
  return compareDispatch(token, workspace, dispatch, delivered_turn, signal);
}
function withEntry(i: number, patch: Record<string, unknown>) {
  return { ...pair, review: { ...review, entries: entries.map((row, index) => index === i ? { ...row, ...patch } : row) } };
}

it("reads only the chosen dispatch and preserves the order of multiple native turns", async () => {
  const signal = new AbortController().signal;
  for (const ids of [[], ["second", "first", delivered_turn]]) {
    mock.mockResolvedValueOnce({ ...scope, turns: ids });
    expect(await turns(signal)).toEqual(ids);
  }
  expect(mock.mock.calls).toEqual(Array(2).fill([token, "teams/revisionTurns", scope, signal]));
  for (const bad of [null, "one", [" "], [7], [request.currentTurn], ["one", "one"]]) {
    mock.mockResolvedValueOnce({ ...scope, turns: bad });
    await expect(turns()).rejects.toThrow(mismatch);
  }
});

it.each(Object.keys(scope))("rejects a different %s on both the turns and comparison responses", async key => {
  mock.mockResolvedValueOnce({ ...scope, [key]: "foreign", turns: [delivered_turn] });
  await expect(turns()).rejects.toThrow(mismatch);
  await expect(compare({ ...pair, [key]: "foreign" })).rejects.toThrow(mismatch);
});

it("compares the assigned baseline to the selected delivery, indexing Chinese CRLF text, file edits and removal", async () => {
  const signal = new AbortController().signal;
  const result = await compare(pair, request, signal);
  expect(mock.mock.calls).toEqual([[token, "teams/revisionChanges", { ...scope, delivered_turn }, signal]]);
  expect(result.before.result.turn_id).toBe("publish2");
  expect(result.after.result.turn_id).toBe("publish3");
  expect(result.before.text).toBe(before.text);
  expect(result.after.text).toBe(after.text);
  expect(result.beforeNotes).toBe(oldNotes);
  expect(result.afterNotes).toBe(notes);
  expect(result.fragments).toHaveLength(3);
  expect(result.entries.map(e => e.state)).toEqual(["located", "located", "located", "retained", "pending"]);
  for (const [i, path] of [null, file, removed].entries()) {
    const row = result.entries[i], source = result.fragments.find(f => f.id === row.focus!.id)!;
    expect(row.path).toBe(path);
    expect(source.path).toBe(path);
    expect(row.focus).toMatchObject({ side: entries[i].side, line: entries[i].line, quote: entries[i].quote });
    expect(source[row.focus!.side]!.text).toContain(row.focus!.quote);
  }
  expect(result.fragments[0].after?.heading).toBe("月报");
  expect(result.fragments[1].after?.heading).toBe("结算");
  expect(result.fragments[2].after).toBeUndefined();
  expect(result.entries.slice(3).every(e => !e.focus)).toBe(true);
});

it("supports old plans without review_heading but never promotes a matching-looking appendix to proof", async () => {
  const legacy = { ...request, message: instruction(basePlan) };
  const unknown = entries.map(({ number }) => ({ number, state: "unknown" }));
  const result = await compare({ ...pair, plan: basePlan, review: { ...review, after_header: null, entries: unknown } }, legacy);
  expect(result.entries.every(row => row.state === "unknown" && !row.focus)).toBe(true);
  expect(result.after.text).toBe(after.text);
  expect(result.afterNotes).toBeUndefined();
  await expect(compare({ ...pair, plan: basePlan }, legacy)).rejects.toThrow(mismatch);
  await expect(compare(pair, legacy)).rejects.toThrow(mismatch);
});

it("rejects inconsistent baseline, delivery, publisher, truncated files and wrong note boundaries", async () => {
  for (const turn of [request.currentTurn, " "])
    await expect(compareDispatch(token, workspace, request, turn, new AbortController().signal)).rejects.toThrow(mismatch);
  expect(mock).not.toHaveBeenCalled();
  for (const patch of [
    { delivered_turn: "other" }, { before: { ...before, result: { ...before.result, turn_id: "publish1" } } },
    { before: { ...before, result: { ...before.result, result_id: "sales.v1" } } },
    { after: { ...after, result: { ...after.result, turn_id: "other" } } },
    { after: { ...after, result: { ...after.result, result_id: request.currentId } } },
    { after: { ...after, files: [{ ...after.files[0], truncated: true }] } },
    { review: { ...review, after_header: 4 } }, { review: { ...review, before_header: 0 } },
    { after: { ...after, text: after.text.replace(heading, "## 修订说明 · 111111111111") } },
    { review: { ...review, entries: entries.slice(1) } },
    ...["before", "after"].flatMap((side, index) => ["team_id", "agent_id", "session_id"].map(field => {
      const doc = index ? after : before;
      return { [side]: { ...doc, result: { ...doc.result, [field]: "replaced" } } };
    })),
  ]) await expect(compare({ ...pair, ...patch })).rejects.toThrow(mismatch);
});

it("checks dispatch order, each source in its last exchange and the user's exact requests", async () => {
  for (const key of ["result_id", "published_turn", "session_id", "current_id", "current_turn", "instruction", "review_heading"])
    await expect(compare({ ...pair, plan: { ...plan, [key]: "other" } })).rejects.toThrow(mismatch);
  for (const key of ["tunnel_id", "reader_turn", "question_id", "reply_id", "message_id", "note"]) {
    const selected = [{ ...plan.items[0], [key]: "other" }, ...plan.items.slice(1)];
    await expect(compare({ ...pair, plan: { ...plan, items: selected } })).rejects.toThrow(mismatch);
  }
  await expect(compare({ ...pair, plan: { ...plan, items: plan.items.slice().reverse() } })).rejects.toThrow(mismatch);
  await expect(compare({ ...pair, review: { ...review, entries: entries.slice().reverse() } })).rejects.toThrow(mismatch);
  await expect(compare(withEntry(0, { statement: entries[1].statement }))).rejects.toThrow(mismatch);
});

it("never locates a claim found only in the author's explanation, already in the old body, or at multiple positions", async () => {
  for (const text of [oldBody, newBody.replace("2 天。", "2 天。审批时限为 2 天。")]) {
    await expect(compare({ ...pair, after: { ...after, text: text + "\r\n\r\n" + notes } })).rejects.toThrow(mismatch);
  }
  await expect(compare({ ...pair, before: { ...before, text: before.text.replace("3 天", "2 天") } })).rejects.toThrow(mismatch);
  for (const line of [0, 1, 1.5, 3, 9999, "2"]) await expect(compare(withEntry(0, { line }))).rejects.toThrow(mismatch);
  const modified = { ...pair, after: { ...after, text: after.text.replace(newBody, oldBody) } };
  const actual = await compare({ ...modified, review: { ...review, entries: [
    { number: 1, statement: entries[0].statement, state: "missing" }, ...entries.slice(1),
  ] } });
  expect(actual.entries[0].focus).toBeUndefined();
  expect(actual.fragments.some(f => f.path === null)).toBe(false);
});

it("does not borrow a quote from the stated reason, another file, or a different action", async () => {
  for (const statement of [
    "已修改 · 正文 · 「另一句」 · 详见「审批时限为 2 天」",
    "已修改 · 输出/明细.md · 「审批时限为 2 天」 · 按新规",
    "已删除 · 正文 · 「审批时限为 2 天」 · 按新规",
  ]) {
    const altered = withEntry(0, { statement });
    const text = after.text.replace(entries[0].statement, statement);
    await expect(compare({ ...altered, after: { ...after, text } })).rejects.toThrow(mismatch);
  }
  await expect(compare(withEntry(3, { side: "before", status: "已删除" }))).rejects.toThrow(mismatch);
});

it("drops late responses and avoids issuing calls after cancellation", async () => {
  const closed = new AbortController();
  closed.abort();
  await expect(turns(closed.signal)).rejects.toMatchObject({ name: "AbortError" });
  await expect(compareDispatch(token, workspace, request, delivered_turn, closed.signal)).rejects.toMatchObject({ name: "AbortError" });
  expect(mock).not.toHaveBeenCalled();
  for (const read of [turns, (signal: AbortSignal) => compare(pair, request, signal)]) {
    const controller = new AbortController();
    if (read === turns) mock.mockResolvedValueOnce({ ...scope, turns: [delivered_turn] });
    const result = read(controller.signal);
    controller.abort();
    await expect(result).rejects.toMatchObject({ name: "AbortError" });
  }
});
