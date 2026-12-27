import type { RecoveryRecord, RecoveryRun, Team } from "./teamTypes";
import { workerAgents } from "./teamConversationModel";

export type RecoveryBinding = { run: RecoveryRun; lane: RecoveryRecord };
export const missingRecovery = "泳道续办 · 原记录或会话无法核对";

export function recoveryStatus(lane: RecoveryRecord, run: RecoveryRun): string {
  switch (lane.status) {
    case "pending": return run.status === "running" ? "待执行" : "未执行";
    case "running": return "执行中";
    case "completed": return "已完成";
    case "failed": return "失败";
    case "waiting_input": return "等待补充";
    case "cancelled": return "已停止";
    case "interrupted": return "已中断";
    default: return "状态待核对";
  }
}

export function recoveryAction(lane: RecoveryRecord): string {
  if (lane.previous_status === "completed") return "再次参与";
  if (lane.from_profile !== lane.to_profile) return "更换档案";
  return lane.previous_status === "failed" && lane.cause !== "dependency" ? "原档案重试" : "接续执行";
}

const text = (value: unknown): value is string => typeof value === "string" && !!value.trim();

// The details panel also shows the run total. A duplicate session or a
// malformed sibling would make that total ambiguous even for a valid lane.
function hasDistinctScope(run: RecoveryRun): boolean {
  if (!Array.isArray(run.lanes) || !Array.isArray(run.retained) || !run.retained.every(text)) return false;
  const roles = new Set(run.retained), sessions = new Set<string>();
  if (roles.size !== run.retained.length) return false;
  for (const lane of run.lanes) {
    if (!text(lane?.agent_id) || !text(lane.session_id) || roles.has(lane.agent_id) || sessions.has(lane.session_id) ||
      !text(lane.name) || !text(lane.from_profile) || !text(lane.to_profile) ||
      !Array.isArray(lane.turns) || !lane.turns.every(text) || new Set(lane.turns).size !== lane.turns.length) return false;
    roles.add(lane.agent_id);
    sessions.add(lane.session_id);
  }
  return true;
}

// Scope the lookup to the team and the original execution. A role ID can be
// reused after replanning, even for a completely different conversation.
export function recoveryResolver(team: Team) {
  const runs = new Map<string, RecoveryRun | undefined>();
  if (Array.isArray(team.recoveries)) for (const run of team.recoveries) {
    if (text(run?.id)) runs.set(run.id, runs.has(run.id) || !hasDistinctScope(run) ? undefined : run);
  }
  const workers = workerAgents(team);
  return (id: string, role?: string | null): RecoveryBinding | undefined => {
    const run = runs.get(id);
    if (!run || !text(role)) return;
    const lane = run.lanes.find(entry => entry.agent_id === role);
    if (!lane) return;
    const owners = workers.filter(agent => agent.id === role || agent.session_id === lane.session_id);
    if (owners.length !== 1 || owners[0].id !== role || owners[0].session_id !== lane.session_id) return;
    return { run, lane };
  };
}
