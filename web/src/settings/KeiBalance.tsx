import { useContext, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { ChevronDownIcon, ReloadIcon, TokensIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { format } from "../publicPrice";
import { Toggle } from "./Controls";
import { MemoryNavigation } from "./MemoryNavigation";
import { keiBalance, keyStates, type BalanceReport, type KeyGroup } from "./keiBalanceApi";
import "./kei-balance.css";

type Props = { token: string; workspace: string };
type Action = "read" | "refresh" | "save" | "prices";
const label = "本项目派工前检查 Key";
const utc = (s: string) => new Date(s).toISOString().slice(0, 19).replace("T", " ") + " UTC";

function CheckedAt({ report }: { report: BalanceReport }) {
  const { checked_at, stale } = report;
  const [expired, setExpired] = useState(false);
  // Re-label an aging snapshot without polling the service.
  useEffect(() => {
    if (!checked_at || stale) return;
    const delay = Math.min(60_000, Date.parse(checked_at) + 60_000 - Date.now());
    const timer = setTimeout(() => setExpired(true), Math.max(0, delay));
    return () => clearTimeout(timer);
  }, [checked_at, stale]);
  if (!checked_at) return <span>刷新时向 kei-code.com 查询，每个 Key 一次。</span>;
  return <span>查询于 {utc(checked_at)}
    {(stale || expired) && <span className="pu-warning"> · 快照已过期，请刷新</span>}</span>;
}

function Group({ group }: { group: KeyGroup }) {
  const { status, models, profiles, key_limit_usd, key_remaining_usd, subscription, wallet_usd, expires_at } = group;
  return <article className="kb-group">
    <div className="pu-line">
      <b>{models.join("、")}</b>
      <span className={status === "active" ? "kb-active" : status === "unchecked" ? "pu-caption" : "pu-warning"}>
        {keyStates[status]}</span>
    </div>
    <small>档案 {profiles.join("、")}{expires_at && " · Key 到期 " + utc(expires_at)}</small>
    {wallet_usd !== null && <dl>
      <div><dt>钱包余额</dt><dd>{format.format(wallet_usd)}</dd></div>
      <div><dt>Key 剩余</dt><dd>{key_remaining_usd === null || key_limit_usd === null ? "不限额" : <>
        {format.format(key_remaining_usd)}<small> / {format.format(key_limit_usd)}</small></>}</dd></div>
      <div><dt>限额套餐剩余</dt><dd>{subscription ? <>
        {format.format(subscription.remaining_usd)}<small> / {format.format(subscription.limit_usd)}</small>
      </> : "未提供"}</dd></div>
    </dl>}
    {subscription?.expires_at && <small>套餐最早到期 {utc(subscription.expires_at)}</small>}
  </article>;
}

// ProjectUsage remounts on workspace or token change. Period changes only
// remount the historical usage panel, independent of this live account view.
export function KeiBalance({ token, workspace }: Props) {
  const id = useId();
  const navigation = useContext(MemoryNavigation);
  const active = useRef<AbortController | null>(null);
  const [open, setOpen] = useState(false);
  const [report, setReport] = useState<BalanceReport>();
  const [pending, setPending] = useState<Action>();
  const [error, setError] = useState("");
  const [prices, setPrices] = useState<{ ok: boolean; message: string }>();
  const disabled = !token || !workspace || !!navigation?.busy;
  const busy = disabled || !!pending;

  function cancel() {
    active.current?.abort();
    active.current = null;
  }
  useLayoutEffect(() => cancel, []);

  async function run(action: Action) {
    if (active.current || busy || (action === "save" && !report)) return;
    const controller = new AbortController();
    active.current = controller;
    setPending(action);
    setError("");
    setPrices(undefined);
    try {
      if (action === "prices") {
        await rpc(token, "kei/routing/prices", {}, controller.signal);
        if (!controller.signal.aborted) setPrices({ ok: true, message: "已刷新 KEI 公开价，供后续派工使用。" });
        return;
      }
      const result = await keiBalance(token, workspace, controller.signal,
        action === "refresh" ? { refresh: true } : action === "save" && report
          ? { revision: report.revision, preflight: !report.preflight } : undefined);
      if (!controller.signal.aborted) setReport(result);
    } catch (e) {
      if (!controller.signal.aborted) {
        if (action === "prices") {
          setPrices({ ok: false, message: errorText(e) || "刷新公开价失败，请稍后重试。" });
          return;
        }
        setReport(undefined);
        setError(errorText(e) || "暂时无法读取 KEI 余额。");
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
      cancel();
      setPending(undefined);
      setReport(undefined);
    } else void run("read");
    setOpen(!open);
  }

  return <>
    <button className="sc-button pb-toggle" type="button" aria-expanded={open} aria-controls={open ? id : undefined}
      disabled={disabled || pending === "save"} onClick={toggle}>
      <TokensIcon aria-hidden="true" />KEI 余额<ChevronDownIcon aria-hidden="true" />
    </button>
    {open && <section className="pb-section kb-section" id={id} aria-label="KEI 余额" aria-busy={!!pending}>
      {pending === "read" && <p role="status">正在读取本地设置…</p>}
      {error && <div className="pu-line">
        <span className="pu-warning" role="alert">{error}</span>
        <button className="sc-button" type="button" disabled={busy} onClick={() => void run("read")}>重新读取</button>
      </div>}
      {report && <>
        <div className="pu-line">
          <b>KEI 账户 · {report.groups.length} 个 Key</b>
          {!!report.groups.length && <button type="button" className="sc-button" disabled={busy}
            onClick={() => void run("refresh")}><ReloadIcon aria-hidden="true" />
            {pending === "refresh" ? "正在查询…" : "刷新 KEI 余额"}
          </button>}
        </div>
        {report.groups.length ? <>
          <p className="pu-caption" role="status"><CheckedAt report={report} key={report.checked_at} /></p>
          {report.groups.map(g => <Group key={g.profiles[0]} group={g} />)}
          <p className="pu-caption">金额以美元计。多个 Key 可能共用钱包和套餐，三项额度分别显示。</p>
        </> : <p className="pu-caption">请先在「模型服务」配置 kei-code.com 的模型和 Key。</p>}
        <div className="pu-line kb-preflight">
          <b>{label}</b>
          <Toggle label={label} checked={report.preflight} disabled={busy} onChange={() => void run("save")} />
        </div>
        <p className="pu-caption">开启后，Admin 派工前向 KEI 查询，60 秒内复用结果。自动选模会跳过已失效、停用、过期或限额用完的 Key，固定模型保留绑定并提示处理。钱包为零或查询失败时仍可派工。</p>
        <p className="pu-caption">ARIS 在本地合计同一 Key 在各阶段的预计用量。条件相近时，优先选额度预计够用的档案。估算不足仍可派工，「选模依据」里的 Key 评估只记录结论、角色数和请求数。</p>
        <div className="pu-line kb-prices">
          <span className="pu-caption">估算使用 24 小时内的本地公开价。刷新价格只做匿名查询。</span>
          <button type="button" className="sc-button" disabled={busy} onClick={() => void run("prices")}>
            <ReloadIcon aria-hidden="true" />{pending === "prices" ? "正在刷新…" : "刷新 KEI 公开价"}
          </button>
        </div>
        {prices && <p className={prices.ok ? "pu-caption" : "pu-warning"} role={prices.ok ? "status" : "alert"}>{prices.message}</p>}
      </>}
    </section>}
  </>;
}
