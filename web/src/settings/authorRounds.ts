import { hasText, parseObject } from "../peerSources";
import { record } from "../resultDocument";
import type { SessionEvent } from "../types";
import { workerRounds } from "../workerRounds";
import { authorMessage, type AuthorInput, type TeamMessage } from "./authorRequest";
import type { ProposalVersion } from "./memoryOrigins";

export type AuthorRound = { turn: string; ended: boolean; read: boolean; answer?: string; version?: number };

function receipt(call: SessionEvent, result: SessionEvent, tool: string) {
  if (call.name !== tool || result.name !== tool || result.ok !== true || !hasText(result.content)) return;
  const row = parseObject(result.content);
  if (row && !row.truncated && !row.error && row.ok !== false) return row;
}

// The model-facing transcript omits the sender's session and turn. The
// caller has already verified those against the team's original notice.
function retrieved({ target, read }: AuthorInput, call: SessionEvent, result: SessionEvent) {
  const args = call.arguments, review = read.review;
  if (!record(args) || !hasText(args.action) || args.action.trim() !== "read" ||
      !hasText(args.tunnel_id) || args.tunnel_id.trim() !== review.tunnelId) return false;
  const row = receipt(call, result, "agent_tunnel");
  if (!row || row.blocking !== false || !Array.isArray(row.tunnels) || row.tunnels.length !== 1) return false;
  const channel = row.tunnels[0];
  if (!record(channel) || channel.truncated || channel.id !== review.tunnelId ||
      !Array.isArray(channel.participants) || channel.participants.length !== 2 ||
      !channel.participants.includes(read.actorId) || !channel.participants.includes(target.author_id) ||
      !Array.isArray(channel.messages)) return false;
  const matches = channel.messages.filter(m => record(m) && m.id === review.messageId);
  const message = matches[0];
  if (matches.length !== 1 || message.truncated || message.from !== read.actorId || message.to !== target.author_id ||
      message.kind !== "notice" || message.expects_reply || message.text !== review.text) return false;
  const data = message.data;
  return record(data) && !data.truncated && data.type === "aris.proposal_review" && data.verdict === review.verdict &&
    data.id === target.id && data.proposal_id === target.proposal_id && data.version === target.version &&
    data.updated_at === target.updated_at;
}

function nextVersion({ target, teamId }: AuthorInput, versions: ProposalVersion[], turn: string) {
  const own = (row: ProposalVersion) => row.actor?.kind === "agent" && row.actor.via === "team" &&
    row.actor.team_id === teamId && row.actor.agent_id === target.author_id && row.actor.session_id === target.author_session_id;
  const before = versions.filter(v => v?.version === target.version);
  const after = versions.filter(v => v?.version === target.version + 1);
  if (before.length !== 1 || after.length !== 1 || !own(before[0]) || !own(after[0]) ||
      before[0].updated_at !== target.updated_at || after[0].actor.turn_id !== turn ||
      (before[0].title === after[0].title && before[0].content === after[0].content)) return;
  return after[0];
}

function submitted({ stamp, target, draft }: AuthorInput, next: ProposalVersion, call: SessionEvent, result: SessionEvent) {
  // Both write timestamps describe the official baseline. The draft's own
  // timestamp appears on its notice and in the immutable version history.
  const args = call.arguments;
  if (!record(args) || args.id !== target.id || args.proposal_id !== target.proposal_id ||
      args.updated_at !== stamp || args.version !== target.version || !hasText(args.name) ||
      args.name.trim() !== draft.name || !hasText(args.title) || args.title.trim() !== next.title ||
      args.content !== next.content) return false;
  const row = receipt(call, result, "project_memory_propose");
  return !!row && row.status === "pending_user_review" && row.official_changed === false && row.updated_at === stamp &&
    row.id === target.id && row.proposal_id === target.proposal_id && row.name === draft.name && row.version === next.version;
}

export function authorRounds(input: AuthorInput, dispatch: TeamMessage, events: SessionEvent[], versions: ProposalVersion[]): AuthorRound[] {
  const { target } = input;
  if (!hasText(dispatch.id) || !hasText(dispatch.at) || !Number.isFinite(Date.parse(dispatch.at)) ||
      dispatch.source !== "user" || dispatch.agent_id !== target.author_id || dispatch.queued !== false ||
      dispatch.cascade !== false || input.draft.id !== target.proposal_id || dispatch.text !== authorMessage(input)) return [];
  const request = { id: dispatch.id, sentAt: dispatch.at, message: dispatch.text };
  for (const { kind, turn, ended, steps, answer } of workerRounds(request, target.author_id, events, "single")) {
    if (kind !== "inline") return [];
    const round: AuthorRound = { turn, ended, read: false };
    const next = nextVersion(input, versions, turn);
    let writes = 0;
    for (const step of steps) {
      // A write already requested in the read batch could not use its result.
      if (round.read && next) {
        for (const [call, result] of step) if (submitted(input, next, call, result)) writes++;
      }
      if (!round.read) round.read = step.some(([call, result]) => retrieved(input, call, result));
    }
    if (writes === 1 && next) round.version = next.version;
    if (round.read && answer) round.answer = answer.text;
    return [round];
  }
  return [];
}
