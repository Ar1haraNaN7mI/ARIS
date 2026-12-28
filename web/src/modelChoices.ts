import type { KeiConfig, KeiProfileStatus, ModelProfile } from "./teamTypes";

// Codex is a legacy reference to the gpt shortcut. It is not a second
// selectable endpoint even if an old config also has a physical codex row.
export const recoveryId = (id: string) => id === "codex" ? "gpt" : id;

// Imported shortcuts keep their IDs across model changes and Key rotations.
// Compare effective models and endpoints, without storing any credential data.
export function recoveryRoutes(config?: KeiConfig): Map<string, string> {
  const routes = new Map<string, string>();
  if (!Array.isArray(config?.profiles)) return routes;
  for (const p of config.profiles) {
    const status = config.profile_status?.[p.id];
    // Status omits the resolved protocol while a Key is missing. The explicit
    // protocol and inputs to automatic protocol selection remain in the profile.
    routes.set(p.id, JSON.stringify([p.family, status?.model?.trim() || p.model.trim(),
      p.protocol, p.base_url ?? config.base_url, !!p.vision, p.fallback_profile_ids ?? []]));
  }
  return routes;
}

// A recovery starts a new request for an existing session. Require a single
// matching ID and explicit readiness, including when only the Key changed.
export function recoveryProfiles(config?: KeiConfig, vision = false): ModelProfile[] {
  if (!Array.isArray(config?.profiles)) return [];
  const ids = new Map<string, number>();
  for (const { id } of config.profiles) ids.set(id, (ids.get(id) ?? 0) + 1);
  return usableProfiles(config).filter(p => p.id.trim() && recoveryId(p.id) === p.id && ids.get(p.id) === 1 && p.model.trim() &&
    config.profile_status?.[p.id]?.state === "ready" && (!vision || p.vision));
}

// Show the configured order even if a backup has lost its Key. The native
// resolver still checks the effective gateway and de-duplicates endpoints.
export function recoveryBackupOrder(profile: ModelProfile, ready: ModelProfile[]) {
  return (profile.fallback_profile_ids ?? []).map(id => {
    const backup = ready.find(p => p.id === recoveryId(id) && (!profile.vision || p.vision));
    return backup ? backup.model + " [" + id + "]" : "[" + id + "] 未就绪";
  }).join(" → ");
}

export function profileProblem(status?: KeiProfileStatus): string {
  switch (status?.state) {
    case "missing_key": return status.key_source === "profile" ? "缺少独立 Key" : "缺少网关 Key";
    case "missing_model": return "缺少模型 ID";
    case "invalid": return "配置无效";
    default: return "";
  }
}

// Keep environment-resolved names in the picker only. The settings form must
// continue editing the original profile, including an intentionally blank ID.
export function usableProfiles(config?: KeiConfig): ModelProfile[] {
  if (!config) return [];
  return config.profiles.flatMap(profile => {
    const status = config.profile_status?.[profile.id];
    if (status && status.state !== "ready") return [];
    const model = status?.model || profile.model.trim();
    return model ? [model === profile.model ? profile : { ...profile, model }] : [];
  });
}

// The gateway stores a family shortcut (for templates) and a stable model ID.
// Collapse only identical automatic pairs in pickers. Keep the actual selected
// ID, all manually configured alternatives and the full editable registry.
export function modelChoices(profiles: ModelProfile[], selected?: string) {
  const shortcuts = new Map(profiles.filter(p => p.id === p.family && p.model
    && /^ARIS_KEY_[0-9A-F]{32}$/.test(p.api_key_env ?? "")).map(p => [p.family, p]));
  if (!shortcuts.size) return profiles;
  const hidden = new Set<string>();
  for (const profile of profiles) {
    const shortcut = shortcuts.get(profile.family);
    if (!shortcut || !profile.id.startsWith("kei-" + profile.family + "-")
      || !/^kei-[a-z]+-[0-9a-f]{16}$/.test(profile.id)) continue;
    const equivalent = (p: ModelProfile) => JSON.stringify({ ...p, id: undefined });
    if (equivalent(shortcut) === equivalent(profile)) {
      hidden.add(selected === profile.id ? shortcut.id : profile.id);
    }
  }
  return profiles.filter(p => !hidden.has(p.id));
}

type Choice = Pick<ModelProfile, "id" | "name" | "model" | "fallback_profile_ids">;

// A shortcut and its import can have the same name but different routes.
// Leave the actual profile name and the ID submitted to the worker intact.
export function modelRouteLabel(profile: Choice, profiles: ModelProfile[]) {
  const ids = profile.fallback_profile_ids ?? [];
  const name = profile.name.trim() || profile.id;
  if (!ids.length) return { name, suffix: "", title: profile.model, count: 0 };
  const order = ids.map(id => {
    const backup = profiles.find(p => p.id === id);
    return backup?.model || backup?.name.trim() || id;
  }).join(" → ");
  const suffix = " · 备用 " + order;
  return { name, suffix, title: (profile.model || name) + " (" + profile.id + ")" + suffix, count: ids.length };
}
