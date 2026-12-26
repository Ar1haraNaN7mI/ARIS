import { createContext } from "react";
import type { Destination, ProjectNavigation } from "../ProjectSidebar";
import type { Team } from "../teamTypes";

// Settings render through a portal. Keep the originating workspace's
// navigation in React, without putting tokens or IDs on window events.
export const MemoryNavigation = createContext<Pick<ProjectNavigation, "open" | "busy"> | undefined>(undefined);

// Verify the selected sessions again on arrival. A role can be recreated
// with its old ID between the memory scan and loading the team workspace.
export function matchesDeliveryRoles(
  target: NonNullable<Destination["origin"]>["dependencies"], workspace: string,
  roles: { agent_id: string; session_id?: string | null }[],
) {
  if (!target || target.workspace !== workspace || !target.roles.length) return false;
  const sessions = new Map(roles.map(role => [role.agent_id, role.session_id]));
  return sessions.size === roles.length && target.roles.every(role =>
    !!role.agent_id && !!role.session_id && sessions.get(role.agent_id) === role.session_id);
}

// Check both ends of a saved exchange. The title, role names and sequence
// numbers can all be reused by other conversations in the same project.
export function resolveMemoryTunnel(team: Team | undefined, target: Destination) {
  const origin = target.origin;
  if (!team || team.archived || target.kind !== "team" || team.id !== target.id
    || !origin?.tunnel || !origin.message) return;
  const channel = team.tunnels?.find(item => item.id === origin.tunnel);
  const message = channel?.messages.find(item => item.id === origin.message);
  if (!channel || !message) return;
  if (origin.evidence) {
    const related = channel.messages.find(item => item.id === origin.related);
    if (!related || related.from !== message.to || related.to !== message.from) return;
    if (origin.evidence === "decision") {
      if (message.kind !== "proposal" || related.kind !== "accept"
        || (related.proposal_id ?? related.reply_to) !== message.id
        || channel.decision?.proposal_id !== message.id) return;
    } else if (message.kind !== "cowork_result" || related.kind !== "cowork_invite"
      || message.reply_to !== related.id) return;
  }
  return { id: channel.id, focusMessageId: message.id };
}
