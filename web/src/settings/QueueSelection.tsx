import { useContext, useRef, useState, type ReactNode } from "react";
import { acceptedForTeams, canResume, changedAcceptance, QueueContext, sourceTeams, teamNames, upperPrice, type AcceptedTeam, type MemoryStamp,
  type ResumeItem, type ResumePlan, type SourceOrder } from "./queuePlan";
import { labelTeams } from "./teamLabels";

type Plan = (SourceOrder & {
  revision: string; name: string; memories?: MemoryStamp[];
  totals: { roles: number; calls: number; priced_roles: number; high_usd: number | null };
}) | ResumeItem;

export function useQueueFields(selected: { team_id: string }[], concurrency = 2) {
  return useState(() => ({ ids: selected.map(team => team.team_id), concurrency, amount: "" }));
}

type Props<T extends Plan> = {
  memory_id: string; latest_updated_at: string; teams: T[]; pending: boolean; inbox?: boolean;
  accepted?: AcceptedTeam[];
  batch?: ReturnType<typeof useQueueFields>;
  resume?: Pick<ResumePlan, "id" | "concurrency">;
  previous?: Map<string, SourceOrder>;
  children: (team: T) => ReactNode;
};

function selectable(team: Plan) {
  return "mode" in team ? canResume(team) : !!team.revision;
}

function sourceNote(team: Plan, roster: Map<string, Plan>, ids: string[], previous?: SourceOrder) {
  if (!team.after_teams && previous?.after_teams?.length) {
    const saved = sourceTeams(previous, roster);
    return saved.length ? "上次来源团队 · " + teamNames(saved) : "";
  }
  const sources = sourceTeams(team, roster);
  if (!sources.length) return "";
  if (!selectable(team)) return "来源团队 · " + teamNames(sources);
  if (!ids.includes(team.team_id)) return "同批先更新来源团队 · " + teamNames(sources);
  const selected = sources.filter(source => ids.includes(source.team_id));
  const omitted = sources.filter(source => !ids.includes(source.team_id));
  return [selected.length && "先更新来源团队 · " + teamNames(selected),
    omitted.length && "来源团队未选 · " + teamNames(omitted)].filter(Boolean).join("。");
}

export function QueueSelection<T extends Plan>({ memory_id, latest_updated_at, teams: rows, pending, children, resume, inbox, batch, previous, accepted }: Props<T>) {
  const queue = useContext(QueueContext)!;
  const teams = labelTeams(rows, queue.tags);
  const roster = new Map(teams.map(team => [team.team_id, team]));
  // A single-note quote or a resume preview always starts empty.
  const local = useQueueFields([], resume?.concurrency);
  const [fields, setFields] = batch ?? local;
  const { ids, concurrency, amount } = fields;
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
  const groups = accepted === undefined ? undefined : acceptedForTeams(rows, accepted);
  const problem = accepted !== undefined && (!groups || !inbox || resume) ? changedAcceptance : budget == null ? "" :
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
        ...(resume && { resume_id: resume.id }), ...(inbox && { inbox: true }),
        ...(groups && { accepted: groups.filter(group => ids.includes(group.team_id)) }),
        revisions: selected.map(({ team_id, revision, memories }) => ({
          team_id, revision: revision!, ...(inbox && { memories }),
        })),
      })) setSubmitted(true);
    } finally { sending.current = false; }
  }

  return <div className="rq-selection">
    <div className="re-note">{resume ? teams.some(selectable)
      ? "勾选要续办的团队。新预算只针对本次勾选的剩余工作，留空表示不设上限。"
      : "目前没有可续办的团队，请查看各团队的状态。"
      : accepted ? "估算和用量核对覆盖整批团队。确认后只派发勾选的团队，按每队完整的待更新计划执行。"
      : inbox ? "展开查看角色和费用，确认后只派发勾选的团队。同一批次重新估算会保留勾选、并发数和费用上限。"
      : "勾选要更新的团队，展开可查看每个角色的模型与费用。"}</div>
    <div className={resume ? "rq-list" : undefined}>
      {teams.map(team => {
        const note = sourceNote(team, roster, ids, previous?.get(team.team_id));
        return <div className="rq-option" key={team.team_id}>
          <input type="checkbox" title={team.team_id} aria-label={"选择团队 · " + (team.name || team.team_id)}
            aria-description={note || undefined}
            checked={ids.includes(team.team_id)} disabled={disabled || !selectable(team)}
            onChange={event => setFields({ ...fields,
              ids: event.target.checked ? [...ids, team.team_id] : ids.filter(id => id !== team.team_id) })} />
          {children(team)}
          {note && <div className="rq-source">{note}</div>}
        </div>;
      })}
    </div>
    {queue.active && !submitted && <div role="status">本项目已有队列在执行，进度见「最近更新队列」。</div>}
    {submitted ? <div role="status">已提交，进度见「最近更新队列」。再次更新前请重新估算。</div>
      : !!selected.length && <div className="rq-selection-body">
        <div role="status">
          {inbox && <div title={selected.map(team => team.team_id).join("、")}>
            本次{resume ? "续办" : "派发"}名单 · {selected.map(team => team.name || team.team_id).join("、")}
          </div>}
          已选 {selected.length} 个团队 · {roles} 个角色{!resume && ` · 上次调用 ${calls} 次`}
          <strong>预估上界合计 {upperPrice(high)}</strong>
        </div>
        <div className="rq-options">
          <label>并发团队数
            <select value={concurrency} disabled={disabled} onChange={event => setFields({ ...fields, concurrency: Number(event.target.value) })}>
              {[1, 2, 3, 4].map(n => <option key={n} value={n}>{n}</option>)}
            </select>
          </label>
          <label>预估费用上限 USD
            <input type="text" inputMode="decimal" placeholder="选填" disabled={disabled} value={amount}
              aria-invalid={!!problem} onChange={event => setFields({ ...fields, amount: event.target.value })}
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
