import type { KeiConfig, KeiProfileStatus, ModelProfile } from "./teamTypes";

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
