import { useEffect, useState } from "react";
import { ApiError, errorText, isAbort, rpc } from "./api";
import { familyLabels } from "./teamTypes";
import { ExtensionInstaller } from "./extensions/ExtensionInstaller";
import { FeaturedExtensions } from "./extensions/FeaturedExtensions";
import { PluginRow, SkillRow } from "./extensions/InstalledExtensions";
import { installationStatus, type ExtensionSnapshot, type InstallRequest } from "./extensions/catalog";
import "./extension-settings.css";

type Feedback = { notice?: string; error?: string };

export function ExtensionSettings({ token, onChanged, initialTab = "plugins" }: {
  token: string;
  onChanged?: () => void;
  initialTab?: "plugins" | "skills";
}) {
  const [data, setData] = useState<ExtensionSnapshot | null>(null);
  const [tab, setTab] = useState(initialTab);
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState("");
  const [feedback, setFeedback] = useState<Feedback>({});
  const [uninstallId, setUninstallId] = useState<string | null>(null);
  const [document, setDocument] = useState<{ name: string; content: string } | null>(null);
  const kind = tab === "plugins" ? "plugin" : "skill";

  useEffect(() => setTab(initialTab), [initialTab]);
  useEffect(() => {
    const controller = new AbortController();
    rpc<ExtensionSnapshot>(token, "extensions/list", {}, controller.signal)
      .then(setData)
      .catch(failure => { if (!isAbort(failure)) setFeedback({ error: errorText(failure) }); });
    return () => controller.abort();
  }, [token]);

  async function update(method: string, action: () => Promise<ExtensionSnapshot>, result: (next: ExtensionSnapshot) => Feedback) {
    if (busy) return false;
    setBusy(method);
    setFeedback({});
    try {
      const next = await action();
      setData(next);
      setUninstallId(null);
      const message = result(next);
      setFeedback(message);
      onChanged?.();
      return !message.error;
    } catch (failure) {
      setFeedback({ error: errorText(failure) });
      // A failed filesystem operation may already have changed the activation state.
      try { setData(await rpc<ExtensionSnapshot>(token, "extensions/list")); }
      catch { /* Preserve the original error. */ }
      return false;
    } finally { setBusy(""); }
  }

  function mutate(method: string, params: Record<string, unknown>, notice: string) {
    return update(method, () => rpc(token, method, params), () => ({ notice }));
  }

  function install(params: InstallRequest) {
    return update("extensions/install", async () => {
      try { return await rpc<ExtensionSnapshot>(token, "extensions/install", params); }
      catch (failure) {
        const oldService = failure instanceof ApiError && (String(failure.code) === "-32601" || failure.message === "method not found: extensions/install");
        const local = /^(?:[A-Za-z]:[\\/]|\/|\\\\)/.test(params.source);
        if (!oldService || !local || params.kind !== "plugin") throw failure;
        return rpc<ExtensionSnapshot>(token, "plugins/install", { path: params.source });
      }
    }, next => installationStatus(next, params.kind));
  }

  async function readSkill(name: string) {
    setBusy("read:" + name);
    setFeedback({});
    setDocument(null);
    try { setDocument(await rpc(token, "skills/read", { name })); }
    catch (failure) { setFeedback({ error: errorText(failure) }); }
    finally { setBusy(""); }
  }

  function selectTab(next: typeof tab) {
    setTab(next);
    setQuery("");
    setDocument(null);
    setUninstallId(null);
    setFeedback({});
  }

  const term = query.trim().toLowerCase();
  const matches = (...words: (string | undefined | null)[]) => words.some(word => word?.toLowerCase().includes(term));
  const plugins = data?.plugins.filter(p => matches(p.name, p.id, p.description, ...p.tools, ...p.skills)) ?? [];
  const skills = data?.skills.filter(s => matches(s.name, s.description, s.when_to_use, ...(s.tags ?? []))) ?? [];

  return <section className="sc-section ext-settings" aria-label="ARIS 插件与 Skills">
    <p className="sc-description">{Object.values(familyLabels).join("、")} 共用 ARIS 扩展库。已启用的技能按任务匹配，支持工具调用的模型可在泳道权限内使用已加载的插件。</p>
    <div className="ext-toolbar"><div className="ext-tabs" role="group" aria-label="扩展类型">
      <button className="sc-button" aria-pressed={tab === "plugins"} onClick={() => selectTab("plugins")}>插件 {data ? `(${data.plugins.length})` : ""}</button>
      <button className="sc-button" aria-pressed={tab === "skills"} onClick={() => selectTab("skills")}>Skills {data ? `(${data.skills.length})` : ""}</button>
    </div>
      <button className="sc-button" disabled={!!busy} onClick={() => void mutate("extensions/reload", {}, "已重新扫描本机扩展。")}>重新扫描</button>
    </div>
    {feedback.error && <p className="ext-error" role="alert">{feedback.error}</p>}
    {feedback.notice && <p className="ext-notice" role="status">{feedback.notice}</p>}
    {!!data?.warnings?.length && <div className="ext-error" role="alert">扫描发现问题{data.warnings.map(w => <p key={w}>{w}</p>)}</div>}
    {!data && !feedback.error && <p className="sc-description" role="status">正在读取本机扩展…</p>}
    {data && <>
      <FeaturedExtensions kind={kind} snapshot={data} busy={!!busy} onInstall={install} />
      <ExtensionInstaller kind={kind} installRoot={data.install_root} busy={!!busy} installing={busy === "extensions/install"} onInstall={install} />
      <div className="ext-library"><h3>已安装{kind === "skill" ? "技能" : "插件"}</h3>
        <input className="sc-input" aria-label="搜索本机扩展" placeholder="搜索名称、工具或用途" value={query} onChange={event => setQuery(event.target.value)} />
      </div>
      <div className="ext-list">
        {kind === "plugin" && plugins.length === 0 && <p className="sc-empty">没有匹配的本机插件。</p>}
        {kind === "skill" && skills.length === 0 && <p className="sc-empty">没有匹配的本机技能。</p>}
        {kind === "plugin" ? plugins.map(p => <PluginRow key={p.id ?? p.root} plugin={p} skills={data.skills} busy={!!busy}
          confirming={!!p.id && p.id === uninstallId} confirm={() => setUninstallId(p.id)} cancel={() => setUninstallId(null)}
          toggle={() => void mutate(p.enabled ? "plugins/disable" : "plugins/enable", { id: p.id }, `${p.name} 的启用状态已更新。`)}
          remove={() => void mutate("plugins/uninstall", { id: p.id }, `${p.name} 已从 ARIS 安装目录卸载。`)} />)
          : skills.map(s => <SkillRow key={s.name} skill={s} busy={!!busy} read={() => void readSkill(s.name)}
            toggle={() => void mutate(s.enabled ? "skills/disable" : "skills/enable", { name: s.name }, `${s.name} 的启用状态已更新。`)} />)}
      </div>
      {document && <section className="ext-document" aria-label={document.name + " 技能指令"}><div className="ext-heading"><strong>{document.name}</strong><button className="sc-button" onClick={() => setDocument(null)}>关闭指令</button></div><pre>{document.content}</pre></section>}
    </>}
  </section>;
}
