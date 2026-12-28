import { rpc } from "../api";
import { exactWorker } from "../proposalReviews";
import type { Team } from "../teamTypes";
import type { SessionResult } from "../types";
import { authorDispatches, checkAuthorTeam, dispatchedInput, matchesAuthorOpinion, type AuthorInput, type TeamMessage } from "./authorRequest";
import { authorRounds, type AuthorRound } from "./authorRounds";
import type { ProposalVersion } from "./memoryOrigins";
import { sameSubmitter } from "./mergeReviewUsage";
import type { Proposals } from "./ProposalDraft";

export type AuthorProgress = {
  message: TeamMessage; author: string; round?: AuthorRound;
  newer?: ProposalVersion; changed: boolean; unavailable: boolean;
};

function original(input: AuthorInput, versions: ProposalVersion[]) {
  const { target } = input;
  const before = input.draft.versions?.find(v => v.version === target.version);
  const matching = versions.filter(v => v?.version === target.version);
  const row = matching[0];
  return before && matching.length === 1 && row.updated_at === target.updated_at &&
    sameSubmitter(before.actor, row.actor) && row.title === before.title && row.content === before.content;
}

async function latest(token: string, input: AuthorInput, signal: AbortSignal) {
  const { workspace, draft, target: { id, proposal_id } } = input;
  const view = await rpc<Proposals>(token, "projectMemory/proposals", { id, proposal_id }, signal);
  signal.throwIfAborted();
  if (view?.workspace !== workspace || view.current?.id !== id || !Array.isArray(view.proposals)) return;
  const rows = view.proposals.filter(p => p.id === proposal_id);
  const versions = rows[0]?.versions;
  if (rows.length === 1 && rows[0].name === draft.name && Array.isArray(versions) && original(input, versions))
    return { versions, changed: view.current.updated_at !== input.stamp ||
      versions[0]?.version !== draft.versions?.[0]?.version };
}

// Resolving a lost acknowledgment must be a sequence of reads only. Never
// fetch a different author's session or substitute the lane's current answer.
export async function readAuthorProgress(token: string, input: AuthorInput, published: boolean,
    expected: TeamMessage | undefined, signal: AbortSignal): Promise<AuthorProgress> {
  const { workspace, teamId, target } = input;
  await checkAuthorTeam(token, input, signal);
  signal.throwIfAborted();
  const response = await rpc<{ workspace?: string; team: Team }>(token, "teams/inspect", { id: teamId, workspace }, signal);
  signal.throwIfAborted();
  const team = response?.team;
  if ((response?.workspace !== undefined && response.workspace !== workspace) || team?.id !== teamId ||
      team.archived || !Array.isArray(team.agents) || !Array.isArray(team.events))
    throw new Error("原团队信息已变化，请刷新审阅。");
  const author = exactWorker(team, target.author_id, target.author_session_id);
  if (!author || !matchesAuthorOpinion(input, team))
    throw new Error("原作者会话或审阅意见已变化，请刷新审阅。");
  const matches = authorDispatches(input, team);
  const message = matches[0];
  if (!matches.length) throw new Error("暂未查到对应派工。请稍后刷新进度，避免重复发送。");
  if (matches.length !== 1 || team.messages?.filter(m => m.id === message.id).length !== 1 ||
      (expected && (message.id !== expected.id || message.text !== expected.text || message.at !== expected.at)))
    throw new Error("无法唯一匹配派工回执，请到原会话核对。");

  const base: AuthorProgress = { author: author.name || author.id, message, changed: false, unavailable: false };
  if (message.queued) return base;
  const sent = dispatchedInput(input, message)!;
  const { session, sync } = await rpc<SessionResult>(token, "sessions/get", { id: target.author_session_id }, signal);
  signal.throwIfAborted();
  if (session?.id !== target.author_session_id || session.cwd !== workspace || session.archived ||
      !Array.isArray(session.events) || (sync && (!sync.reset || sync.event_count !== session.events.length)))
    throw new Error("原作者会话已变化或轮次记录不完整，请刷新进度。");

  let versions = input.draft.versions ?? [];
  if (!published) {
    // A proposal may already have been merged. Keep verified chat evidence
    // accessible, with no inference about an inaccessible later draft.
    const current = await latest(token, input, signal).catch(() => undefined);
    signal.throwIfAborted();
    if (current) { versions = current.versions; base.changed = current.changed; }
    else base.unavailable = true;
  }
  const [round] = authorRounds(sent, message, session.events, versions);
  return { ...base, round, newer: round?.version ? versions.find(v => v.version === round.version) : undefined };
}
