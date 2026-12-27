import { expect, it } from "vitest";
import type { WriteFocus } from "../memoryWriteFocus";
import type { SessionEvent } from "../types";
import { peerReadsBeforeWrite } from "./memoryPeerReads";

const at = "2026-03-02T08:00:00.123456789Z";
const write: WriteFocus = { id: "note", turn: "t1", updatedAt: at };
const draft: WriteFocus = { ...write, proposal: { id: "plan", version: 3 } };
const start: SessionEvent = { at, type: "turn_start", id: write.turn };
const end: SessionEvent = { at, type: "turn_end", id: "end" };
const web = { source_id: "page", kind: "web", tool: "web_fetch", owner_id: "research", observed_at: at, url: "https://example.invalid/a" };
const report = { source_id: "report", kind: "delivery", owner_id: "reviewer", observed_at: at, files: ["cost.csv"] };
const page = { type: "aris.source", source: web, content: { text: "正文不带入记忆历史", url: web.url, status: 200 } };
const review = { type: "aris.cross_review", source_id: web.source_id, message_id: "question", tunnel_id: "thread",
  tunnel: { id: "thread", status: "open", messages: [{ id: "question", kind: "question" }] }, blocking: false, duplicate: false };

function pair(id: string, args: unknown, receipt: unknown, name = "agent_tunnel"): [SessionEvent, SessionEvent] {
  const base = { name, at, call_id: id };
  return [{ ...base, id, type: "tool_call", arguments: args },
    { ...base, id: id + "-done", type: "tool_result", ok: true, content: JSON.stringify(receipt) }];
}
const readArgs = { action: "read_source", source_id: web.source_id };
const askArgs = { action: "review_source", source_id: web.source_id, text: "是否含税？" };
const read = pair("r", readArgs, page);
const ask = pair("q", askArgs, review);
const save = pair("s", { id: write.id }, { id: write.id, saved: true, updated_at: at }, "project_memory_save");
const propose = pair("p", { id: write.id, proposal_id: "plan", version: 2 }, {
  status: "pending_user_review", id: write.id, proposal_id: "plan", version: 3, official_changed: false,
  updated_at: "2026-01-01T00:00:00Z",
}, "project_memory_propose");
const prior = (...events: SessionEvent[]) => peerReadsBeforeWrite([start, ...events, ...save, end], write);
const unreviewed = [{ source: web, reviewed: false }];
const reviewed = { source: web, reviewed: true, review: { tunnel: "thread", message: "question" } };

it("returns only metadata, deduplicates a later read and marks only a successfully requested review", () => {
  const file = pair("other", JSON.stringify({ action: "read_source", source_id: "report" }), {
    type: "aris.source", source: { ...report, text: "unexpected" },
    content: { text: "交付说明", artifacts: [{ path: "cost.csv", text: "敏感明细", sha256: "hash" }] },
  });
  const list = pair("list", { action: "sources" }, { type: "aris.sources", sources: [web, report] });
  const result = prior(...list, read[0], file[0], read[1], file[1], ...ask, ...pair("again", readArgs, page));
  expect(result).toEqual([reviewed, { source: report, reviewed: false }]);
  expect(JSON.stringify(result)).not.toMatch(/正文|unexpected|敏感明细|交付说明|是否含税/);
});

it("pins the precise saved timestamp or merged proposal version, with a unique write call and receipt", () => {
  const events = [start, ...read, ...save, ...ask, ...propose, end];
  expect(peerReadsBeforeWrite(events, write)).toEqual(unreviewed);
  expect(peerReadsBeforeWrite(events, draft)).toEqual([reviewed]);
  expect(peerReadsBeforeWrite(events, { ...write, updatedAt: "2026-03-02T08:00:00.123456788Z" })).toEqual([]);
  expect(peerReadsBeforeWrite(events, { ...draft, proposal: { id: "plan", version: 2 } })).toEqual([]);
  expect(peerReadsBeforeWrite(events, { ...draft, proposal: { id: "other", version: 3 } })).toEqual([]);
  for (const tail of [[save[1]], [save[0], ...save], [...save, ...save],
    [{ ...save[0], name: "project_memory_search" }, save[1]],
    [{ ...save[0], turn_id: "other" }, save[1]], [save[0], { ...save[1], call_id: "other" }]]) {
    expect(peerReadsBeforeWrite([start, ...read, ...tail], write)).toEqual([]);
  }
});

it("accepts an artifact-only delivery and checks the exact file list before returning its metadata", () => {
  const artifact = { path: "cost.csv", text: "渠道,成本", sha256: "digest" };
  const delivery = (artifacts: unknown[]) => prior(...pair("file", { ...readArgs, source_id: report.source_id }, {
    type: "aris.source", source: report, content: { text: "", artifacts, references: [] },
  }));
  expect(delivery([artifact])).toEqual([{ source: report, reviewed: false }]);
  for (const bad of [[], [null], [{ ...artifact, path: "other.csv" }], [{ ...artifact, sha256: "" }],
    [{ ...artifact, text: "" }], [{ ...artifact, truncated: true }], [artifact, artifact]]) {
    expect(delivery(bad)).toEqual([]);
  }
});

it("uses order within the exact turn and excludes work returning after submission, even with identical timestamps", () => {
  expect(peerReadsBeforeWrite([start, read[0], save[0], read[1], save[1], end], write)).toEqual([]);
  expect(peerReadsBeforeWrite([start, ...save, ...read, end], write)).toEqual([]);
  expect(peerReadsBeforeWrite([start, ...read, ask[0], save[0], ask[1], save[1]], write)).toEqual(unreviewed);
  expect(prior(read[0], ask[0], read[1], ask[1])).toEqual(unreviewed);
  const earlier = { ...start, id: "t0" };
  expect(peerReadsBeforeWrite([earlier, read[0], start, read[1], ...save], write)).toEqual([]);
  expect(peerReadsBeforeWrite([earlier, ...read, end, start, ...ask, ...save], write)).toEqual([]);
  expect(peerReadsBeforeWrite([earlier, ...read, end, start, ...read, ...save], write)).toEqual(unreviewed);
});

it("keeps sequential call ID reuse separate and drops ambiguous, failed, stale and unpaired records", () => {
  expect(prior(...read, { ...ask[0], call_id: "r" }, { ...ask[1], call_id: "r" })).toEqual([reviewed]);
  for (const events of [[read[1]], [read[1], read[0]], [read[0], { ...ask[0], call_id: "r" }, read[1]],
    [{ ...read[0], turn_id: "other" }, read[1]], [read[0], { ...read[1], turn_id: "other" }],
    [{ ...read[0], name: "web_fetch" }, read[1]], [read[0], { ...read[1], name: "web_fetch" }],
    [read[0], { ...read[1], ok: false }, read[1]], [read[0], { ...read[1], ok: undefined }],
    [read[0], { ...read[1], content: "{" }], [read[0], { ...read[1], call_id: "wrong" }]]) {
    expect(prior(...events)).toEqual([]);
  }
});

it("excludes catalogs, claims, partial content, mismatched IDs and conflicting versions of one source", () => {
  for (const data of [null, [page], { type: "aris.sources", sources: [web] }, { ...page, truncated: true },
    { ...page, source: { ...web, source_id: "other" } }, { ...page, source: { ...web, observed_at: "" } },
    { ...page, content: { text: "节选", truncated: true } }, { ...page, content: null },
    { ...page, content: { ...page.content, url: "https://example.invalid/b" } },
    { ...page, content: { ...page.content, status: 206 } }, { ...page, content: { ...page.content, status: 500 } }]) {
    expect(prior(...pair("bad", readArgs, data))).toEqual([]);
  }
  expect(prior(...pair("list", { ...readArgs, action: "sources" }, page))).toEqual([]);
  expect(prior(...pair("claim", readArgs, page, "shell"))).toEqual([]);
  const stale = { ...page, source: { ...web, observed_at: "2026-03-02T08:00:00.123456788Z" } };
  expect(prior(...read, ...ask, ...pair("other", readArgs, stale))).toEqual([]);
});

it("requires an actual new cross-review question matching both receipt identifiers", () => {
  for (const data of [{ ...review, duplicate: true }, { ...review, blocking: true }, { ...review, source_id: "wrong" },
    { ...review, type: "aris.source" }, { ...review, message_id: "another" }, { ...review, tunnel_id: "other" },
    { ...review, tunnel: { id: "thread", messages: [{ id: "question", kind: "notice" }] } }]) {
    expect(prior(...read, ...pair("bad", askArgs, data))).toEqual(unreviewed);
  }
  expect(prior(...read, ask[0], { ...ask[1], ok: false })).toEqual(unreviewed);
  expect(prior(...read, ...pair("bad", { ...askArgs, source_id: "wrong" }, review))).toEqual(unreviewed);
});

it("keeps the first successful review link through repeated requests and later reads", () => {
  const followup = { ...review, message_id: "second", tunnel_id: "other",
    tunnel: { id: "other", status: "open", messages: [{ id: "second", kind: "question" }] } };
  expect(prior(...read, ...pair("retry", askArgs, { ...followup, duplicate: true }), ...ask,
    ...pair("more", askArgs, followup), ...pair("reread", readArgs, page))).toEqual([reviewed]);
});
