import { useEffect, useMemo, useRef, useState } from "react";
import { KeiImport } from "./KeiImport";
import { fallbackOptions, KeiFallbacks } from "./KeiFallbacks";
import { HealthSummary, KeiRouteHealth, ProfileHealth } from "./KeiRouteHealth";
import { KeiRouting } from "./KeiRouting";
import { keiChanged, readKei, watchKei } from "./keiSync";
import { CheckCircledIcon, ExclamationTriangleIcon, InfoCircledIcon, Pencil1Icon, PlusIcon, TrashIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { profileProblem } from "./modelChoices";
import { familyLabels, type KeiConfig, type ModelFamily, type ModelProfile } from "./teamTypes";
import "./kei-profile-status.css";

type Props = { token: string; onChanged?: (published?: KeiConfig) => void | Promise<void> };

// Empty optional controls become undefined, while saved options can be null.
function changedFields(profile: ModelProfile, saved: ModelProfile) {
  return (Object.keys(profile) as (keyof ModelProfile)[])
    .filter(key => key === "fallback_profile_ids"
      ? JSON.stringify(profile[key] ?? []) !== JSON.stringify(saved[key] ?? [])
      : (profile[key] ?? null) !== (saved[key] ?? null));
}

function profileIndicators(config: KeiConfig, saved: KeiConfig, keyDraft: boolean) {
  const baseline = new Map(saved.profiles.map(profile => [profile.id, profile]));
  return config.profiles.map(profile => {
    const original = baseline.get(profile.id);
    const status = saved.profile_status?.[profile.id];
    const configDraft = !original || (profile !== original && changedFields(profile, original).length > 0)
      || (!profile.base_url && saved.base_url !== config.base_url);
    const pendingKey = keyDraft && (configDraft ? !profile.api_key_env : status?.key_source === "gateway");
    if (configDraft || pendingKey) return {
      state: "draft", label: "尚未保存", Icon: Pencil1Icon,
      detail: configDraft && pendingKey ? "分别保存配置和网关密钥后检查" :
        configDraft ? "保存配置后检查此档案" : "点击上方的“保存密钥”后检查",
    };
    if (!status) return { state: "unknown", label: "未检查", Icon: InfoCircledIcon, detail: "当前服务未提供档案状态" };
    const own = status.key_source === "profile";
    if (status.state === "ready") {
      const protocol = status.protocol ?? profile.protocol;
      const route = protocol === "responses" ? "Responses" : protocol === "chat_completions" ? "Chat Completions" : "";
      const model = status.model && status.model !== profile.model.trim() ? "实际模型 " + status.model : "";
      return { state: "ready", label: "本地就绪", Icon: CheckCircledIcon,
        detail: [route, own ? "独立 Key" : "网关 Key", model].filter(Boolean).join(" · ") };
    }
    const detail = status.state === "missing_model" ? "填写网关提供的模型 ID，或从 KEI API 导入"
      : status.state === "invalid" ? "检查模型 ID 和此档案使用的 Base URL"
      : own ? "检查高级配置中的密钥环境变量，或重新导入此档案" : "在上方填写 API Key 并保存密钥";
    return { state: status.state, label: profileProblem(status), Icon: ExclamationTriangleIcon, detail };
  });
}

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
      const edits = changedFields(current, baseline).map(key => [key, current[key]]);
      profiles.push({ ...incoming, ...Object.fromEntries(edits) });
    }
    remaining.delete(incoming.id);
  }
  // Keep locally added profiles and unsaved edits to externally removed ones.
  for (const item of remaining.values()) {
    const prior = old.get(item.id);
    if (!prior || changedFields(item, prior).length) profiles.push(item);
  }
  return { ...fresh, profiles, base_url: draft.base_url === previous.base_url ? fresh.base_url : draft.base_url };
}

export function KeiSettings(props: Props) {
  return <KeiPanel key={props.token} {...props} />;
}

function KeiPanel({ token, onChanged }: Props) {
  const [editor, setEditor] = useState<{ saved: KeiConfig; draft: KeiConfig }>();
  const config = editor?.draft;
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
  const indicators = editor ? profileIndicators(editor.draft, editor.saved, !!key.trim()) : [];
  const ready = indicators.filter(item => item.state === "ready").length;
  const drafts = indicators.filter(item => item.state === "draft").length;
  const fallbacks = useMemo(() => editor ? fallbackOptions(editor.draft, editor.saved) : [], [editor]);
  const invalidFallback = fallbacks.some(plan => plan.invalid);

  function apply(fresh: KeiConfig, baseline = stored.current) {
    stored.current = fresh;
    setEditor(current => ({ saved: fresh, draft: reconcile(baseline, current?.draft, fresh) }));
  }
  function setConfig(draft: KeiConfig) {
    setEditor(current => current && { ...current, draft });
  }

  async function read(signal: AbortSignal, imported?: string) {
    const loaded = await readKei(token);
    if (signal.aborted || !loaded) return;
    // A shared feed can supply a cached config before this panel's first read.
    // Same-revision reads intentionally do not broadcast changes to drafts.
    if (loaded.revision && stored.current?.revision === loaded.revision && stored.current !== loaded && !mutation.current) {
      stored.current = loaded;
      setEditor(current => current && { ...current, saved: loaded });
    }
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
    setEditor(current => {
      if (!current) return current;
      const profiles = current.draft.profiles.map((profile, i) => i === index ? { ...profile, ...patch } : profile);
      return { ...current, draft: { ...current.draft, profiles } };
    });
  }
  function removeProfile(id: string) {
    if (!config) return;
    const profiles = config.profiles.filter(profile => profile.id !== id).map(profile =>
      profile.fallback_profile_ids?.includes(id)
        ? { ...profile, fallback_profile_ids: profile.fallback_profile_ids.filter(other => other !== id) }
        : profile);
    setConfig({ ...config, profiles });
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
      <div className="kei-key-row"><label className="aris-field">网关 API Key <small>{key.trim() ? "新密钥尚未保存" : config.configured ? "已配置 · 不显示已保存密钥" : "尚未配置"}</small><input type="password" autoComplete="new-password" value={key} placeholder="输入新密钥" onChange={(e) => setKey(e.target.value)} /></label><button className="outline-button" disabled={locked || !key.trim()} onClick={() => void perform(async signal => {
        const saved = await rpc<KeiConfig>(token, "kei/credential", { api_key: key, revision: config.revision }, signal);
        if (signal.aborted) return;
        keiChanged(token, saved);
        apply(saved);
        setKey(current => current === key ? "" : current);
        setModels([]);
        setNotice("密钥已保存。");
      })}>保存密钥</button></div>
      <div className="aris-split-heading"><h3>模型档案 <span>{config.profiles.length}</span></h3><button className="outline-button" disabled={locked || invalidFallback} onClick={() => void perform(async signal => {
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
      <KeiRouting token={token} saved={editor.saved} busy={locked} />
      <KeiRouteHealth token={token} saved={editor.saved} draft={config} keyDraft={!!key.trim()} busy={locked}>
      {!!indicators.length && <div className="kei-status-summary">
        {config.profile_status && <strong>本地就绪 {ready}/{indicators.length}</strong>}
        {!!drafts && <span>{drafts} 项待保存</span>}
        <span>仅检查本地配置，未测试模型连接。</span>
        <HealthSummary />
      </div>}
      <datalist id="kei-model-catalog">{models.map((id) => <option key={id} value={id} />)}</datalist>
      <div className="kei-profile-list">{config.profiles.map((profile, index) => <fieldset className="kei-profile" key={profile.id}>
        <legend>{profile.name.trim() || profile.id}</legend>
        <ProfileIndicator {...indicators[index]} />
        <ProfileHealth id={profile.id} label={profile.name.trim() || profile.id} />
        <div className="kei-profile-grid">
          <label className="aris-field">名称<input value={profile.name} onChange={(e) => patchProfile(index, { name: e.target.value })} /></label>
          <label className="aris-field">模型家族<select value={profile.family} onChange={(e) => patchProfile(index, { family: e.target.value as ModelFamily })}>{Object.entries(familyLabels).map(([id, label]) => <option key={id} value={id}>{label}</option>)}</select></label>
          <label className="aris-field">模型 ID<input list="kei-model-catalog" value={profile.model} placeholder="填写网关实际提供的 ID" onChange={(e) => patchProfile(index, { model: e.target.value })} /></label>
          <label className="aris-field">API 协议<select value={profile.protocol ?? ""} onChange={(e) => patchProfile(index, { protocol: (e.target.value || undefined) as ModelProfile["protocol"] })}><option value="">自动选择</option><option value="chat_completions">Chat Completions</option><option value="responses">Responses</option></select></label>
        </div>
        <details className="profile-advanced"><summary>高级配置</summary><div className="kei-profile-grid"><label className="aris-field">独立 Base URL <small>留空继承网关</small><input value={profile.base_url || ""} onChange={(e) => patchProfile(index, { base_url: e.target.value || undefined })} /></label><label className="aris-field">密钥环境变量 <small>可选</small><input value={profile.api_key_env || ""} onChange={(e) => patchProfile(index, { api_key_env: e.target.value || undefined })} /></label><label className="aris-field">最大输出 tokens<input type="number" min={1} value={profile.max_tokens || ""} onChange={(e) => patchProfile(index, { max_tokens: e.target.value ? Number(e.target.value) : undefined })} /></label><label className="aris-field">Temperature<input type="number" min={0} max={2} step={0.1} value={profile.temperature ?? ""} onChange={(e) => patchProfile(index, { temperature: e.target.value ? Number(e.target.value) : undefined })} /></label></div><label className="profile-thinking"><input type="checkbox" checked={profile.thinking || false} onChange={(e) => patchProfile(index, { thinking: e.target.checked })} />启用思考（需要上游模型支持）</label></details>
        <KeiFallbacks plan={fallbacks[index]} onChange={fallback_profile_ids => patchProfile(index, { fallback_profile_ids })} />
        <div className="kei-profile-footer"><code>{profile.id}</code><button className="icon-button" aria-label={`删除模型 ${profile.name.trim() || profile.id}`} onClick={() => removeProfile(profile.id)}><TrashIcon /></button></div>
      </fieldset>)}</div>
      </KeiRouteHealth>
      <div className="inline-actions"><button className="outline-button" onClick={() => setConfig({ ...config, profiles: [...config.profiles, { id: `model-${crypto.randomUUID().slice(0, 8)}`, name: "新模型", family: "gpt", model: "" }] })}><PlusIcon />添加模型</button>
      <button className="solid-button" disabled={locked || invalidFallback || !config.base_url.trim()} onClick={() => void perform(async signal => {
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

function ProfileIndicator({ Icon, label, state, detail }: ReturnType<typeof profileIndicators>[number]) {
  return <div className="kei-profile-status" data-state={state}>
    <strong><Icon aria-hidden="true" />{label}</strong>
    <span>{detail}</span>
  </div>;
}
