import { rpc } from "../api";
import { hasText, parseObject } from "../peerSources";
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
  outcome?: "pending" | "completed" | "failed" | "cancelled" | "interrupted";
  evidenceProblem?: string;
};

// A failed follow-up may restore a completed team. Only the receipt for the
// precise request, worker and session tells us how this follow-up ended.
function retentionReceipt(team: Team, message: TeamMessage, input: AuthorInput, subagent?: string | null):
    { outcome: NonNullable<AuthorProgress["outcome"]>; turn?: string } | undefined {
  const opened = team.events.filter(e => e.kind === "proposal_followup" && e.message === message.id);
  const closed = team.events.flatMap(event => {
    if (event.kind !== "proposal_retention_finished") return [];
    const data = parseObject(event.message);
    return data?.message_id === message.id ? [{ event, data }] : [];
  });
  // Dispatches created before retention was supported have neither event.
  if (!opened.length && !closed.length) return;
  const mismatch = "本次转交的处理回执不一致，请刷新记录或到原会话核对。";
  if (opened.length !== 1 || opened[0].agent_id !== input.target.author_id || closed.length > 1)
    throw new Error(mismatch);
  if (!closed.length) return { outcome: "pending" };
  const { event, data } = closed[0];
  const { status, session_id, task_id, run_id, retained_task_id, retained_run_id, turn_id } = data;
  if (team.events.indexOf(event) <= team.events.indexOf(opened[0]) || event.agent_id !== input.target.author_id ||
      (data.team_id !== undefined && data.team_id !== team.id) ||
      (data.subagent_id !== undefined && data.subagent_id !== subagent) ||
      session_id !== input.target.author_session_id || !hasText(retained_task_id) || !hasText(retained_run_id) ||
      (status !== "completed" && status !== "failed" && status !== "cancelled" && status !== "interrupted") ||
      (status === "completed" && (!hasText(task_id) || !hasText(run_id))) ||
      (task_id != null && (!hasText(task_id) || task_id === retained_task_id)) ||
      (run_id != null && (!hasText(run_id) || run_id === retained_run_id)) ||
      (turn_id != null && !hasText(turn_id))) throw new Error(mismatch);
  return { outcome: status, turn: hasText(turn_id) ? turn_id : undefined };
}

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

  const receipt = retentionReceipt(team, message, input, author.subagent_id);
  const base: AuthorProgress = { author: author.name || author.id, message, changed: false, unavailable: false,
    outcome: receipt?.outcome };
  if (message.queued) return base;
  const sent = dispatchedInput(input, message)!;
  let snapshot: SessionResult;
  const evidenceProblem = "原作者会话已变化或轮次记录不完整，请刷新进度。";
  try {
    snapshot = await rpc<SessionResult>(token, "sessions/get", { id: target.author_session_id }, signal);
    signal.throwIfAborted();
    const { session, sync } = snapshot;
    if (session?.id !== target.author_session_id || session.cwd !== workspace || session.archived ||
        !Array.isArray(session.events) || (sync && (!sync.reset || sync.event_count !== session.events.length)))
      throw new Error(evidenceProblem);
  } catch (failure) {
    signal.throwIfAborted();
    if (!base.outcome || base.outcome === "pending") throw failure;
    // Keep the verified terminal state even if the transcript is unavailable.
    return { ...base, evidenceProblem };
  }

  let versions = input.draft.versions ?? [];
  if (!published) {
    // A proposal may already have been merged. Keep verified chat evidence
    // accessible, with no inference about an inaccessible later draft.
    const current = await latest(token, input, signal).catch(() => undefined);
    signal.throwIfAborted();
    if (current) { versions = current.versions; base.changed = current.changed; }
    else base.unavailable = true;
  }
  const [round] = authorRounds(sent, message, snapshot.session.events, versions);
  if (round && receipt?.turn && receipt.turn !== round.turn)
    throw new Error("本次转交回执与原作者轮次不符，请刷新审阅。");
  return { ...base, round, newer: round?.version ? versions.find(v => v.version === round.version) : undefined };
}
