// Dispatches from outside useTeams (for example the project memory panel)
// invalidate just this project's observer. Never publish a team snapshot,
// access token, or draft across windows.
const observers = new Map<string, Set<() => void>>();

export function watchTeamChange(token: string, refresh: () => void) {
  const active = observers.get(token) ?? new Set<() => void>();
  observers.set(token, active);
  active.add(refresh);
  return () => {
    active.delete(refresh);
    if (!active.size) observers.delete(token);
  };
}

export function teamChanged(token: string) {
  observers.get(token)?.forEach(refresh => refresh());
}
