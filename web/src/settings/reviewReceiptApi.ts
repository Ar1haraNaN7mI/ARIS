import { rpc } from "../api";
import { phases, states, type AcceptedReview } from "./queuePlan";
import type { DeliverySnapshot } from "./ReviewDeliveryDiff";
import type { DecisionLog } from "./reviewDecision";

type Pointer = AcceptedReview["pointer"];
export type ReviewBatch = {
  id: string; team_id: string; team_name: string; agent_id: string; role: string;
  created_at: string; updated_at: string; sequence: number; resumed_from: string | null;
  status: keyof typeof phases; team_status: keyof typeof states; roles: number;
  before_available: boolean; after_available: boolean;
};
type Envelope = { workspace: string; pointer: Pointer };
type BatchList = Envelope & { incomplete: boolean; batches: ReviewBatch[] };
type Delivery = Envelope & {
  batch: ReviewBatch; before: DeliverySnapshot | null; after: DeliverySnapshot | null;
};
const stamp = (s: unknown) => typeof s === "string" && Number.isFinite(Date.parse(s));
const id = (s: unknown): s is string => typeof s === "string" && !!s.trim() && !/\s/.test(s);
const stale = "批次与原建议或交付记录不一致，请刷新派工记录。";
export const activeBatch = (batch: ReviewBatch) => batch.status === "running" || batch.status === "stopping";

function pointerFor(log: DecisionLog): Pointer {
  const { id, version, updated_at, reviewed_at, check } = log;
  return { id, version, updated_at, reviewed_at, check_id: check.id };
}

function related(result: Envelope, workspace: string, pointer: Pointer) {
  const p = result?.pointer;
  return result?.workspace === workspace && p?.id === pointer.id && p.version === pointer.version &&
    p.updated_at === pointer.updated_at && p.reviewed_at === pointer.reviewed_at && p.check_id === pointer.check_id;
}

function matches(batch: ReviewBatch, log: DecisionLog) {
  return !!batch && id(batch.id) && id(batch.team_id) && batch.agent_id === log.check.agent_id &&
    batch.role === log.check.role && typeof batch.team_name === "string" &&
    Object.hasOwn(phases, batch.status) && Object.hasOwn(states, batch.team_status) &&
    (activeBatch(batch) || !["pending", "running"].includes(batch.team_status)) &&
    (batch.resumed_from === null || (id(batch.resumed_from) && batch.id !== batch.resumed_from)) &&
    Number.isSafeInteger(batch.roles) && batch.roles > 0 && stamp(batch.created_at) && stamp(batch.updated_at) &&
    typeof batch.before_available === "boolean" && typeof batch.after_available === "boolean" &&
    log.events.some(e => e.sequence === batch.sequence && e.status === "accepted" && Date.parse(e.at) <= Date.parse(batch.created_at));
}

export async function readReviewBatches(token: string, workspace: string, log: DecisionLog, signal: AbortSignal) {
  const pointer = pointerFor(log);
  signal.throwIfAborted();
  const value = await rpc<BatchList>(token, "projectMemory/reviewBatches", pointer, signal);
  signal.throwIfAborted();
  if (!related(value, workspace, pointer) || typeof value.incomplete !== "boolean" || !Array.isArray(value.batches))
    throw new Error(stale);
  // Isolate invalid or ambiguous rows without hiding other verified receipts.
  const ids = new Map<string, number>();
  for (const b of value.batches) if (id(b?.id)) ids.set(b.id, (ids.get(b.id) ?? 0) + 1);
  const batches = value.batches.filter(b => matches(b, log) && ids.get(b.id) === 1);
  if (value.batches.length && !batches.length) throw new Error(stale);
  return { ...value, batches, incomplete: value.incomplete || batches.length !== value.batches.length };
}

// Passive timeline reads are side-effect free. On explicit refresh, use
// the normal queue status check to reconcile a terminated controller first.
export async function syncRunningBatch(token: string, workspace: string, signal: AbortSignal) {
  const { queue } = await rpc<{ queue: { workspace: string } | null }>(token, "teams/refreshQueue", {}, signal);
  signal.throwIfAborted();
  if (queue !== null && queue?.workspace !== workspace) throw new Error(stale);
}

function snapshot(value: DeliverySnapshot | null, available: boolean) {
  if (!available) return value === null;
  if (!value || !stamp(value.at) || typeof value.text !== "string" ||
    !Array.isArray(value.files) || !Array.isArray(value.artifacts) || value.files.length !== value.artifacts.length ||
    new Set(value.files).size !== value.files.length) return false;
  return value.artifacts.every((f, i) => f && typeof f.path === "string" && f.path.trim() && value.files[i] === f.path &&
    typeof f.text === "string" && Number.isSafeInteger(f.size_bytes) && f.size_bytes >= 0 &&
    typeof f.sha256 === "string" && /^[a-f0-9]{64}$/.test(f.sha256));
}

// A revision-level disclosure identifies an exact team dispatch. The role and
// its acceptance event still have to match the original history entry. The
// per-role view can additionally pin the exact sequence and planned count.
export type Dispatch = Pick<ReviewBatch, "id" | "team_id" | "team_name" | "created_at" | "updated_at" |
  "resumed_from" | "status" | "team_status"> & { published: true };
export async function readReviewDelivery(token: string, workspace: string, log: DecisionLog,
  batch: ReviewBatch | Dispatch, signal: AbortSignal) {
  const pointer = pointerFor(log);
  signal.throwIfAborted();
  const value = await rpc<Delivery>(token, "projectMemory/reviewDelivery", { pointer, batch_id: batch.id }, signal);
  signal.throwIfAborted();
  const row = value?.batch;
  if (!related(value, workspace, pointer) || !matches(row, log) || row.id !== batch.id || row.team_id !== batch.team_id ||
      row.team_name !== batch.team_name || row.created_at !== batch.created_at || row.updated_at !== batch.updated_at ||
      row.resumed_from !== batch.resumed_from || row.status !== batch.status || row.team_status !== batch.team_status ||
      (!("published" in batch) && (row.sequence !== batch.sequence || row.roles !== batch.roles ||
        (!batch.before_available && row.before_available) || (!batch.after_available && row.after_available))) ||
      !snapshot(value.before, row.before_available) || !snapshot(value.after, row.after_available)) throw new Error(stale);
  return value;
}
