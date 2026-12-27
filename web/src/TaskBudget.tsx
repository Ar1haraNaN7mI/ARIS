import { useLayoutEffect, useRef, useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import { Cross1Icon, ReloadIcon, TimerIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { teamIsActive } from "./teamConversationModel";
import type { BudgetLimits, Team, TeamBudget } from "./teamTypes";
import { budgetProgress, draftFor, fields, parseBudget, sameLimits } from "./budgetLimits";
import "./task-budget.css";

type Props = { token: string; workspace: string; busy: boolean } & (
  { team: Team; save: (workspace: string, id: string, revision: string | null, limits: BudgetLimits | null) => Promise<Team | undefined> } |
  { team?: never; draft?: BudgetLimits; apply: (limits: BudgetLimits | null) => void }
);
type EditorProps = Props & { close: () => void };

function guidance(team: Team) {
  const period = team.usage_budget;
  if (!period) return;
  if (teamIsActive(team)) return period.blocked && period.blocked + "。在途请求会继续，执行结束后可以修改。";
  const reason = period.in_flight ? "上轮仍有未结算请求，请核对并重新保存任务预算" : period.blocked;
  if (!reason) return;
  if (team.status === "completed") return reason + "。保存后可发送新消息。";
  if (team.status === "waiting_input") return reason + "。保存后点顶部「补充信息」。";
  return reason + "。保存后点顶部「继续」恢复任务。";
}

function Progress({ period }: { period: TeamBudget }) {
  return <div className="tb-progress">
    <div className="tb-line"><strong>当前周期</strong>
      <span>{new Date(period.started_at).toLocaleString("zh-CN")} 起</span>
    </div>
    {budgetProgress(period.limits, period).map(row => <div key={row.key}>
      <div className="tb-line"><span>{row.value} / {row.cap}</span>
        <strong>{row.left}</strong></div>
      <progress aria-label={row.unit + " 预算进度"} value={row.unknown ? undefined : row.ratio} max={1} />
    </div>)}
    {!!period.in_flight && <span>待结算 {period.in_flight} 次请求</span>}
  </div>;
}

function Prices({ token, busy }: { token: string; busy: boolean }) {
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => request.current?.abort(), []);
  async function refresh() {
    if (!token || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setPending(true);
    setNotice("");
    setError("");
    try {
      await rpc(token, "kei/routing/prices", {}, signal);
      if (!signal.aborted) setNotice("已刷新公开价，任务仍由你手动开始或继续。");
    } catch (failure) {
      if (!signal.aborted) setError(errorText(failure) || "公开价刷新失败。");
    } finally {
      if (!signal.aborted) { request.current = null; setPending(false); }
    }
  }
  return <div className="tb-prices">
    <p>按每次请求当时的 KEI 公开价上界估算。价格缓存有效期 24 小时。缓存过期、线路未计价或使用其他网关时，请求会在发送前暂停。</p>
    <div className="tb-line">
      <button type="button" disabled={busy || !token || pending} onClick={() => void refresh()}>
        <ReloadIcon />{pending ? "正在刷新…" : "刷新 KEI 公开价"}
      </button>
      <span>匿名查询，无需 Key</span>
    </div>
    {error && <p role="alert">{error}</p>}
    {notice && <p role="status">{notice}</p>}
  </div>;
}

function Editor(props: EditorProps) {
  const { team, token, workspace, busy, close } = props;
  const current = team?.usage_budget;
  const limits = team ? current?.limits : props.draft;
  const revision = current?.revision ?? null;
  const [base, setBase] = useState(revision);
  const [values, setValues] = useState(() => draftFor(limits));
  const [confirm, setConfirm] = useState(false);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [editing, setEditing] = useState(false);
  const parsed = parseBudget(values);
  const locked = busy || saving;
  const active = teamIsActive(team) || !!team?.archived;
  const notice = team && guidance(team);
  const stale = revision !== base;
  const dirty = !!parsed.limits && (!!current?.in_flight || !sameLimits(limits, parsed.limits));

  function reset() {
    setBase(revision);
    setValues(draftFor(limits));
    setConfirm(false);
    setError("");
    setEditing(false);
  }
  // During execution keep showing progress. When an idle editor has an
  // unsaved draft, never rebase it on a concurrent budget change silently.
  useLayoutEffect(() => { if (stale && !editing && !confirm && !saving) reset(); }, [stale, editing, confirm, saving]);

  async function save(next: BudgetLimits | null) {
    if (locked || stale || active || !workspace || !token) return;
    if (!team) {
      props.apply(next);
      close();
      return;
    }
    setSaving(true);
    setError("");
    try {
      const saved = await props.save(workspace, team.id, base, next);
      if (saved?.id !== team.id) throw new Error("任务已变化，请重新核对预算。");
      close();
    } catch (reason) {
      setError(errorText(reason) || "预算未保存，请重试。");
    } finally { setSaving(false); }
  }

  const usd = !!values.max_usd.trim() || current?.limits.max_usd != null;
  return <Dialog.Content className="tb-dialog" onKeyDown={e => {
    // A new task can be edited from either of the two composer forms.
    if (e.key === "Enter" && e.target instanceof HTMLInputElement) e.preventDefault();
  }}>
    <header className="tb-line">
      <Dialog.Title>任务预算</Dialog.Title>
      <Dialog.Close aria-label="关闭预算设置" type="button"><Cross1Icon /></Dialog.Close>
    </header>
    <Dialog.Description>{team ? team.name + " · " : "仅用于本次新任务 · "}
      {current ? "调整上限会保留本周期累计用量。" : "从启用时开始累计，未填的项目不限额。"}</Dialog.Description>
    {current && <Progress period={current} />}
    {notice && <div className="tb-warning">{notice}</div>}
    {active ? <p>{team?.archived ? "恢复已归档会话后可修改预算。" : "执行期间预算只读，任务停止后可以修改。"}</p> : <>
      <div className="tb-fields">{fields.map(({ key, label }) => <label key={key}>{label}
        <input type="text" inputMode={key === "max_usd" ? "decimal" : "numeric"} autoComplete="off"
          placeholder="不限" value={values[key]} disabled={locked || confirm}
          onChange={event => {
            setValues({ ...values, [key]: event.target.value });
            setEditing(true);
            setError("");
          }} />
      </label>)}</div>
      {parsed.error && <p role="alert">{parsed.error}</p>}
      {stale && <div className="tb-line">
        <span className="tb-warning">预算已在其他地方变更。载入最新值会替换当前草稿。</span>
        <button type="button" disabled={locked} onClick={reset}>载入最新预算</button>
      </div>}
    </>}
    <p>请求上限在发送前检查，计入 Admin、各角色、协议重试和备用请求。Token 按输入与输出之和统计，不含独立复盘及后台任务。</p>
    <p>Token 或费用达到上限会暂停后续请求，在途请求可能使总量超出上限。缺少对应计数也会暂停。费用按公开价估算，实际扣款请看 KEI 账单。</p>
    {!!current?.unknown_tokens && <p className="tb-warning">{current.unknown_tokens} 次请求缺少 Token 计数。清空 Token 上限或关闭预算后可以继续。</p>}
    {!!current?.unpriced && <p className="tb-warning">{current.unpriced} 次请求缺少价格。刷新只影响新请求，本周期可清空费用上限或关闭预算。</p>}
    {usd && <Prices token={token} busy={locked} />}
    {error && <p role="alert">{error}</p>}
    {!active && <footer className="tb-line">
      {confirm ? <>
        <p>关闭后清空本周期计数，历史回执保留。再次启用会从头累计。</p>
        <button type="button" disabled={locked} onClick={() => setConfirm(false)}>取消</button>
        <button type="button" className="tb-danger" disabled={locked || stale} onClick={() => void save(null)}>确认关闭预算</button>
      </> : <>
        {limits && <button type="button" disabled={locked || stale} className="tb-danger"
          onClick={() => team ? setConfirm(true) : void save(null)}>{team ? "关闭预算" : "移除预算"}</button>}
        <button type="button" className="tb-primary" disabled={locked || stale || !dirty}
          onClick={() => parsed.limits && void save(parsed.limits)}>{saving ? "保存中…" : team ? "保存预算" : "应用预算"}</button>
      </>}
    </footer>}
  </Dialog.Content>;
}

function Button(props: Props) {
  const { team } = props;
  const [open, setOpen] = useState(false);
  const current = team?.usage_budget;
  const limits = team ? current?.limits : props.draft;
  const rows = limits ? budgetProgress(limits, current) : [];
  const text = rows.map(row => current ? row.value + "/" + row.cap : row.cap).join(" · ");
  return <Dialog.Root open={open} onOpenChange={setOpen}>
    <Dialog.Trigger asChild><button type="button" className="tb-trigger" aria-label="任务预算"
      disabled={props.busy && !team} data-blocked={!!current?.blocked} title={text || "限制本任务的请求、Token 或预估费用"}>
      <TimerIcon aria-hidden="true" />任务预算{text && <span>{text}</span>}
    </button></Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="tb-overlay" />
      <Editor {...props} close={() => setOpen(false)} />
    </Dialog.Portal>
  </Dialog.Root>;
}

export function TaskBudget(props: Props) {
  return <Button key={JSON.stringify([props.token, props.workspace, props.team?.id])} {...props} />;
}

export function BudgetNotice({ team }: { team: Team }) {
  const notice = guidance(team);
  return notice ? <div className="tb-notice" role="status">{notice}</div> : null;
}
