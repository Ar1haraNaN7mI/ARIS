import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import type { Team, TeamAgent } from "../teamTypes";
import { authorMessage } from "./authorRequest";
import type { Candidate, InboxAuthorReview, Note } from "./inboxItems";
import { resolveInboxReview } from "./inboxReviewLookup";

vi.mock("../api", () => ({ rpc: vi.fn() }));
afterEach(() => { vi.resetAllMocks(); });
const at = (i: number) => "2026-12-05T08:00:00.00000000" + i + "Z";
const workspace = "/sales";

function fixture() {
  const note: Note = { id: "note", title: "口径", version: 2, updated_at: at(0), deleted: false };
  const actor = { kind: "agent", via: "team", team_id: "team", agent_id: "a", session_id: "sa" } as const;
  const row: InboxAuthorReview = {
    team_id: "team", team_name: "月报", author_id: "a", author_name: "主笔", author_session_id: "sa",
    reviewer_id: "r", reviewer_name: "财务", tunnel_id: "t", message_id: "opinion", dispatch_id: "retry",
    verdict: "revise", version: 1, updated_at: at(1), official_updated_at: at(0), status: "interrupted",
    archived: false, attempts: 2, at: at(6),
  };
  const proposal: Candidate = { id: "p", name: "统计", entry_id: note.id, version: 1, base_version: 2,
    creator: { ...actor }, author: { ...actor }, conflicts: [], updated_at: at(1), author_reviews: [row] };
  const notice = { teamId: "team", stamp: at(0),
    target: { id: "note", proposal_id: "p", author_id: "a", author_session_id: "sa", version: 1, updated_at: at(1) },
    read: { at: at(2), actorId: "r", sessionId: "sr", turnId: "check", review: {
      verdict: "revise" as const, text: "按到账日统计", tunnelId: "t", messageId: "opinion", at: at(3) } } };
  const { author_id, author_session_id, ...draft } = notice.target;
  const read = { ...draft, author_id, author_session_id, session_id: "sr", turn_id: "check" };
  const worker = (id: string, name: string): TeamAgent => ({
    id, name, role: name, prompt: "", profile_id: "local", depends_on: [], files: [], status: "completed",
    session_id: "s" + id, subagent_id: id, task_id: "task-" + id, run_id: "run-" + id,
  });
  const first = { id: "first", agent_id: "a", source: "user" as const, cascade: false,
    queued: false, text: authorMessage(notice), at: at(4) };
  const retry = { ...first, id: "retry", at: at(6) };
  const close = (message_id: string) => JSON.stringify({
    message_id, session_id: "sa", team_id: "team", subagent_id: "a", status: "interrupted",
    retained_task_id: "task-a", retained_run_id: "run-a", task_id: null, run_id: null, turn_id: null,
  });
  const team: Team = {
    id: "team", name: "月报", goal: "", files: [], handoffs: [], checkpoints: [], created_at: at(0), status: "completed",
    agents: [worker("a", "主笔"), worker("r", "财务")], messages: [first, retry],
    tunnels: [{ id: "t", topic: "统计", status: "closed", participants: ["r", "a"], created_at: at(2), updated_at: at(3),
      messages: [{ id: "opinion", at: at(3), kind: "notice", seq: 1, from: "r", to: "a", text: notice.read.review.text,
        session_id: "sr", turn_id: "check", data: { type: "aris.proposal_review", verdict: "revise", ...draft } }] }],
    events: [
      { agent_id: "r", at: at(2), kind: "proposal_read", message: JSON.stringify(read) },
      { agent_id: "r", at: at(3), kind: "proposal_review", message: JSON.stringify({
        ...read, tunnel_id: "t", message_id: "opinion", verdict: "revise" }) },
      { agent_id: "a", at: at(4), kind: "proposal_followup", message: "first" },
      { agent_id: "a", at: at(5), kind: "proposal_retention_finished", message: close("first") },
      { agent_id: "a", at: at(6), kind: "proposal_followup_retry", message: JSON.stringify({ retry_of: "first", message_id: "retry" }) },
      { agent_id: "a", at: at(6), kind: "proposal_followup", message: "retry" },
      { agent_id: "a", at: at(7), kind: "proposal_retention_finished", message: close("retry") },
    ],
  };
  const controller = new AbortController();
  const directory = { workspace, conversations: [{ id: "team", kind: "team", archived: false }] };
  const inspection: { workspace?: string; team: Team } = { team };
  vi.mocked(rpc).mockResolvedValueOnce(directory).mockResolvedValueOnce(inspection);
  const resolve = () => resolveInboxReview("local", workspace, note, proposal, row, controller.signal);
  return { note, proposal, row, notice, retry, team, directory, inspection, controller, resolve };
}

it("recovers only the last verified dispatch and notice, without reading the draft, session or gateway", async () => {
  const f = fixture();
  await expect(f.resolve()).resolves.toEqual({ ...f.notice, dispatch: f.retry, inspection: f.inspection });
  expect(vi.mocked(rpc).mock.calls).toEqual([
    ["local", "projects/history", { path: workspace, all: true }, f.controller.signal],
    ["local", "teams/inspect", { workspace, id: "team" }, f.controller.signal],
  ]);
});

it("keeps original stamps when a user edits both the pending draft and official memory", async () => {
  const f = fixture();
  Object.assign(f.proposal, { version: 2, updated_at: at(8), author: { kind: "user", via: "panel" } });
  Object.assign(f.note, { version: 3, updated_at: at(9) });
  await expect(f.resolve()).resolves.toEqual({ ...f.notice, dispatch: f.retry, inspection: f.inspection });
});

it("accepts an in-flight retry only while it has no terminal receipt", async () => {
  const f = fixture();
  f.team.events.pop();
  f.team.status = "running";
  f.row.status = "pending";
  await expect(f.resolve()).resolves.toEqual({ ...f.notice, dispatch: f.retry, inspection: f.inspection });
});

it("stops after a project change even if the previous directory lookup succeeds", async () => {
  const f = fixture();
  const pending = f.resolve();
  f.controller.abort();
  await expect(pending).rejects.toThrow();
  expect(rpc).toHaveBeenCalledTimes(1);
});

const changes: [string, (f: ReturnType<typeof fixture>) => void][] = [
  ["foreign workspace", f => { f.directory.workspace = "/other"; }],
  ["duplicate owner", f => { f.directory.conversations.push(f.directory.conversations[0]); }],
  ["archived conversation", f => { f.directory.conversations[0].archived = true; }],
  ["foreign ledger", f => { f.inspection.workspace = "/other"; }],
  ["different team", f => { f.team.id = "other"; }],
  ["archived team", f => { f.team.archived = true; }],
  ["deleted note", f => { f.note.deleted = true; }],
  ["other note", f => { f.note.id = "other"; }],
  ["different author", f => { f.proposal.author.agent_id = "other"; }],
  ["renamed reviewer", f => { f.team.agents[1].name = "other"; }],
  ["changed session", f => { f.team.agents[0].session_id = "other"; }],
  ["different draft", f => { f.proposal.id = "other"; }],
  ["different draft stamp", f => { f.proposal.updated_at = at(2); }],
  ["different official stamp", f => { f.row.official_updated_at = at(1); }],
  ["different turn", f => { f.team.tunnels![0].messages[0].turn_id = "other"; }],
  ["wrong timestamp", f => { f.row.at = at(5); }],
  ["older attempt", f => { Object.assign(f.row, { dispatch_id: "first", attempts: 1, at: at(4) }); }],
  ["wrong count", f => { f.row.attempts = 1; }],
  ["stale status", f => { f.row.status = "pending"; }],
  ["missing link", f => { f.team.events.splice(4, 1); }],
  ["lost receipt", f => { f.team.events.pop(); }],
  ["duplicate opinion", f => { f.team.tunnels![0].messages.push(f.team.tunnels![0].messages[0]); }],
  ["late opinion", f => { f.team.events.push(...f.team.events.splice(0, 2)); }],
  ["aborted", f => { f.controller.abort(); }],
];
it.each(changes)("rejects %s without fetching any additional material", async (_, change) => {
  const f = fixture();
  change(f);
  await expect(f.resolve()).rejects.toThrow();
  expect(vi.mocked(rpc).mock.calls.every(([, method]) =>
    method === "projects/history" || method === "teams/inspect")).toBe(true);
});
