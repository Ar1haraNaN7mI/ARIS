import type { Candidate, InboxAuthorReview, Note } from "./inboxItems";

export const reviewStates = {
  stopped: "未完成", pending: "处理中", newer: "已有新稿",
  changed: "正式版已更新", completed: "处理完成", archived: "团队已归档",
};
export const reviewResults = {
  failed: "处理失败", interrupted: "处理中断", cancelled: "已取消", pending: "处理中", completed: "处理完成",
};
export type ReviewState = keyof typeof reviewStates;
export type ReviewLink = { row: InboxAuthorReview; key: string; state: ReviewState; search: string };
const text = (v: unknown) => typeof v === "string" && !!v.trim();
const date = (v: string) => text(v) && Number.isFinite(Date.parse(v));

function validate(row: InboxAuthorReview, p: Candidate) {
  const actor = p.creator;
  return row && [row.dispatch_id, row.message_id, row.tunnel_id, row.author_id, row.reviewer_id,
    row.author_session_id, row.team_id].every(text) && row.author_id !== row.reviewer_id &&
    [row.author_name, row.team_name, row.reviewer_name].every(v => typeof v === "string") &&
    actor?.team_id === row.team_id && actor.agent_id === row.author_id && actor.session_id === row.author_session_id &&
    actor.kind === "agent" && actor.via === "team" && typeof row.archived === "boolean" &&
    (row.verdict === "revise" || row.verdict === "question") && Object.hasOwn(reviewResults, row.status) &&
    Number.isSafeInteger(row.attempts) && row.attempts > 0 && Number.isSafeInteger(row.version) &&
    row.version > 0 && (row.version < p.version || (row.version === p.version && row.updated_at === p.updated_at)) &&
    [row.at, row.updated_at, row.official_updated_at].every(date);
}

// Each opinion gets exactly one state. A failed consultation with a later
// draft belongs under the new draft, never in the unchanged work queue.
export function reviewLinks(p: Candidate, note: Note | undefined, warnings: Set<string>) {
  const rows = new Map<string, ReviewLink | null>();
  const warn = () => warnings.add("部分作者转交记录不完整，请刷新待审中心。");
  if (p.author_reviews === undefined) return [];
  if (!Array.isArray(p.author_reviews) || !note || note.deleted) { warn(); return []; }
  for (const row of p.author_reviews) {
    if (!validate(row, p)) { warn(); continue; }
    const key = JSON.stringify([row.team_id, row.tunnel_id, row.message_id]);
    if (rows.has(key)) { rows.set(key, null); warn(); continue; }
    const state = row.archived ? "archived" : row.version < p.version ? "newer"
      : row.official_updated_at !== note.updated_at ? "changed"
      : row.status === "completed" || row.status === "pending" ? row.status : "stopped";
    const search = [row.author_name, row.author_id, row.reviewer_name, row.reviewer_id, row.team_id, row.team_name,
      row.tunnel_id, row.message_id, row.dispatch_id, row.verdict === "question" ? "疑问" : "修改建议",
      reviewStates[state], reviewResults[row.status], "第 " + row.version + " 稿"].join(" ").toLocaleLowerCase();
    rows.set(key, { row, state, key, search });
  }
  return [...rows.values()].filter((r): r is ReviewLink => !!r);
}
