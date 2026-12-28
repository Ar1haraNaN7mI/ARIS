import { exactWorker, proposalReviews, type ProposalReviewTarget } from "./proposalReviews";
import type { Destination } from "./ProjectSidebar";
import type { ModelProfile, Team } from "./teamTypes";
import { workerAgents } from "./teamConversationModel";
import { hasText } from "./peerSources";

type Origin = NonNullable<Destination["origin"]>;

// Direct follow-ups resume one worker. A pending admin assignment or a lane
// waiting for user input must never be mistaken for an idle reviewer.
export function eligibleReviewers(team: Team, target: ProposalReviewTarget) {
  const author = exactWorker(team, target.author_id, target.author_session_id);
  if (team.status !== "completed" || team.archived || team.admin?.phase === "planning" || !hasText(author?.subagent_id)) return [];
  return workerAgents(team).flatMap(role => {
    const session = role.session_id;
    if (role.status !== "completed" || role.id === target.author_id || !hasText(session) ||
      !hasText(role.subagent_id) || role.subagent_id === author.subagent_id ||
      !hasText(role.profile_id) || exactWorker(team, role.id, session) !== role) return [];
    return [{ ...role, session_id: session }];
  });
}

export function reviewerChoices(team: Team, target: ProposalReviewTarget, profiles: ModelProfile[]) {
  const reviews = proposalReviews(team, target);
  const author = exactWorker(team, target.author_id, target.author_session_id);
  const lookup = new Map(profiles.map(p => [p.id, p.model]));
  const original = author && lookup.get(author.profile_id);
  return eligibleReviewers(team, target).map(role => {
    const reviewed = reviews.some(row => row.sessionId === role.session_id && row.review);
    const model = lookup.get(role.profile_id);
    const rank = Number(!model) * 8 + Number(role.delivery === "final") * 4 +
      Number(reviewed) * 2 + Number(!!original && original === model);
    return { role, model, reviewed, rank };
  }).sort((a, b) => a.rank - b.rank);
}

export function resolveDraftInvitation(team: Team, origin: Origin, workspace: string) {
  const invitation = origin.draftInvitation;
  if (!invitation || invitation.workspace !== workspace || !origin.agent || !origin.session ||
    origin.tunnel || origin.message || origin.dependencies || origin.write || origin.assistant) return;
  const { target, profile, focus } = invitation;
  if (!hasText(target.id) || !hasText(target.proposal_id) || !Number.isSafeInteger(target.version) ||
      target.version < 1 || !Number.isFinite(Date.parse(target.updated_at))) return;
  const role = eligibleReviewers(team, target).find(r =>
    r.id === origin.agent && r.session_id === origin.session && r.profile_id === profile);
  if (!role) return;
  // Only stable references leave the panel. Neither the draft body nor
  // the author's free-form text belongs in an instruction to another agent.
  const { id, proposal_id, version } = target;
  const text = [
    `请独立审阅项目记忆方案第 ${version} 稿，保留原文件和正式记忆。`,
    focus.trim() && `审阅重点为${focus.trim()}`,
    `先用 project_memory_search 查阅指定稿件 ${JSON.stringify({ query: "", id, proposal_id, version })}。稿次变化或无法读取时请停下并说明原因。`,
    "核对依据后用 agent_tunnel 的 review_draft 提交一次意见给原作者。data 沿用 id、proposal_id 和 version，verdict 选 approve、revise 或 question，text 写清结论、依据和修改建议。"
  ].filter(Boolean).join("\n");
  return { team: team.id, project: workspace, session: role.session_id, text };
}
