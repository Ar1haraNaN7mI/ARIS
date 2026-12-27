import { useState } from "react";
import { categories, collaborationSnapshot } from "./ModelChoiceEvidence";
import { PartnerMetrics } from "./PartnerEfficiency";
import type { Collaboration, TaskCategory } from "./teamTypes";

type Snapshot = NonNullable<ReturnType<typeof collaborationSnapshot>>;
type Group = { label: string; key: string; models: Map<string, Snapshot> };

export function partnerGroups(profiles: { model: string; collaborations?: Collaboration[] }[]) {
  const groups = new Map<TaskCategory, Map<string, Group>>();
  for (const { model, collaborations } of profiles) {
    if (!model || !Array.isArray(collaborations)) continue;
    for (const record of collaborations) {
      const row = collaborationSnapshot(record);
      if (!row) continue;
      const { category, label, key } = row;
      const sets = groups.get(category) ?? new Map<string, Group>();
      const group = sets.get(key) ?? { label, key, models: new Map<string, Snapshot>() };
      // Aliases share the same votes, but only an official KEI profile
      // can supply a price. Preserve that quote in either profile order.
      const existing = group.models.get(model);
      if (!existing?.efficiency || (existing.efficiency.median_cost_microusd == null &&
          row.efficiency?.median_cost_microusd != null)) group.models.set(model, row);
      sets.set(key, group);
      groups.set(category, sets);
    }
  }
  return groups;
}

export function PartnerComparison({ category, groups }: { category: TaskCategory; groups: Map<string, Group> }) {
  const [selected, setSelected] = useState("");
  const options = [...groups.values()];
  const group = groups.get(selected) ?? options[0];
  const rows = [...group.models.entries()];
  const measured = rows.some(([, row]) => row.efficiency);
  return <details className="mc-partners">
    <summary>对比搭档 · {categories[category]} · {options.length} 组</summary>
    <div className="mc-controls">
      <label>直接上游组合
        <select value={group.key} aria-label="直接上游组合" onChange={e => setSelected(e.target.value)}>
          {options.map(o => <option key={o.key} value={o.key}>{o.label}</option>)}
        </select>
      </label>
    </div>
    <table aria-label={categories[category] + "交付的搭档记录"}>
      <caption>接收「{group.label}」成果后，各模型的{categories[category]}交付评价</caption>
      <thead><tr><th scope="col">下游模型</th><th scope="col">采纳</th><th scope="col">需返工</th><th scope="col">采纳率</th></tr></thead>
      {rows.map(([model, { adopted, revise, total, efficiency }]) =>
        <tbody key={model}>
          <tr>
            <th scope="rowgroup">{model}</th><td>{adopted}</td><td>{revise}</td>
            <td>{total < 3 ? <span className="mc-note">未满 3 份</span> :
              (adopted / total).toLocaleString("zh-CN", { style: "percent", maximumFractionDigits: 1 })}</td>
          </tr>
          {measured && <tr><td colSpan={4} className="mc-details">
            {efficiency ? <PartnerMetrics data={efficiency} total={total} context="routing" /> :
              <span className="mc-note">暂无可核对的整轮记录</span>}
          </td></tr>}
        </tbody>)}
    </table>
    <div className="mc-note mc-method">{measured ? <>
      <div>整轮从下游角色开工算到交付，含工具耗时。估价根据历史用量、缓存记录和当前 KEI 公开价上界折算，实际费用以账单为准。</div>
      <div>交付评价相近且候选各有至少 3 份整轮记录时，先保留耗时在最快值 120% 以内的模型。若剩余模型都有整轮估价，优先选估价较低的模型。</div>
    </> : "这组搭档暂无可核对的整轮记录。"}</div>
  </details>;
}
