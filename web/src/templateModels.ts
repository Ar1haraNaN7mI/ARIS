import { modelRouteLabel, profileProblem } from "./modelChoices";
import type { AgentDraft, KeiConfig, ModelProfile, TeamDraft, TeamTemplate } from "./teamTypes";

// Templates can carry the same vision requirement as a running lane.
type Role = AgentDraft & { requires_vision?: boolean };
export function acceptsModel(role: Role, profile?: ModelProfile) {
  return !!profile?.model && (!role.requires_vision || !!profile.vision);
}

export function hasReadyModel(role: Role, ready: ModelProfile[]) {
  return ready.some(p => p.id === role.profile_id && acceptsModel(role, p));
}

function preferredModel(role: Role, ready: ModelProfile[], selected?: string, family?: string) {
  const compatible = ready.filter(p => acceptsModel(role, p));
  return compatible.find(p => p.id === selected) ?? compatible.find(p => p.id === role.profile_id)
    ?? compatible.find(p => p.family === family) ?? compatible[0];
}

// Resolve only at initial load. User templates bind exact profiles (including
// the gateway account) and a later KEI refresh must not rebind a live draft.
export function templateAgents(template: TeamTemplate, ready: ModelProfile[], selected?: string): AgentDraft[] {
  return template.agents.map(agent => {
    const chosen = template.builtin ? preferredModel(agent, ready, selected) : undefined;
    return { ...agent, depends_on: [...agent.depends_on], files: [...agent.files],
      profile_id: chosen?.id ?? agent.profile_id };
  });
}

export function templateDraft(template: TeamTemplate, goal: string, ready: ModelProfile[], selected?: string): TeamDraft {
  return { name: goal.trim().slice(0, 36) || template.name, goal, files: [...template.files],
    agents: templateAgents(template, ready, selected) };
}

export const fixedModelHint = "自建模板沿用各角色的固定模型，顶部选择仅用于自动安排和内置模板。";

function describe(profile: ModelProfile | undefined, fallback: string, profiles: ModelProfile[]) {
  if (!profile) return fallback || "未选择";
  const { name, suffix } = modelRouteLabel(profile, profiles);
  const model = profile.model && name !== profile.model ? " · " + profile.model : "";
  return name + model + suffix;
}

export type ModelRepair = {
  role: string; from: string; to: string; before: string; after: string; reason: string;
};

export function modelRepairs(agents: Role[], config: KeiConfig | undefined, ready: ModelProfile[], selected?: string) {
  const plans: ModelRepair[] = [];
  for (const role of agents) {
    if (hasReadyModel(role, ready)) continue;
    const profiles = config?.profiles ?? [];
    const from = profiles.find(p => p.id === role.profile_id);
    const to = preferredModel(role, ready, selected, from?.family);
    if (!to) continue;
    const reason = !role.profile_id ? "未选择" : !from ? "档案已移除" :
      profileProblem(config?.profile_status?.[from.id]) || (role.requires_vision && !from.vision ? "需视觉输入" : "未就绪");
    const before = describe(from, role.profile_id, profiles);
    const after = describe(to, to.id, ready);
    plans.push({ role: role.id, from: role.profile_id, to: to.id, reason,
      before: before === after ? before + " · " + role.profile_id : before,
      after: before === after ? after + " · " + to.id : after });
  }
  return plans;
}

// Undo only model assignments we actually made, retaining subsequent edits,
// newly added roles and manual overrides.
export function applyModelRepairs(agents: AgentDraft[], changes: ModelRepair[], undo = false): AgentDraft[] {
  return agents.map(agent => {
    const change = changes.find(c => c.role === agent.id && (undo ? c.to : c.from) === agent.profile_id);
    return change ? { ...agent, profile_id: undo ? change.from : change.to } : agent;
  });
}
