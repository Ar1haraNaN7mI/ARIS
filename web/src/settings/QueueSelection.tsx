import { useContext, useRef, useState, type ReactNode } from "react";
import { QueueContext, upperPrice } from "./RefreshQueue";

type Plan = {
  team_id: string; revision: string; name: string;
  totals: { roles: number; calls: number; priced_roles: number; high_usd: number | null };
};
type Props<T extends Plan> = {
  memory_id: string; latest_updated_at: string; teams: T[]; pending: boolean;
  children: (team: T) => ReactNode;
};

export function QueueSelection<T extends Plan>({ memory_id, latest_updated_at, teams, pending, children }: Props<T>) {
  const queue = useContext(QueueContext)!;
  const [ids, setIds] = useState<string[]>([]);
  const [concurrency, setConcurrency] = useState(2);
  const [amount, setAmount] = useState("");
  const [submitted, setSubmitted] = useState(false);
  const sending = useRef(false);
  const selected = teams.filter(team => ids.includes(team.team_id));
  const roles = selected.reduce((n, team) => n + team.totals.roles, 0);
  const calls = selected.reduce((n, team) => n + team.totals.calls, 0);
  const priced = selected.every(({ totals: t }) => t.priced_roles === t.roles && t.high_usd != null);
  const high = priced ? selected.reduce((n, team) => n + team.totals.high_usd!, 0) : null;
  const budget = amount.trim() === "" ? null : Number(amount.trim());
  const problem = budget == null ? "" :
    !/^\d*\.?\d+$/.test(amount.trim()) || !Number.isFinite(budget) || budget <= 0 ? "请输入大于 0 的美元金额，或留空。" :
    high == null ? "所选团队有角色未完整计价，请取消勾选相关团队或留空上限。" :
    high - budget > Number.EPSILON * high * 8 ? "预估上界超过上限，请调整选择、上限或重新估算。" : "";
  const disabled = pending || submitted || queue.locked || queue.active;

  async function start() {
    if (sending.current || disabled || !selected.length || problem) return;
    sending.current = true;
    try {
      if (await queue.start({
        memory_id, latest_updated_at, concurrency, budget_usd: budget,
        revisions: selected.map(({ team_id, revision }) => ({ team_id, revision })),
      })) setSubmitted(true);
    } finally { sending.current = false; }
  }

  return <div className="rq-selection">
    <div className="re-note">勾选要更新的团队，展开可查看每个角色的模型与费用。</div>
    {teams.map(team => <div className="rq-option" key={team.team_id}>
      <input type="checkbox" aria-label={"选择团队 · " + (team.name || team.team_id)}
        checked={ids.includes(team.team_id)} disabled={disabled}
        onChange={event => setIds(event.target.checked ? [...ids, team.team_id] : ids.filter(id => id !== team.team_id))} />
      {children(team)}
    </div>)}
    {queue.active && !submitted && <div role="status">本项目已有队列在执行，进度见「最近更新队列」。</div>}
    {submitted ? <div role="status">已提交，进度见「最近更新队列」。再次更新前请重新估算。</div>
      : !!selected.length && <div className="rq-selection-body">
        <div role="status">
          已选 {selected.length} 个团队 · {roles} 个角色 · 上次调用 {calls} 次
          <strong>预估上界合计 {upperPrice(high)}</strong>
        </div>
        <div className="rq-options">
          <label>并发团队数
            <select value={concurrency} disabled={disabled} onChange={event => setConcurrency(Number(event.target.value))}>
              {[1, 2, 3, 4].map(n => <option key={n} value={n}>{n}</option>)}
            </select>
          </label>
          <label>预估费用上限 USD
            <input type="text" inputMode="decimal" placeholder="选填" disabled={disabled} value={amount}
              aria-invalid={!!problem} onChange={event => setAmount(event.target.value)}
              onKeyDown={event => { if (event.key === "Enter") event.preventDefault(); }} />
          </label>
        </div>
        {problem && <div role="alert" className="rq-warning">{problem}</div>}
        <div className="re-note">上限仅用于核对启动时重算的 KEI 公开价上界，不限制实际扣费。更新会调用模型，可能改写各角色负责的交付。</div>
        <button type="button" className="rq-start" disabled={disabled || !!problem}
          onClick={() => void start()}>开始更新所选 {selected.length} 个团队</button>
      </div>}
  </div>;
}
