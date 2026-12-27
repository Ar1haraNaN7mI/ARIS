import { workerAgents } from "./teamConversationModel";
import type { DispatchAction, Team } from "./teamTypes";

type Plan = NonNullable<Team["followups"]>[number];
export const roundLabels = {
  work: "执行任务", final_review: "终稿复核", cowork: "临时协作", consult: "讨论答复",
  peer: "协作跟进", resume: "补参续办", admin: "派工", unknown: "未记录开工原因",
};

export function member(team: Team, plan: Plan, id: string) {
  const saved = plan.roles.filter(row => row.agent_id === id);
  const current = workerAgents(team).filter(a => a.id === id);
  return saved.length === 1 && current.length === 1 && saved[0].session_id &&
    current[0].session_id === saved[0].session_id ? saved[0] : undefined;
}

// Require an exact sending turn in the same dispatch. A new chat between the
// same two roles, a notice or an unanswered historical link cannot replace it.
export function collaborationLinks(team: Team, plan: Plan, agent: string, action?: DispatchAction) {
  if (!action || !["cowork", "consult", "peer"].includes(action.kind)) return [];
  const seen = new Set<string>();
  const links: { key: string; tunnel: string; message: string; label: string }[] = [];
  for (const { tunnel_id, message_id } of action.links ?? []) {
    const key = JSON.stringify([tunnel_id, message_id]);
    if (!tunnel_id || !message_id || seen.has(key)) continue;
    seen.add(key);
    const matches = team.tunnels?.filter(t => t.id === tunnel_id);
    if (matches?.length !== 1) continue;
    const { participants, messages, topic } = matches[0];
    const source = messages.filter(m => m.id === message_id);
    if (source.length !== 1) continue;
    const { to, from, session_id, turn_id, kind, expects_reply } = source[0];
    if (expects_reply !== true || (kind !== "question" && kind !== "cowork_invite")) continue;
    if ((action.kind === "cowork" && kind !== "cowork_invite") || (action.kind === "consult" && kind !== "question")) continue;
    if (to !== agent || !from || to === from || participants.length !== 2 ||
        !participants.includes(from) || !participants.includes(to)) continue;
    const sender = member(team, plan, from);
    if (!sender || sender.session_id !== session_id || !turn_id || sender.previous_turn === turn_id ||
        sender.turns.filter(id => id === turn_id).length !== 1) continue;
    const name = team.agents.find(a => a.id === from)?.name || from;
    links.push({ key, tunnel: tunnel_id, message: message_id, label: "查看与" + name + "的协作" + (topic ? " · " + topic : "") });
  }
  return links;
}

// Only newly started worker turns belong to this dispatch. A previous_turn
// may be cited again by many later revisions of the same project memory.
export function writingDispatch(team: Team, agent: string, session: string, turn: string) {
  if (team.archived || !agent || !session || !turn) return;
  const history = team.followups ?? [];
  const matches = history.filter(plan => plan.roles.some(role =>
    role.session_id === session && role.turns.includes(turn)));
  if (matches.length !== 1) return;
  const plan = matches[0];
  if (!plan.id || history.filter(row => row.id === plan.id).length !== 1) return;
  const role = member(team, plan, agent);
  if (!role || role.session_id !== session || role.previous_turn === turn ||
      role.turns.filter(id => id === turn).length !== 1 ||
      plan.roles.some(other => other !== role && other.session_id === session)) return;
  const action = role.actions?.[turn];
  return {
    id: plan.id, index: history.indexOf(plan) + 1, selected: role.selected,
    reason: action && Object.hasOwn(roundLabels, action.kind) ? roundLabels[action.kind] : roundLabels.unknown,
    links: collaborationLinks(team, plan, agent, action),
  };
}
