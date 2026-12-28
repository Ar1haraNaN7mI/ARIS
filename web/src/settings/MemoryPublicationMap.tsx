import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowRightIcon, ArrowTopRightIcon, ChevronRightIcon, Cross1Icon, ReloadIcon, Share1Icon } from "@radix-ui/react-icons";
import { errorText } from "../api";
import type { ReadingCheck } from "../resultComparisonModel";
import { SourceEdition } from "../SourceEdition";
import { MemoryResultPreview } from "./MemoryResultPreview";
import type { ImpactRow } from "./MemoryImpact";
import { checkPublications, type Report, type Route, type Scope, type SourceReading, type Status, type Trail } from "./memoryPublicationTrail";
import "./memory-publication-trail.css";

const states = { older: "仅见旧稿", unavailable: "待核对", reread: "后来补读", current: "读过当前稿" };
const links = { cited: "上游明确引用", searched: "上游检索命中", result: "经其他成果传递" };
const order = Object.keys(states) as Status[];
const date = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
const batch = 5;
type Shared = { token: string; scope: Scope; busy: boolean; jump?: (row: ImpactRow) => void };
type Props = Shared & {
  plan: Trail; refresh: () => void; report?: Report; setReport: (report?: Report) => void;
};

function when(at: string) {
  return Number.isFinite(Date.parse(at)) ? <time dateTime={at} title={at}>{date.format(new Date(at))}</time> : null;
}

function StatusTag({ state }: { state?: Status }) {
  return state ? <span className="mpt-state" data-state={state}>{states[state]}</span> : null;
}

export function ReadingBadges({ statuses }: { statuses?: Set<Status> }) {
  return statuses?.size ? <span className="mpt-badges">{order.filter(s => statuses.has(s)).map(s =>
    <StatusTag key={s} state={s} />)}</span> : null;
}

function Reading({ token, scope, busy, jump, reading, check, issue }: Shared & {
  reading: SourceReading; check?: ReadingCheck; issue?: string;
}) {
  const { source, records, anchor, problem } = reading;
  const note = problem || issue || (check?.state === "unavailable" &&
    (check.missing ? "原稿快照已缺失。" : "作者暂无可核对的当前稿。"));
  const [limit, show] = useState(batch);
  return <div className="mpt-reading">
    <div className="mpt-caption"><strong>原稿</strong>{when(source.saved_at)}
      <span>{links[source.relation]}</span>
      <StatusTag state={check?.state} />
    </div>
    {source.files.length > 0 && <div className="mpt-files">{source.files.join("、")}</div>}
    {check?.current && check.current.turn_id !== source.turn_id && <div className="mpt-caption">
      <strong>当前稿</strong>{when(check.current.saved_at)}
      {check.reread && <span>接收方补读于 {when(check.reread.at)}</span>}
    </div>}
    {note && <p className="mi-warning">{note}</p>}
    {check && !check.native && <p className="mi-note">本会话留有稿件副本，缺少能确认原始读取方的模型回执。</p>}
    {anchor && <>
      <SourceEdition token={token} workspace={scope.workspace} source={source} disabled={busy} />
      <MemoryResultPreview hideEdition token={token} workspace={scope.workspace} row={anchor}
        memoryId={scope.id} stamp={scope.stamp} source={source} disabled={busy} />
    </>}
    <div className="mpt-receipts">
      <strong>接收记录 · {records.length}</strong>
      {records.slice(0, limit).map(row => <div
        key={JSON.stringify([row.turn_id, row.assistant_id, row.active, row.archived, row.at])} className="mpt-caption">
        {when(row.at)}
        {row.model_id && <bdi>指派 {row.model_id}</bdi>}
        {row.active ? <span>执行中</span> : row.archived ? <span>已归档</span> :
          !problem && jump && row.assistant_id && <button className="mg-link" type="button" disabled={busy}
            onClick={() => jump(row)}>定位接收回答<ArrowTopRightIcon aria-hidden="true" /></button>}
      </div>)}
      {limit < records.length && <button type="button" className="mg-link" onClick={() => show(limit + batch)}>
        更多接收记录（剩余 {records.length - limit}）</button>}
    </div>
  </div>;
}

function PublicationPath({ route, report, ...props }: Shared & { route: Route; report?: Report }) {
  const [open, toggle] = useState(false);
  const { source, records: [row] } = route.readings[0];
  const label = row.agent_name || row.agent_id || (row.kind === "chat" ? "独立聊天" : "团队会话");
  return <div className="mpt-path">
    <button className="mpt-route" type="button" aria-expanded={open} onClick={() => toggle(!open)}>
      <span title={source.session_id}><strong>{source.agent_name || source.agent_id}</strong>
        <small>{source.team_name || source.team_id} · {route.readings.length} 份</small></span>
      <ArrowRightIcon aria-hidden="true" />
      <span title={row.session_id}><strong>{label}</strong><small>{row.name || row.id}</small></span>
      <StatusTag state={report?.states.get(route.key)} />
      <ChevronRightIcon aria-hidden="true" />
    </button>
    {open && route.readings.map(reading => <Reading key={reading.key} {...props} reading={reading}
      check={report?.checks.get(reading.key)} issue={report?.errors.get(reading.key)} />)}
  </div>;
}

export function MemoryPublicationTrail({ plan, report, setReport, refresh, ...props }: Props) {
  const { token, scope, busy } = props;
  const [open, expand] = useState(false);
  const [filter, choose] = useState<Status | "all">("all");
  const [limit, show] = useState(batch);
  const [error, fail] = useState("");
  const [done, count] = useState<number>();
  const request = useRef<AbortController | null>(null);
  const pending = done !== undefined;
  const summary = useMemo(() => {
    const groups = new Map<Status, Route[]>();
    for (const state of order) groups.set(state, []);
    if (report) for (const route of plan.routes) groups.get(report.states.get(route.key)!)?.push(route);
    return groups;
  }, [plan, report]);
  const routes = !report ? plan.routes : filter === "all" ? [...summary.values()].flat() : summary.get(filter)!;

  function stop() {
    request.current?.abort();
    request.current = null;
  }
  useLayoutEffect(() => stop, []);
  useLayoutEffect(() => {
    if (busy && request.current) { stop(); count(undefined); }
  }, [busy]);
  function reset() { choose("all"); show(batch); }
  async function run() {
    if (busy || request.current) return;
    const controller = request.current = new AbortController();
    expand(true); count(0); fail(""); reset(); setReport(undefined);
    try {
      const checked = await checkPublications(token, scope, plan, controller.signal, count);
      if (request.current === controller) setReport(checked);
    } catch (reason) {
      if (request.current === controller) fail(errorText(reason) || "暂时无法核对稿次。");
    } finally {
      if (request.current === controller) { request.current = null; count(undefined); }
    }
  }
  return <section className="mpt" aria-label="本版稿件流转">
    <div className="mpt-header">
      <button type="button" aria-expanded={open} onClick={() => {
        if (open && pending) { stop(); count(undefined); }
        expand(!open);
      }}>
        <Share1Icon aria-hidden="true" />稿件流转
        <span>{plan.publications} 份原稿 · {plan.recipients} 个接收会话</span>
        <ChevronRightIcon aria-hidden="true" />
      </button>
      {pending ? <button type="button" onClick={() => { stop(); count(undefined); }}>
        <Cross1Icon aria-hidden="true" />取消核对</button>
        : plan.queries > 0 && <button type="button" disabled={busy} onClick={() => void run()}>
          <ReloadIcon aria-hidden="true" />{report ? "重新核对稿次" : "核对本版稿次"}</button>}
    </div>
    {open && <div className="mpt-content">
      {pending && <div role="status">正在核对 v{scope.version} 的读取回执 · {done} / {plan.queries}</div>}
      {error && <div className="mi-warning" role="alert">{error} <button type="button" className="mg-link"
        disabled={busy} onClick={refresh}>重新读取关系图</button></div>}
      {report && <div className="mpt-filters" role="group" aria-label="按稿次状态筛选">
        <button type="button" aria-pressed={filter === "all"} onClick={reset}>全部 {plan.routes.length}</button>
        {order.map(state => <button key={state} type="button" aria-pressed={filter === state}
          disabled={!summary.get(state)?.length} onClick={() => { choose(state); show(batch); }}>
          {states[state]} {summary.get(state)?.length}</button>)}
      </div>}
      {!error && <><p className="mi-note">每行对应一位原作者和一个接收会话。{report
        ? "“仅见旧稿”表示所查会话中未找到后续读取当前稿的回执。采纳情况可对照接收回答。"
        : "展开可追溯原稿和接收回答。核对稿次只读取本地记录。"}</p>
      {routes.slice(0, limit).map(route => <PublicationPath key={route.key} {...props} busy={busy || pending}
        route={route} report={report} />)}
      {limit < routes.length && <button type="button" className="mg-link" onClick={() => show(limit + batch)}>
        更多稿件流转（剩余 {routes.length - limit}）</button>}</>}
    </div>}
  </section>;
}
