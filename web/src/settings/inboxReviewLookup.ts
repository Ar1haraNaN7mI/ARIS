import { rpc } from "../api";
import { hasText } from "../peerSources";
import { exactWorker, proposalActivities } from "../proposalReviews";
import type { Team } from "../teamTypes";
import { authorAttempts } from "./authorAttempts";
import type { AuthorInspection } from "./authorProgress";
import { checkAuthorTeam, dispatchedInput, type AuthorNotice, type TeamMessage } from "./authorRequest";
import type { Candidate, InboxAuthorReview, Note } from "./inboxItems";

const stale = "方案、审阅意见或转交进度已变化，请刷新待审中心。";

function lookup(team: Team, proposal: Candidate, row: InboxAuthorReview) {
  if (team?.id !== row.team_id || team.name !== row.team_name || team.archived ||
      !Array.isArray(team.agents) || !Array.isArray(team.events) || !Array.isArray(team.messages)) return;
  const author = exactWorker(team, row.author_id, row.author_session_id);
  if (!author || author.name !== row.author_name) return;

  // The inbox carries identifiers only. Recover the opinion from the matching
  // reader turn and tunnel, never from a chat snippet or a neighbouring draft.
  const matches = [...proposalActivities(team)].filter(([, { action, target, row: read }]) =>
    action === "proposal_review" && target.id === proposal.entry_id && target.proposal_id === proposal.id &&
    target.version === row.version && target.updated_at === row.updated_at &&
    target.author_id === row.author_id && target.author_session_id === row.author_session_id &&
    read.actorId === row.reviewer_id && read.review?.tunnelId === row.tunnel_id &&
    read.review.messageId === row.message_id && read.review.verdict === row.verdict);
  if (matches.length !== 1) return;
  const [event, { target, row: read }] = matches[0];
  const reader = exactWorker(team, read.actorId, read.sessionId);
  if (!reader || reader.name !== row.reviewer_name || !read.review) return;

  const notice: AuthorNotice = { teamId: team.id, stamp: row.official_updated_at, target, read: { ...read, review: read.review } };
  const chain = authorAttempts(notice, team), last = chain.at(-1);
  if (!last || chain.length !== row.attempts || chain[0].startedAt === undefined ||
      chain[0].startedAt <= team.events.indexOf(event) || last.outcome !== row.status ||
      last.message.queued || last.message.id !== row.dispatch_id || last.message.at !== row.at ||
      dispatchedInput(notice, last.message)?.stamp !== row.official_updated_at) return;
  return { ...notice, dispatch: last.message };
}

// Reading an old review remains useful after another edit. Keep the original
// draft and official timestamps for the subsequent progress/eligibility check.
export async function resolveInboxReview(token: string, workspace: string, note: Note, proposal: Candidate,
    row: InboxAuthorReview, signal: AbortSignal): Promise<AuthorNotice & { dispatch: TeamMessage; inspection: AuthorInspection }> {
  signal.throwIfAborted();
  const owns = (a: Candidate["creator"]) => a?.kind === "agent" && a.via === "team" &&
    a.team_id === row.team_id && a.agent_id === row.author_id && a.session_id === row.author_session_id;
  if (row.archived) throw new Error("来源会话已归档，请先在项目侧栏恢复会话。");
  if (![token, workspace, note.id, proposal.id, row.team_id, row.dispatch_id].every(hasText) ||
      note.deleted || note.id !== proposal.entry_id || !owns(proposal.creator) ||
      !Number.isSafeInteger(row.version) || row.version < 1 || !Number.isSafeInteger(proposal.version) ||
      row.version > proposal.version || (row.version === proposal.version &&
        (proposal.updated_at !== row.updated_at || !owns(proposal.author))) ||
      (row.verdict !== "question" && row.verdict !== "revise")) throw new Error(stale);

  await checkAuthorTeam(token, { workspace, teamId: row.team_id }, signal);
  signal.throwIfAborted();
  const value = await rpc<AuthorInspection>(token, "teams/inspect", { workspace, id: row.team_id }, signal);
  signal.throwIfAborted();
  if (value?.workspace !== undefined && value.workspace !== workspace) throw new Error(stale);
  try {
    const found = lookup(value?.team, proposal, row);
    if (found) return { ...found, inspection: value };
  } catch {
    // Malformed or forked ledgers invalidate this card only.
  }
  throw new Error(stale);
}
