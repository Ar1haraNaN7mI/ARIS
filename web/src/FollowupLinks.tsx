import { adminAgent, workerAgents } from "./teamConversationModel";
import type { Team } from "./teamTypes";
import type { Followup } from "./FollowupUsage";

export type ReceiptLocation = { agent: string; session: string; turn: string; kind: "admin" | "previous" | "current" };
export type FollowupNavigation = { team: Team; open: (target: ReceiptLocation) => void };

// A usage report may outlive the visible roster or arrive ahead of the team
// poll. Resolve the immutable dispatch and its exact session at render time.
export function FollowupLinks({ navigation, item, role }: {
  navigation?: FollowupNavigation; item: Followup; role?: Followup["roles"][number];
}) {
  if (!navigation) return null;
  const { team, open } = navigation;
  const matches = team.followups?.filter(p => p.id === item.id);
  if (matches?.length !== 1) return null;
  const plan = matches[0];
  if (!role) {
    const admin = adminAgent(team);
    if (!admin || !plan.admin_session || !plan.admin_turn || admin.session_id !== plan.admin_session) return null;
    return <button type="button" onClick={() => open({
      agent: admin.id, session: plan.admin_session, turn: plan.admin_turn, kind: "admin",
    })}>派工回执</button>;
  }
  const agent = role.agent_id, session = role.session_id;
  const saved = plan.roles.find(entry => entry.agent_id === agent && entry.session_id === session);
  if (!session || !saved || saved.selected !== role.selected ||
      !workerAgents(team).some(a => a.id === agent && a.session_id === session)) return null;
  const previous = saved.previous_turn;
  const turns = [...new Set(saved.turns.filter(turn => turn && turn !== previous))];
  return <div className="cu-receipt-links">
    {previous && role.previous_turn === previous && <button type="button"
      onClick={() => open({ agent, session, turn: previous, kind: "previous" })}>上次交付回执</button>}
    {turns.map((turn, i) => <button type="button" key={turn} onClick={() => open({ agent, session, turn, kind: "current" })}>
      {turns.length === 1 ? "本次回执" : `本次第 ${i+1} 轮回执`}
    </button>)}
  </div>;
}
