import { BarChartIcon, ChevronRightIcon, ReaderIcon, ReloadIcon } from "@radix-ui/react-icons";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { rpc } from "./api";
import { Breakdown, matched } from "./ConversationBreakdown";
import type { ConversationReport } from "./ConversationUsage";
import { checkedUsage, combinedUsage, editionTurns, needsRead, type Reading, type Turn } from "./editionUsageModel";
import type { ResultThread } from "./resultThreadModel";
import "./conversation-usage.css";

type Props = {
  token: string; workspace: string; threads: ResultThread[]; incomplete: boolean; disabled?: boolean;
};
type Row = { reading?: Reading; error?: string };
type Progress = { billing: boolean; done: number; count: number };

export function EditionUsage({ threads, ...props }: Props) {
  const turns = useMemo(() => editionTurns(threads), [threads]);
  if (!props.token || !props.workspace || !turns?.length) return null;
  const key = JSON.stringify([props.token, props.workspace, props.incomplete, props.disabled,
    threads.map(t => [t.id, t.binding.result_id, t.binding.published_turn, t.messages.at(-1)?.id]),
    turns.map(t => t.key)]);
  return <Panel key={key} {...props} turns={turns} />;
}

function Panel({ token, workspace, turns, incomplete, disabled }: Omit<Props, "threads"> & { turns: Turn[] }) {
  const [open, setOpen] = useState(false);
  const [rows, setRows] = useState<Row[]>([]);
  const [pending, setPending] = useState<Progress>();
  const [checked, setChecked] = useState(false);
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => { request.current?.abort(); request.current = null; }, []);

  const { missing, unchecked, total } = useMemo(() => {
    const missing: number[] = [], unchecked: number[] = [], readings: Reading[] = [];
    turns.forEach((_, index) => {
      const reading = rows[index]?.reading;
      if (reading) readings.push(reading);
      if (!reading || needsRead(reading)) missing.push(index);
      else if (!matched(reading.totals)) unchecked.push(index);
    });
    const total = combinedUsage(readings, incomplete || missing.length > 0);
    return { missing, unchecked, total };
  }, [turns, rows, incomplete]);

  // Authenticated requests originate only from the separate reconciliation
  // button. Neither re-renders nor a local retry can replay one.
  async function load(billing: boolean) {
    const jobs = billing ? unchecked : missing;
    if (!jobs.length || request.current || disabled) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    const next = rows.slice();
    let cursor = 0, done = 0;
    setPending({ billing, done, count: jobs.length });

    async function worker() {
      while (!signal.aborted && cursor < jobs.length) {
        const index = jobs[cursor++];
        const turn = turns[index];
        const call = new AbortController();
        const cancel = () => call.abort();
        signal.addEventListener("abort", cancel, { once: true });
        const timer = setTimeout(cancel, billing ? 60_000 : 30_000);
        try {
          const report = await rpc<ConversationReport>(token, "usage/conversation", {
            workspace, session_id: turn.session_id, turn_id: turn.turn_id, ...(billing && { with_billing: true }),
          }, call.signal);
          if (signal.aborted) return;
          const reading = !call.signal.aborted && checkedUsage(report, workspace, turn, billing);
          if (!reading) throw new Error();
          next[index] = { reading };
        } catch {
          if (signal.aborted) return;
          next[index] = { reading: rows[index]?.reading, error: call.signal.aborted ? "本轮读取超时。" :
            billing ? "本轮费用核对失败，保留上次回执。" : "本轮回执缺失或与会话不符。" };
        } finally {
          clearTimeout(timer);
          signal.removeEventListener("abort", cancel);
        }
        setPending({ billing, done: ++done, count: jobs.length });
      }
    }

    await Promise.all(Array.from({ length: Math.min(billing ? 2 : 3, jobs.length) }, worker));
    if (signal.aborted || request.current !== controller) return;
    request.current = null;
    setRows(next);
    if (billing) setChecked(true);
    setPending(undefined);
  }

  function toggle() {
    if (open) {
      request.current?.abort();
      request.current = null;
      setPending(undefined);
      setRows([]);
      setChecked(false);
    } else void load(false);
    setOpen(!open);
  }

  return <div className="cu-usage">
    <button type="button" className="cu-toggle" disabled={disabled} aria-expanded={open} onClick={toggle}>
      <BarChartIcon aria-hidden="true" />本稿协商用量<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <section className="cu-panel" aria-label="本稿协商用量明细">
      {pending && <div role="status">{pending.billing ? "正在核对 KEI 用量日志" : "正在读取本地回执"} · {pending.done}/{pending.count} 轮</div>}
      {!!rows.length && <>
        <strong>完整回执 {turns.length - missing.length}/{turns.length} 轮</strong>
        {total ? <>
          <Breakdown value={total.totals} cached={total.cached} billing={checked} />
          {!!total.models.length && <div>请求模型 · {total.models.join("、")}</div>}
        </> : <div className="cu-warning">汇总数值超出范围，请查看逐轮明细。</div>}
        <p>按会话和轮次统计全部请求，同轮多条消息只算一次。已排除原稿发布轮次。</p>
        {(!!missing.length || !!unchecked.length) && <div className="cu-actions">
          {!!missing.length && <button type="button" disabled={!!pending} onClick={() => void load(false)}>
            <ReloadIcon aria-hidden="true" />重读缺失回执（{missing.length} 轮）
          </button>}
          {!!unchecked.length && <button type="button" disabled={!!pending} onClick={() => void load(true)}>
            <ReaderIcon aria-hidden="true" />用 KEI Key 核对{checked && "剩余"}费用（{unchecked.length} 轮）
          </button>}
        </div>}
        {(checked || !!unchecked.length) && <p>点核对后才查询对应 Key 的近期用量日志。额度折算可能含订阅，钱包扣款请看 KEI 账单。</p>}
        {turns.map((turn, index) => {
          const { reading, error } = rows[index];
          return <details key={turn.key}>
            <summary><ChevronRightIcon aria-hidden="true" />
              <strong>{turn.who} · {[...turn.actions].join("、")} × {turn.messages}</strong>
              <span>{reading ? reading.totals.attempts + " 次请求" : "缺少回执"}
                {error ? " · 读取失败" : reading && needsRead(reading) ? " · 待补全" :
                  checked && reading && (matched(reading.totals) ? " · 已核对" : " · 待核对")}</span>
            </summary>
            <div>会话 {turn.session_id} · 轮次 {turn.turn_id}</div>
            {error && <div className="cu-warning">{error}</div>}
            {reading && <>
              <div>请求模型 · {reading.models.join("、") || "未记录"}</div>
              <Breakdown value={reading.totals} cached={reading.cached} billing={reading.billing} />
            </>}
          </details>;
        })}
      </>}
    </section>}
  </div>;
}
