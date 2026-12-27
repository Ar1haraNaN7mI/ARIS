import { rpc } from "../api";
import type { Note } from "./inboxItems";
import type { ReviewCheck } from "./reviewCheck";

export const decisionLabels = {
  accepted: "已采纳", deferred: "暂缓", dismissed: "已驳回", completed: "已完成", reopened: "重新打开",
} as const;
export type DecisionStatus = keyof typeof decisionLabels;
export type DecisionEvent = {
  sequence: number; at: string; via: "panel" | "cli"; status: DecisionStatus; note?: string;
};
type Stamp = Pick<Note, "id" | "version" | "updated_at">;
export type DecisionFilter = { state: "all" | "pending" | "open" | DecisionStatus; query: string; focus?: string };
export const decisionKey = (note: Stamp, reviewedAt: string, checkId: string) =>
  JSON.stringify([note.id, note.version, note.updated_at, reviewedAt, checkId]);
export const isClosedDecision = (status?: DecisionStatus) => status === "completed" || status === "dismissed";
export type DecisionLog = Stamp & {
  reviewed_at: string; check: ReviewCheck; model: string; returned_model?: string | null; events: DecisionEvent[];
};
const present = (text: unknown): text is string => typeof text === "string" && !!text.trim();
const stamp = (value: unknown) => present(value) && Number.isFinite(Date.parse(value));
const sameList = (a: readonly unknown[], b: readonly unknown[]) =>
  Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((v, i) => v === b[i]);

export function sameReviewCheck(a: ReviewCheck, b: ReviewCheck) {
  return a.id === b.id && a.kind === b.kind && a.agent_id === b.agent_id && a.relation === b.relation &&
    a.role === b.role && a.conversation === b.conversation && a.reason === b.reason && a.action === b.action &&
    sameList(a.versions, b.versions) && sameList(a.files, b.files);
}

export function isDecisionLog(value: unknown): value is DecisionLog {
  if (!value || typeof value !== "object") return false;
  const { id, version, updated_at, reviewed_at, check, model, returned_model, events } = value as DecisionLog;
  if (!present(id) || !Number.isSafeInteger(version) || version < 2 || !stamp(updated_at) || !stamp(reviewed_at) ||
      !present(model) || (returned_model != null && typeof returned_model !== "string") ||
      !present(check?.id) || !present(check.conversation) || !present(check.role) ||
      (check.agent_id != null && !present(check.agent_id)) || !present(check.reason) || !present(check.action) ||
      !Array.isArray(check.files) || !check.files.every(present) || !Array.isArray(check.versions) ||
      !check.versions.length || !check.versions.every(v => Number.isSafeInteger(v) && v > 0 && v < version)) return false;
  if (check.kind === "answer") {
    if (check.versions.length !== 1 || !["cited", "searched", "result"].includes(check.relation)) return false;
  } else if (check.kind !== "delivery" || !check.agent_id || !["direct", "downstream"].includes(check.relation))
    return false;
  return Array.isArray(events) && events.length > 0 && events.every((e, i) =>
    e?.sequence === i + 1 && stamp(e.at) && (e.via === "panel" || e.via === "cli") &&
    typeof e.status === "string" && Object.hasOwn(decisionLabels, e.status) && (i > 0 || e.status !== "reopened") &&
    (e.note === undefined || present(e.note)));
}

const stale = "处理记录与当前建议不一致，请刷新后核对。";

export async function saveReviewDecision(token: string, workspace: string, head: Stamp, reviewed_at: string,
  check: ReviewCheck, previous: DecisionLog | undefined, status: DecisionStatus, note: string, signal: AbortSignal) {
  const { id, version, updated_at } = head;
  const matches = (item: DecisionLog) => isDecisionLog(item) && item.id === id && item.version === version &&
    item.updated_at === updated_at && item.reviewed_at === reviewed_at && sameReviewCheck(item.check, check);
  if (!workspace || !token || !present(id) || !stamp(updated_at) || !stamp(reviewed_at) || !present(check.id) ||
      (previous && !matches(previous)) || (!previous && status === "reopened") || !Object.hasOwn(decisionLabels, status))
    throw new Error(stale);
  const pointer = { id, version, updated_at, reviewed_at, check_id: check.id };
  const expected_sequence = previous?.events.length ?? 0;
  const comment = note.trim();
  signal.throwIfAborted();
  const result = await rpc<{ workspace: string; decision: DecisionLog }>(token, "projectMemory/decideReview",
    { pointer, expected_sequence, status, ...(comment && { note: comment }) }, signal);
  signal.throwIfAborted();
  if (result?.workspace !== workspace) throw new Error("项目已切换，请重新打开更新中心。");
  const log = result.decision;
  if (!matches(log) || log.events.length !== expected_sequence + 1 ||
      (previous && (previous.model !== log.model || (previous.returned_model ?? null) !== (log.returned_model ?? null) ||
        previous.events.some((event, i) => {
          const item = log.events[i];
          return event.at !== item.at || event.status !== item.status || event.via !== item.via || event.note !== item.note;
        })))) throw new Error(stale);
  const last = log.events[expected_sequence];
  if (last.status !== status || last.via !== "panel" || (last.note ?? "") !== comment) throw new Error(stale);
  return log;
}
