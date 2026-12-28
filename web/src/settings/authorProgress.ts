import { rpc } from "../api";
import { exactWorker } from "../proposalReviews";
import type { Team, TeamAgent } from "../teamTypes";
import type { SessionEvent, SessionResult } from "../types";
import { hasSavedWorkerReply } from "../workerRounds";
import { authorAttempts, type AttemptRecord, type AuthorOutcome } from "./authorAttempts";
import { authorMessage, checkAuthorTeam, dispatchedInput, matchesAuthorOpinion, type AuthorInput, type TeamMessage } from "./authorRequest";
import { authorRounds, type AuthorRound } from "./authorRounds";
import type { ProposalVersion } from "./memoryOrigins";
import { sameSubmitter } from "./mergeReviewUsage";
import type { Proposals } from "./ProposalDraft";

export type AuthorAttempt = {
  message: TeamMessage; author: string; round?: AuthorRound; route?: AttemptRecord["route"];
  newer?: ProposalVersion; changed: boolean; unavailable: boolean;
  outcome?: AuthorOutcome; error?: string; evidenceProblem?: string; usageTurn?: string;
};
export type AuthorProgress = AuthorAttempt & {
  previous?: AuthorAttempt[]; retryOf?: string; retryHint?: string;
  resolved?: AuthorInput;
};

const evidenceProblem = "原作者会话已变化或轮次记录不完整，请刷新进度。";
const changed = "派工、原交付或正式版已变化，请刷新处理进度。";
function original(input: AuthorInput, versions: ProposalVersion[]) {
  const { target } = input;
  const before = input.draft.versions?.find(v => v.version === target.version);
  const matching = versions.filter(v => v?.version === target.version);
  const row = matching[0];
  return before && matching.length === 1 && row.updated_at === target.updated_at &&
    sameSubmitter(before.actor, row.actor) && row.title === before.title && row.content === before.content;
}

async function latest(token: string, input: AuthorInput, signal: AbortSignal, fromChat: boolean) {
  const { workspace, draft, target: { id, proposal_id } } = input;
  const view = await rpc<Proposals>(token, "projectMemory/proposals", { id, proposal_id }, signal);
  signal.throwIfAborted();
  if (view?.workspace !== workspace || view.current?.id !== id || !Array.isArray(view.proposals)) return;
  const rows = view.proposals.filter(p => p.id === proposal_id);
  const versions = rows[0]?.versions;
  if (rows.length !== 1 || !Array.isArray(versions)) return;
  if (fromChat) {
    // A chat card carries only a dispatch and its identifiers. Fetch the
    // original version from this workspace before allowing any comparison.
    const before = versions.filter(v => v?.version === input.target.version);
    const actor = before[0]?.actor;
    if (before.length !== 1 || before[0].updated_at !== input.target.updated_at ||
        actor?.kind !== "agent" || actor.via !== "team" || actor.team_id !== input.teamId ||
        actor.agent_id !== input.target.author_id || actor.session_id !== input.target.author_session_id) return;
  } else if (rows[0].name !== draft.name || !original(input, versions)) return;
  return { versions, draft: rows[0], changed: view.current.updated_at !== input.stamp ||
    versions[0]?.version !== (fromChat ? input.target.version : draft.versions?.[0]?.version) };
}

async function transcript(token: string, input: AuthorInput, signal: AbortSignal) {
  const { workspace, target } = input;
  const { session, sync } = await rpc<SessionResult>(token, "sessions/get", { id: target.author_session_id }, signal);
  signal.throwIfAborted();
  if (session?.id !== target.author_session_id || session.cwd !== workspace || session.archived ||
      !Array.isArray(session.events) || (sync && (!sync.reset || sync.event_count !== session.events.length)))
    throw new Error(evidenceProblem);
  return session.events;
}

function readAttempt(record: AttemptRecord, author: TeamAgent, input: AuthorInput,
    events?: SessionEvent[], versions: ProposalVersion[] = []): AuthorAttempt {
  const { message, usageTurn, outcome, error } = record;
  const base = { author: author.name || author.id, route: record.route, message, outcome, error, usageTurn, changed: false, unavailable: false };
  if (!events || message.queued) return base;
  const sent = dispatchedInput(input, message)!;
  const [round] = authorRounds(sent, message, events, versions);
  if (round && usageTurn && usageTurn !== round.turn)
    throw new Error("本次转交回执与原作者轮次不符，请刷新审阅。");
  return { ...base, round, newer: round?.version ? versions.find(v => v.version === round.version) : undefined };
}

function retryBarrier(records: AttemptRecord[], author: TeamAgent, input: AuthorInput, events: SessionEvent[]) {
  const message = authorMessage(input);
  for (const row of records) {
    const receipt = row.receipt;
    if (row.message.text !== message || !receipt || receipt.retained_task_id !== author.task_id ||
        receipt.retained_run_id !== author.run_id) return changed;
    if (!row.retryable || hasSavedWorkerReply({ id: row.message.id, message, sentAt: row.message.at }, author.id, events))
      return "已有答复或执行记录待核对，请在原会话查看。";
  }
}

// Recheck at both preview and confirmation. The service repeats the decision
// with the native task and the draft held under the team's dispatch lease.
export async function checkAuthorRetry(token: string, input: AuthorInput, team: Team, retryOf: string, signal: AbortSignal) {
  const records = authorAttempts(input, team);
  const author = exactWorker(team, input.target.author_id, input.target.author_session_id);
  if (!author || !retryOf || records.at(-1)?.message.id !== retryOf) throw new Error(changed);
  const events = await transcript(token, input, signal);
  const hint = retryBarrier(records, author, input, events);
  if (hint) throw new Error(hint);
  for (const record of records) {
    const attempt = readAttempt(record, author, input, events, input.draft.versions);
    if (attempt.round?.answer || attempt.newer) throw new Error("已有答复或修订稿，请先查看处理进度。");
  }
  return records;
}

export type AuthorInspection = { workspace?: string; team: Team; proposal_followup_retry?: boolean };

// Resolving a lost acknowledgment is read-only. An older expected id may
// locate a newer dispatch only through a verified chain, never by recency.
export async function readAuthorProgress(token: string, input: AuthorInput, published: boolean,
    expected: TeamMessage | undefined, signal: AbortSignal, fromChat = false): Promise<AuthorProgress> {
  const { workspace, teamId } = input;
  await checkAuthorTeam(token, input, signal);
  signal.throwIfAborted();
  const response = await rpc<AuthorInspection>(
    token, "teams/inspect", { id: teamId, workspace }, signal);
  return inspectedAuthorProgress(token, input, published, expected, signal, fromChat, response);
}

// The inbox resolves the notice from the same checked ledger. Do not load
// the roster and team twice or mix two snapshots while opening a single row.
export async function inspectedAuthorProgress(token: string, input: AuthorInput, published: boolean,
    expected: TeamMessage | undefined, signal: AbortSignal, fromChat: boolean, response: AuthorInspection): Promise<AuthorProgress> {
  signal.throwIfAborted();
  const { workspace, teamId, target } = input;
  const team = response?.team;
  if ((response?.workspace !== undefined && response.workspace !== workspace) || team?.id !== teamId ||
      team.archived || !Array.isArray(team.agents) || !Array.isArray(team.events))
    throw new Error("原团队信息已变化，请刷新审阅。");
  const author = exactWorker(team, target.author_id, target.author_session_id);
  if (!author || !matchesAuthorOpinion(input, team))
    throw new Error("原作者会话或审阅意见已变化，请刷新审阅。");
  const records = authorAttempts(input, team), last = records.at(-1);
  if (!last) throw new Error("暂未查到对应派工。请稍后刷新进度，避免重复发送。");
  if (expected && !records.some(({ message }) => message.id === expected.id && message.text === expected.text &&
      message.at === expected.at)) throw new Error("无法唯一匹配派工回执，请到原会话核对。");
  if (last.message.queued) return readAttempt(last, author, input);
  let events: SessionEvent[] | undefined;
  try {
    events = await transcript(token, input, signal);
  } catch (failure) {
    signal.throwIfAborted();
    if (!last.outcome || last.outcome === "pending") throw failure;
  }
  const current = published ? undefined : await latest(token, input, signal, fromChat).catch(() => undefined);
  signal.throwIfAborted();
  const versions = current?.versions ?? input.draft.versions ?? [];
  const resolved = fromChat && current ? { ...input, draft: current.draft } : undefined;
  const previous = records.map(record => readAttempt(record, author, resolved ?? input, events, versions));
  const result: AuthorProgress = { ...previous.pop()!, previous, resolved, changed: !!current?.changed,
    unavailable: !published && !current, evidenceProblem: events ? undefined : evidenceProblem };
  if (!events || published || result.unavailable || result.changed || result.newer || result.round?.answer ||
      !result.outcome || result.outcome === "pending" || result.outcome === "completed" ||
      versions[0]?.version !== target.version || versions[0]?.updated_at !== target.updated_at) return result;
  const hint = retryBarrier(records, author, input, events);
  if (hint) result.retryHint = hint;
  else if (response.proposal_followup_retry !== true) result.retryHint = "更新 ARIS 内核后可以在此续办。";
  else if (team.status !== "completed" || team.admin?.phase === "planning" || team.messages?.some(m => m.queued))
    result.retryHint = "原团队还有任务，结束后可刷新进度再续办。";
  else result.retryOf = last.message.id;
  return result;
}
