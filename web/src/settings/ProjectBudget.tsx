import { useContext, useId, useLayoutEffect, useRef, useState } from "react";
import { ChevronDownIcon, ReloadIcon, TimerIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { budgetProgress, draftFor, fields, parseBudget, sameLimits, type BudgetDraft } from "../budgetLimits";
import { upperPrice } from "../publicPrice";
import { MemoryNavigation } from "./MemoryNavigation";
import { cycles, projectBudget, type Cycle, type ProjectBudgetView } from "./projectBudgetApi";
import "./project-budget.css";

type Props = { token: string; workspace: string };
type Draft = { revision: string | null; cycle: Cycle; values: BudgetDraft };
type Action = "load" | "save" | "clear" | "prices";
const utc = (stamp: string) => new Date(stamp).toISOString().slice(0, 16).replace("T", " ");

function Progress({ current }: { current: ProjectBudgetView }) {
  const { limits, revision, started_at } = current;
  if (!limits || !revision || !started_at) return <p>尚未启用。填写至少一项上限，从下次请求开始累计。</p>;
  const period = { ...current, limits, revision, started_at };
  const rows = budgetProgress(limits, period);
  const projected = budgetProgress(limits, {
    ...period, tokens: current.tokens + current.reserved_tokens, usd_high: current.usd_high + current.reserved_usd,
  });
  return <>
    <div className="pu-line">
      <span>{cycles[current.cycle]} · {utc(started_at)} 起{current.resets_at && " · " + utc(current.resets_at) + " 重置"} UTC</span>
      {!!current.in_flight && <b>{current.in_flight} 次请求待结算</b>}
    </div>
    {rows.map((row, i) => {
      const reserved = row.key === "max_tokens" ? current.reserved_tokens.toLocaleString("zh-CN")
        : row.key === "max_usd" ? upperPrice(current.reserved_usd) : null;
      const name = row.key === "max_tokens" ? "Token" : row.key === "max_usd" ? "KEI 参考价" : "请求";
      const { ratio, left } = projected[i];
      return <div key={row.key} className="pb-meter">
        <div className="pu-line"><span>{name} · {row.value} / {row.cap}
          {reserved && current.in_flight > 0 && <small> · 另预留 {reserved}</small>}</span>
          <b>{left}</b>
        </div>
        <progress aria-label={name + "预算进度"} aria-valuetext={left}
          max={1} value={row.unknown ? undefined : ratio} />
      </div>;
    })}
    {current.blocked && <p className="pu-warning" role="status">{current.blocked}</p>}
  </>;
}

// The surrounding project is keyed by workspace and token. The budget editor
// stays mounted independently of the usage report's selected date range.
export function ProjectBudget({ token, workspace }: Props) {
  const id = useId();
  const navigation = useContext(MemoryNavigation);
  const active = useRef<AbortController | null>(null);
  const [open, setOpen] = useState(false);
  const [current, setCurrent] = useState<ProjectBudgetView>();
  const [draft, setDraft] = useState<Draft>();
  const [pending, setPending] = useState<Action>();
  const [confirm, setConfirm] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [reload, setReload] = useState(false);
  useLayoutEffect(() => () => {
    active.current?.abort();
    active.current = null;
  }, []);

  const values = draft?.values ?? draftFor(current?.limits);
  const cycle = draft?.cycle ?? current?.cycle ?? "month";
  const { limits, error: invalid } = parseBudget(values);
  const stale = !!draft && draft.revision !== current?.revision;
  const dirty = !!limits && (cycle !== current?.cycle || !sameLimits(limits, current?.limits));
  const disabled = !token || !workspace || !!navigation?.busy || !!pending;
  const locked = disabled || stale || reload;
  const usd = !!values.max_usd.trim() || current?.limits?.max_usd != null;

  function edit(next: Partial<Draft>) {
    if (!current || locked || confirm) return;
    setNotice("");
    setError("");
    setDraft({ revision: current.revision, values, cycle, ...next });
  }

  async function run(action: Action) {
    if (active.current || disabled) return;
    const writing = action === "save" || action === "clear";
    if (writing && (locked || !current || (action === "save" ? !dirty || confirm
      : !confirm || !current.limits || current.in_flight > 0))) return;
    const controller = new AbortController();
    active.current = controller;
    const { signal } = controller;
    setPending(action);
    setError("");
    setNotice("");
    setConfirm(false);
    try {
      if (action === "prices") {
        await rpc(token, "kei/routing/prices", {}, signal);
        if (!signal.aborted) setNotice("已刷新 KEI 公开价，后续请求使用新价格。");
        return;
      }
      const result = await projectBudget(token, workspace, signal, writing ? {
        revision: current!.revision, cycle: action === "clear" ? current!.cycle : cycle,
        limits: action === "clear" ? null : limits!,
      } : undefined);
      if (signal.aborted) return;
      setCurrent(result);
      setReload(false);
      if (writing) {
        setDraft(undefined);
        setNotice(result.limits ? "已保存项目预算。" : "已关闭项目预算，历史回执已保留。");
      }
    } catch (e) {
      if (!signal.aborted) {
        if (action !== "prices") setReload(true);
        setError(errorText(e) || "项目预算暂时不可用。");
      }
    } finally {
      if (active.current === controller) {
        active.current = null;
        setPending(undefined);
      }
    }
  }

  function toggle() {
    if (open) {
      active.current?.abort();
      active.current = null;
      setPending(undefined);
      setConfirm(false);
    } else void run("load");
    setOpen(!open);
  }

  return <>
    <button type="button" className="sc-button pb-toggle" aria-expanded={open} aria-controls={open ? id : undefined}
      disabled={!token || !workspace || navigation?.busy || pending === "save" || pending === "clear"}
      onClick={toggle}><TimerIcon aria-hidden="true" />项目预算<ChevronDownIcon aria-hidden="true" /></button>
    {open && <section className="pb-section" aria-label="项目预算设置" id={id} aria-busy={!!pending}>
      <div className="pu-line"><b>项目预算</b>
        <button type="button" className="sc-button" aria-label="刷新项目预算" disabled={disabled}
          onClick={() => void run("load")}><ReloadIcon aria-hidden="true" />{pending === "load" ? "读取中…" : "刷新"}</button>
      </div>
      {error && <p role="alert" className="pu-warning">{error}</p>}
      {notice && <p role="status">{notice}</p>}
      {current && <>
        <Progress current={current} />
        <p className="pu-caption">本项目的聊天、团队、模型测试与后台任务共用额度。团队预算也会生效。用户脚本和外部工具直连的请求另计。</p>
        <div className="pb-fields">
          <label>预算周期<select className="sc-select" disabled={locked || confirm} value={cycle}
            onChange={e => edit({ cycle: e.target.value as Cycle })}>
            <option value="month">每月 1 日重置</option><option value="day">每天重置</option>
            <option value="manual">持续累计</option>
          </select></label>
          {fields.map(({ key, label }) => <label key={key}>{label}
            <input className="sc-input" type="text" inputMode={key === "max_usd" ? "decimal" : "numeric"}
              autoComplete="off" placeholder="不限" disabled={locked || confirm} value={values[key]}
              onChange={e => edit({ values: { ...values, [key]: e.target.value } })} />
          </label>)}
        </div>
        <p className="pu-caption">{cycle === "manual" ? "持续累计到关闭为止。" : "按 UTC 零点重置。"}
          {current.limits && "调整上限或周期会保留已用量。"}请求数含在途请求。Token 和费用先预留再结算，最后一批可能超出上限。</p>
        {usd && <div className="pu-line pb-prices">
          <span className="pu-caption">美元上限按 KEI 公开价上界估算。缓存有效期 24 小时，刷新时匿名查询。</span>
          <button type="button" className="sc-button" disabled={disabled || confirm} onClick={() => void run("prices")}>
            <ReloadIcon aria-hidden="true" />{pending === "prices" ? "正在刷新…" : "刷新 KEI 公开价"}</button>
        </div>}
        {!!current.unknown_tokens && (!!values.max_tokens.trim() || current.limits?.max_tokens != null) &&
          <p className="pu-warning">{current.unknown_tokens} 次请求缺少 Token 数。本期可改用请求次数上限。</p>}
        {!!current.unpriced && usd &&
          <p className="pu-warning">{current.unpriced} 次请求未计价。刷新只影响新请求，本期可改用请求次数上限。</p>}
        {invalid && !confirm && <p className="pu-warning" role="alert">{invalid}</p>}
        {reload && <p className="pu-warning">请先刷新项目预算，再核对当前设置。草稿已保留。</p>}
        {stale && <div className="pu-line">
          <span className="pu-warning">其他窗口已修改预算。载入最新设置会替换你的草稿。</span>
          <button type="button" className="sc-button" disabled={disabled || reload}
            onClick={() => setDraft(undefined)}>载入最新设置</button>
        </div>}
        {confirm ? <div className="pu-line pb-actions">
          <span>关闭后清空本期计数，保留历史回执。重新启用后从零累计。</span>
          <button type="button" className="sc-button" onClick={() => setConfirm(false)}>取消</button>
          <button type="button" className="sc-button sc-danger" disabled={locked}
            onClick={() => void run("clear")}>确认关闭项目预算</button>
        </div> : <div className="pu-line pb-actions">
          {current.limits && (current.in_flight > 0 ? <small>待请求结算后可关闭预算</small>
            : <button type="button" className="sc-button sc-danger" disabled={locked}
              onClick={() => setConfirm(true)}>关闭项目预算</button>)}
          {draft && !stale && <button type="button" className="sc-button" disabled={disabled}
            onClick={() => setDraft(undefined)}>放弃编辑</button>}
          <button type="button" className="sc-button sc-primary" disabled={locked || !dirty}
            onClick={() => void run("save")}>{pending === "save" ? "保存中…" : current.limits ? "保存项目预算" : "启用项目预算"}</button>
        </div>}
      </>}
    </section>}
  </>;
}
