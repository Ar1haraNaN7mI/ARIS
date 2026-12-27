import { useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  ArrowTopRightIcon, ChevronRightIcon, LayersIcon, MagnifyingGlassIcon, QuoteIcon, ReaderIcon, ReloadIcon,
} from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { matchesResultSource, MemoryResultSources } from "../MemoryResultSources";
import type { Destination } from "../ProjectSidebar";
import type { ResultSource } from "../types";
import { MemoryNavigation } from "./MemoryNavigation";
import { MemoryDeliveries } from "./MemoryDeliveries";
import { MemoryTurnReceipts } from "./MemoryTurnReceipts";
import { MemoryResultPreview } from "./MemoryResultPreview";
import type { Entry } from "./ProjectMemory";
import "./memory-impact.css";

export type ImpactRow = {
  version: number; at: string;
  kind: "team" | "chat"; id: string; name: string; archived: boolean;
  session_id: string; agent_id?: string; agent_name?: string; model_id?: string;
  turn_id: string; assistant_id?: string;
  provided: boolean; searched: boolean; cited: boolean;
  via_results?: ResultSource[];
  active: boolean; delivery: boolean;
};
type DeliveryKey = {
  id: string; version: number; team_id: string; agent_id: string; session_id: string; turn_id: string;
};
type Delivery = DeliveryKey & { workspace: string; at: string; text: string };
type Impact = {
  workspace: string; id: string; latest_version: number; latest_updated_at: string;
  deleted: boolean; incomplete: boolean; rows: ImpactRow[];
};
type Props = {
  token: string; workspace: string; current: Pick<Entry, "id" | "updated_at">; version?: number;
  hint?: string; dirty?: boolean; busy: boolean; onRefresh: () => void; deliveriesVisible?: boolean;
};
export const impactFilters = { all: "全部记录", active: "本机执行中", delivery: "最终稿", cited: "明确引用",
  searched: "检索命中", result: "经项目成果", provided: "系统提供" };
export type Filter = keyof typeof impactFilters;
const time = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "medium" });
const pageSize = 6;

// Match both conditions on the same revision before grouping by answer.
export function matchesImpact(row: ImpactRow, filter: Filter, term: string) {
  const matches = filter === "result" ? !!row.via_results?.length : filter === "all" || row[filter];
  if (!matches) return false;
  return !term || [row.name, row.agent_name, row.model_id, row.id, row.session_id, row.agent_id]
    .some(text => text?.toLocaleLowerCase().includes(term)) || matchesResultSource(row.via_results, term);
}

// One answer can receive a version automatically, then retrieve a newer one.
// Count the answer once, but never attribute one version's evidence to another.
export function groupRows(rows: ImpactRow[]) {
  const groups = new Map<string, ImpactRow[]>();
  for (const row of rows) {
    const key = JSON.stringify([row.kind, row.id, row.agent_id, row.session_id, row.turn_id, row.assistant_id, row.active]);
    const existing = groups.get(key);
    if (existing) existing.push(row);
    else groups.set(key, [row]);
  }
  // Keep server timestamp ordering, including sub-millisecond differences.
  return [...groups.entries()].sort(([, [a]], [, [b]]) => Number(b.active) - Number(a.active));
}

// A retained chat publication can outlive its answer in the transcript.
// Read only the selected publication, independently of conversation navigation.
function DeliveryPreview({ token, workspace, pointer }: Pick<Props, "token" | "workspace"> & { pointer: DeliveryKey }) {
  const [open, setOpen] = useState(false);
  const [result, setResult] = useState<Delivery>();
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  useEffect(() => () => request.current?.abort(), []);

  async function read() {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setOpen(true);
    setError("");
    try {
      const value = await rpc<Delivery>(token, "projectMemory/delivery", pointer, controller.signal);
      if (controller.signal.aborted) return;
      if (value.workspace !== workspace || value.id !== pointer.id || value.version !== pointer.version
        || value.team_id !== pointer.team_id || value.agent_id !== pointer.agent_id
        || value.session_id !== pointer.session_id || value.turn_id !== pointer.turn_id)
        throw new Error("最终稿与所选记录不符，请刷新影响范围。");
      if (typeof value.text !== "string" || !/\S/.test(value.text) || typeof value.at !== "string" || !Number.isFinite(Date.parse(value.at)))
        throw new Error("这份最终稿缺少原文或留存时间，请刷新影响范围。");
      setResult(value);
    } catch (reason) {
      if (!controller.signal.aborted) setError(errorText(reason) || "读取最终稿失败");
    } finally {
      if (request.current === controller) request.current = null;
    }
  }

  function close() {
    request.current?.abort();
    request.current = null;
    setOpen(false);
    setError("");
    setResult(undefined);
  }

  return <div className="mi-delivery">
    <button type="button" aria-expanded={open} className="mi-toggle" onClick={open ? close : read}>
      <ReaderIcon aria-hidden="true" />{open ? "收起最终稿" : "查看最终稿"}<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && (error ? <div className="pm-error" role="alert">{error}
      <button className="sc-button" type="button" onClick={read}>重试</button>
    </div> : result ? <div className="mi-publication">
      <div className="mi-meta">最终聊天稿 · 关联记忆 v{result.version} · 留存于{" "}
        <time dateTime={result.at} title={result.at}>{time.format(new Date(result.at))}</time>
      </div>
      <div className="mi-text" role="region" aria-label="最终聊天稿原文" tabIndex={0}>{result.text}</div>
    </div> : <span role="status">正在读取最终稿…</span>)}
  </div>;
}

export function MemoryActivity({ rows, onOpen, disabled, token, workspace, current, stamp, deleted }: Pick<Props, "token" | "workspace" | "current"> & {
  rows: ImpactRow[]; onOpen?: () => void; disabled: boolean; stamp?: string; deleted?: boolean;
}) {
  const [row] = rows;
  const at = new Date(row.at);
  const delivery = rows.find(item => item.delivery && item.kind === "team" && item.agent_id && item.session_id && item.turn_id);
  const label = row.active ? "打开任务" : row.assistant_id ? "查看回答" : "打开会话";
  return <div className="mi-row">
    <div className="mi-body">
      <div className="mi-line">
        <strong>{row.name || row.id}</strong>
        {row.active && <b className="mi-active">本机执行中</b>}
        {delivery && <b>最终稿</b>}
        {row.archived && <span>已归档</span>}
      </div>
      <div className="mi-line mi-meta">
        <span>{row.agent_name || row.agent_id || (row.kind === "chat" ? "独立聊天" : "团队")}</span>
        {row.model_id && <span title="这轮会话指派的模型">指派模型 {row.model_id}</span>}
        <time dateTime={row.at} title={row.at}>{Number.isFinite(at.getTime()) ? time.format(at) : row.at}</time>
      </div>
      {rows.map(item => <div key={item.version}>
        <div className="mi-line mi-evidence">
          <code>v{item.version}</code>
          {item.cited && <b><QuoteIcon />明确引用</b>}
          {item.searched && <span><MagnifyingGlassIcon />检索命中</span>}
          {item.provided && <span><ReaderIcon />系统提供</span>}
        </div>
        <MemoryResultSources sources={item.via_results} version={item.version}
          preview={!deleted && !item.archived && !item.active && item.assistant_id ? source =>
            <MemoryResultPreview token={token} workspace={workspace} memoryId={current.id}
              stamp={rows.length === 1 ? stamp : undefined} row={item} source={source} disabled={disabled} /> : undefined} />
      </div>)}
      {delivery?.agent_id && <DeliveryPreview token={token} workspace={workspace} pointer={{
        id: current.id, version: delivery.version, team_id: delivery.id, agent_id: delivery.agent_id,
        session_id: delivery.session_id, turn_id: delivery.turn_id,
      }} />}
      {!row.archived && row.session_id && row.turn_id && <MemoryTurnReceipts
        token={token} workspace={workspace} sessionId={row.session_id} turnId={row.turn_id}
        assistantId={row.assistant_id} memoryId={current.id} updatedAt={stamp} disabled={disabled} />}
    </div>
    {onOpen && !row.archived && <button type="button" className="sc-button" disabled={disabled}
      onClick={onOpen}>{label}<ArrowTopRightIcon aria-hidden="true" /></button>}
  </div>;
}

export function MemoryImpact(props: Props) {
  const { token, workspace, current, version } = props;
  return <Disclosure key={JSON.stringify([token, workspace, current.id, current.updated_at, version])} {...props} />;
}

// Both list and map are keyed by project, entry and head revision. Cancel
// in-flight reads when that identity changes, including an open conversation.
export function useMemoryImpact({ token, workspace, current, busy, dirty }: Omit<Props, "onRefresh">, auto = false) {
  const navigation = useContext(MemoryNavigation);
  const [data, setData] = useState<Impact & { checkedAt: Date }>();
  const [failure, setFailure] = useState("");
  const [stale, setStale] = useState(false);
  const [jumping, setJumping] = useState(false);
  const request = useRef<AbortController | null>(null);
  useEffect(() => {
    if (auto) void scan();
    return () => { request.current?.abort(); request.current = null; };
  }, [auto, token, workspace, current.id, current.updated_at]);
  // The user can start editing while a conversation check or open is in flight.
  // Abort just that navigation. An impact scan never replaces the editor.
  useLayoutEffect(() => {
    if (jumping && (dirty || busy)) {
      request.current?.abort();
      request.current = null;
      setJumping(false);
    }
  }, [dirty, busy, jumping]);

  async function scan() {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setData(undefined);
    setFailure("");
    setStale(false);
    try {
      const result = await rpc<Impact>(token, "projectMemory/impact", { id: current.id }, controller.signal);
      if (controller.signal.aborted) return;
      if (result.workspace !== workspace || result.id !== current.id)
        throw new Error("项目或记忆已变化，请重新打开项目记忆。");
      if (result.latest_updated_at !== current.updated_at) {
        setStale(true);
        return;
      }
      setData({ ...result, checkedAt: new Date() });
    } catch (reason) {
      if (!controller.signal.aborted) setFailure(errorText(reason));
    } finally {
      if (request.current === controller) request.current = null;
    }
  }

  function clear() {
    request.current?.abort();
    request.current = null;
    setData(undefined);
    setFailure("");
    setStale(false);
  }

  async function jump(row: ImpactRow, memoryCheck?: NonNullable<Destination["origin"]>["memoryCheck"]) {
    if (request.current || !navigation || navigation.busy || busy || dirty || row.archived) return;
    const controller = new AbortController();
    request.current = controller;
    setJumping(true);
    setFailure("");
    try {
      const { conversations } = await rpc<{ conversations: (Destination & { archived?: boolean })[] }>(
        token, "projects/history", { path: workspace, all: true }, controller.signal);
      if (controller.signal.aborted) return;
      const source = conversations.find(item => item.id === row.id && item.kind === row.kind);
      if (!source) throw new Error("当前项目中找不到这段会话，请刷新影响范围。");
      if (source.archived) throw new Error("会话已归档，请先在项目侧栏恢复会话。");
      await navigation.open(token, workspace, { kind: row.kind, id: row.id, origin: {
        session: row.session_id, agent: row.agent_id, assistant: row.assistant_id,
        ...(memoryCheck && { memoryCheck }),
      } }, undefined, controller.signal);
    } catch (reason) {
      if (!controller.signal.aborted) setFailure(errorText(reason));
    } finally {
      if (request.current === controller) {
        request.current = null;
        setJumping(false);
      }
    }
  }

  const locked = busy || jumping || !!navigation?.busy;
  return { data, failure, stale, locked, scan, clear, jump: navigation ? jump : undefined };
}

function Disclosure(props: Props) {
  const { token, workspace, current, version, dirty, hint, onRefresh } = props;
  const { data, failure, stale, locked, scan, clear, jump } = useMemoryImpact(props);
  const [open, setOpen] = useState(false);
  const [selection, setSelection] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [query, setQuery] = useState("");
  const [limit, setLimit] = useState(pageSize);
  function refresh() {
    setLimit(pageSize);
    void scan();
  }
  function toggle() {
    setOpen(!open);
    if (!open) refresh();
    else {
      clear();
      setSelection("");
      setFilter("all");
      setQuery("");
    }
  }
  const selected = selection || String(version ?? (data?.deleted ? "all" : data?.latest_version));
  const choices = useMemo(() => {
    const versions = new Set(data?.rows.map(row => row.version));
    if (version) versions.add(version);
    if (selection && selection !== "all") versions.add(Number(selection));
    if (data && !data.deleted) versions.add(data.latest_version);
    return [...versions].sort((a, b) => b - a);
  }, [data, version, selection]);
  const active = useMemo(() => groupRows(data?.rows.filter(row => row.active) ?? []).length, [data]);
  const indirect = data?.rows.some(row => row.via_results?.length);
  const term = query.trim().toLocaleLowerCase();
  const groups = useMemo(() => groupRows(data?.rows.filter(row =>
    (selected === "all" || row.version === Number(selected)) && matchesImpact(row, filter, term)) ?? []),
    [data, filter, selected, term]);
  const conversations = new Set(groups.map(([, [row]]) => row.kind + ":" + row.id));
  const agents = new Set(groups.flatMap(([, [row]]) => row.agent_id || row.agent_name ? [row.session_id] : []));
  const loading = open && !failure && !stale && !data;
  return <div className="mi">
    <button className="mi-toggle" type="button" aria-label="影响范围" aria-expanded={open} onClick={toggle} disabled={locked}>
      <LayersIcon aria-hidden="true" />影响范围<ChevronRightIcon aria-hidden="true" />
      {!open && hint && <span>{hint}</span>}
    </button>
    {open && <div className="mi-detail" aria-busy={loading}>
      {!props.deliveriesVisible && <MemoryDeliveries token={token} workspace={workspace}
        current={current} busy={props.busy} dirty={dirty} onRefresh={onRefresh} />}
      {loading && <span role="status">正在查找本项目的记录…</span>}
      {stale && <div className="pm-error" role="alert">这条记忆已变化，请刷新后核对版本。
        <button type="button" className="sc-button" disabled={locked} onClick={onRefresh}>刷新记忆</button></div>}
      {failure && <div className="pm-error" role="alert">{failure}
        {!data && <button type="button" className="sc-button" disabled={locked} onClick={scan}>重试</button>}</div>}
      {data && <>
        <div className="mi-tools">
          <select aria-label="影响范围版本" value={selected} disabled={locked}
            onChange={event => { setSelection(event.target.value); setLimit(pageSize); }}>
            <option value="all">全部版本</option>
            {choices.map(value => <option key={value} value={value}>
              v{value}{value === data.latest_version && !data.deleted ? " · 当前版本" : ""}
            </option>)}
          </select>
          <select aria-label="按记录类型筛选" value={filter} disabled={locked}
            onChange={event => { setFilter(event.target.value as Filter); setLimit(pageSize); }}>
            {Object.entries(impactFilters).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
          </select>
          {(data.rows.length > pageSize || indirect || !!query) && <input type="search" className="sc-input" disabled={locked}
            aria-label="搜索会话、智能体或模型" placeholder={indirect ? "会话、角色、模型或来源文件" : "会话、智能体或模型"} value={query}
            onChange={event => { setQuery(event.target.value); setLimit(pageSize); }}
            onKeyDown={event => { if (event.key === "Enter") event.preventDefault(); }} />}
          <button type="button" className="sc-icon-button" aria-label="刷新影响范围" title="刷新影响范围"
            disabled={locked} onClick={refresh}><ReloadIcon /></button>
        </div>
        {active > 0 && <button type="button" disabled={locked} className="mi-live"
          onClick={() => { setSelection("all"); setFilter("active"); setQuery(""); setLimit(pageSize); }}>
          全部版本中有 {active} 个任务正在本机执行<ChevronRightIcon aria-hidden="true" />
        </button>}
        {data.incomplete && <div className="mi-warning" role="status">部分记录未能读取，以下仅列出已查到的内容。</div>}
        {groups.length > 0 ? <>
          <div className="mi-count" role="status">{conversations.size} 个会话
            {agents.size > 0 && <> · {agents.size} 位智能体</>} · {groups.length} 条记录
          </div>
          {dirty && <div className="mi-warning">请先保存或取消编辑，再打开会话，以免丢失草稿。</div>}
          {groups.slice(0, limit).map(([key, rows]) => <MemoryActivity key={JSON.stringify([key, selected, filter, query])}
            token={token} workspace={workspace} current={current} rows={rows} deleted={data.deleted}
            stamp={rows.some(row => row.version === data.latest_version) ? current.updated_at : undefined}
            disabled={locked || !!dirty} onOpen={jump ? () => void jump(rows[0]) : undefined} />)}
          {groups.length > limit && <button type="button" className="sc-button" onClick={() => setLimit(limit + pageSize)}>
            查看更多（剩余 {groups.length - limit} 条）</button>}
          {groups.some(([, [row]]) => row.archived) && <div>已归档会话可从项目侧栏恢复。</div>}
        </> : <div role="status">{data.rows.length ? "该筛选条件下暂无记录" : "本项目暂无可查记录"}</div>}
        <div className="mi-note">系统提供指本轮带入的记忆，检索命中指工具返回的结果。明确引用以回答中的标记为准。</div>
        {indirect && <div className="mi-note">经项目成果表示本轮读取过与该版本相关的交付。展开可查看原团队、作者和文件。</div>}
        <div className="mi-note">查询于 <time dateTime={data.checkedAt.toISOString()}>{time.format(data.checkedAt)}</time> · 执行状态仅覆盖当前 ARIS 实例，点击刷新可更新。</div>
      </>}
    </div>}
  </div>;
}
