export type ExtensionKind = "plugin" | "skill";
export type InstallRequest = { kind: ExtensionKind; source: string; ref?: string };

export interface PluginEntry {
  id: string | null;
  name: string;
  version?: string;
  description?: string;
  root: string;
  enabled: boolean;
  mounted: boolean;
  managed: boolean;
  tools: string[];
  skills: string[];
  error?: string | null;
}

export interface SkillEntry {
  name: string;
  description: string;
  when_to_use?: string | null;
  tags?: string[];
  examples?: string[];
  path: string;
  source: string;
  enabled: boolean;
  required?: boolean;
}

export interface ExtensionSnapshot {
  plugins: PluginEntry[];
  skills: SkillEntry[];
  install_root: string;
  installed?: { kind: ExtensionKind; names: string[] };
  warnings?: string[];
}

export const sourceLabels: Record<string, string> = {
  plugin: "插件附带", "outer-home": "ARIS 用户", "outer-workspace": "ARIS 工作区",
  "project-aris": "项目 ARIS", "project-agents": "项目共享", "openai-user": "用户共享",
  bundled: "ARIS 内置", runtime: "运行时",
};

export function installationStatus(next: ExtensionSnapshot, kind: ExtensionKind) {
  const receipt = next.installed;
  if (!receipt || receipt.kind !== kind || !receipt.names.length)
    return { notice: "扩展清单已刷新，请在下方核对已安装条目。" };
  const labels: string[] = [];
  for (const name of receipt.names) {
    if (kind === "skill") {
      const skill = next.skills.find((entry) => entry.name === name);
      if (!skill) return { error: `运行时尚未登记技能 ${name}。` };
      labels.push(`${skill.name}（${skill.enabled ? "可用" : "已停用"}）`);
    } else {
      const plugin = next.plugins.find((entry) => entry.id === name);
      if (!plugin) return { error: `运行时尚未登记插件 ${name}。` };
      if (plugin.error || (plugin.enabled && !plugin.mounted)) return { error: `${plugin.name} 加载失败。 ${plugin.error ?? ""}`.trim() };
      labels.push(`${plugin.name}（${plugin.mounted ? "已加载" : "已停用"}）`);
    }
  }
  return { notice: `已安装 · ${labels.join("、")}` };
}
