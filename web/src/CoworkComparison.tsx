import { useState } from "react";
import { coworkSnapshot, CoworkTiming, type CoworkSnapshot } from "./CoworkEvidence";
import { categories } from "./ModelChoiceEvidence";
import { PartnerMetrics } from "./PartnerEfficiency";
import type { CoworkGroup, TaskCategory } from "./teamTypes";

type Helpers = Map<string, CoworkSnapshot>;

export function coworkGroups(profiles: { model: string; cowork?: CoworkGroup[] }[]) {
  const groups = new Map<TaskCategory, Map<string, Helpers>>();
  for (const { model, cowork } of profiles) {
    if (!model || !Array.isArray(cowork)) continue;
    for (const record of cowork) {
      const row = coworkSnapshot(record);
      if (!row) continue;
      const sets = groups.get(row.category) ?? new Map<string, Helpers>();
      const helpers = sets.get(row.requester) ?? new Map<string, CoworkSnapshot>();
      // One requested model may have multiple routes but shares a single
      // set of votes. Keep the official KEI quote regardless of route order.
      const prior = helpers.get(model);
      if (!prior?.efficiency || (prior.efficiency.median_cost_microusd == null &&
          row.efficiency?.median_cost_microusd != null)) helpers.set(model, row);
      sets.set(row.requester, helpers);
      groups.set(row.category, sets);
    }
  }
  return groups;
}

export function CoworkComparison({ category, groups }: { category: TaskCategory; groups: Map<string, Helpers> }) {
  const [selected, setSelected] = useState("");
  const options = [...groups.keys()];
  const requester = groups.has(selected) ? selected : options[0];
  const rows = [...(groups.get(requester) ?? [])];
  if (!rows.length) return null;
  return <details className="mc-partners">
    <summary>对比协助者 · {categories[category]} · {groups.size} 组</summary>
    <div className="mc-controls">
      <label>邀请方模型
        <select value={requester} onChange={e => setSelected(e.target.value)} aria-label="邀请方模型">
          {options.map(model => <option key={model} value={model}>{model}</option>)}
        </select>
      </label>
    </div>
    <table aria-label={categories[category] + "协助记录"}>
      <caption>{requester} 发起的{categories[category]}协助</caption>
      <thead><tr><th scope="col">协助模型</th><th scope="col">采纳</th><th scope="col">需返工</th><th scope="col">采纳率</th></tr></thead>
      {rows.map(([model, row]) => <tbody key={model}>
        <tr>
          <th scope="rowgroup">{model}</th><td>{row.adopted}</td><td>{row.revise}</td>
          <td>{row.total < 3 ? <span className="mc-note">未满 3 份</span> :
            (row.adopted / row.total).toLocaleString("zh-CN", { style: "percent", maximumFractionDigits: 1 })}</td>
        </tr>
        {(row.start || row.result || row.efficiency) && <tr><td colSpan={4} className="mc-details">
          <CoworkTiming row={row} />
          {row.efficiency && <PartnerMetrics data={row.efficiency} total={row.total} context="cowork" />}
        </td></tr>}
      </tbody>)}
    </table>
    <div className="mc-note mc-method">
      首选和备选各有至少 3 份同类协助评价时，ARIS 才会在邀请方给出的名单内比较。协助评价独立统计。
      邀请到交付包含等待时间。角色在原任务中直接答复时，可能没有独立开工记录。
      {rows.some(([, row]) => row.efficiency) && "用量只统计独立完成一项协助的轮次。估价按当前 KEI 公开价上界折算。"}
    </div>
  </details>;
}
