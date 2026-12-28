import { exactWorker, verdictLabels } from "./proposalReviews";
import { hasText, objectValue } from "./peerSources";
import type { ProgressRow } from "./settings/branchProgressModel";
import type { BranchPlan } from "./settings/branchTask";
import type { Team } from "./teamTypes";

export const branchActions = {
  draft: ["补交", "create"], review: ["交叉审阅", "review_draft"], clarify: ["原作者澄清", "question"],
  revise: ["核对修改建议", "review_followup"], dispute: ["核对分歧", "result_threads"],
} as const;

type Seat = { agent_id: string; profile_id: string; active_key: number; active_model: number };
type Opinion = {
  reviewer_id: string; verdict: keyof typeof verdictLabels; tunnel_id: string; message_id: string; forwarded: boolean;
};
type Step = {
  kind: keyof typeof branchActions; id: string;
  official_updated_at?: string; proposal_id?: string; version?: number; updated_at?: string;
  author_id?: string; opinions: Opinion[]; seat?: Seat;
};
export type Schedule = {
  workspace: string; team_id: string; branch: string; guard: string; steps: Step[];
};
type Item = {
  kind: Step["kind"]; title: string; draft?: string; opinions: string[]; seat?: Seat; assignee?: string;
};
export type Preview = { guard: string; items: Item[] };

function check(valid: unknown): asserts valid {
  if (!valid) throw new Error("分工和当前投稿记录不一致，请刷新投稿进度后重新查看。");
}

// Render trusted titles and role names from the open board. Keep the original
// server order intact: filtering one invalid item would shift every later index.
export function schedulePreview(data: Schedule, workspace: string, team: Team, plan: BranchPlan,
    rows: ProgressRow[]): Preview {
  check(data?.workspace === workspace && data.team_id === team.id && data.branch === plan.branch &&
    typeof data.guard === "string" && /^[a-f0-9]{64}$/.test(data.guard) && Array.isArray(data.steps));
  const notes = new Map(rows.map(row => [row.note.id, row]));
  const originals = new Map(plan.notes.map(n => [n.id, n.updated_at]));
  const seen = new Set<string>();
  function name(id: string, profile?: string) {
    const member = team.agents.find(a => a.id === id);
    check(member && exactWorker(team, id, member.session_id ?? "") &&
      (profile === undefined || (hasText(profile) && profile === member.profile_id)));
    return member.name && team.agents.some(a => a.id !== id && a.name === member.name)
      ? member.name + "（" + id + "）" : member.name || id;
  }
  const items = data.steps.map<Item>(step => {
    const row = notes.get(step?.id), key = JSON.stringify([step?.id, step?.proposal_id]);
    check(row?.note.state === "current" && !seen.has(key) && Array.isArray(step.opinions) &&
      (step.official_updated_at === undefined || step.official_updated_at === originals.get(row.note.id)));
    seen.add(key);
    const { kind, seat, opinions, author_id, version } = step;
    const item: Item = { kind, title: row.title, opinions: [] };
    if (seat !== undefined) {
      check(hasText(seat?.profile_id) && Number.isSafeInteger(seat.active_model) &&
        Number.isSafeInteger(seat.active_key) && seat.active_model >= 0 && seat.active_model <= seat.active_key);
      item.assignee = name(seat.agent_id, seat.profile_id);
      item.seat = seat;
    }
    if (kind === "draft") {
      check(row.status === "missing" && !opinions.length && step.proposal_id === undefined &&
        author_id === undefined && version === undefined && step.updated_at === undefined);
      return item;
    }
    const entry = row.drafts.find(d => d.draft.id === step.proposal_id);
    check(entry && hasText(author_id) && entry.agentId === author_id && entry.draft.versions[0].version === version &&
      (step.updated_at === undefined || step.updated_at === entry.draft.versions[0].updated_at) &&
      entry.draft.base_version === row.note.current_version && !entry.draft.merged_version);
    item.draft = `${name(author_id)} · ${entry.draft.name} · 第 ${version} 稿`;
    if (kind === "review") {
      check(plan.peer && entry.status === "pending" && !opinions.length && seat?.agent_id !== author_id);
      return item;
    }
    check(entry.status === "revise" && (!seat || seat.agent_id === author_id));
    const reviewers = new Set<string>();
    for (const opinion of opinions) {
      const { reviewer_id, verdict, tunnel_id, message_id } = opinion;
      // progressRows already paired each notice with the exact read and review.
      const message = team.tunnels?.find(t => t.id === tunnel_id)?.messages.find(m => m.id === message_id);
      check(!reviewers.has(reviewer_id) && opinion.forwarded === false && Object.hasOwn(verdictLabels, verdict) &&
        message?.from === reviewer_id && objectValue(message.data)?.verdict === verdict &&
        entry.reviews.some(r => r.version === version && r.tunnelId === tunnel_id && r.messageId === message_id));
      reviewers.add(reviewer_id);
      item.opinions.push(name(reviewer_id) + " · " + verdictLabels[verdict]);
    }
    const verdicts = new Set(opinions.map(o => o.verdict));
    check((verdicts.has("revise") || verdicts.has("question")) &&
      kind === (verdicts.has("approve") ? "dispute" : verdicts.has("revise") ? "revise" : "clarify"));
    return item;
  });
  return { guard: data.guard, items };
}
