import { expect, it } from "vitest";
import { checkedEdition, checkedList, editionAuthor, editionFor, editionGroups, threadLocator } from "./editionModel";
import { inboxTarget, resolvedThread, type InboxItem } from "./resultInboxModel";

const workspace = "C:/papers";
const at = "2026-12-10T14:05:30Z";
const reader = { team_id: "a", agent_id: "lead", session_id: "one", team_name: "编辑部", agent_name: "主笔" };
const publisher = { ...reader, team_id: "b", session_id: "two" };
const binding = { reader, publisher, result_id: "b." + "a".repeat(64), published_turn: "posted", reader_turn: "read" };
const question = { id: "message", kind: "question", from: "reader", turn_id: "read", at,
  text: "这版的来源在哪？", scientific_workflow: false };
const row = { id: "thread", binding, messages: [question] };
const item: InboxItem = { ...binding, tunnel_id: row.id, message_id: question.id, at, kind: "question" };
const query = editionFor(workspace, item);
const scope = editionAuthor(query);
const counts = { teams: 1, threads: 1, messages: 1, pending_replies: 1, pending_confirmations: 0, accepted: 0, closed: 0 };
const edition = { result_id: binding.result_id, published_turn: binding.published_turn, last_at: at, counts };
const data = { ...scope, incomplete: false, ...edition, threads: [row] };

it("keeps priority order and separates owners, publication turns and renamed drafts even with matching suffixes", () => {
  const peer = { ...item, reader: { ...reader, session_id: "read2" }, message_id: "next" };
  const renamed = { ...item, result_id: "b.1" + "a".repeat(63) };
  const replaced = { ...item, publisher: { ...publisher, session_id: "three" } };
  const turn = { ...item, published_turn: "posted-again" };
  expect(editionGroups([renamed, item, turn, replaced, peer])).toEqual([[renamed], [item, peer], [turn], [replaced]]);
});

it("accepts incomplete verified data, strips the transcript from navigation and preserves attribution", () => {
  const report = checkedEdition({ ...data, incomplete: true }, query);
  expect(report.incomplete).toBe(true);
  const link = threadLocator(report.threads[0]);
  expect(link).toEqual(item);
  expect(inboxTarget(link)).toEqual(publisher);
  expect(inboxTarget({ ...link, kind: "reply" })).toEqual(reader);
  for (const kind of ["accept", "close"] as const) {
    expect(resolvedThread({ ...link, kind })).toBe(true);
    expect(inboxTarget({ ...link, kind })).toEqual(publisher);
  }
  expect(scope).toEqual({ mode: "list", workspace, team_id: "b", agent_id: "lead", session_id: "two" });
});

it("rejects the wrong project, author, turn, invalid message chain or a changed head even with matching totals", () => {
  for (const change of [
    { workspace: "D:/papers" }, { session_id: "new" }, { published_turn: "new" },
    { last_at: "2026-01-01T00:00:00Z" }, { counts: { ...counts, messages: 5 } },
    { threads: [{ ...row, binding: { ...binding, published_turn: "another" } }] },
    { threads: [{ ...row, messages: [{ ...question, from: "publisher" }] }] },
    { threads: [{ ...row, messages: [{ ...question, id: "replaced" }] }] },
    { threads: [{ ...row, binding: { ...binding, reader: { ...reader, session_id: "changed" } } }] },
  ]) expect(() => checkedEdition({ ...data, ...change }, query)).toThrow();
});

it("allows a new question after closing and rejects duplicate or conflicting reader identities", () => {
  const old = { ...question, id: "old", turn_id: "old-read" };
  const closed = { ...old, id: "done", reply_to: old.id, kind: "close", text: "" };
  const prior = { id: "prior", binding: { ...binding, reader_turn: old.turn_id }, messages: [old, closed] };
  const both = { ...data, counts: { ...counts, threads: 2, messages: 3, closed: 1 }, threads: [row, prior] };
  expect(checkedEdition(both, query).threads).toHaveLength(2);
  for (const variant of [
    { id: row.id }, { messages: [old, { ...closed, id: question.id }] },
    { binding: { ...prior.binding, reader: { ...reader, agent_id: "aliased" } } },
  ]) expect(() => checkedEdition({ ...both, threads: [row, { ...prior, ...variant }] }, query)).toThrow();
  expect(() => checkedEdition({ ...both, counts: { ...counts, threads: 2, messages: 2, pending_replies: 2 },
    threads: [row, { ...prior, messages: [old] }] }, query)).toThrow();
});

it("keeps distinct renamed editions in the catalog without leaking bodies or accepting inconsistent counts", () => {
  const list = { ...scope, incomplete: false, editions: [{ ...edition, text: "untrusted" }] };
  const next = { ...edition, result_id: "b." + "c".repeat(64) };
  expect(checkedList({ ...list, editions: [...list.editions, next] }, scope).editions).toEqual([edition, next]);
  for (const change of [
    { workspace: "other" }, { editions: [edition, { ...edition, published_turn: "different" }] },
    { editions: [{ ...edition, counts: { ...counts, accepted: 1 } }] }, { editions: [{ ...edition, result_id: "a.1" }] },
  ]) expect(() => checkedList({ ...list, ...change }, scope)).toThrow();
});
