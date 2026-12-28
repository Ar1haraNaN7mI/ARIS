import { describe, expect, it } from "vitest";
import { proposalActivities, proposalReviewDestination, proposalReviews } from "./proposalReviews";
import { resolveMemoryTunnel } from "./settings/MemoryNavigation";
import type { Team, TeamAgent, TunnelMessage } from "./teamTypes";

const at = "2026-12-05T00:00:00.100001Z";
const target = { id: "entry", proposal_id: "option", version: 2, updated_at: at, author_id: "a", author_session_id: "s1" };
const record = { ...target, session_id: "s2", turn_id: "turn" };
const read = { at, kind: "proposal_read", agent_id: "r", message: JSON.stringify(record) };
const verdict = { ...record, verdict: "question", tunnel_id: "t", message_id: "m" };
const review = { ...read, kind: "proposal_review", message: JSON.stringify(verdict) };
const worker = (id: string, session_id: string): TeamAgent => ({
  id, session_id, subagent_id: id, status: "completed", role: id, name: id, files: [], depends_on: [], profile_id: id, prompt: "",
});
const data = { type: "aris.proposal_review", id: target.id, proposal_id: target.proposal_id, version: 2, updated_at: at, verdict: "question" };
const message: TunnelMessage = { id: "m", seq: 1, session_id: "s2", turn_id: "turn", from: "r", to: "a", kind: "notice",
  at, text: "汇率按哪一天计算？", data };
const team: Team = { id: "team", name: "报告", goal: "", created_at: at, files: [], handoffs: [], checkpoints: [],
  status: "completed", agents: [worker("a", "s1"), worker("r", "s2")], events: [read, review],
  tunnels: [{ id: "t", status: "closed", participants: ["a", "r"], topic: "方案审阅", messages: [message],
    created_at: at, updated_at: at }] };
const tunnel = team.tunnels![0];

describe("exact draft and peer review receipts", () => {
  it("deduplicates reads and repeated receipts while preserving the original notice destination", () => {
    const current = { ...team, events: [read, { ...read }, review, { ...review }] };
    expect(proposalActivities(current).size).toBe(2);
    const rows = proposalReviews(current, target);
    expect(rows).toHaveLength(1);
    expect(rows[0].review).toEqual({ at, messageId: "m", tunnelId: "t", text: message.text, verdict: "question" });
    const destination = proposalReviewDestination(current, target, rows[0])!;
    expect(resolveMemoryTunnel(current, destination)).toEqual({ id: "t", focusMessageId: "m" });
    expect(resolveMemoryTunnel({ ...current, archived: true }, destination)).toBeUndefined();
    expect(resolveMemoryTunnel({ ...current, events: [read] }, destination)).toBeUndefined();
    expect(resolveMemoryTunnel({ ...current, id: "another" }, destination)).toBeUndefined();
    expect(proposalReviewDestination(current, target, { ...rows[0], turnId: "another" })).toBeUndefined();
    expect(proposalReviews(current, { ...target, updated_at: "2026-12-05T00:00:00.100002Z" })).toEqual([]);
  });
  it("resolves only an earlier read in the reviewer's own turn and unique worker session", () => {
    const next = { ...read, message: JSON.stringify({ ...record, turn_id: "next" }) };
    for (const events of [[review], [review, read], [next, review], [{ ...read, message: "partial" }, review],
      [{ ...read, agent_id: "a" }, review]]) {
      expect(proposalReviews({ ...team, events }, target).some(r => r.review)).toBe(false);
    }
    for (const agents of [[...team.agents, worker("other", "s2")], [...team.agents, worker("a", "different")],
      [worker("a", "s1"), worker("r", "new")]]) expect(proposalReviews({ ...team, agents }, target)).toEqual([]);
    expect(proposalReviews({ ...team, events: [read, review, next] }, target).map(r => !!r.review)).toEqual([true, false]);
  });
  it("keeps a valid read even when the linked notice cannot be verified", () => {
    const altered = [
      { ...message, from: "a" }, { ...message, to: "r" }, { ...message, id: "other" }, { ...message, expects_reply: true },
      { ...message, text: "" }, { ...message, turn_id: "other" }, { ...message, session_id: "s1" },
      { ...message, data: { ...data, version: 1 } }, { ...message, data: { ...data, verdict: "approve" } },
    ].map(m => [{ ...tunnel, messages: [m] }]);
    for (const tunnels of [...altered, [tunnel, tunnel], [{ ...tunnel, messages: [message, message] }],
      [{ ...tunnel, participants: ["a", "b"] }], []]) {
      const rows = proposalReviews({ ...team, tunnels }, target);
      expect(rows).toHaveLength(1);
      expect(rows[0].review).toBeUndefined();
      expect(proposalReviewDestination(team, target, rows[0])).toBeUndefined();
    }
  });
});
