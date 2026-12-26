import { useEffect, useRef, useState } from "react";
import { KeiImport } from "./KeiImport";
import { keiChanged, readKei, watchKei } from "./keiSync";
import { PlusIcon, TrashIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { familyLabels, type KeiConfig, type ModelFamily, type ModelProfile } from "./teamTypes";

type Props = { token: string; onChanged?: (published?: KeiConfig) => void | Promise<void> };

// Import can fill in an existing placeholder profile, including its private
// credential reference. Replay just the user's changed fields on top of it.
function reconcile(previous: KeiConfig | undefined, draft: KeiConfig | undefined, fresh: KeiConfig) {
  if (!previous || !draft || previous === draft) return fresh;
  const old = new Map(previous.profiles.map(profile => [profile.id, profile]));
  const remaining = new Map(draft.profiles.map(profile => [profile.id, profile]));
  const profiles: ModelProfile[] = [];
  for (const incoming of fresh.profiles) {
    const baseline = old.get(incoming.id);
    const current = remaining.get(incoming.id);
    if (!baseline || !current) {
      if (!baseline) profiles.push(incoming);
    } else {
      const edits = (Object.keys(current) as (keyof ModelProfile)[])
        .filter(key => current[key] !== baseline[key]).map(key => [key, current[key]]);
      profiles.push({ ...incoming, ...Object.fromEntries(edits) });
    }
    remaining.delete(incoming.id);
  }
  // Keep locally added profiles and unsaved edits to externally removed ones.
  for (const item of remaining.values()) if (old.get(item.id) !== item) profiles.push(item);
  return { ...fresh, profiles, base_url: draft.base_url === previous.base_url ? fresh.base_url : draft.base_url };
}

export function KeiSettings(props: Props) {
  return <KeiPanel key={props.token} {...props} />;
}

function KeiPanel({ token, onChanged }: Props) {
  const [config, setConfig] = useState<KeiConfig>();
  const [key, setKey] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [importActive, setImportActive] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const stored = useRef<KeiConfig | undefined>(undefined);
  const deferred = useRef<KeiConfig | undefined>(undefined);
  const mutation = useRef<AbortController | null>(null);
  const locked = busy || importActive;

  function apply(fresh: KeiConfig, baseline = stored.current) {
    stored.current = fresh;
    setConfig(current => reconcile(baseline, current, fresh));
  }

  async function read(signal: AbortSignal, imported?: string) {
    const loaded = await readKei(token);
    if (signal.aborted || !loaded) return;
    if (imported) {
      setModels([]);
      setError("");
      setNotice(imported);
    }
    await onChanged?.(loaded);
  }

  useEffect(() => {
    const controller = new AbortController();
    const stop = watchKei(token, next => {
      if (mutation.current) { deferred.current = next; return; }
      apply(next);
      setModels([]);
    });
    void read(controller.signal).catch(e => { if (!controller.signal.aborted) setError(errorText(e)); });
    return () => { stop(); controller.abort(); mutation.current?.abort(); };
  }, [token]);

  async function perform(action: (signal: AbortSignal) => Promise<void>) {
    if (locked || mutation.current) return;
    const controller = new AbortController();
    mutation.current = controller;
    setBusy(true); setError(""); setNotice("");
    try {
      await action(controller.signal);
      if (!controller.signal.aborted) await onChanged?.(stored.current);
    } catch (e) {
      if (!controller.signal.aborted) {
        setError(errorText(e));
        // The server may have rejected a stale revision. Rebase only the
        // changed controls; keep the user's key draft out of the snapshot.
        void readKei(token, true).catch(() => {});
      }
    } finally {
      mutation.current = null;
      if (!controller.signal.aborted) {
        if (deferred.current && deferred.current !== stored.current) {
          apply(deferred.current);
          setModels([]);
        }
        deferred.current = undefined;
        setBusy(false);
      }
    }
  }
  function patchProfile(index: number, patch: Partial<ModelProfile>) {
    setConfig((previous) => previous && { ...previous, profiles: previous.profiles.map((profile, i) => i === index ? { ...profile, ...patch } : profile) });
  }
  return <div className="kei-settings">
    <div className="aris-section-heading"><span className="eyebrow">ONE GATEWAY / MANY MODELS</span><h2>KEI API</h2><p>一个网关连接整个团队。每位智能体使用独立的模型档案。</p></div>
    <KeiImport token={token} disabled={busy} onActive={active => {
      setImportActive(active);
      if (active) { setError(""); setNotice(""); }
    }} onCompleted={read} />
    {error && <div className="aris-error" role="alert">{error}</div>}
    {notice && <p className="aris-success" role="status">{notice}</p>}
    {!config ? <p className="subtle">正在读取连接配置…</p> : <>
      <label className="aris-field">API Base URL<input value={config.base_url} placeholder="https://your-gateway.example/v1" onChange={(e) => setConfig({ ...config, base_url: e.target.value })} /></label>
      <div className="kei-key-row"><label className="aris-field">API Key <small>{config.configured ? "已配置 · 不显示已保存密钥" : "尚未配置"}</small><input type="password" autoComplete="new-password" value={key} placeholder="输入新密钥" onChange={(e) => setKey(e.target.value)} /></label><button className="outline-button" disabled={locked || !key.trim()} onClick={() => void perform(async signal => {
        const saved = await rpc<KeiConfig>(token, "kei/credential", { api_key: key, revision: config.revision }, signal);
        if (signal.aborted) return;
        keiChanged(token, saved);
        apply(saved);
        setKey(current => current === key ? "" : current);
        setModels([]);
        setNotice("密钥已保存。");
      })}>保存密钥</button></div>
      <div className="aris-split-heading"><h3>模型档案 <span>{config.profiles.length}</span></h3><button className="outline-button" disabled={locked} onClick={() => void perform(async signal => {
        // Save the endpoint first so discovery uses precisely the visible gateway.
        const saved = await rpc<KeiConfig>(token, "kei/update", { base_url: config.base_url, profiles: config.profiles, revision: config.revision }, signal);
        if (signal.aborted) return;
        keiChanged(token, saved);
        apply(saved, config);
        const result = await rpc<{ models: { id: string }[] }>(token, "kei/models", {}, signal);
        if (signal.aborted) return;
        setModels(result.models.map((model) => model.id));
        setNotice(`已读取 ${result.models.length} 个模型，可在模型 ID 中选择。`);
      })}><ReloadIcon />从网关获取模型</button></div>
      <datalist id="kei-model-catalog">{models.map((id) => <option key={id} value={id} />)}</datalist>
      <div className="kei-profile-list">{config.profiles.map((profile, index) => <fieldset className="kei-profile" key={profile.id}>
        <legend>{profile.name || `模型 ${index + 1}`}</legend>
        <div className="kei-profile-grid">
          <label className="aris-field">名称<input value={profile.name} onChange={(e) => patchProfile(index, { name: e.target.value })} /></label>
          <label className="aris-field">模型家族<select value={profile.family} onChange={(e) => patchProfile(index, { family: e.target.value as ModelFamily })}>{Object.entries(familyLabels).map(([id, label]) => <option key={id} value={id}>{label}</option>)}</select></label>
          <label className="aris-field">模型 ID<input list="kei-model-catalog" value={profile.model} placeholder="填写网关实际提供的 ID" onChange={(e) => patchProfile(index, { model: e.target.value })} /></label>
          <label className="aris-field">API 协议<select value={profile.protocol ?? ""} onChange={(e) => patchProfile(index, { protocol: (e.target.value || undefined) as ModelProfile["protocol"] })}><option value="">自动选择</option><option value="chat_completions">Chat Completions</option><option value="responses">Responses</option></select></label>
        </div>
        <details className="profile-advanced"><summary>高级配置</summary><div className="kei-profile-grid"><label className="aris-field">独立 Base URL <small>留空继承网关</small><input value={profile.base_url || ""} onChange={(e) => patchProfile(index, { base_url: e.target.value || undefined })} /></label><label className="aris-field">密钥环境变量 <small>可选</small><input value={profile.api_key_env || ""} onChange={(e) => patchProfile(index, { api_key_env: e.target.value || undefined })} /></label><label className="aris-field">最大输出 tokens<input type="number" min={1} value={profile.max_tokens || ""} onChange={(e) => patchProfile(index, { max_tokens: e.target.value ? Number(e.target.value) : undefined })} /></label><label className="aris-field">Temperature<input type="number" min={0} max={2} step={0.1} value={profile.temperature ?? ""} onChange={(e) => patchProfile(index, { temperature: e.target.value ? Number(e.target.value) : undefined })} /></label></div><label className="profile-thinking"><input type="checkbox" checked={profile.thinking || false} onChange={(e) => patchProfile(index, { thinking: e.target.checked })} />启用思考（需要上游模型支持）</label></details>
        <div className="kei-profile-footer"><code>{profile.id}</code><button className="icon-button" aria-label={`删除模型 ${profile.name}`} onClick={() => setConfig({ ...config, profiles: config.profiles.filter((_, i) => i !== index) })}><TrashIcon /></button></div>
      </fieldset>)}</div>
      <div className="inline-actions"><button className="outline-button" onClick={() => setConfig({ ...config, profiles: [...config.profiles, { id: `model-${crypto.randomUUID().slice(0, 8)}`, name: "新模型", family: "gpt", model: "" }] })}><PlusIcon />添加模型</button>
      <button className="solid-button" disabled={locked || !config.base_url.trim() || config.profiles.some((p) => !p.name.trim())} onClick={() => void perform(async signal => {
        const saved = await rpc<KeiConfig>(token, "kei/update", { base_url: config.base_url, profiles: config.profiles, revision: config.revision }, signal);
        if (signal.aborted) return;
        keiChanged(token, saved);
        apply(saved, config);
        setNotice("网关与模型档案已保存。");
      })}>{busy ? "正在处理…" : "保存配置"}</button></div>
      <p className="subtle kei-hint">使用 KEI API 返回的模型 ID。自动选择时，GPT / Codex 优先使用 Responses，其他家族使用 Chat Completions。</p>
    </>}
  </div>;
}
