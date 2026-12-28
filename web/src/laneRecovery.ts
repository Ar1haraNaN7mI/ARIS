import { rpc } from "./api";
import { progressAgents } from "./teamConversationModel";
import type { KeiConfig, ModelProfile, Team } from "./teamTypes";

export type RecoveryLane = {
  agent_id: string; session_id: string; profile_id: string;
  status: "failed" | "pending" | "cancelled"; requires_vision: boolean;
};
export type RecoveryPlan = {
  workspace: string; id: string; revision: string; lanes: RecoveryLane[]; retained: string[]; blocked: string | null;
};
export type RecoveryRequest = {
  workspace: string; id: string; revision: string; config_revision: string;
  changes: { agent_id: string; profile_id: string }[];
};

// An old failed worker may not be part of the current dispatch. Mirror the
// server's intersection of execution and dispatch scopes, excluding Admin.
export function recoveryMembers(team: Team) {
  return progressAgents(team).filter(a => !team.dispatch_agent_ids || team.dispatch_agent_ids.includes(a.id));
}

export function canRecover(team?: Team): team is Team {
  return !!team && !team.archived && team.status === "failed" &&
    !["failed", "cancelled", "planning"].includes(team.admin?.phase || "") &&
    recoveryMembers(team).some(a => a.status === "failed");
}

export function recoveryStamp(team: Team) {
  return JSON.stringify([team.status, team.archived, team.admin?.session_id, team.admin?.request_id, team.admin?.phase,
    team.usage_budget?.revision, team.events.length, team.events.at(-1)?.at, recoveryMembers(team).map(a =>
      [a.id, a.session_id, a.subagent_id, a.task_id, a.run_id, a.status, a.profile_id, a.depends_on,
        !!(a.requires_vision || a.model_choice?.requires_vision)])]);
}

const text = (s: unknown): s is string => typeof s === "string" && !!s.trim();

function matches(plan: RecoveryPlan, workspace: string, team: Team) {
  if (!plan || plan.workspace !== workspace || plan.id !== team.id || !text(plan.revision) ||
      !(plan.blocked === null || text(plan.blocked)) || !Array.isArray(plan.lanes) || !Array.isArray(plan.retained)) return false;
  const members = recoveryMembers(team);
  const retained = new Set(plan.retained);
  if (retained.size !== plan.retained.length ||
      !plan.retained.every(id => members.some(a => a.id === id && a.status === "completed"))) return false;
  if (!plan.lanes.length) return !!plan.blocked;
  const seen = new Set<string>();
  for (const lane of plan.lanes) {
    if (!lane || !text(lane.session_id) || !text(lane.profile_id) ||
        !["failed","cancelled","pending"].includes(lane.status) || typeof lane.requires_vision !== "boolean" ||
        seen.has(lane.agent_id)) return false;
    const a = members.find(member => member.id === lane.agent_id);
    if (!a || a.session_id !== lane.session_id || a.profile_id !== lane.profile_id || a.status !== lane.status ||
        !!(a.requires_vision || a.model_choice?.requires_vision) !== lane.requires_vision) return false;
    seen.add(lane.agent_id);
  }
  return !!plan.blocked || (members.length === retained.size + seen.size && plan.lanes.some(a => a.status === "failed"));
}

export async function previewRecovery(token: string, workspace: string, team: Team, signal: AbortSignal) {
  const plan = await rpc<RecoveryPlan>(token, "teams/recovery", { workspace, id: team.id }, signal);
  signal.throwIfAborted();
  if (!matches(plan, workspace, team)) throw new Error("本次分工或会话已变化，请重新核对。");
  return plan;
}

export function canCopy(profile: ModelProfile, config: KeiConfig) {
  const status = config.profile_status?.[profile.id];
  // A missing-key status is emitted only after KEI has resolved a model.
  // Environment-only names are hidden on those profiles until a Key is saved.
  if (!status || !["missing_key", "ready"].includes(status.state) ||
      (status.state === "ready" && !(status.model?.trim() || profile.model.trim()))) return false;
  const value = profile.base_url ?? config.base_url;
  try {
    const url = new URL(value);
    return url.origin === "https://kei-code.com" && !url.username && !url.password &&
      !/[?#]/.test(value) && ["/", "/v1", "/v1/"].includes(url.pathname);
  } catch { return false; }
}

type SavedKey = { workspace: string; profile_id: string; config: KeiConfig };

export async function createRecoveryProfile(token: string, workspace: string, config: KeiConfig,
  source: ModelProfile, key: string, signal: AbortSignal) {
  if (!key || !config.revision || !canCopy(source, config)) throw new Error("请选择官方 KEI 档案。");
  const result = await rpc<SavedKey>(token, "kei/recoveryKey", {
    workspace, revision: config.revision, profile_id: source.id, api_key: key,
  }, signal);
  signal.throwIfAborted();
  const saved = result?.config;
  const id = result?.profile_id;
  const clone = saved?.profiles?.find(p => p.id === id);
  const status = saved?.profile_status?.[id];
  const expected = config.profile_status?.[source.id]?.model?.trim() || source.model.trim();
  if (result?.workspace !== workspace || !text(id) || !text(saved?.revision) || saved.revision === config.revision ||
      !clone || config.profiles.some(p => p.id === id) || !canCopy(clone, saved) ||
      status?.state !== "ready" || status.key_source !== "profile" || clone.family !== source.family ||
      !!clone.vision !== !!source.vision ||
      (expected && (status.model?.trim() || clone.model.trim()) !== expected))
    throw new Error("未收到对应档案的确认。");
  return result;
}
