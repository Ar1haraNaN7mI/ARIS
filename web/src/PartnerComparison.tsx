import { useState } from "react";
import { categories, collaborationSnapshot } from "./ModelChoiceEvidence";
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
      // Aliases of a requested model all carry the same project counts.
      group.models.set(model, row);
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
      <tbody>{[...group.models.entries()].map(([model, { adopted, revise, total }]) =>
        <tr key={model}>
          <th scope="row">{model}</th><td>{adopted}</td><td>{revise}</td>
          <td>{total < 3 ? <span className="mc-note">未满 3 份</span> :
            (adopted / total).toLocaleString("zh-CN", { style: "percent", maximumFractionDigits: 1 })}</td>
        </tr>)}</tbody>
    </table>
  </details>;
}
