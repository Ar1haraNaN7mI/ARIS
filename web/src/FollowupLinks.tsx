import { adminAgent } from "./teamConversationModel";
import { collaborationLinks, member } from "./followupActions";
import type { Team } from "./teamTypes";
import type { Followup } from "./FollowupUsage";
import { roundLabel } from "./FollowupActivity";

export type ReceiptLocation = { agent: string; session: string; turn: string; kind: "admin" | "previous" | "current" };
export type FollowupNavigation = {
  team: Team;
  open: (target: ReceiptLocation) => void;
  openTunnel?: (id: string, message: string) => void;
};

// A usage report may outlive the visible roster or arrive ahead of the team
// poll. Resolve the immutable dispatch and its exact session at render time.
export function FollowupLinks({ navigation, item, role, ...display }: {
  navigation?: FollowupNavigation; item: Followup; role?: Followup["roles"][number];
  cached: boolean; billing: boolean;
}) {
  const matches = navigation?.team.followups?.filter(p => p.id === item.id);
  const plan = matches?.length === 1 ? matches[0] : undefined;
  if (!role) {
    if (!navigation || !plan) return null;
    const admin = adminAgent(navigation.team);
    if (!admin || !plan.admin_session || !plan.admin_turn || admin.session_id !== plan.admin_session) return null;
    return <button type="button" onClick={() => navigation.open({
      agent: admin.id, session: plan.admin_session, turn: plan.admin_turn, kind: "admin",
    })}>派工回执</button>;
  }
  const agent = role.agent_id, session = role.session_id;
  const bound = plan && navigation && member(navigation.team, plan, agent);
  const saved = bound && bound.session_id === session && bound.selected === role.selected ? bound : undefined;
  const previous = saved?.previous_turn;
  const turns = new Set(saved?.turns.filter(turn => turn && turn !== previous));
  const activity = role.activity?.turns;
  const ids = activity ? activity.map(t => t.id) : [...turns];
  const detailed = activity?.some(t => t.kind !== "work") || (activity && ids.length > 1);
  if (!saved && !detailed) return null;
  return <div className={detailed ? "cu-turns" : "cu-receipt-links"}>
    {navigation && previous && role.previous_turn === previous && <button type="button"
      onClick={() => navigation.open({ agent, session, turn: previous, kind: "previous" })}>上次交付回执</button>}
    {ids.map((turn, i) => {
      const row = activity?.[i];
      const target = navigation && turns.has(turn) && ids.indexOf(turn) === ids.lastIndexOf(turn) ? navigation : null;
      const receipt = target && <button type="button" key={turn}
        onClick={() => target.open({ agent, session, turn, kind: "current" })}>
        {ids.length === 1 ? "本次回执" : `本次第 ${i+1} 轮回执`}
      </button>;
      if (!detailed || !row) return receipt;
      return <div key={JSON.stringify([turn, i])} className="cu-receipt-links">
        {receipt || <span>第 {i+1} 轮</span>}
        <span>{roundLabel(row, display)}</span>
        {target?.openTunnel && plan && collaborationLinks(target.team, plan, agent, row).map(link =>
          <button key={link.key} type="button" onClick={() => target.openTunnel?.(link.tunnel, link.message)}>
            {link.label}
          </button>)}
      </div>;
    })}
  </div>;
}
