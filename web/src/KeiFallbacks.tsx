import { ArrowDownIcon, ArrowUpIcon, Cross1Icon } from "@radix-ui/react-icons";
import { useState } from "react";
import { BackupHealth, ProfileHealth } from "./KeiRouteHealth";
import type { KeiConfig, ModelProfile } from "./teamTypes";

function gateway(value: string) {
  try {
    const url = new URL(value.trim().replace(/\/+$/, "").replace(/\/(chat\/completions|responses)$/, ""));
    if (!["http:", "https:"].includes(url.protocol) || url.username || url.password || /[?#]/.test(value)) return;
    return url.href === "https://kei-code.com/" ? "https://kei-code.com/v1" : url.href;
  } catch { return; }
}

// Compare the configured URLs, not a temporary environment override. A new
// model or credential binding needs a fresh local status before it is offered.
function route(profile: ModelProfile, config: KeiConfig, saved: KeiConfig, original?: ModelProfile) {
  const endpoint = gateway(profile.base_url ?? config.base_url);
  const status = saved.profile_status?.[profile.id];
  const sameModel = profile.model.trim() === original?.model.trim() && profile.family === original?.family;
  const model = (sameModel && status?.model?.trim()) || profile.model.trim();
  const ready = !!profile.id && sameModel && !!model && !!endpoint && status?.state === "ready"
    && (profile.api_key_env ?? null) === (original?.api_key_env ?? null) && endpoint === gateway(original?.base_url ?? saved.base_url);
  return { profile, model, endpoint, ready, label: [profile.name.trim() || profile.id, model].filter(Boolean).join(" · ") };
}

export function fallbackOptions(config: KeiConfig, saved: KeiConfig) {
  const originals = new Map(saved.profiles.map(profile => [profile.id, profile]));
  const routes = config.profiles.map(p => route(p, config, saved, originals.get(p.id)));
  const byId = new Map(routes.map(item => [item.profile.id, item]));
  return routes.map(main => {
    const ids = main.profile.fallback_profile_ids ?? [];
    const used = new Set([main.model]);
    const configured = new Set([main.profile.model.trim()]);
    const incompatible = (item: typeof main) =>
      !main.endpoint || item.endpoint !== main.endpoint ? "需使用同一网关" :
      main.profile.vision && !item.profile.vision ? "需支持视觉输入" : "";
    const rows = ids.map((id, index) => {
      const item = byId.get(id);
      const staticModel = item?.profile.model.trim();
      const problem = id === main.profile.id ? "不能选择自身" : ids.indexOf(id) !== index ? "档案重复"
        : !item ? "档案已移除" : staticModel && configured.has(staticModel) ? "模型重复" : incompatible(item);
      // An environment override can temporarily resolve to an existing model.
      // Keep the stored order and skip that route just as the runtime does.
      const ready = !!item?.ready && !used.has(item.model);
      if (staticModel) configured.add(staticModel);
      if (item?.model) used.add(item.model);
      return { id, label: item?.label || id, problem, ready };
    });
    function choices() {
      const candidates = new Map<string, typeof main>();
      if (main.ready) for (const item of routes) {
        if (!item.ready || incompatible(item) || used.has(item.model) ||
          (item.profile.model.trim() && configured.has(item.profile.model.trim()))) continue;
        // Prefer the stable imported profile over its family shortcut, which
        // can be redirected by a later import.
        const alias = candidates.get(item.model)?.profile;
        if (!alias || (alias.id === alias.family && item.profile.id.startsWith("kei-" + alias.family + "-")))
          candidates.set(item.model, item);
      }
      return [...candidates.values()];
    }
    return { main, ids, rows, choices, invalid: rows.some(row => !!row.problem) };
  });
}

export function KeiFallbacks({ plan, onChange }: {
  plan: ReturnType<typeof fallbackOptions>[number]; onChange: (ids: string[]) => void;
}) {
  const { ids, rows, main, invalid } = plan;
  const [expanded, setExpanded] = useState(false);
  const options = expanded ? plan.choices() : [];
  function move(from: number, to: number) {
    const next = [...ids];
    [next[from], next[to]] = [next[to], next[from]];
    onChange(next);
  }
  return <details className="kei-fallbacks" onToggle={event => setExpanded(event.currentTarget.open)}>
    <summary>备用模型 · {ids.length ? ids.length + " 个" : "未启用"}
      {invalid ? <b>请修正或移除无效项后保存</b> : rows.some(row => !row.ready) && <b>含未就绪档案</b>}
      {!expanded && <BackupHealth ids={ids} />}
    </summary>
    {expanded && <>
    <div>主模型保持固定。首包前遇到连接故障、超时、HTTP 408、429 或部分 5xx 时，按下列顺序尝试。鉴权失败、余额不足、参数错误或明确禁止重试时不切换。只用这一层备用，重试可能额外计费。</div>
    {!!rows.length && <ol>{rows.map((row, index) => <li key={row.id + ":" + index}>
      <div>
        <span>{index + 1}. {row.label}</span>
        {(row.problem || !row.ready) && <b>{row.problem || "未就绪，运行时会跳过"}</b>}
        {!row.problem && <ProfileHealth id={row.id} label={"备用 " + row.label} />}
      </div>
      <button type="button" className="icon-button" aria-label={"上移备用模型 " + row.label}
        disabled={index === 0} onClick={() => move(index, index - 1)}><ArrowUpIcon /></button>
      <button type="button" className="icon-button" aria-label={"下移备用模型 " + row.label}
        disabled={index === ids.length - 1} onClick={() => move(index, index + 1)}><ArrowDownIcon /></button>
      <button type="button" className="icon-button" aria-label={"移除备用模型 " + row.label}
        onClick={() => onChange(ids.filter((_, i) => i !== index))}><Cross1Icon /></button>
    </li>)}</ol>}
    <div className="kei-fallback-actions">
      <label className="aris-field">
        <select value="" aria-label="添加备用模型" disabled={!options.length} onChange={event => {
          const id = event.target.value;
          if (options.some(item => item.profile.id === id)) onChange([...ids, id]);
        }}>
          <option value="">{!main.ready ? "请先保存并确认主模型就绪" : options.length ? "添加备用模型…"
            : main.profile.vision ? "同网关暂无其他可用视觉模型" : "同网关暂无其他可用模型"}</option>
          {options.map(item => <option key={item.profile.id} value={item.profile.id}>{item.label}</option>)}
        </select>
      </label>
      {ids.length > 1 && <button type="button" className="outline-button" onClick={() => onChange([])}>清空备用</button>}
    </div>
    </>}
  </details>;
}
