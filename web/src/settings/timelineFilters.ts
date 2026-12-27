import { proposalSources, type Actor, type Revision } from "./memoryOrigins";

export type HistoryFilters = { writer: string; action: string; accepted: boolean };
export const allChanges: HistoryFilters = { writer: "", action: "", accepted: false };

const labels = {
  created: "创建", edited: "修改", confirmed: "用户确认", rollback: "回滚",
  deleted: "删除", legacy: "旧版记录", merged: "合并方案",
};

// A filter describes who actually committed the change. Proposal authors
// and authors of restored text still appear in the provenance and search.
function writerKey(actor: Actor) {
  return JSON.stringify([actor.kind, actor.via, actor.team_id ?? actor.team_name,
    actor.session_id ?? actor.session_name, actor.agent_id ?? actor.agent_name]);
}

function writerName(actor: Actor) {
  if (actor.kind === "unknown") return "未记录来源";
  const who = actor.kind === "user" ? "用户" : actor.agent_name || actor.agent_id || "智能体";
  const where = actor.team_name || actor.session_name || actor.team_id || actor.session_id ||
    (actor.via === "cli" ? "命令行" : "项目记忆面板");
  return [who, where, actor.kind === "user" && actor.agent_name].filter(Boolean).join(" · ");
}

const change = (row: Revision) => proposalSources(row).length ? "merged" : row.action;

export function matchesChange(row: Revision, selected: HistoryFilters) {
  return (!selected.writer || writerKey(row.actor) === selected.writer)
    && (!selected.action || change(row) === selected.action);
}

export function historyOptions(rows: Revision[]) {
  const actors = new Map<string, { name: string; actor: Actor; count: number }>();
  const names = new Map<string, number>();
  const actions = new Map<string, number>();
  for (const row of rows) {
    const key = writerKey(row.actor);
    const existing = actors.get(key);
    if (existing) existing.count++;
    else {
      // Rows are newest first. A renamed session keeps one identity.
      const name = writerName(row.actor);
      names.set(name, (names.get(name) ?? 0) + 1);
      actors.set(key, { name, actor: row.actor, count: 1 });
    }
    const keyAction = change(row);
    actions.set(keyAction, (actions.get(keyAction) ?? 0) + 1);
  }
  const writers = Array.from(actors, ([value, { name, actor, count }]) => {
    const suffix = names.get(name)! > 1 ? [actor.team_id, actor.session_id, actor.agent_id].filter(Boolean).join(" / ") : "";
    return { value, label: [name, suffix, count].filter(Boolean).join(" · ") };
  });
  return { writers, actions: Object.entries(labels).filter(([key]) => actions.has(key))
    .map(([value, label]) => ({ value, label: label + " · " + actions.get(value) })) };
}
