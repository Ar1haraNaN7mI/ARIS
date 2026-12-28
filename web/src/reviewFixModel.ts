import { rpc } from "./api";
import { followupPlan, type FollowupPlan } from "./ReviewFollowups";
import { nonempty, record } from "./resultDocument";

export const kinds = { revision: "修订", discussion: "协商", figure: "数字差异" };
export const statuses = {
  open: "可派发", sent: "已派发", running: "处理中", delivered: "已交回",
  interrupted: "执行中断", blocked: "暂不可派", waiting: "等待中",
};
export const recheckLabels = { resolved: "已解决", partial: "部分解决", pending: "仍待处理" };
export type FixRecheck = {
  state: keyof typeof recheckLabels; reason: string;
  turn_id: string; request_id: string; batch_id: string;
  path: string | null; line: number | null; quote: string | null; side?: "before" | "after" | null;
};
export type ReviewFix = {
  id: string; kind: keyof typeof kinds; agent_id: string; agent_name: string; session_id: string;
  profile_id: string; model: string | null; title: string; detail: string;
  status: keyof typeof statuses; reason: string | null;
  request_id: string | null; batch_id: string | null; turn_id: string | null;
  recheck?: FixRecheck | null;
};
type RawFix = Omit<ReviewFix, "recheck"> & { recheck?: unknown };
export type FixScope = { workspace: string; team_id: string; review_id: string };
export type FixPreview = FixScope & {
  preview_id: string | null; blocked: string | null; items: ReviewFix[]; followups?: FollowupPlan; skippedFigures?: number;
};

function belongsTo(value: unknown, scope: FixScope): value is Record<string, unknown> {
  return record(value) && value.workspace === scope.workspace && value.team_id === scope.team_id &&
    value.review_id === scope.review_id;
}

function nullable(value: unknown): value is string | null {
  return value === null || nonempty(value);
}

function isFix(row: unknown): row is RawFix {
  return record(row) && nonempty(row.id) && nonempty(row.kind) && Object.hasOwn(kinds, row.kind) &&
    nonempty(row.status) && Object.hasOwn(statuses, row.status) && nonempty(row.agent_id) &&
    nonempty(row.session_id) && typeof row.agent_name === "string" && nonempty(row.profile_id) &&
    nonempty(row.title) && nonempty(row.detail) && [row.model, row.reason, row.request_id, row.batch_id, row.turn_id].every(nullable) &&
    (row.status !== "open" || (row.request_id === null && row.batch_id === null && row.turn_id === null));
}

// Rechecks may arrive later than the delivery. A stale or malformed
// observation must not hide an otherwise valid dispatch or its receipt.
function checkedItem({ recheck, ...item }: RawFix): ReviewFix {
  if (item.status !== "delivered" || !item.turn_id || !item.request_id || !item.batch_id ||
      !record(recheck) || recheck.turn_id !== item.turn_id || recheck.request_id !== item.request_id ||
      recheck.batch_id !== item.batch_id || !nonempty(recheck.reason) ||
      (recheck.state !== "resolved" && recheck.state !== "partial" && recheck.state !== "pending") ||
      (recheck.side != null && recheck.side !== "before" && recheck.side !== "after") ||
      !nullable(recheck.path) || !nullable(recheck.quote) ||
      (recheck.line !== null && (typeof recheck.line !== "number" || !Number.isSafeInteger(recheck.line) || recheck.line < 1)))
    return item;
  return { ...item, recheck: {
    turn_id: item.turn_id, request_id: item.request_id, batch_id: item.batch_id,
    state: recheck.state, reason: recheck.reason, path: recheck.path, line: recheck.line, quote: recheck.quote,
    side: recheck.side,
  } };
}

function consistent(items: RawFix[]) {
  const authors = new Map<string, RawFix>();
  const sessions = new Map<string, string>();
  const requests = new Map<string, RawFix>();
  if (new Set(items.map(item => item.id)).size !== items.length) return false;
  for (const item of items) {
    const prior = authors.get(item.agent_id);
    if (prior && (prior.agent_name !== item.agent_name || prior.session_id !== item.session_id)) return false;
    const owner = sessions.get(item.session_id);
    if (owner && owner !== item.agent_id) return false;
    if (item.request_id) {
      const shared = requests.get(item.request_id);
      if (shared && (shared.agent_id !== item.agent_id || shared.batch_id !== item.batch_id ||
          shared.model !== item.model || shared.profile_id !== item.profile_id ||
          shared.turn_id !== item.turn_id || shared.status !== item.status)) return false;
      requests.set(item.request_id, item);
    }
    authors.set(item.agent_id, item);
    sessions.set(item.session_id, item.agent_id);
  }
  return true;
}

export async function loadFixes(token: string, scope: FixScope, signal: AbortSignal): Promise<FixPreview> {
  signal.throwIfAborted();
  const value = await rpc<unknown>(token, "teams/reviewFixes", scope, signal);
  signal.throwIfAborted();
  if (!belongsTo(value, scope) || !nullable(value.preview_id) || !nullable(value.blocked) ||
      !Array.isArray(value.items) || !value.items.every(isFix) || !consistent(value.items))
    throw new Error("清单与本次复盘或原作者记录不一致，请刷新进度。");
  return { ...scope, preview_id: value.preview_id, blocked: value.blocked,
    skippedFigures: typeof value.skipped_figures === "number" && Number.isSafeInteger(value.skipped_figures) &&
      value.skipped_figures > 0 ? value.skipped_figures : undefined,
    items: value.items.map(checkedItem), followups: followupPlan(value.followups) };
}

// Submit only IDs from the current preview, in original order. A receipt may
// group them by author, but must acknowledge every selected ID exactly once.
export async function sendFixes(token: string, scope: FixScope, preview: FixPreview,
  selected: Set<string>, signal: AbortSignal) {
  const { preview_id } = preview;
  const items = preview.items.filter(item => item.status === "open" && selected.has(item.id)).map(item => item.id);
  if (!belongsTo(preview, scope) || !preview_id || preview.blocked || !items.length || items.length !== selected.size)
    throw new Error("待派发的清单已变化，请刷新进度后重新选择。");
  signal.throwIfAborted();
  const result = await rpc<unknown>(token, "teams/applyReviewFixes", { ...scope, preview_id, items }, signal);
  signal.throwIfAborted();
  const expected = new Set(items);
  if (!belongsTo(result, scope) || result.preview_id !== preview_id || !nonempty(result.batch_id) ||
      !Array.isArray(result.items) || result.items.length !== items.length ||
      !result.items.every(id => nonempty(id) && expected.delete(id)) || expected.size)
    throw new Error("派发回执与本次复盘、预览或所选事项不一致。");
  return result.batch_id;
}
