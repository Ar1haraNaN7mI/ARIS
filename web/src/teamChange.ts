import type { Team } from "./teamTypes";

// Dispatches from outside useTeams (for example the project memory panel)
// invalidate just this project's observer. Never publish a team snapshot,
// access token, or draft across windows.
type Change = { workspace: string; teamId: string; retryOf?: string; accepted: boolean };
type Refresh = (event?: Change) => void;
const observers = new Map<string, Set<Refresh>>();

export function watchTeamChange(token: string, refresh: Refresh) {
  const active = observers.get(token) ?? new Set<Refresh>();
  observers.set(token, active);
  active.add(refresh);
  return () => {
    active.delete(refresh);
    if (!active.size) observers.delete(token);
  };
}

export function teamChanged(token: string, event?: Change) {
  observers.get(token)?.forEach(refresh => refresh(event));
}

// Reuse the team's ordinary polling. The project inbox needs at most one
// invalidation for a batch of matching terminal events, never a new timer.
type Pending = { team_id: string; author_id: string; author_session_id: string; dispatch_id: string };
type Subscription = { pending: Map<string, Pending[]>; refresh: () => void };
const watching = new Map<string, Set<Subscription>>();

export function watchAuthorResults(token: string, rows: Pending[], refresh: () => void) {
  if (!rows.length) return () => {};
  const listeners = watching.get(token) ?? new Set<Subscription>();
  const pending = new Map<string, Pending[]>();
  for (const row of rows) {
    const group = pending.get(row.team_id) ?? [];
    group.push(row);
    pending.set(row.team_id, group);
  }
  const subscription = { pending, refresh };
  listeners.add(subscription);
  watching.set(token, listeners);
  return () => {
    listeners.delete(subscription);
    if (!listeners.size) watching.delete(token);
  };
}

function settled(team: Team, row: Pending) {
  for (let i = (team.events?.length ?? 0) - 1; i >= 0; i--) {
    const event = team.events[i];
    if (event.agent_id !== row.author_id) continue;
    // The start marker bounds the scan even for a long-running team.
    if (event.kind === "proposal_followup" && event.message === row.dispatch_id) break;
    if (event.kind !== "proposal_retention_finished") continue;
    try {
      const result = JSON.parse(event.message);
      if (result?.team_id === team.id && result.message_id === row.dispatch_id &&
          result.session_id === row.author_session_id &&
          ["completed", "failed", "interrupted", "cancelled"].includes(result.status)) return true;
    } catch { continue; }
  }
  return false;
}

export function notifyAuthorResults(token: string, teams: Team[]) {
  const listeners = watching.get(token);
  if (!listeners?.size) return;
  const changed = new Set<Subscription>();
  for (const team of teams) {
    for (const subscription of listeners) {
      const rows = subscription.pending.get(team.id);
      if (!rows?.some(row => settled(team, row))) continue;
      subscription.pending.delete(team.id);
      changed.add(subscription);
    }
  }
  for (const subscription of changed) subscription.refresh();
}
