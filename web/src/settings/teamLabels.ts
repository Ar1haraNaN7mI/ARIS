type TeamName = { team_id: string; name: string };

// Use the full roster before filtering. A single matching result must keep
// its suffix all the way through the estimate, confirmation and queue.
export function duplicateTags(teams: TeamName[]) {
  const names = new Map<string, number>();
  const shorts = new Map<string, number>();
  const short = (id: string) => id.length > 13 ? id.slice(0, 6) + "…" + id.slice(-4) : id;
  for (const { name, team_id } of teams) {
    names.set(name, (names.get(name) ?? 0) + 1);
    shorts.set(short(team_id), (shorts.get(short(team_id)) ?? 0) + 1);
  }
  const tags = new Map<string, string>();
  for (const { name, team_id } of teams) {
    if (name && names.get(name)! > 1) tags.set(team_id, shorts.get(short(team_id)) === 1 ? short(team_id) : team_id);
  }
  return tags;
}

export function labelTeams<T extends TeamName>(teams: T[], known?: Map<string, string>): T[] {
  const local = duplicateTags(teams);
  return teams.map(team => {
    const tag = known?.get(team.team_id) ?? local.get(team.team_id);
    return tag && team.name ? { ...team, name: team.name + " · " + tag } : team;
  });
}

// Keep the same suffix on the preparation list and its per-role quote.
export function labelRoles<T extends { agent_id: string; name: string }>(roles: T[]): T[] {
  const tags = duplicateTags(roles.map(r => ({ team_id: r.agent_id, name: r.name })));
  return roles.map(role => {
    const tag = tags.get(role.agent_id);
    return tag ? { ...role, name: role.name + " · " + tag } : role;
  });
}
