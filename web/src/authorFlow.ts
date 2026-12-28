import type { DraftView } from "./draftPresentation";
import { hasText, parseObject } from "./peerSources";
import { exactWorker } from "./proposalReviews";
import { authorAttempts } from "./settings/authorAttempts";
import { dispatchedInput, type AuthorNotice, type TeamMessage } from "./settings/authorRequest";
import type { Team, TeamAgent } from "./teamTypes";
import type { SessionEvent } from "./types";

export type AuthorFlow = {
  messageId: string; author: TeamAgent;
  action: "author_request" | "author_retry" | "author_done" | "author_stopped";
  title: string; detail: string; failed: boolean;
  review: { tunnelId: string; messageId: string };
  latest?: { notice: AuthorNotice; message: TeamMessage };
};

const outcome = { completed: "处理完成", failed: "处理失败", interrupted: "处理中断", cancelled: "已取消" };
const reviewKey = (tunnel: string, message: string) => JSON.stringify([tunnel, message]);

// Use the same notice and attempt verification as the proposal editor.
// An internal event by itself never supplies a recipient or tunnel link.
export function authorFlow(team: Team, drafts: Map<Team["events"][number], DraftView>) {
  const rows = new Map<number, AuthorFlow>();
  const mirrors = new Set<number>();
  const requests = new Map<string, TeamMessage>();
  const authorBrief = (event: SessionEvent, agent: TeamAgent) => {
    if (!requests.size || event.type !== "user_message" || !event.text?.includes("aris.proposal_followup.v1")) return false;
    const packet = parseObject(event.text.trimEnd().split("\n").at(-1));
    if (packet?.type !== "aris.brief" || packet.agent_id !== agent.id ||
        !Array.isArray(packet.instructions) || packet.instructions.length !== 1) return false;
    const row = packet.instructions[0];
    const request = requests.get(row?.id);
    return !!request && request.agent_id === agent.id && row.source === "user" && row.to === agent.id &&
      row.at === request.at && row.text === request.text;
  };
  const projection = { rows, mirrors, authorBrief };
  if (!team.messages?.length || !team.events.some(e => e.kind === "proposal_followup")) return projection;
  const candidates = new Set<string>();
  for (const message of team.messages) {
    if (!message.text?.includes("aris.proposal_followup.v1")) continue;
    const meta = parseObject(message.text.split("\n", 2)[1]);
    if (hasText(meta?.tunnel_id) && hasText(meta.message_id))
      candidates.add(reviewKey(meta.tunnel_id, meta.message_id));
  }
  for (const view of drafts.values()) {
    const { target, row } = view, { review } = row;
    if (view.action !== "review_draft" || !review || !candidates.has(reviewKey(review.tunnelId, review.messageId))) continue;
    const author = exactWorker(team, target.author_id, target.author_session_id);
    if (!author) continue;
    const input: AuthorNotice = { target, teamId: team.id, stamp: "", read: { ...row, review } };
    let attempts;
    try { attempts = authorAttempts(input, team); } catch { continue; }
    for (const [i, attempt] of attempts.entries()) {
      const { startedAt, finishedAt, message, route, routeAt } = attempt;
      if (startedAt === undefined || message.queued) continue;
      requests.set(message.id, message);
      if (routeAt !== undefined) mirrors.add(routeAt);
      const selected = route && `本次选用 ${route.model} · 档案 ${route.profileId}`;
      const tag = `第 ${target.version} 稿` + (i ? ` · 第 ${i + 1} 次` : "");
      const base = { author, messageId: message.id, review: { tunnelId: review.tunnelId, messageId: review.messageId } };
      const purpose = review.verdict === "question" ? "答疑" : "核对修改建议";
      const notice = i === attempts.length - 1 ? dispatchedInput(input, message) : undefined;
      const latest = notice && { notice, message };
      rows.set(startedAt, { ...base, action: i ? "author_retry" : "author_request", failed: false,
        latest: finishedAt === undefined ? latest : undefined,
        title: `${i ? "续办审阅" : "转交审阅"} · ${tag}`,
        detail: [purpose, selected, review.text].filter(Boolean).join("\n") });
      const before = startedAt - (i ? 2 : 1), mirror = team.events[before];
      if (mirror?.kind === "user_message" && mirror.agent_id === author.id && mirror.message === message.text)
        mirrors.add(before);
      if (team.events[startedAt + 1]?.kind === "messages_applied" && !team.events[startedAt + 1].agent_id)
        mirrors.add(startedAt + 1);
      if (finishedAt === undefined || !attempt.outcome || attempt.outcome === "pending") continue;
      const success = attempt.outcome === "completed";
      rows.set(finishedAt, { ...base, action: success ? "author_done" : "author_stopped", failed: !success,
        latest,
        title: `${outcome[attempt.outcome]} · ${tag}`,
        detail: [`${purpose} · 原交付已保留`, selected, attempt.error].filter(Boolean).join("\n") });
    }
  }
  for (const [i, event] of team.events.entries()) {
    if (event.kind !== "consultation_preserved") continue;
    const proof = parseObject(event.message);
    if (hasText(proof?.message_id) && hasText(event.agent_id) &&
        requests.get(proof.message_id)?.agent_id === event.agent_id) mirrors.add(i);
  }
  return projection;
}
