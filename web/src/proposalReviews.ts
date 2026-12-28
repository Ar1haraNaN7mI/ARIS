import { hasText, objectValue, parseObject } from "./peerSources";
import type { Destination } from "./ProjectSidebar";
import type { Team, TeamAgent } from "./teamTypes";

export type ProposalReviewTarget = {
  id: string; proposal_id: string; version: number; updated_at: string;
  author_id: string; author_session_id: string;
};
export const verdictLabels = { approve: "建议采纳", revise: "建议修改", question: "待澄清" };
type Verdict = keyof typeof verdictLabels;
type Opinion = { verdict: Verdict; tunnelId: string; messageId: string; text: string; at: string };
export type ProposalRead = {
  actorId: string; sessionId: string; turnId: string; at: string; review?: Opinion;
};
type Event = Team["events"][number];
type Activity = { target: ProposalReviewTarget; row: ProposalRead; action: "proposal_read" | "proposal_review" };
export const isDraftEvent = (e: Event) => e.kind === "proposal_read" || e.kind === "proposal_review";

export function exactWorker(team: Team, id: string, session: string): TeamAgent | undefined {
  if (!hasText(id) || !hasText(session) || session === team.admin?.session_id) return;
  const owners = team.agents.filter(a => a.id === id || a.session_id === session);
  if (owners.length === 1 && owners[0].id === id && owners[0].session_id === session) return owners[0];
}

function isTarget(data: Record<string, unknown>): data is ProposalReviewTarget & Record<string, unknown> {
  return hasText(data.id) && hasText(data.proposal_id) && typeof data.version === "number" &&
    Number.isSafeInteger(data.version) && data.version > 0 && hasText(data.updated_at) &&
    Number.isFinite(Date.parse(data.updated_at)) && hasText(data.author_id) && hasText(data.author_session_id);
}

function sameDraft(a: ProposalReviewTarget, b: ProposalReviewTarget) {
  return a.id === b.id && a.proposal_id === b.proposal_id && a.version === b.version &&
    a.updated_at === b.updated_at && a.author_id === b.author_id && a.author_session_id === b.author_session_id;
}

function opinion(team: Team, target: ProposalReviewTarget, reader: ProposalRead, data: Record<string, unknown>) {
  const { verdict, tunnel_id, message_id } = data;
  if (!hasText(tunnel_id) || !hasText(message_id) ||
      (verdict !== "approve" && verdict !== "revise" && verdict !== "question")) return;
  const tunnels = team.tunnels?.filter(t => t.id === tunnel_id);
  if (tunnels?.length !== 1) return;
  const { participants, messages } = tunnels[0];
  if (participants.length !== 2 || !participants.includes(reader.actorId) || !participants.includes(target.author_id)) return;
  const matching = messages.filter(m => m.id === message_id);
  if (matching.length !== 1) return;
  const message = matching[0], body = objectValue(message.data);
  if (message.from !== reader.actorId || message.to !== target.author_id || message.kind !== "notice" ||
      message.session_id !== reader.sessionId || message.turn_id !== reader.turnId || message.expects_reply ||
      !hasText(message.text) || !Number.isFinite(Date.parse(message.at)) || body?.type !== "aris.proposal_review" ||
      body.id !== target.id || body.proposal_id !== target.proposal_id || body.version !== target.version ||
      body.updated_at !== target.updated_at || body.verdict !== verdict) return;
  return { verdict, tunnelId: tunnel_id, messageId: message_id, text: message.text, at: message.at } satisfies Opinion;
}

// A read and an opinion have different provenance. A free-form conversation,
// a terminal answer or an earlier read by the same role is never an opinion.
export function proposalActivities(team: Team) {
  const events = new Map<Event, Activity>();
  const reads = new Map<string, ProposalRead>();
  for (const event of team.events) {
    if (!isDraftEvent(event) || !hasText(event.agent_id) || !Number.isFinite(Date.parse(event.at))) continue;
    const data = parseObject(event.message);
    if (!data || !isTarget(data) || !hasText(data.session_id) || !hasText(data.turn_id) ||
      data.author_id === event.agent_id || data.author_session_id === data.session_id ||
      !exactWorker(team, data.author_id, data.author_session_id) ||
      !exactWorker(team, event.agent_id, data.session_id)) continue;
    const { id, proposal_id, version, updated_at, author_id, author_session_id } = data;
    const target = { id, proposal_id, version, updated_at, author_id, author_session_id };
    const key = JSON.stringify([target, event.agent_id, data.session_id, data.turn_id]);
    const read = reads.get(key);
    if (event.kind === "proposal_read") {
      if (read) continue;
      const row = { actorId: event.agent_id, sessionId: data.session_id, turnId: data.turn_id, at: event.at };
      reads.set(key, row);
      events.set(event, { target, row, action: "proposal_read" });
    } else if (read && !read.review) {
      const review = opinion(team, target, read, data);
      if (!review) continue;
      read.review = review;
      events.set(event, { target, row: read, action: "proposal_review" });
    }
  }
  return events;
}

export function proposalReviews(team: Team, target: ProposalReviewTarget): ProposalRead[] {
  return [...proposalActivities(team).values()]
    .filter(item => item.action === "proposal_read" && sameDraft(item.target, target))
    .map(item => item.row);
}

export function proposalReviewDestination(team: Team, target: ProposalReviewTarget, row: ProposalRead): Destination | undefined {
  if (team.archived || !row.review) return;
  const match = proposalReviews(team, target).find(read => read.actorId === row.actorId && read.sessionId === row.sessionId &&
    read.turnId === row.turnId && read.review?.messageId === row.review?.messageId && read.review?.tunnelId === row.review?.tunnelId);
  if (!match?.review) return;
  return { kind: "team", id: team.id, origin: { session: match.sessionId, agent: match.actorId,
    tunnel: match.review.tunnelId, message: match.review.messageId, proposalReview: { target, turn: match.turnId } } };
}
