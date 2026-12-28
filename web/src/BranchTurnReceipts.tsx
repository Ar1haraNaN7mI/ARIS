import { ArrowTopRightIcon } from "@radix-ui/react-icons";
import type { SessionResult } from "./types";
import type { Team } from "./teamTypes";
import type { BranchSubmission } from "./settings/branchProgressModel";
import type { WriteFocus } from "./memoryWriteFocus";
import { ModelReceipts } from "./ModelReceipts";
import { conversationAgents } from "./teamConversationModel";
import { receiptGroups } from "./receiptSummary";

export type OpenSubmission = (agent: string, session: string, write: WriteFocus) => void;

// Share the existing transcript snapshots. Never add per-card sessions/get
// requests or resolve an old profile ID to the model configured today.
export function branchTurns(team: Team, workspace: string, sessions?: Record<string, SessionResult>) {
  const authors = new Map<string, { id: string; turns: ReturnType<typeof receiptGroups>; admin: boolean }>();
  const members = conversationAgents(team);
  for (const agent of members) {
    const session = sessions?.[agent.id]?.session;
    if (!session?.id || session.id !== agent.session_id || session.archived ||
        (session.cwd && session.cwd !== workspace) ||
        members.filter(a => a.id === agent.id || a.session_id === session.id).length !== 1) continue;
    authors.set(session.id, { id: agent.id, turns: receiptGroups(session.events), admin: team.admin?.session_id === session.id });
  }
  return authors;
}

export function BranchTurnReceipts({ authors, memory, draft, token, workspace, onWrite, disabled }: {
  authors: ReturnType<typeof branchTurns>; memory: string; draft: BranchSubmission;
  token: string; workspace: string; onWrite?: OpenSubmission; disabled: boolean;
}) {
  const linked = new Set<string>();
  return <>{draft.versions.map(({ version, actor, updated_at }) => {
    const session = actor.session_id, turn = actor.turn_id;
    if (actor.kind !== "agent" || !session || !turn) return null;
    const author = authors.get(session);
    if (!author || (author.admin ? actor.agent_id && actor.agent_id !== author.id : actor.agent_id !== author.id)) return null;
    const key = JSON.stringify([session, turn]);
    const events = author.turns.get(turn);
    const display = !linked.has(key) && events?.length &&
      events.every(e => e.receipt.stage === (author.admin ? "admin" : "worker"));
    linked.add(key);
    return <div key={JSON.stringify([draft.id, key, version])} className="bp-attempts">
      {onWrite && <button type="button" disabled={disabled} onClick={() => onWrite(author.id, session, {
        turn, id: memory, updatedAt: updated_at, proposal: { id: draft.id, version },
      })}>定位第 {version} 稿投稿记录<ArrowTopRightIcon aria-hidden="true" /></button>}
      {!!display && <ModelReceipts owner={"第 " + version + " 稿 · 投稿整轮"} events={events!}
        sessionId={session} token={token} workspace={workspace} />}
    </div>;
  })}</>;
}
