import { useMemo, useRef, useState } from "react";
import { categories, qualitySnapshot } from "./ModelChoiceEvidence";
import { executionModes, WorkflowPerformance } from "./WorkflowPerformance";
import type { TaskCategory, Workflow, WorkflowGroup } from "./teamTypes";
import "./workflow-experience.css";

const known = (topic: TaskCategory) => typeof topic === "string" && Object.hasOwn(categories, topic);

// Each reference indexes an earlier role. Reject the whole structure if
// a branch is ambiguous or doesn't reach the final delivery.
export function workflowSnapshot(value?: Workflow | null, owner?: TaskCategory) {
  const { intents, nodes } = value ?? {};
  if (!Array.isArray(intents) || !intents.length ||
      intents.some((topic, i) => !known(topic) || (i > 0 && topic <= intents[i - 1])) ||
      (intents.length > 1 && intents.includes("general")) ||
      !Array.isArray(nodes) || !nodes.length || nodes.length > 8 ||
      (owner && nodes.at(-1)?.category !== owner)) return;
  const used = new Set<number>();
  const levels: number[] = [];
  const waves: number[][] = [];
  for (const [i, node] of nodes.entries()) {
    if (!node || !known(node.category) || !Array.isArray(node.depends_on)) return;
    const deps = node.depends_on;
    if (deps.length > i || deps.some(d => !Number.isInteger(d) || d < 0 || d >= i) ||
        new Set(deps).size !== deps.length) return;
    deps.forEach(d => used.add(d));
    const level = deps.reduce((next, d) => Math.max(next, levels[d] + 1), 0);
    levels.push(level);
    (waves[level] ??= []).push(i);
  }
  if (used.size !== nodes.length - 1) return;
  const label = intents.map(t => categories[t]).join(" + ");
  const key = JSON.stringify([intents, nodes.map(n => [n.category, [...n.depends_on].sort()])]);
  return { nodes, waves, key, label, general: intents[0] === "general" };
}

export type WorkflowSnapshot = NonNullable<ReturnType<typeof workflowSnapshot>>;
type Row = { path: WorkflowSnapshot; adopted: number; revise: number; total: number; modes: ReturnType<typeof executionModes> };

function groupWorkflows(values: WorkflowGroup[]) {
  const groups = new Map<string, Map<string, Row>>();
  const duplicates = new Set<string>();
  if (!Array.isArray(values)) return groups;
  for (const value of values) {
    const path = workflowSnapshot(value);
    const counts = qualitySnapshot(value);
    if (!path || !counts || duplicates.has(path.key)) continue;
    const rows = groups.get(path.label) ?? new Map<string, Row>();
    // The server has already counted distinct teams. Two copies cannot
    // be added together, and contradictory totals cannot both be shown.
    const prior = rows.get(path.key);
    if (prior && (prior.adopted !== counts.adopted || prior.revise !== counts.revise)) {
      rows.delete(path.key);
      duplicates.add(path.key);
    } else {
      const modes = executionModes(value, path);
      // Identical votes can still carry conflicting execution summaries.
      // Preserve the graph and votes without presenting a spurious winner.
      if (prior && JSON.stringify(prior.modes) !== JSON.stringify(modes)) prior.modes = [];
      else rows.set(path.key, { path, ...counts, modes });
    }
    if (rows.size) groups.set(path.label, rows);
    else groups.delete(path.label);
  }
  return groups;
}

function Roles({ path }: { path: WorkflowSnapshot }) {
  const { nodes, waves } = path;
  return <div className="mc-roles" role="group" aria-label={`${path.label} · ${nodes.length} 人分工`}>
    {waves.map((wave, index) => <div className="mc-wave" key={index}>
      {wave.map(i => <div className="mc-step" key={i}>
        <span className="mc-id">{i + 1}</span>{categories[nodes[i].category]}
        {!!nodes[i].depends_on.length &&
          <small>接收 {nodes[i].depends_on.map(id => id + 1).join("、")}</small>}
        {i === nodes.length - 1 && <small className="mc-price">{nodes.length === 1 ? "独立交付" : "交付"}</small>}
      </div>)}
      {wave.length > 1 && <small className="mc-note">可并行</small>}
    </div>)}
  </div>;
}

export function WorkflowDetails({ path }: { path: WorkflowSnapshot }) {
  return <details>
    <summary>当时的分工 · {path.label} · {path.nodes.length} 人</summary>
    <Roles path={path} />
  </details>;
}

export function WorkflowExperience({ values, inspect }: {
  values: WorkflowGroup[]; inspect?: (path: WorkflowSnapshot) => void;
}) {
  const groups = useMemo(() => groupWorkflows(values), [values]);
  const [selection, setSelection] = useState("");
  const diagrams = useRef<HTMLTableElement>(null);
  const group = groups.get(selection) ?? groups.values().next().value;
  if (!group) return null;
  const rows = [...group.values()];
  const { label, general } = rows[0].path;
  const measured = rows.some(row => row.modes.length);
  const reveal = (index: number) => {
    const diagram = diagrams.current?.tBodies.item(index);
    diagram?.focus({ preventScroll: true });
    diagram?.scrollIntoView?.({ block: "nearest" });
  };
  return <details className="mc-partners">
    <summary>分工经验 · {groups.size} 类任务</summary>
    {groups.size > 1 && <div className="mc-controls">
      <label>任务组合
        <select value={label} onChange={e => setSelection(e.target.value)} aria-label="任务组合">
          {[...groups.keys()].map(key => <option key={key}>{key}</option>)}
        </select>
      </label>
    </div>}
    <div className="mc-workflows" key={label}>
      {measured && <WorkflowPerformance rows={rows} reveal={reveal} />}
      <table ref={diagrams} aria-label={label + "的分工经验"}>
        <caption>{label} · {rows.length} 种分工</caption>
        <thead><tr><th scope="col">角色数</th><th scope="col">采纳</th><th scope="col">需返工</th><th scope="col">采纳率</th></tr></thead>
        {rows.map(({ path, adopted, revise, total, modes }, i) => <tbody key={path.key} tabIndex={measured ? -1 : undefined}>
          <tr><th scope="rowgroup">{measured && <span className="mc-plan-number">分工 {i + 1}</span>}{path.nodes.length} 人</th><td>{adopted}</td><td>{revise}</td>
            <td>{total < 3 ? <span className="mc-note">未满 3 个团队</span> :
              (adopted / total).toLocaleString("zh-CN", { style: "percent", maximumFractionDigits: 1 })}</td></tr>
          <tr><td colSpan={4} className="mc-details">
            <Roles path={path} />
            {measured && !modes.length && <div className="mc-note">暂无可核对的整轮记录</div>}
            {inspect && <button type="button" className="mc-votes" aria-label={`查看第 ${i + 1} 种分工的评价`}
              onClick={() => inspect(path)}>查看相关评价</button>}
          </td></tr>
        </tbody>)}
      </table>
    </div>
    <div className="mc-note mc-method">
      {!measured && <div>暂无可核对的整轮记录。</div>}
      每种分工按团队统计，同一团队只计最近一次有效评价。
      {general ? "通用任务仅供查看，Admin 会根据本次需求安排角色。" :
        "排除当前会话后，同类任务中至少有 3 个团队评价过的分工才供 Admin 参考。每次最多参考 3 种，包含角色类型、交接关系、评价数量和可核对的整轮统计。"}
    </div>
  </details>;
}
