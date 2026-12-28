import { BarChartIcon, CheckIcon, ChevronRightIcon, ReaderIcon, ReloadIcon } from "@radix-ui/react-icons";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { rpc } from "./api";
import { Breakdown, matched } from "./ConversationBreakdown";
import { GroupedTurnReceipts } from "./GroupedTurnReceipts";
import type { ConversationReport } from "./ConversationUsage";
import { checkedUsage, combinedUsage, needsRead, sameRequests, validTurnSet, type Reading, type Turn } from "./editionUsageModel";
import "./conversation-usage.css";

type Props = {
  token: string; workspace: string; turns: Turn[]; incomplete: boolean; disabled?: boolean;
  label: string; description: string; groupBySpeaker?: boolean;
};
type Row = { reading?: Reading; error?: string; changed?: boolean };
type Progress = { billing: boolean; done: number; count: number };
type Group = "turn" | "session" | "model";
const labels = { turn: "逐轮", session: "按会话", model: "按请求模型" } as const;

export function GroupedTurnUsage(props: Props) {
  const { token, workspace, turns, incomplete, disabled, label, description, groupBySpeaker } = props;
  if (!token || !workspace || !turns.length) return null;
  if (!validTurnSet(turns)) return <p role="status" className="cu-warning">轮次编号无效或重复，请刷新后重新查看用量。</p>;
  // A shared turn can gain another submission or its participant can change
  // names without changing the turn IDs. Never keep the old panel in that case.
  const key = JSON.stringify([token, workspace, incomplete, disabled, label, description, groupBySpeaker,
    turns.map(t => [t.key, t.session_id, t.turn_id, t.who, [...t.actions], t.messages])]);
  return <Panel key={key} {...props} />;
}

// The gateway reports a set of requested models per turn. A mixed-model
// turn cannot be apportioned across those models, so group the set as a unit.
function groupsBy(turns: Turn[], rows: Row[], by: "session" | "model") {
  const groups = new Map<string, { names: Set<string>; indices: number[]; session?: string }>();
  turns.forEach((turn, index) => {
    const models = [...(rows[index].reading?.models ?? [])].sort();
    const key = by === "session" ? turn.session_id : JSON.stringify(models);
    let group = groups.get(key);
    if (!group) {
      group = { names: new Set(), indices: [], session: by === "session" ? turn.session_id : undefined };
      groups.set(key, group);
    }
    group.indices.push(index);
    group.names.add(by === "session" ? turn.who : models.join(" + ") || "未记录请求模型");
  });
  return [...groups.entries()];
}

function Details({ rows, turns, checked, groupBySpeaker, token, workspace, disabled }: Pick<Props,
  "turns" | "groupBySpeaker" | "token" | "workspace"> & {
  rows: Row[]; checked: boolean; disabled: boolean;
}) {
  const [by, select] = useState<Group>("turn");
  function detail(index: number) {
    const turn = turns[index];
    const { reading, error, changed } = rows[index];
    return <details key={turn.key}>
      <summary><ChevronRightIcon aria-hidden="true" />
        <strong>{turn.who} · {[...turn.actions].join("、")} × {turn.messages}</strong>
        <span>{reading ? reading.totals.attempts + " 次请求" : "缺少回执"}
          {changed ? " · 回执有变化" : error ? " · 读取失败" : reading && needsRead(reading) ? " · 待补全" :
            checked && reading && (matched(reading.totals) ? " · 已核对" : " · 待核对")}</span>
      </summary>
      <div>会话 {turn.session_id} · 轮次 {turn.turn_id}</div>
      {error && <div className="cu-warning">{error}</div>}
      {reading && <>
        <div>请求模型 · {reading.models.join("、") || "未记录"}</div>
        <Breakdown value={reading.totals} cached={reading.cached} billing={reading.billing} />
        <GroupedTurnReceipts token={token} workspace={workspace} turn={turn} reading={reading} disabled={disabled} />
      </>}
    </details>;
  }
  return <>
    {groupBySpeaker && <div className="cu-actions" role="group" aria-label="用量明细分组">
      {(Object.keys(labels) as Group[]).map(group =>
        <button type="button" key={group} aria-pressed={by === group} onClick={() => select(group)}>
          {by === group && <CheckIcon aria-hidden="true" />}{labels[group]}
        </button>)}
    </div>}
    {by === "model" && <p>同一轮使用多个模型时，按模型组合计一次。</p>}
    {by === "turn" ? turns.map((_, index) => detail(index)) :
      groupsBy(turns, rows, by).map(([key, { names, indices, session }]) => {
        const readings = indices.flatMap(index => rows[index].reading ?? []);
        const total = combinedUsage(readings, readings.length !== indices.length);
        return <details key={by + key}>
          <summary><ChevronRightIcon aria-hidden="true" />
            <strong>{[...names].join("、")}</strong>
            <span>{session && "会话 " + session + " · "}{indices.length} 轮
              {total && " · " + total.totals.attempts + " 次请求"}{total?.totals.incomplete && " · 待补全"}</span>
          </summary>
          {total ? <Breakdown value={total.totals} cached={total.cached} billing={checked} />
            : <div className="cu-warning">汇总数值超出范围，请查看逐轮明细。</div>}
          {indices.map(detail)}
        </details>;
      })}
  </>;
}

function Panel({ token, workspace, turns, incomplete, disabled, label, description, groupBySpeaker }: Props) {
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
          const local = rows[index]?.reading;
          // Reconciliation re-reads the local journal. A turn may have gained
          // requests or changed models meanwhile. Require a fresh local read
          // before associating any charges with that turn again.
          next[index] = billing && (!local || !sameRequests(local, reading))
            ? { changed: true, error: "本轮请求或模型已变化，请重读本地回执后再核对费用。" }
            : { reading };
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
      <BarChartIcon aria-hidden="true" />{label}<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <section className="cu-panel" aria-label={label + "明细"}>
      {pending && <div role="status">{pending.billing ? "正在核对 KEI 用量日志" : "正在读取本地回执"} · {pending.done}/{pending.count} 轮</div>}
      {!!rows.length && <>
        <strong>完整回执 {turns.length - missing.length}/{turns.length} 轮</strong>
        {total ? <>
          <Breakdown value={total.totals} cached={total.cached} billing={checked} />
          {!!total.models.length && <div>请求模型 · {total.models.join("、")}</div>}
        </> : <div className="cu-warning">汇总数值超出范围，请查看逐轮明细。</div>}
        <p>{description}</p>
        {rows.some(row => row.changed) && <div className="cu-warning" role="status">
          核对时部分轮次的回执有变化，已从合计中移除，请重读缺失回执。
        </div>}
        {(!!missing.length || !!unchecked.length) && <div className="cu-actions">
          {!!missing.length && <button type="button" disabled={!!pending} onClick={() => void load(false)}>
            <ReloadIcon aria-hidden="true" />重读缺失回执（{missing.length} 轮）
          </button>}
          {!!unchecked.length && <button type="button" disabled={!!pending} onClick={() => void load(true)}>
            <ReaderIcon aria-hidden="true" />用 KEI Key 核对{checked && "剩余"}费用（{unchecked.length} 轮）
          </button>}
        </div>}
        {(checked || !!unchecked.length) && <p>点核对后才查询对应 Key 的近期用量日志。额度折算可能含订阅，钱包扣款请看 KEI 账单。</p>}
        <Details rows={rows} turns={turns} checked={checked} groupBySpeaker={groupBySpeaker}
          token={token} workspace={workspace} disabled={!!pending || !!disabled} />
      </>}
    </section>}
  </div>;
}
