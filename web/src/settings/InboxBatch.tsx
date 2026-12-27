import { createContext, useContext, useState, type ReactNode } from "react";
import { RefreshEstimate } from "../RefreshEstimate";
import { QueueContext } from "./queuePlan";
import type { Delivery } from "./inboxItems";

type Props = {
  token: string; workspace: string; search: { query: string; filter: string };
  teams: Delivery[]; children: ReactNode;
};
type Choice = {
  candidates: Map<string, Delivery>; ids: string[]; disabled: boolean;
  toggle: (id: string, checked: boolean) => void;
};
const BatchContext = createContext<Choice | null>(null);

function hasChangedSource(team: Delivery) {
  return team.lanes.some(lane => lane.status === "affected" && lane.memories.some(link =>
    (link.relation === "cited" || link.relation === "searched" || link.relation === "result") &&
    (link.change === "memory_updated" || link.change === "memory_merged")));
}

// Filter changes discard the previous selection and every quote based on it.
// A dispatch attempt consumes the old quote even if its reply is lost.
export function InboxBatch(props: Props) {
  const queue = useContext(QueueContext)!;
  const key = JSON.stringify([props.search.query, props.search.filter, queue.epoch]);
  return <Selection key={key} {...props} disabled={queue.locked || queue.active} />;
}

function Selection({ token, workspace, teams, disabled, children }: Props & { disabled: boolean }) {
  const [ids, setIds] = useState<string[]>([]);
  const candidates = new Map(teams.filter(hasChangedSource).map(team => [team.team_id, team]));
  const selected = ids.flatMap(id => candidates.get(id) ?? []);
  const roles = selected.reduce((total, team) => total + team.plan.length, 0);
  function toggle(id: string, checked: boolean) {
    if (!disabled && candidates.has(id))
      setIds(current => checked ? [...new Set([...current, id])] : current.filter(item => item !== id));
  }
  return <BatchContext.Provider value={{ candidates, ids, disabled, toggle }}>
    {candidates.size > 0 && <section className="inbox-batch" aria-label="批量更新交付">
      <div className="mi-line">
        <strong>批量更新交付</strong>
        <button type="button" className="sc-button" disabled={disabled || selected.length === candidates.size}
          onClick={() => setIds([...new Set([...ids, ...candidates.keys()])])}>全选当前结果 · {candidates.size}</button>
        {!!selected.length && <button type="button" className="sc-button" onClick={() => setIds([])}>清空选择</button>}
      </div>
      {selected.length > 0 ? <>
        <div>估算清单 · {selected.length} 个团队 · {roles} 个角色</div>
        <div className="inbox-roster">{selected.map(team => <span key={team.team_id} title={team.team_id}>{team.name || team.team_id}</span>)}</div>
        <div className="mi-note">每个团队按全部待更新角色估算一次。切换筛选或搜索会清空选择。</div>
        <RefreshEstimate token={token} workspace={workspace}
          target={{ inbox: true, revisions: selected.map(({ team_id, revision }) => ({ team_id, revision })) }}
          teams={selected.map(({ team_id, plan }) => ({ team_id, lanes: plan }))} />
      </> : <div className="mi-note">勾选下方团队可合并估算，核对后再确认派发。</div>}
    </section>}
    {children}
  </BatchContext.Provider>;
}

export function useBatchChoice(team?: Delivery) {
  const batch = useContext(BatchContext);
  if (!team || !batch?.candidates.has(team.team_id)) return;
  const selected = batch.ids.includes(team.team_id);
  return {
    selected,
    checkbox: <input className="inbox-check" type="checkbox" aria-label={"加入批量估算 · " + (team.name || team.team_id)}
      checked={selected} disabled={batch.disabled} onChange={e => batch.toggle(team.team_id, e.target.checked)} />,
  };
}
