import { validTurnId, type Turn } from "../editionUsageModel";
import type { Actor, MergedProposal } from "./memoryOrigins";
import type { DraftInput, ReviewBatch } from "./mergeReviewModel";

function identity(actor: Actor) {
  return [actor.kind, actor.via, actor.team_id, actor.agent_id, actor.session_id, actor.turn_id];
}

export function sameSubmitter(a: Actor, b: Actor) {
  return !!a && !!b && JSON.stringify(identity(a)) === JSON.stringify(identity(b));
}

// The published origin and its attached proposal history must identify the
// same submission. A rollback points to this original merge, never to today’s draft.
export function publishedInputs(proposals: MergedProposal[]): DraftInput[] {
  return proposals.map(({ id, name, author, version, versions }) => {
    const latest = versions?.[0];
    return latest?.version === version && latest?.actor && sameSubmitter(latest.actor, author)
      ? { id, name, versions } : { id, name };
  });
}

export function draftKey(draft: DraftInput) {
  const latest = draft.versions?.[0];
  return [draft.id, draft.name, latest?.version, latest?.updated_at,
    latest?.actor && identity(latest.actor)];
}

// Each usage report covers a complete turn. One agent can submit several
// drafts, read peers' drafts and review them in a single model loop.
export function mergeReviewUsage(batch: ReviewBatch) {
  const turns = new Map<string, Turn>();
  const owners = new Map<string, string>();
  const ambiguous = new Set<string>();
  let incomplete = false;
  function include(team: string, teamName: string, agent: string | undefined, name: string | undefined,
    session: string | undefined, turn: string | undefined, action: string) {
    if (!agent || !validTurnId(session)) { incomplete = true; return; }
    const owner = JSON.stringify([team, agent]);
    if (owners.has(session) && owners.get(session) !== owner) ambiguous.add(session);
    owners.set(session, owner);
    if (!validTurnId(turn)) { incomplete = true; return; }
    const key = JSON.stringify([session, turn]);
    let row = turns.get(key);
    if (!row) {
      row = { key, who: teamName + " · " + (name || agent), session_id: session, turn_id: turn, actions: new Set(), messages: 0 };
      turns.set(key, row);
    }
    row.messages++;
    row.actions.add(action);
  }
  for (const { draft, problem, reads } of batch.rows) {
    const latest = draft.versions?.[0], actor = latest?.actor;
    if (actor?.kind === "user") continue;
    if (problem || !latest || actor?.kind !== "agent" || actor.via !== "team" || !actor.team_id) {
      incomplete = true;
      continue;
    }
    const label = "「" + draft.name + "」第 " + latest.version + " 稿";
    const { team_id, team_name } = actor;
    include(team_id, team_name || team_id, actor.agent_id, actor.agent_name, actor.session_id, actor.turn_id, "提交" + label);
    for (const read of reads) {
      include(team_id, team_name || team_id, read.actorId, read.name, read.sessionId, read.turnId,
        (read.review ? "审阅" : "查阅") + label);
    }
  }
  return { turns: [...turns.values()].filter(row => !ambiguous.has(row.session_id)),
    incomplete: incomplete || !!ambiguous.size };
}
