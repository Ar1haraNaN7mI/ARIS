import { objectValue, parseObject } from "./peerSources";
import { authorFlow } from "./authorFlow";
import { proposalActivities, verdictLabels, type ProposalRead, type ProposalReviewTarget } from "./proposalReviews";
import type { Team, TunnelMessage } from "./teamTypes";

export const missingDraft = "方案记录不完整，无法核对具体稿次和参与者。";
export type DraftView = {
  action: "read_draft" | "review_draft"; target: ProposalReviewTarget; row: ProposalRead;
  title: string; detail: string; label: string;
};

export function taggedOpinion(message: TunnelMessage) {
  return message.kind === "notice" && (objectValue(message.data)?.type === "aris.proposal_review" ||
    parseObject(message.data_json)?.type === "aris.proposal_review");
}

// The local event and the author's notification are two views of one review.
// Only the verified pair can supply a verdict or an exact navigation target.
export function draftPresentation(team: Team) {
  const events = new Map<Team["events"][number], DraftView>();
  const notices = new Map<string, DraftView>();
  const names = new Map(team.agents.map(a => [a.id, a.name || a.id]));
  for (const [event, { target, row, action }] of proposalActivities(team)) {
    const actor = names.get(row.actorId), author = names.get(target.author_id);
    const review = action === "proposal_review" ? row.review : undefined;
    const label = review ? `第 ${target.version} 稿 · ${verdictLabels[review.verdict]}` : `第 ${target.version} 稿`;
    const title = review ? `${actor} → ${author} · 方案审阅 · ${label}` : `${actor} 查阅了 ${author} 的记忆方案 · ${label}`;
    const detail = [title, review?.text, review && "已通知作者，方案由用户决定是否合并。"].filter(Boolean).join("\n");
    const view: DraftView = { action: review ? "review_draft" : "read_draft", target, row, title, detail, label };
    events.set(event, view);
    if (review) notices.set(JSON.stringify([review.tunnelId, review.messageId]), view);
  }
  return { events, ...authorFlow(team, events), opinion: (tunnel: string, message: TunnelMessage) =>
    notices.get(JSON.stringify([tunnel, message.id])) };
}
export type DraftPresentation = ReturnType<typeof draftPresentation>;
