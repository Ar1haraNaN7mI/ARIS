import { useContext, useRef, useState, type ReactNode } from "react";
import { canResume, QueueContext, upperPrice, type ResumeItem, type ResumePlan } from "./queuePlan";

type Plan = {
  team_id: string; revision: string; name: string;
  totals: { roles: number; calls: number; priced_roles: number; high_usd: number | null };
} | ResumeItem;
type Props<T extends Plan> = {
  memory_id: string; latest_updated_at: string; teams: T[]; pending: boolean;
  resume?: Pick<ResumePlan, "id" | "concurrency">;
  children: (team: T) => ReactNode;
};

function selectable(team: Plan) {
  return "mode" in team ? canResume(team) : !!team.revision;
}

export function QueueSelection<T extends Plan>({ memory_id, latest_updated_at, teams, pending, children, resume }: Props<T>) {
  const queue = useContext(QueueContext)!;
  const [ids, setIds] = useState<string[]>([]);
  const [concurrency, setConcurrency] = useState(resume?.concurrency ?? 2);
  const [amount, setAmount] = useState("");
  const [submitted, setSubmitted] = useState(false);
  const sending = useRef(false);
  const selected = teams.filter(team => selectable(team) && ids.includes(team.team_id));
  const roles = selected.reduce((n, team) => n + ("mode" in team ? team.remaining.length : team.totals.roles), 0);
  const calls = selected.reduce((n, team) => n + ("totals" in team ? team.totals.calls : 0), 0);
  const high = selected.reduce<number | null>((sum, team) => {
    const price = "mode" in team ? team.high_usd :
      team.totals.priced_roles === team.totals.roles ? team.totals.high_usd : null;
    return sum == null || price == null ? null : sum + price;
  }, 0);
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
        ...(resume && { resume_id: resume.id }),
        revisions: selected.map(({ team_id, revision }) => ({ team_id, revision: revision! })),
      })) setSubmitted(true);
    } finally { sending.current = false; }
  }

  return <div className="rq-selection">
    <div className="re-note">{resume ? teams.some(selectable)
      ? "勾选要续办的团队。新预算只针对本次勾选的剩余工作，留空表示不设上限。"
      : "目前没有可续办的团队，请查看各团队的状态。"
      : "勾选要更新的团队，展开可查看每个角色的模型与费用。"}</div>
    <div className={resume ? "rq-list" : undefined}>
      {teams.map(team => <div className="rq-option" key={team.team_id}>
        <input type="checkbox" aria-label={"选择团队 · " + (team.name || team.team_id)}
          checked={ids.includes(team.team_id)} disabled={disabled || !selectable(team)}
          onChange={event => setIds(event.target.checked ? [...ids, team.team_id] : ids.filter(id => id !== team.team_id))} />
        {children(team)}
      </div>)}
    </div>
    {queue.active && !submitted && <div role="status">本项目已有队列在执行，进度见「最近更新队列」。</div>}
    {submitted ? <div role="status">已提交，进度见「最近更新队列」。再次更新前请重新估算。</div>
      : !!selected.length && <div className="rq-selection-body">
        <div role="status">
          已选 {selected.length} 个团队 · {roles} 个角色{!resume && ` · 上次调用 ${calls} 次`}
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
        {resume && selected.some(team => "mode" in team && team.mode === "retry") &&
          <div className="rq-warning">上次失败的角色会从本轮开头重新执行。请先核对已提交的外部操作，避免重复发送或发布。</div>}
        <div className="re-note">上限仅用于核对启动时重算的 KEI 公开价上界，不限制实际扣费。更新会调用模型，可能改写各角色负责的交付。</div>
        <button type="button" className="rq-start" disabled={disabled || !!problem}
          onClick={() => void start()}>{resume ? "确认续办" : "开始更新"}所选 {selected.length} 个团队</button>
      </div>}
  </div>;
}
