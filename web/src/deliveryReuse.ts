import { hasText, objectValue, parseObject } from "./peerSources";
import type { Team } from "./teamTypes";
import { workerAgents } from "./teamConversationModel";
import { capacityOffer, capacityReservation, missingOffer, missingReservation, type CapacityOffer, type CapacityReservation } from "./capacityOffer";
import { missingRecovery, recoveryAction, recoveryResolver, recoveryStatus, type RecoveryBinding } from "./recoveryTrace";
import { draftPresentation, missingDraft, type DraftView } from "./draftPresentation";
import { isDraftEvent } from "./proposalReviews";
import type { AuthorFlow } from "./authorFlow";
import { branchDispatches, branchEvent } from "./branchDispatches";
import { discussionOnly } from "./resultThreadModel";

type TeamEvent = Team["events"][number];
type Actor = { id: string; name: string };
export type ReusedSource = { id: string; turn: string; files: string[]; author?: Actor };
export type ReusedDelivery = { recipient: Actor; turn: string; sources: ReusedSource[] };
type Row = { index: number; event: TeamEvent; reuse?: ReusedDelivery; recovery?: RecoveryBinding; offer?: CapacityOffer;
  reservation?: CapacityReservation; draft?: DraftView; followup?: AuthorFlow; branch?: ReturnType<typeof branchEvent> };

export const missingDelivery = "沿用交付记录不完整，无法核对来源。";
export const missingAuthor = "原作者会话已变更或移除";
export const reusedFiles = (source: ReusedSource) => source.files.length ? source.files.join("、") : "仅文字";

function reuseRecord(team: Team, event: TeamEvent): ReusedDelivery | undefined {
  const data = parseObject(event.message);
  if (!data || !hasText(data.turn) || !Array.isArray(data.sources) || !data.sources.length) return;
  const workers = workerAgents(team);
  const resolve = (id: string, session?: string): Actor | undefined => {
    const matches = workers.filter(worker => worker.id === id);
    if (matches.length !== 1 || (session && matches[0].session_id !== session)) return;
    const name = matches[0].name || id;
    return { id, name: workers.some(worker => worker.id !== id && worker.name === name) ? `${name}（${id}）` : name };
  };
  if (data.session_id !== undefined && !hasText(data.session_id)) return;
  const recipient = event.agent_id && resolve(event.agent_id, data.session_id);
  if (!recipient) return;
  const sources: ReusedSource[] = [];
  for (const value of data.sources) {
    const row = objectValue(value);
    if (!row || !hasText(row.agent_id) || !hasText(row.session_id) || !hasText(row.turn_id) ||
      !Array.isArray(row.files) || !row.files.every(hasText) || row.agent_id === recipient.id ||
      sources.some(item => item.id === row.agent_id)) return;
    // An ID can survive an author-session replacement. Keep the historical
    // file list, but never route a reader into the replacement conversation.
    sources.push({ id: row.agent_id, turn: row.turn_id, files: row.files, author: resolve(row.agent_id, row.session_id) });
  }
  return { recipient, turn: data.turn, sources };
}

function preserved(team: Team, event: TeamEvent) {
  const p = parseObject(event.message);
  if (!p || !hasText(event.agent_id) || ![p.message_id, p.session_id, p.task_id, p.run_id, p.turn_id,
    p.retained_task_id, p.retained_run_id, p.retained_turn_id].every(hasText) ||
    p.task_id === p.retained_task_id || p.run_id === p.retained_run_id || p.turn_id === p.retained_turn_id) return false;
  const owners = team.agents.filter(a => a.id === event.agent_id || a.session_id === p.session_id);
  return owners.length === 1 && owners[0].id === event.agent_id && owners[0].session_id === p.session_id &&
    team.messages?.some(m => m.id === p.message_id && m.source === "user" && m.agent_id === event.agent_id &&
      m.text.split(/\r?\n/, 1)[0] === discussionOnly);
}

// Project the same durable events for chat, the timeline and the lane graph.
// A new admin request can independently replan for the same reason.
export function teamEventRows(team: Team, drafts = draftPresentation(team), dispatches = branchDispatches(team)): Row[] {
  const rows: Row[] = [];
  const seen = new Set<string>();
  const seenRecoveries = new Set<string>();
  const offers = new Set<string>();
  const resolveRecovery = recoveryResolver(team);
  let replanned = false;
  for (const [index, event] of team.events.entries()) {
    if (drafts.mirrors.has(index)) continue;
    if (event.kind === "branch_schedule" || event.kind === "branch_schedule_completed") {
      const record = dispatches.get(event.message);
      const done = event.kind === "branch_schedule_completed";
      if (record && record.agent === event.agent_id && (!done || record.completed === event.at)) {
        const branch = branchEvent(record, done);
        rows.push({ index, branch, event: { ...event, message: branch.label } });
      }
      continue;
    }
    const followup = drafts.rows.get(index);
    if (followup) {
      rows.push({ index, followup, event: { ...event, message: followup.title } });
      continue;
    }
    if (event.kind === "proposal_retention_started" || event.kind === "proposal_followup_turn" ||
        event.kind === "proposal_followup_retry" || event.kind === "proposal_followup_route" ||
        event.kind === "proposal_followup") continue;
    if (event.kind === "proposal_retention_finished") {
      rows.push({ index, event: { ...event, kind: "proposal_unverified", agent_id: null, message: "原作者处理记录不完整，无法核对本次结果。" } });
      continue;
    }
    // The user message and lane start already appear. Do not repeat their
    // opaque scheduling identifiers as timeline text.
    if (event.kind === "consultation_requested" || event.kind === "consultation_started") continue;
    if (event.kind === "consultation_preserved") {
      const verified = preserved(team, event);
      rows.push({ index, event: verified ? { ...event, message: "本轮回复留在会话中，交付仍沿用协商前的版本。" }
        : { ...event, agent_id: null, kind: "consultation_unverified", message: "原交付的保留记录无法核对。" } });
      continue;
    }
    if (event.kind === "admin_started") replanned = false;
    if (isDraftEvent(event)) {
      const draft = drafts.events.get(event);
      rows.push({ index, draft, event: { ...event, agent_id: draft?.row.actorId, message: draft?.title ?? missingDraft } });
    } else if (event.kind === "admin_replanned") {
      if (replanned) continue;
      replanned = true;
      const message = hasText(event.message) && !/^\s*[[{]/.test(event.message) ? event.message : "前序交付发生变化，已重新规划。";
      rows.push({ index, event: { ...event, agent_id: null, message } });
    } else if (event.kind === "capacity_reserved") {
      const reservation = capacityReservation(team, event);
      rows.push({ index, reservation, event: { ...event, agent_id: reservation?.actor, message: reservation?.label ?? missingReservation } });
    } else if (event.kind === "capacity_offer") {
      const offer = capacityOffer(team, event);
      if (offer) {
        const id = JSON.stringify([offer.actor, offer.turn]);
        if (offers.has(id)) continue;
        offers.add(id);
      }
      rows.push({ index, offer, event: { ...event, agent_id: offer?.actor, message: offer ? `分担建议 · ${offer.label}` : missingOffer } });
    } else if (event.kind === "recovery_started") {
      const recovery = resolveRecovery(event.message, event.agent_id);
      if (recovery) {
        const key = JSON.stringify([recovery.run.id, recovery.lane.agent_id]);
        if (seenRecoveries.has(key)) continue;
        seenRecoveries.add(key);
      }
      const message = recovery
        ? ["泳道续办", recoveryAction(recovery.lane), recoveryStatus(recovery.lane, recovery.run)].join(" · ")
        : missingRecovery;
      rows.push({ index, recovery, event: { ...event, agent_id: recovery?.lane.agent_id, message } });
    } else if (event.kind === "delivery_reused") {
      const reuse = reuseRecord(team, event);
      if (reuse) {
        const key = JSON.stringify([reuse.recipient.id, reuse.turn]);
        if (seen.has(key)) continue;
        seen.add(key);
      }
      rows.push({ index, reuse, event: { ...event, agent_id: reuse?.recipient.id, message: reuse ? "沿用交付" : missingDelivery } });
    } else rows.push({ index, event });
  }
  return rows;
}
