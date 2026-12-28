import { createContext } from "react";
import { rpc } from "../api";
import type { Destination, ProjectNavigation } from "../ProjectSidebar";
import type { Team } from "../teamTypes";
import { writingDispatch } from "../followupActions";
import { peerActivity, sameSource } from "../peerSources";
import { proposalReviews } from "../proposalReviews";
import type { DeliveryImpact } from "../useDeliveryImpact";

// Settings render through a portal. Keep the originating workspace's
// navigation in React, without putting tokens or IDs on window events.
export const MemoryNavigation = createContext<(Pick<ProjectNavigation, "open" | "busy"> & {
  standaloneChat?: boolean;
}) | undefined>(undefined);
export const MemoryReading = createContext<boolean | undefined>(undefined);

type Role = { agent_id: string; session_id: string };
type DeliveryTarget = { team_id: string; lanes: Role[]; revision?: string; plan?: Role[]; focus?: Role };

// History owns archive state. The latest impact owns both role sessions and
// the delivery revision. Recheck both at the point of navigation.
export async function inspectMemoryDelivery(token: string, workspace: string, group: DeliveryTarget,
  navigation: Pick<ProjectNavigation, "open">, signal: AbortSignal) {
  const id = group.team_id;
  const { conversations } = await rpc<{ conversations: { id: string; kind: string; archived?: boolean }[] }>(
    token, "projects/history", { path: workspace, all: true }, signal);
  if (signal.aborted) return;
  const source = conversations.find(row => row.kind === "team" && row.id === id);
  if (!source || source.archived) throw new Error("团队已移除或归档，请重新核对交付。");
  const { impact } = await rpc<{ impact: DeliveryImpact }>(token, "teams/impact", { id }, signal);
  if (signal.aborted) return;
  const roles = group.lanes.map(({ agent_id, session_id }) => ({ agent_id, session_id }));
  for (const role of group.plan ?? []) {
    if (!roles.some(item => item.agent_id === role.agent_id && item.session_id === role.session_id))
      roles.push({ agent_id: role.agent_id, session_id: role.session_id });
  }
  const dependencies = { workspace, roles, ...(group.revision ? { revision: group.revision } : {}) };
  if (impact?.team_id !== id || !Array.isArray(impact.lanes) ||
    !matchesDeliveryRoles(dependencies, impact.workspace, impact.lanes))
    throw new Error("交付对应的角色会话已变化，请重新核对。");
  if (group.revision != null && (!group.revision || group.revision !== impact.revision))
    throw new Error("团队交付版本已变化，请刷新待审中心。");
  const focus = group.focus;
  if (focus && !group.lanes.some(row => row.agent_id === focus.agent_id && row.session_id === focus.session_id))
    throw new Error("复核角色与交付记录不符，请刷新复核状态。");
  await navigation.open(token, workspace, { kind: "team", id, origin: {
    dependencies, ...(focus && { agent: focus.agent_id, session: focus.session_id }),
  } }, undefined, signal);
}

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
  if (origin.proposalReview) {
    if (origin.evidence || origin.dispatch || origin.review || !origin.session || !origin.agent) return;
    const { target, turn } = origin.proposalReview;
    const verified = proposalReviews(team, target).some(row => row.actorId === origin.agent &&
      row.sessionId === origin.session && row.turnId === turn && row.review &&
      row.review.tunnelId === origin.tunnel && row.review.messageId === origin.message);
    if (verified) return { id: origin.tunnel, focusMessageId: origin.message };
    return;
  }
  if (origin.dispatch) {
    if (!origin.agent || !origin.session || origin.review || origin.evidence) return;
    const assignment = writingDispatch(team, origin.agent, origin.session, origin.dispatch.turn);
    if (!assignment || assignment.id !== origin.dispatch.id ||
      !assignment.links.some(link => link.tunnel === origin.tunnel && link.message === origin.message)) return;
    return { id: origin.tunnel, focusMessageId: origin.message, fromDispatch: true };
  }
  const channel = team.tunnels?.find(item => item.id === origin.tunnel);
  const message = channel?.messages.find(item => item.id === origin.message);
  if (!channel || !message) return;
  if (origin.review) {
    const { turn, source } = origin.review;
    // A writing receipt belongs to the requesting session. Match the exact
    // question and server-recorded version again on arrival in the workspace.
    if (!origin.session || !turn || message.session_id !== origin.session || message.turn_id !== turn ||
      !team.agents.some(role => role.id === message.from && role.session_id === origin.session) ||
      !team.events.some(event => {
        if (event.kind !== "peer_source_review" || event.agent_id !== message.from) return false;
        const activity = peerActivity(team, event);
        return activity?.turn === turn && activity.review?.tunnel === channel &&
          activity.review.message === message && sameSource(activity.source, source);
      })) return;
  }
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
