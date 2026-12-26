import type { ModelProfile } from "./teamTypes";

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
