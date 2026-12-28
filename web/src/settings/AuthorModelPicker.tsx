import { useLayoutEffect, useRef, useState } from "react";
import { ReloadIcon } from "@radix-ui/react-icons";
import { KeiImport } from "../KeiImport";
import { routeReason, routeState } from "../keiHealthLabels";
import { keiChanged, readKei, watchKei } from "../keiSync";
import { canCopy, createRecoveryProfile } from "../laneRecovery";
import { modelChoices, profileProblem, recoveryBackupOrder, recoveryId, recoveryProfiles, recoveryRoutes } from "../modelChoices";
import type { KeiConfig, ModelProfile } from "../teamTypes";
import type { AuthorModelChoice } from "./authorDispatch";
import "./author-model-picker.css";

type Props = {
  token: string; workspace: string; original: string; vision: boolean; disabled: boolean;
  initial?: AuthorModelChoice;
  onSelect: (choice: AuthorModelChoice) => void;
  onCancel: () => void;
};

function Picker({ token, workspace, original, vision, disabled, initial, onSelect, onCancel }: Props) {
  const originalId = recoveryId(original);
  const [config, setConfig] = useState<KeiConfig>();
  const [id, setId] = useState(initial?.profileId ?? originalId);
  const [editing, setEditing] = useState(false);
  const [importing, setImporting] = useState(false);
  const [saving, setSaving] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const latest = useRef<KeiConfig | undefined>(undefined);
  const input = useRef<HTMLInputElement>(null);
  const write = useRef<AbortController | null>(null);
  const lifetime = useRef<AbortController | null>(null);

  function apply(next: KeiConfig) {
    const prior = latest.current;
    if (!Array.isArray(next?.profiles)) {
      setConfig(undefined);
      setEditing(false);
      setError("暂时无法读取 KEI 档案，请刷新重试。");
      setLoading(false);
      return;
    }
    if (!prior && initial && (initial.revision !== next.revision ||
        !recoveryProfiles(next, vision).some(p => p.id === initial.profileId && p.model === initial.model))) {
      setId("");
    }
    if (prior && prior.revision !== next.revision) {
      setEditing(false);
      const before = recoveryRoutes(prior), after = recoveryRoutes(next);
      setId(selected => before.get(selected) === after.get(selected) ? selected : "");
      setNotice("KEI 配置已更新，请核对本次档案。");
    }
    latest.current = next;
    setConfig(next);
    setLoading(false);
  }

  async function refresh(signal: AbortSignal, imported = false) {
    setLoading(true);
    setError("");
    setNotice("");
    try {
      const next = await readKei(token);
      if (signal.aborted) return;
      if (next) apply(next);
      if (imported) setNotice("已导入，请核对本次档案。尚未转交。");
    } catch {
      if (signal.aborted) return;
      setConfig(undefined);
      setError("暂时无法读取 KEI 档案，请刷新重试。");
    } finally {
      if (!signal.aborted) setLoading(false);
    }
  }

  useLayoutEffect(() => {
    const controller = lifetime.current = new AbortController();
    // Skip the synchronous cached value. This preview needs a fresh read.
    let subscribed = false;
    const stop = watchKei(token, next => { if (subscribed) apply(next); });
    subscribed = true;
    void refresh(controller.signal);
    return () => {
      controller.abort();
      write.current?.abort();
      stop();
    };
  }, [token]);

  useLayoutEffect(() => {
    const field = input.current;
    return () => { if (field) field.value = ""; };
  }, [editing]);

  const ready = recoveryProfiles(config, vision);
  const options = modelChoices(ready, id);
  const selected = options.find(p => p.id === id);
  const originalRows = config?.profiles.filter(p => p.id === originalId);
  const source = originalRows?.length === 1 ? originalRows[0] : undefined;
  const originalStatus = config?.profile_status?.[originalId];
  const reason = !source ? (originalRows?.length ? "档案 ID 重复" : "档案已移除") :
    vision && !source.vision ? "需要视觉输入" : ready.some(p => p.id === originalId) ? "就绪" :
      profileProblem(originalStatus) || "档案未就绪";
  const copySource = selected ?? source;
  const revision = config?.revision;
  const copyable = config && revision?.trim() && copySource && (!vision || copySource.vision) && canCopy(copySource, config);
  const locked = disabled || saving || importing || loading;
  const health = config?.health?.[id];
  const backups = (p: ModelProfile) => p.fallback_profile_ids?.length ? " · 备用 " + recoveryBackupOrder(p, ready) : "";
  const keyLabel = (profileId: string) => config?.profile_status?.[profileId]?.key_source === "profile" ? "独立 Key" : "网关 Key";

  async function copy(profile: ModelProfile) {
    const field = input.current;
    if (!field || !config || locked || write.current || !copyable || latest.current !== config) return;
    if (!field.value.trim()) { setError("请填写新的 KEI API Key。"); field.focus(); return; }
    const controller = write.current = new AbortController();
    setSaving(true); setError(""); setNotice("");
    try {
      const request = createRecoveryProfile(token, workspace, config, profile, field.value.trim(), controller.signal);
      field.value = "";
      const saved = await request;
      if (controller.signal.aborted) return;
      if (latest.current.revision !== revision) {
        keiChanged(token);
        setError("保存期间 KEI 配置已变化，请核对最新档案。");
        return;
      }
      keiChanged(token, saved.config);
      setId(saved.profile_id);
      setNotice("已选中保存的独立档案，尚未转交。");
    } catch {
      if (controller.signal.aborted) return;
      setError("未能确认独立档案，请核对 KEI 配置后重试。");
      void readKei(token, true).catch(() => {});
    } finally {
      if (!controller.signal.aborted) {
        write.current = null;
        setEditing(false); setSaving(false);
      }
    }
  }

  return <div className="ar-picker" role="group" aria-label="本次转交模型">
    <div className="ar-actions">
      <strong>仅本次转交</strong>
      {vision && <span>需支持视觉输入</span>}
      <button type="button" className="mi-toggle" disabled={locked || editing}
        onClick={() => void refresh(lifetime.current!.signal)}><ReloadIcon aria-hidden="true" />刷新档案</button>
    </div>
    {loading && <span role="status">正在核对 KEI 档案…</span>}
    {config && <>
      <span>原档案 [{originalId}] · {[originalStatus?.model || source?.model || source?.name, reason].filter(Boolean).join(" · ")}</span>
      {!revision?.trim() && <span role="alert">缺少 KEI 配置版本，请刷新档案。</span>}
      {!id && <span role="alert">原选择已变化，请重新选择档案。</span>}
      <select aria-label="本次使用的模型档案" value={selected?.id ?? ""} disabled={locked || editing || !options.length}
        onChange={e => { setId(e.target.value); setError(""); setNotice(""); }}>
        {!selected && <option value="" disabled>{options.length ? "请选择就绪档案" : "暂无可用档案"}</option>}
        {options.map(p => <option value={p.id} key={p.id}>
          {p.name || p.id} · {p.model} [{p.id}] · {keyLabel(p.id)}{backups(p)}
        </option>)}
      </select>
      <div className="ar-actions">
        {selected && <span>{selected.model} [{selected.id}] · {keyLabel(selected.id)}
          {backups(selected) || " · 无备用"}</span>}
        {copyable && !editing && <button type="button" className="mi-toggle" disabled={locked}
          onClick={() => { setEditing(true); setNotice(""); setError(""); }}>使用新 Key</button>}
      </div>
      {health && <span className="ar-cost">最近记录 · {routeReason(health)} · {routeState(health)}</span>}
      {editing && copyable && copySource && <div className="ar-picker-key">
        <span>复制 [{copySource.id}] 到本机，所有项目可用。关闭后保留副本，原档案和网关 Key 保持不变。</span>
        <input ref={input} type="password" autoComplete="new-password" autoFocus aria-label="KEI API Key"
          placeholder="粘贴新的 KEI API Key" disabled={locked}
          onKeyDown={e => { if (e.key === "Enter") { e.preventDefault(); e.stopPropagation(); void copy(copySource); } }} />
        <div className="ar-actions">
          <button type="button" className="sc-button" disabled={locked} onClick={() => { setEditing(false); setError(""); }}>放弃填写</button>
          <button type="button" className="sc-button" disabled={locked} onClick={() => void copy(copySource)}>
            {saving ? "正在保存…" : "保存独立档案"}</button>
        </div>
      </div>}
    </>}
    <div className="ar-picker-import">
      <span>导入将更新本机 KEI 网关和模型档案，影响所有项目。</span>
      <KeiImport token={token} disabled={disabled || saving || editing || loading} onActive={setImporting}
        onCompleted={signal => refresh(signal, true)} />
    </div>
    {error && <span role="alert">{error}</span>}
    {notice && <span role="status">{notice}</span>}
    <div className="ar-actions">
      <button type="button" className="sc-button" disabled={disabled || saving} onClick={onCancel}>取消选择</button>
      <button type="button" className="sc-button sc-primary" disabled={locked || editing || !selected || !revision?.trim()}
        onClick={() => {
          if (selected && revision && config === latest.current)
            onSelect({ profileId: selected.id, model: selected.model, revision });
        }}>使用此档案预览</button>
    </div>
  </div>;
}

export function AuthorModelPicker(props: Props) {
  return <Picker key={JSON.stringify([props.token, props.workspace, props.original, props.vision, props.initial])} {...props} />;
}
