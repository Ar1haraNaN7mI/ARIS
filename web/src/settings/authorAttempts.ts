import { hasText, parseObject } from "../peerSources";
import { exactWorker } from "../proposalReviews";
import type { Team } from "../teamTypes";
import { authorDispatches, type AuthorNotice, type TeamMessage } from "./authorRequest";

export type AuthorOutcome = "pending" | "completed" | "failed" | "cancelled" | "interrupted";
export type AttemptRecord = {
  message: TeamMessage; outcome?: AuthorOutcome; error?: string; usageTurn?: string;
  receipt?: Record<string, unknown>; retryable: boolean;
  startedAt?: number; finishedAt?: number;
  route?: { originalProfileId: string; profileId: string; model: string };
  routeAt?: number;
};

const mismatch = "本次转交的处理回执不一致，请刷新记录或到原会话核对。";
const unique = "无法唯一匹配派工回执，请到原会话核对。";
const stopped = (value: unknown) => value === "failed" || value === "cancelled";

function verify(condition: unknown, reason = mismatch): asserts condition {
  if (!condition) throw new Error(reason);
}

// Team status and the author's current task describe the retained delivery.
// Identify each attempt by its own server marker, then follow explicit links
// in ledger order. Neither equal text nor a later timestamp proves a retry.
export function authorAttempts(input: AuthorNotice, team: Team): AttemptRecord[] {
  const messages = authorDispatches(input, team);
  if (!messages.length) return [];
  const author = exactWorker(team, input.target.author_id, input.target.author_session_id);
  verify(author && Array.isArray(team.events));
  const ids = new Set(messages.map(m => m.id));
  verify(ids.size === messages.length && team.messages?.filter(m => ids.has(m.id)).length === ids.size, unique);
  const records: AttemptRecord[] = messages.map(message => ({ message, retryable: false }));
  const turns = new Set<string>();
  let index = 0;
  let link = false;
  let started = false;
  let turn: Record<string, unknown> | undefined;
  let preserved = false;
  const reset = () => { link = started = preserved = false; turn = undefined; index++; };
  for (const [i, event] of team.events.entries()) {
    const { kind } = event;
    if (!["proposal_followup", "proposal_followup_retry", "proposal_followup_turn", "proposal_followup_route",
      "proposal_retention_finished", "consultation_preserved"].includes(kind)) continue;
    const data: Record<string, unknown> | undefined =
      kind === "proposal_followup" ? { message_id: event.message } : parseObject(event.message);
    if (!data) continue;
    if (!hasText(data.message_id) || !ids.has(data.message_id)) {
      verify(kind !== "proposal_followup_retry" || !hasText(data.retry_of) || !ids.has(data.retry_of), unique);
      continue;
    }
    const current = records[index];
    verify(current && event.agent_id === author.id && data.message_id === current.message.id);
    if (kind === "proposal_followup_retry") {
      const prior = records[index - 1];
      verify(!started && !link && prior?.retryable && data.retry_of === prior.message.id &&
        current.message.text === prior.message.text, unique);
      link = true;
      continue;
    }
    if (kind === "proposal_followup") {
      verify(!started && link === (index > 0));
      started = true;
      current.startedAt = i;
      current.outcome = "pending";
      continue;
    }
    // Older clients logged a consultation, but no retention or turn marker.
    if (kind === "consultation_preserved") { preserved = true; continue; }
    verify(started && data.session_id === author.session_id);
    if (kind === "proposal_followup_route") {
      verify(!turn && !preserved && !current.route && hasText(data.original_profile_id) &&
        hasText(data.profile_id) && hasText(data.model));
      current.route = { originalProfileId: data.original_profile_id, profileId: data.profile_id, model: data.model };
      current.routeAt = i;
      continue;
    }
    if (kind === "proposal_followup_turn") {
      verify(!turn && hasText(data.task_id) && hasText(data.run_id) && hasText(data.turn_id) &&
        !turns.has(data.turn_id));
      turn = data;
      current.usageTurn = data.turn_id;
      turns.add(data.turn_id);
      continue;
    }
    const { status, task_id, run_id, retained_task_id, retained_run_id, turn_id } = data;
    verify((data.team_id === undefined || data.team_id === team.id) &&
      (data.subagent_id === undefined || data.subagent_id === author.subagent_id) &&
      hasText(retained_task_id) && hasText(retained_run_id) &&
      (status === "completed" || status === "failed" || status === "cancelled" || status === "interrupted") &&
      (status !== "completed" || (hasText(task_id) && hasText(run_id))) &&
      (task_id == null || (hasText(task_id) && task_id !== retained_task_id)) &&
      (run_id == null || (hasText(run_id) && run_id !== retained_run_id)) &&
      (turn_id == null || hasText(turn_id)) && (!turn || (task_id === turn.task_id && run_id === turn.run_id &&
        (turn_id == null || turn_id === turn.turn_id))));
    if (!turn && hasText(turn_id)) {
      verify(!turns.has(turn_id));
      current.usageTurn = turn_id;
      turns.add(turn_id);
    }
    current.receipt = data;
    current.finishedAt = i;
    current.outcome = status;
    if (hasText(data.error)) current.error = data.error;
    current.retryable = !preserved && !current.message.queued && status !== "completed" && turn_id == null &&
      data.team_id === team.id && hasText(data.subagent_id) && data.subagent_id === author.subagent_id &&
      (task_id == null ? data.task_state == null && run_id == null && data.run_state == null :
        stopped(data.task_state) && (run_id == null ? data.run_state == null : stopped(data.run_state)));
    const first = records[0].receipt!;
    verify(first.retained_task_id === retained_task_id && first.retained_run_id === retained_run_id);
    reset();
  }
  // One unmarked legacy request can be inspected. It cannot authorize a
  // second dispatch. All later attempts require an unbroken server chain.
  verify(index === records.length || (index + 1 === records.length && (index === 0 || started)), unique);
  return records;
}
