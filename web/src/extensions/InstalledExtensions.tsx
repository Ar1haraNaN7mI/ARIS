import type { PluginEntry, SkillEntry } from "./catalog";
import { sourceLabels } from "./catalog";

export function SkillRow({ skill, busy, read, toggle }: {
  skill: SkillEntry; busy: boolean; read: () => void; toggle: () => void;
}) {
  return <article className="ext-entry">
    <div className="ext-heading"><strong>{skill.name}</strong><span className={`ext-state ${skill.enabled ? "is-live" : ""}`}>{skill.enabled ? "可用" : "已停用"}</span></div>
    {skill.description && <p>{skill.description}</p>}
    {skill.when_to_use && skill.when_to_use !== skill.description && <p><b>适用场景</b>　{skill.when_to_use}</p>}
    {!!skill.examples?.length && <details><summary>调用示例</summary><ul>{skill.examples.map((example, i) => <li key={i}>{example}</li>)}</ul></details>}
    <p className="ext-meta">{sourceLabels[skill.source] ?? skill.source}</p><code className="ext-path">{skill.path}</code>
    <div className="ext-actions">
      <button className="sc-button" disabled={busy} onClick={read}>查看指令</button>
      {skill.required ? <span className="ext-meta">科研任务自动加载</span> :
        <button className="sc-button" disabled={busy} onClick={toggle}>{skill.enabled ? "停用" : "启用"}</button>}
    </div>
  </article>;
}

export function PluginRow({ plugin, skills, busy, confirming, toggle, confirm, cancel, remove }: {
  plugin: PluginEntry; skills: SkillEntry[]; busy: boolean; confirming: boolean;
  toggle: () => void; confirm: () => void; cancel: () => void; remove: () => void;
}) {
  const state = plugin.error ? "加载失败" : plugin.mounted ? "已加载" : plugin.enabled ? "加载失败" : "已停用";
  const normalize = (path: string) => path.replaceAll("\\", "/").replace(/^\/\/\?\//, "");
  const root = normalize(plugin.root).replace(/\/$/, "");
  return <article className="ext-entry">
    <div className="ext-heading"><strong>{plugin.name}</strong><span>{plugin.version}</span><span className={`ext-state ${state === "已加载" ? "is-live" : ""}`}>{state}</span></div>
    {plugin.description && <p>{plugin.description}</p>}
    <p className="ext-meta">{plugin.tools.length} 个工具 · {plugin.skills.length} 个技能 · {plugin.managed ? "ARIS 安装" : "外部来源"}</p>
    <code className="ext-path">{plugin.root}</code>
    {plugin.tools.length > 0 && <details><summary>工具名称</summary><p className="ext-tool-names">{plugin.tools.map(name => <code key={name}>plugin.{plugin.id}.{name}</code>)}</p></details>}
    {plugin.skills.length > 0 && <details><summary>附带技能</summary><ul>{plugin.skills.map(path => {
      const file = normalize(path);
      const skill = skills.find(s => s.source === "plugin" && [file, root + "/" + file].includes(normalize(s.path)));
      return <li key={path}><strong>{skill?.name ?? path}</strong>{skill && <span> · {skill.when_to_use || skill.description}</span>}</li>;
    })}</ul></details>}
    {plugin.error && <p className="ext-error">{plugin.error}</p>}
    <div className="ext-actions">
      <button className="sc-button" disabled={busy || !plugin.id} onClick={toggle}>{plugin.enabled ? "停用" : "启用"}</button>
      {plugin.managed && <button className="sc-button sc-danger" disabled={busy || !plugin.id} onClick={confirm}>卸载</button>}
    </div>
    {confirming && <div className="ext-confirm" role="group" aria-label={`确认卸载 ${plugin.name}`}>
      <p>从 ARIS 安装目录删除 {plugin.name} 的文件，并停用它的工具与技能？原始安装来源保留。</p>
      <button className="sc-button sc-danger" disabled={busy} onClick={remove}>确认卸载</button>
      <button className="sc-button" disabled={busy} onClick={cancel}>取消</button>
    </div>}
  </article>;
}
