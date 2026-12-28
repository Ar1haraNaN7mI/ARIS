import { hasText, parseObject } from "../peerSources";
import { compareAt } from "../recordTime";
import {
  exactWorker, isDraftEvent, proposalActivities, verdictLabels, type ProposalRead, type ProposalReviewTarget,
} from "../proposalReviews";
import type { Team } from "../teamTypes";
import { authorAttempts } from "./authorAttempts";
import type { AuthorNotice } from "./authorRequest";
import type { BranchPlan } from "./branchTask";
import type { Actor } from "./memoryOrigins";

export type BranchVersion = { version: number; updated_at: string; actor: Actor };
export type BranchSubmission = {
  id: string; name: string; base_version: number; versions: BranchVersion[];
  merged_version?: number; branch_batch?: string;
};
export type BranchNote = {
  id: string; state: "current" | "changed" | "deleted" | "withdrawn" | "unavailable"; current_version?: number;
  drafts: BranchSubmission[];
};
export type BranchProgress = {
  workspace: string; team_id: string; branch: string; notes: BranchNote[]; other_drafts: number;
};
type Status = "missing" | "blocked" | "pending" | "revise" | "reviewed" | "merged" | "submitted";
type Review = { name: string; version: number; label: string; text?: string; tunnelId?: string; messageId?: string };
export type ProgressDraft = {
  draft: BranchSubmission; label: string; status: Status; author: string; agentId?: string; model?: string;
  reviews: Review[];
};
export type ProgressRow = { note: BranchNote; title: string; status: Status; label: string; drafts: ProgressDraft[] };

type Decision = Pick<ProgressRow, "status" | "label">;
type Activity = { row: ProposalRead; target: ProposalReviewTarget; event: Team["events"][number] };
const validVersion = (n: number | undefined): n is number => typeof n === "number" && Number.isSafeInteger(n) && n > 0;
const singleLine = (s: string) => hasText(s) && s === s.trim() && !/[\p{Cc}\u2028\u2029]/u.test(s);
export function validBranchTime(value: string) {
  if (!hasText(value) || !/^\d{4}-\d\d-\d\dT(?:[01]\d|2[0-3]):\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)$/.test(value) ||
      !Number.isFinite(Date.parse(value))) return false;
  // Date.parse normalizes February 30. Check the calendar day separately,
  // retaining the original zone and sub-millisecond precision for the RPC.
  const day = value.slice(0, 10);
  return new Date(day).toISOString().slice(0, 10) === day;
}
const blocked = (label: string): Decision => ({ status: "blocked", label });
const targetKey = (id: string, proposal: string, version: number, stamp: string, agent?: string, session?: string) =>
  JSON.stringify([id, proposal, version, stamp, agent, session]);
const noticeKey = (tunnel: string, message: string) => JSON.stringify([tunnel, message]);

// Index the team's ledger once, independent of the number of notes and versions.
// The shared verifier pairs reads with notices. A review event is not a second read.
function reviewIndex(team: Team) {
  const relevant = team.events.filter(e => isDraftEvent(e) || e.kind.startsWith("proposal_followup") ||
    e.kind === "proposal_retention_finished" || e.kind === "consultation_preserved");
  const ledger = { ...team, events: relevant };
  // Avoid replaying the retry ledger for every informal review. A candidate
  // message is only an index hint, never evidence that a dispatch occurred.
  const forwarded = new Set<string>();
  for (const message of team.messages ?? []) {
    if (!message.text?.includes("aris.proposal_followup.v1")) continue;
    const meta = parseObject(message.text.split("\n", 2)[1]);
    if (hasText(meta?.tunnel_id) && hasText(meta.message_id))
      forwarded.add(noticeKey(meta.tunnel_id, meta.message_id));
  }
  const index = new Map<string, Activity[]>();
  for (const [event, { action, target, row }] of proposalActivities(ledger)) {
    if (action === "proposal_read" && row.review) continue;
    const key = targetKey(target.id, target.proposal_id, target.version, target.updated_at,
      target.author_id, target.author_session_id);
    const entries = index.get(key) ?? [];
    entries.push({ row, target, event });
    index.set(key, entries);
  }
  return { index, ledger, forwarded };
}

// A notice merely informs the author. Only a verified forwarding chain can
// report work in progress, and even a completed consultation may leave the draft intact.
function followup({ row, target, event }: Activity, { ledger, forwarded }: ReturnType<typeof reviewIndex>): string | undefined {
  if (!row.review || row.review.verdict === "approve" ||
      !forwarded.has(noticeKey(row.review.tunnelId, row.review.messageId))) return;
  const notice: AuthorNotice = { teamId: ledger.id, target, stamp: "", read: { ...row, review: row.review } };
  try {
    const attempts = authorAttempts(notice, ledger), last = attempts.at(-1);
    if (!last) return;
    const first = attempts[0].startedAt;
    if (first !== undefined && first > ledger.events.indexOf(event) && !last.message.queued && last.outcome)
      return { pending: "原作者处理中", completed: "原作者已处理", interrupted: "处理中断",
        failed: "处理失败", cancelled: "处理已取消" }[last.outcome];
  } catch { /* A malformed retry must not hide the verified original opinion. */ }
  return "转交记录待核对";
}

function reviewState(items: Activity[], peer: boolean, newer: boolean): Decision {
  // Keep the full review history below, but use one latest verdict per peer,
  // matching the local planner even for two notices in the same millisecond.
  const latest = new Map<string, NonNullable<ProposalRead["review"]>>();
  const ambiguous = new Set<string>();
  for (const { row: { actorId, review } } of items) {
    if (!review) continue;
    const previous = latest.get(actorId);
    const delta = previous ? compareAt(review.at, previous.at) : 1;
    if (delta > 0) { latest.set(actorId, review); ambiguous.delete(actorId); }
    else if (delta === 0) ambiguous.add(actorId);
  }
  if (ambiguous.size) return blocked("审阅顺序待核对");
  const opinions = [...latest.values()].map(review => review.verdict);
  if (opinions.includes("approve") && opinions.some(kind => kind !== "approve"))
    return { status: "revise", label: "审阅有分歧" };
  if (opinions.includes("revise")) return { status: "revise", label: "建议修改" };
  if (opinions.includes("question")) return { status: "revise", label: "待澄清" };
  if (opinions.includes("approve")) return { status: "reviewed", label: "建议采纳" };
  if (items.length) return { status: peer ? "pending" : "submitted", label: "已查阅 · 暂无意见" };
  if (peer) return { status: "pending", label: newer ? "新稿待复审" : "待审阅" };
  return { status: "submitted", label: newer ? "已交新稿" : "已交稿" };
}

export function validBranchSubmission(draft: BranchSubmission, team: Pick<Team, "id">) {
  if (!singleLine(draft?.id) ||
      !hasText(draft.name) || !validVersion(draft.base_version) ||
      !Array.isArray(draft.versions) || !draft.versions.length ||
      (draft.merged_version !== undefined && (!validVersion(draft.merged_version) ||
        draft.merged_version <= draft.base_version)) ||
      (draft.branch_batch !== undefined && (!singleLine(draft.branch_batch) || !draft.merged_version))) return false;
  const owner = draft.versions.at(-1)?.actor;
  if (owner?.kind !== "agent" || owner.via !== "team" || owner.team_id !== team.id || !hasText(owner.session_id)) return false;
  let seenAgent = false;
  return draft.versions.every((v, index) => {
    if (v?.version !== draft.versions.length - index || !validBranchTime(v.updated_at)) return false;
    if (v.actor?.kind === "user") return !seenAgent && !v.actor.team_id && hasText(v.actor.via);
    seenAgent = true;
    return v.actor?.kind === "agent" && v.actor.via === "team" && v.actor.team_id === team.id &&
      (v.actor.agent_name === undefined || hasText(v.actor.agent_name)) &&
      (v.actor.agent_id === undefined || hasText(v.actor.agent_id)) &&
      v.actor.agent_id === owner.agent_id && v.actor.session_id === owner.session_id;
  });
}

function describeDraft(note: BranchNote, draft: BranchSubmission, peer: boolean,
    evidence: ReturnType<typeof reviewIndex>): ProgressDraft {
  const { ledger, index } = evidence;
  const latest = draft.versions[0];
  const actor = latest.actor;
  const user = actor.kind === "user";
  const worker = !user && exactWorker(ledger, actor.agent_id ?? "", actor.session_id ?? "");
  const admin = !user && actor.session_id === ledger.admin?.session_id;
  const author = user ? "用户" : actor.agent_name || (worker && worker.name) || actor.agent_id || (admin ? "ARIS" : "原作者");
  const reviews: Review[] = [];
  let current: Activity[] = [];
  for (const { version, updated_at, actor: writer } of draft.versions) {
    if (writer.kind !== "agent") continue;
    const rows = index.get(targetKey(note.id, draft.id, version, updated_at, writer.agent_id, writer.session_id)) ?? [];
    if (version === latest.version) current = rows;
    for (const activity of rows) {
      const { actorId, sessionId, review } = activity.row;
      const reader = exactWorker(ledger, actorId, sessionId)!;
      const name = reader.name && ledger.agents.some(a => a.id !== actorId && a.name === reader.name)
        ? reader.name + "（" + actorId + "）" : reader.name || actorId;
      const stage = followup(activity, evidence);
      reviews.push({ name, version, label: review ? [verdictLabels[review.verdict], stage].filter(Boolean).join(" · ")
        : "已查阅 · 暂无意见", ...(review && { text: review.text, tunnelId: review.tunnelId, messageId: review.messageId }) });
    }
  }
  let decision: Decision;
  if (draft.merged_version) decision = { status: "merged", label: "已合并至 v" + draft.merged_version };
  else if (user) decision = blocked("用户接手 · 待确认");
  else if (!worker && !admin) decision = blocked("原作者会话待核对");
  else if (admin && peer) decision = blocked("Admin 投稿 · 待确认");
  else if (note.current_version !== undefined && draft.base_version !== note.current_version)
    decision = blocked("正式版已更新");
  else decision = reviewState(current, peer, latest.version > 1);
  return { draft, ...decision, author, reviews, ...(worker && { agentId: worker.id }),
    ...(!user && hasText(actor.model) && { model: actor.model }) };
}

function summarize(note: BranchNote, drafts: ProgressDraft[]): Decision {
  if (note.state === "unavailable") return blocked("记忆记录待核对");
  if (note.state === "deleted") return blocked("记忆已删除");
  if (note.state === "withdrawn") return blocked("已移出或放弃");
  const active = drafts.filter(d => d.status !== "merged");
  if (drafts.length && !active.length) {
    const latest = drafts.reduce((v, d) => Math.max(v, d.draft.merged_version!), 0);
    if (note.current_version !== undefined && note.current_version < latest) return blocked("合并记录待核对");
    return { status: "merged", label: note.current_version && note.current_version > latest
      ? "已合并 · 后续有更新" : "已合并" };
  }
  if (note.state === "changed") return blocked("正式版已更新");
  if (!active.length) return { status: "missing", label: "未交稿" };
  for (const status of ["blocked", "revise", "pending", "submitted", "reviewed"] as const) {
    const row = active.find(d => d.status === status);
    if (row) return { status, label: (active.length < drafts.length ? "部分已合并 · " : "") + row.label };
  }
  return blocked("稿件待核对");
}

export function progressRows(team: Team, data: BranchProgress, plan: BranchPlan): ProgressRow[] {
  if (!hasText(team?.id) || team.archived || !Array.isArray(team.agents) || !Array.isArray(team.events) ||
      !hasText(data?.workspace) || data.team_id !== team.id || !hasText(data.branch) || data.branch !== plan.branch ||
      !Number.isSafeInteger(data.other_drafts) || data.other_drafts < 0 || !Array.isArray(data.notes))
    throw new Error("无法核对起草团队和分支，请刷新进度。");
  const notes = new Map<string, BranchNote | undefined>(plan.notes.map(n => [n.id, undefined]));
  if (notes.size !== plan.notes.length || !notes.size) throw new Error("起草清单缺失或重复。");
  const duplicate = new Set<string>();
  for (const note of data.notes) {
    if (!hasText(note?.id) || !notes.has(note.id)) throw new Error("分支进度超出本次起草范围。");
    if (notes.get(note.id)) duplicate.add(note.id);
    notes.set(note.id, note);
  }
  const activity = reviewIndex(team);
  return plan.notes.map(({ id, title }) => {
    const note = notes.get(id);
    if (!note || duplicate.has(id) || !["current", "changed", "deleted", "withdrawn", "unavailable"].includes(note.state) ||
        (note.current_version !== undefined && !validVersion(note.current_version)) ||
        !Array.isArray(note.drafts) || !note.drafts.every(d => validBranchSubmission(d, team)) ||
        new Set(note.drafts.map(d => d.id)).size !== note.drafts.length)
      return { note: { id, state: "unavailable", drafts: [] }, title, ...blocked("稿件记录待核对"), drafts: [] };
    const drafts = note.drafts.map(d => describeDraft(note, d, plan.peer, activity));
    return { note, title, ...summarize(note, drafts), drafts };
  });
}
