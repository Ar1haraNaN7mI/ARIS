import { rpc } from "./api";
import { comparable, nonempty, record } from "./resultDocument";
import { checkScope, mismatch, revisionLocator } from "./revisionLookup";
import { revisionFragments, type Fragment } from "./revisionFragments";
import type { Dispatch } from "./revisionHistoryModel";
import type { ResultDocument } from "./ResultChanges";

export const labels = {
  located: "在改动中找到引文", retained: "两稿都有这段文字", unchanged: "另一稿也有该引文",
  multiple: "引文在稿件中重复", path: "交付清单中没有此文件", missing: "未核对到引文",
  pending: "作者待确认", unknown: "需手动核对",
};
export type Annotation = {
  state: keyof typeof labels; statement?: string; path: string | null;
  focus?: { id: string; side: "before" | "after"; quote: string; line: number };
};
export type Comparison = {
  before: ResultDocument; after: ResultDocument; fragments: Fragment[]; entries: Annotation[];
  beforeNotes?: string; afterNotes?: string;
};

function verifyPlan(dispatch: Dispatch, plan: unknown) {
  const { result_id, published_turn, publisher } = dispatch.items[0].thread.binding;
  let heading: unknown;
  try { heading = JSON.parse(dispatch.message.split(/\r?\n/, 2)[1]).review_heading; }
  catch { throw new Error(mismatch); }
  if (!record(plan) || plan.session_id !== publisher.session_id || plan.result_id !== result_id ||
      plan.published_turn !== published_turn || plan.current_id !== dispatch.currentId ||
      plan.current_turn !== dispatch.currentTurn || plan.instruction !== dispatch.instruction ||
      !Array.isArray(plan.items) || plan.items.length !== dispatch.items.length ||
      plan.review_heading !== heading || (heading !== undefined && (!nonempty(heading) ||
        !/^## 修订说明 · [a-f0-9]{12}$/.test(heading)))) throw new Error(mismatch);
  for (const [i, row] of plan.items.entries()) {
    const { thread, note } = dispatch.items[i];
    if (!record(row) || row.tunnel_id !== thread.id || row.reader_turn !== thread.binding.reader_turn ||
        row.message_id !== thread.messages.at(-1)!.id || row.reply_id !== thread.messages.at(-2)!.id ||
        row.question_id !== thread.messages.at(-3)!.id || row.note !== note) throw new Error(mismatch);
  }
  return heading;
}

// The RPC always returns both complete answers. Only hide the matched
// appendix from location searches, and expose it separately in the UI.
function split(doc: ResultDocument, line: unknown, expected?: string) {
  if (line === null) return { body: doc, notes: undefined };
  if (typeof line !== "number" || !Number.isSafeInteger(line) || line < 1) throw new Error(mismatch);
  const pieces = doc.text.split("\n");
  const heading = pieces[line - 1]?.trimEnd();
  if (!heading || !/^## 修订说明 · [a-f0-9]{12}$/.test(heading) ||
      (expected !== undefined && expected !== heading)) throw new Error(mismatch);
  let end = line - 1;
  while (end && (pieces[end - 1] === "" || pieces[end - 1] === "\r")) end--;
  const text = pieces.slice(0, end).join("\n").replace(/\r$/, "");
  return { body: { ...doc, text }, notes: pieces.slice(line - 1).join("\n") };
}

function source(doc: ResultDocument, path: string | null) {
  return path === null ? doc.text : doc.files.find(f => f.path === path)?.text;
}

function annotation(row: unknown, index: number, fragments: Fragment[], before: ResultDocument,
  after: ResultDocument, statements: Map<number, string | undefined>): Annotation {
  if (!record(row) || row.number !== index + 1 || typeof row.state !== "string" || !Object.hasOwn(labels, row.state) ||
      (row.path !== undefined && !nonempty(row.path)) || (row.statement !== undefined && !nonempty(row.statement)))
    throw new Error(mismatch);
  const base: Annotation = { state: row.state as Annotation["state"], path: row.path ?? null, statement: row.statement };
  if (base.statement && base.statement !== statements.get(index + 1))
    throw new Error(mismatch);
  if (base.state !== "located" && base.state !== "retained") return base;
  const { side, quote, line } = row;
  const parsed = base.statement?.match(/^(已修改|已删除|已符合) · (.+?) · 「(.+?)」 · (.+)$/);
  const target = parsed?.[2];
  const path = target === "正文" ? null : target?.replace(/^`(.*)`$/, "$1");
  if (!parsed || row.status !== parsed[1] || path !== base.path || !nonempty(quote) || parsed[3] !== quote ||
      (base.state === "retained" && side !== "after") ||
      (side !== "before" && side !== "after") || typeof line !== "number" || !Number.isSafeInteger(line) || line < 1 ||
      (side === "before" ? row.status !== "已删除" : row.status !== (base.state === "retained" ? "已符合" : "已修改")))
    throw new Error(mismatch);
  const text = source(side === "after" ? after : before, base.path);
  const other = source(side === "before" ? after : before, base.path);
  const position = text?.indexOf(quote) ?? -1;
  if (text === undefined || position < 0 || text.indexOf(quote, position + 1) !== -1 ||
      (other?.includes(quote) ?? false) !== (base.state === "retained") ||
      text.slice(0, position).split(/\r\n?|\n/).length !== line) throw new Error(mismatch);
  if (base.state === "retained") return base;
  const hit = fragments.find(f => f.path === base.path && f[side] && f[side].start <= line && f[side].end >= line &&
    f[side].text.includes(quote));
  if (!hit) throw new Error(mismatch);
  return { ...base, focus: { id: hit.id, side, quote, line } };
}

export async function compareDispatch(token: string, workspace: string, dispatch: Dispatch,
  turn: string, signal: AbortSignal): Promise<Comparison> {
  const scope = revisionLocator(workspace, dispatch);
  if (!nonempty(turn) || turn === dispatch.currentTurn) throw new Error(mismatch);
  signal.throwIfAborted();
  const data = await rpc<unknown>(token, "teams/revisionChanges", { ...scope, delivered_turn: turn }, signal);
  signal.throwIfAborted();
  checkScope(data, scope);
  const heading = verifyPlan(dispatch, data.plan);
  const before = comparable(data.before), after = comparable(data.after);
  const review = data.review;
  if (!before || !after || data.delivered_turn !== turn || after.result.turn_id !== turn ||
      before.result.turn_id !== dispatch.currentTurn || before.result.result_id !== dispatch.currentId ||
      after.result.result_id === dispatch.currentId ||
      [before, after].some(({ result: r }) => r.team_id !== scope.team_id || r.agent_id !== scope.agent_id ||
        r.session_id !== scope.session_id || !r.result_id.startsWith(scope.team_id + ".")) ||
      !record(review) || !Array.isArray(review.entries) || review.entries.length !== dispatch.items.length ||
      (heading === undefined && review.after_header !== null)) throw new Error(mismatch);
  const old = split(before, review.before_header), next = split(after, review.after_header, heading);
  const fragments = revisionFragments(old.body, next.body);
  const statements = new Map<number, string | undefined>();
  for (const line of next.notes?.split("\n") ?? []) {
    const item = /^(\d+)\. (.+)$/.exec(line.trim());
    if (!item) continue;
    const n = Number(item[1]);
    statements.set(n, statements.has(n) || item[1] !== String(n) ? undefined : item[2]);
  }
  const entries = review.entries.map((entry, i) => annotation(entry, i, fragments, old.body, next.body, statements));
  return { before, after, fragments, entries, beforeNotes: old.notes, afterNotes: next.notes };
}
