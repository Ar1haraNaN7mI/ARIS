import { ChevronRightIcon, CounterClockwiseClockIcon } from "@radix-ui/react-icons";
import { useLayoutEffect, useRef, useState } from "react";
import { errorText, rpc } from "../api";
import { phases, upperPrice } from "./queuePlan";
import { settled } from "./usageReport";

type Batch = {
  id: string; created_at: string; status: keyof typeof phases; resumed_from: string | null;
  teams: string[]; roles: number; high_usd: number | null;
};
type History = { workspace: string; incomplete: boolean; batches: Batch[] };
type Props = {
  token: string; workspace: string; disabled?: boolean; activeId?: string; selected?: string;
  open: boolean; onToggle: () => void; onPick: (id: string) => void; children: string;
};

// The enclosing usage panel is keyed by token, workspace and latest queue.
export function QueueHistory({ token, workspace, disabled, activeId, selected, open, onToggle, onPick, children }: Props) {
  const [data, setData] = useState<History>();
  const [query, setQuery] = useState("");
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (open) void browse();
    return () => request.current?.abort();
  }, [open, token, workspace]);

  async function browse() {
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setData(undefined);
    setError("");
    try {
      const result = await rpc<History>(token, "teams/refreshQueueHistory", {}, signal);
      if (signal.aborted) return;
      if (result?.workspace !== workspace || !Array.isArray(result.batches) ||
        new Set(result.batches.map(b => b.id)).size !== result.batches.length ||
        result.batches.some(b => !b.id || !settled(b) || !Array.isArray(b.teams)))
        throw new Error("批次记录与当前项目不一致，请重新读取。");
      setData(result);
    } catch (failure) {
      if (!signal.aborted) setError(errorText(failure) || "历史批次读取失败，请重试。");
    } finally {
      if (request.current === controller) request.current = null;
    }
  }

  const term = query.trim().toLocaleLowerCase();
  const rows = data?.batches.filter(batch => !term || [batch.id, ...batch.teams]
    .some(field => field.toLocaleLowerCase().includes(term)));
  return <>
    <div className="rq-line">
      <p>{children}</p>
      <button type="button" className="rq-toggle" disabled={disabled} ref={toggle} onClick={onToggle}>
        <CounterClockwiseClockIcon aria-hidden="true" />{open ? "按编号查询" : "返回批次列表"}<ChevronRightIcon aria-hidden="true" />
      </button>
    </div>
    {open && <section className="qu-history" aria-label="本地历史批次">
      {error ? <div className="rq-line">
        <span className="rq-warning" role="alert">{error}</span>
        <button type="button" className="sc-button" disabled={disabled} onClick={() => void browse()}>重试</button>
      </div> : !data ? <p role="status">正在读取本地历史批次…</p> : <>
        {data.incomplete && <p className="rq-warning" role="status">部分批次无法读取，列表只显示可查记录。</p>}
        {data.batches.length ? <>
          <div className="rq-options">
            <input type="search" aria-label="筛选历史批次" placeholder="搜索团队名或批次编号" value={query}
              onChange={event => setQuery(event.target.value)} />
            <span>{rows?.length}/{data.batches.length} 批</span>
          </div>
          <div className="rq-list">
            {!rows?.length && <p role="status">没有匹配的批次。</p>}
            {rows?.map(batch => <button type="button" key={batch.id} className="qu-batch" title={batch.id}
              disabled={disabled || activeId === batch.id} aria-current={batch.id === selected ? "true" : undefined}
              onClick={() => { toggle.current?.focus(); onPick(batch.id); }}>
              <span className="rq-line">
                <time dateTime={batch.created_at}>{new Date(batch.created_at).toLocaleString("zh-CN")}</time>
                <span>{batch.resumed_from && "续办 · "}{phases[batch.status]}</span>
              </span>
              <strong>{batch.teams.join("、")}</strong>
              <span className="rq-line">
                <span>{batch.roles} 个角色 · 预估上界 {upperPrice(batch.high_usd)}</span>
                <code>{batch.id}</code>
              </span>
            </button>)}
          </div>
        </> : <p role="status">{data.incomplete ? "暂无可读取的批次。" : "本项目暂无已结束的批次。"}</p>}
      </>}
    </section>}
  </>;
}
