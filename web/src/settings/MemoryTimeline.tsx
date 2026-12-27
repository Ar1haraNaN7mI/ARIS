import { lazy, Suspense, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Difference } from "./MemoryDifference";
import { allChanges, historyOptions, matchesChange, type HistoryFilters } from "./timelineFilters";
import { relations, type HistoryTarget } from "./inboxItems";
import {
  ArrowLeftIcon, CheckCircledIcon, ChevronRightIcon, ClockIcon, CounterClockwiseClockIcon,
  ChatBubbleIcon, MagnifyingGlassIcon, MixIcon, Pencil1Icon, PlusIcon, ReloadIcon, TrashIcon,
} from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { byline, checkMemorySource, contentOrigin, filterRevisions, sourceTarget, writingTurn, type Revision } from "./memoryOrigins";
import { ProposalHistory } from "./ProposalComparison";
import { MemoryImpact } from "./MemoryImpact";
import { MemoryTurnReceipts } from "./MemoryTurnReceipts";
import { MemoryDeliveries } from "./MemoryDeliveries";
import { MemoryNavigation, resolveMemoryTunnel } from "./MemoryNavigation";
import { CollaborationIcon } from "../CollaborationIcon";
import type { Destination } from "../ProjectSidebar";
import type { Team } from "../teamTypes";
import type { Entry, Snapshot } from "./ProjectMemory";
import "./project-memory.css";
import "./memory-timeline.css";

type History = { workspace: string; versions: Revision[] };
const MemoryGraph = lazy(() => import("./MemoryGraph"));
type Props = {
  token: string;
  workspace: string;
  onBack: () => void;
} & ({
  id?: string;
  initialGraph?: boolean;
  fromInbox?: boolean;
  fromUpdates?: boolean;
  delivery?: HistoryTarget;
  reference?: never;
  onUpdate: (snapshot: Snapshot, restored?: Entry) => void;
} | {
  id: string;
  initialGraph?: never;
  fromInbox?: never;
  fromUpdates?: never;
  delivery?: never;
  reference: { version: number; updated_at: string; onUnavailable: (reason: string) => void; update?: boolean };
  onUpdate?: never;
});

const actions = {
  created: { label: "创建", Icon: PlusIcon },
  edited: { label: "修改", Icon: Pencil1Icon },
  confirmed: { label: "用户确认", Icon: CheckCircledIcon },
  rollback: { label: "回滚", Icon: CounterClockwiseClockIcon },
  deleted: { label: "删除", Icon: TrashIcon },
  legacy: { label: "旧版记录", Icon: ClockIcon },
};
const time = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "medium" });
const revisionKey = ({ entry, version }: Revision) => entry.id + ":" + version;
function Timestamp({ value }: { value: string }) {
  const date = new Date(value);
  return <time dateTime={value} title={value}>{Number.isFinite(date.getTime()) ? time.format(date) : value}</time>;
}

function changes(row: Revision, before?: Revision) {
  if (row.proposal) return "合并方案「" + row.proposal.name + "」";
  if (row.action === "rollback") return "回滚至 v" + row.restored_from;
  if (row.action !== "edited" || !before) return actions[row.action].label;
  const fields = [];
  if (row.entry.title !== before.entry.title) fields.push("标题");
  if (row.entry.content !== before.entry.content) fields.push("内容");
  if (row.entry.source !== before.entry.source) fields.push("归属");
  return fields.length ? "修改" + fields.join("、") : "修改";
}

function RevisionDetail({ row, before, history, onSource, busy, sourceError, receipts, reviewed }: {
  row: Revision; before?: Revision; history: Revision[]; onSource?: (target: Destination) => void;
  receipts?: { token: string; workspace: string };
  busy: boolean; sourceError?: string; reviewed?: boolean;
}) {
  const { entry } = row;
  const [compare, setCompare] = useState<number>();
  const [compareCurrent, setCompareCurrent] = useState(!!reviewed);
  const earlier = useMemo(() => history.filter(item => item.entry.id === entry.id &&
    item.version < row.version && item.action !== "deleted"), [history, entry.id, row.version]);
  const source = useMemo(() => contentOrigin(row, earlier), [row, earlier]);
  const { proposal } = source;
  const actor = proposal?.author ?? source.actor;
  const { evidence } = actor;
  const target = sourceTarget(actor, source);
  const turn = receipts && writingTurn(source);
  const base = row.action === "deleted" ? undefined : earlier.find(item => item.version === compare) ?? earlier[0];
  const head = history.find(item => item.entry.id === entry.id);
  const current = head && head !== row && head.action !== "deleted" && row.action !== "deleted" ? head : undefined;
  const compared = compareCurrent && current;
  const previous = compared ? entry : base?.entry;
  const next = compared ? compared.entry : entry;
  const versions: [number, number] | undefined = compared ? [row.version, compared.version]
    : base && base !== before ? [base.version, row.version] : undefined;
  return <div className="mt-detail">
    {source !== row && <p className="mt-restored">内容来自 v{source.version} · {byline(source.actor)}</p>}
    {proposal && <div className="mt-evidence">
      <strong>「{proposal.name}」 · 基于正式版 v{proposal.base_version} · 第 {proposal.version} 稿</strong>
      <span>起草人 · {byline(proposal.creator)}</span>
      <span>最后提交者 · {byline(proposal.author)}</span>
      <span>{proposal.adjusted ? "合并时有调整" : "合并时沿用原稿"}</span>
      {receipts && !!proposal.versions?.length && <ProposalHistory versions={proposal.versions}
        scope={{ ...receipts, memoryId: entry.id, proposalId: proposal.id, disabled: busy, onSource }}
        baseline={source.entry} label={"正式合并版 v" + source.version} />}
    </div>}
    {current && <button type="button" className="sc-button mt-compare-current" disabled={busy}
      aria-pressed={!!compared} onClick={() => setCompareCurrent(!compared)}>
      {compared ? "返回 v" + row.version + " 详情" : "与当前版本 v" + current.version + " 对比"}
    </button>}
    {!compared && base && earlier.length > 1 && <label className="mt-compare">
      与 v{row.version} 对比
      <select aria-label="选择对比版本" value={base.version} disabled={busy}
        onChange={event => setCompare(Number(event.currentTarget.value))}>
        {earlier.map(item => <option key={item.version} value={item.version}>
          v{item.version} · {item.entry.title} · {actions[item.action].label} · {byline(item.actor)}
        </option>)}
      </select>
    </label>}
    {versions && previous?.title === next.title && previous.content === next.content &&
      <p>v{versions[0]} 和 v{versions[1]} 的标题与正文相同。</p>}
    {previous && previous.title !== next.title &&
      <Difference field="标题" before={previous.title} after={next.title} versions={versions} />}
    {previous && previous.content !== next.content
      ? <Difference field="内容" before={previous.content} after={next.content} versions={versions} />
      : <div className="mt-text"><small>{row.action === "deleted" ? "删除前的内容" : "本版内容"}</small>
          <p>{row.action === "deleted" ? before?.entry.content || entry.content : entry.content}</p></div>}
    {before?.entry.source === "agent" && entry.source === "user" && <p>这条记忆已由用户确认，后续由用户维护。</p>}
    {evidence && <div className="mt-evidence">
      <strong><CollaborationIcon action={evidence.kind === "decision" ? "accept" : "cowork_result"} />
        {evidence.topic}</strong>
      <span>{evidence.from_name} {evidence.kind === "decision" ? "⇄" : "→"} {evidence.to_name}</span>
      <small>{evidence.kind === "decision" ? "双方确认" : "交付成果"} · <Timestamp value={evidence.at} /></small>
    </div>}
    {(actor.team_id || actor.session_id || actor.agent_id) && <dl className="mt-source">
      {actor.team_id && <><dt>协作会话</dt><dd>{actor.team_name} <code>{actor.team_id}</code></dd></>}
      {actor.session_id && <><dt>会话</dt><dd>{actor.session_name} <code>{actor.session_id}</code></dd></>}
      {actor.agent_id && <><dt>智能体</dt><dd>{actor.agent_name} <code>{actor.agent_id}</code></dd></>}
    </dl>}
    {receipts && turn && <MemoryTurnReceipts {...receipts} {...turn} memoryId={entry.id}
      updatedAt={source.entry.updated_at} proposalRef={proposal && { id: proposal.id, version: proposal.version }} disabled={busy} onSource={onSource} />}
    {target && onSource && <button type="button" className="sc-button mt-open-source"
      disabled={busy} onClick={() => onSource(target)}><ChatBubbleIcon aria-hidden="true" />
      {proposal ? "打开方案提交会话" : evidence ? "查看协作原文" : "打开来源会话"}</button>}
    {sourceError && <p className="pm-error" role="alert">{sourceError}</p>}
  </div>;
}

export function MemoryTimeline(props: Props) {
  const { token, workspace, id, reference } = props;
  // Retire the entire disclosure before showing a new project or a read-only reference.
  return <Timeline key={JSON.stringify([token, workspace, id, reference?.version, reference?.updated_at, props.delivery])} {...props} />;
}

function Timeline({ token, workspace, id, onBack, onUpdate, reference, initialGraph, fromInbox, fromUpdates, delivery }: Props) {
  const navigation = useContext(MemoryNavigation);
  const [versions, setVersions] = useState<Revision[]>();
  const [query, setQuery] = useState("");
  // Keep the project-wide search intact when following a renamed entry.
  // Only the view changes. The full feed still guards mutations and diffs.
  const [filters, setFilters] = useState(allChanges);
  const [scope, setScope] = useState<{ id: string; query: string; key: string; filters: HistoryFilters }>();
  const activeId = id ?? scope?.id;
  const [open, setOpen] = useState("");
  const [purge, setPurge] = useState("");
  const [pending, setPending] = useState<"history" | "rollback" | "purge" | "source">();
  const [sourceError, setSourceError] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [restored, setRestored] = useState<Entry>();
  const [graph, setGraph] = useState<{ id: string; version?: number; direct?: boolean } | undefined>(
    () => initialGraph && id ? { id, direct: true } : undefined);
  const graphHistory = useMemo(() => graph && versions?.filter(row => row.entry.id === graph.id),
    [versions, graph?.id]);
  const [focusRequest, setFocusRequest] = useState(0);
  const [deliveryTarget, setDeliveryTarget] = useState(delivery);
  const request = useRef<AbortController | null>(null);
  const list = useRef<HTMLOListElement>(null);

  // Each record has its own version counter even in the project-wide feed.
  // Always derive the guard from the full history, independent of search.
  const { latest, previous, first } = useMemo(() => {
    const latest = new Map<string, Revision>();
    const previous = new Map<string, Revision>();
    const first = new Map<string, Revision>();
    for (const row of versions ?? []) {
      const key = row.entry.id;
      const next = first.get(key);
      if (next) previous.set(revisionKey(next), row);
      else latest.set(key, row);
      first.set(key, row);
    }
    return { latest, previous, first };
  }, [versions]);

  const scoped = useMemo(() => scope ? versions?.filter(row => row.entry.id === scope.id) : versions, [versions, scope]);
  const options = useMemo(() => historyOptions(scoped ?? []), [scoped]);
  const visible = useMemo(() => {
    const term = query.trim().toLocaleLowerCase();
    // Search the full chain before filtering so an omitted author or
    // proposal does not break the ancestry of a visible rollback.
    const rows = scoped && term ? filterRevisions(scoped, term) : scoped;
    return filters.writer || filters.action ? rows?.filter(row => matchesChange(row, filters)) : rows;
  }, [scoped, query, filters]);
  function clearFilters() {
    setFilters(allChanges);
    setQuery("");
    setPurge("");
  }

  async function openSource(target: Destination) {
    if (request.current || !navigation || navigation.busy) return;
    const controller = new AbortController();
    const { signal } = controller;
    request.current = controller;
    setSourceError("");
    setPending("source");
    setPurge("");
    try {
      // Never search a different workspace by conversation title or role name.
      await checkMemorySource(token, workspace, target, signal);
      if (signal.aborted) return;
      if (target.origin?.evidence || target.origin?.review || target.origin?.dispatch) {
        const { team } = await rpc<{ team: Team }>(token, "teams/get", { id: target.id }, signal);
        if (signal.aborted) return;
        if (team?.archived) throw new Error("来源会话已归档，请先在项目侧栏恢复会话。");
        if (!resolveMemoryTunnel(team, target)) throw new Error("找不到对应的协作通道或消息，原文可能已移除。");
      }
      await navigation.open(token, workspace, target, undefined, signal);
    } catch (failure) {
      if (!signal.aborted) setSourceError(errorText(failure));
    } finally {
      if (request.current === controller) {
        request.current = null;
        setPending(undefined);
      }
    }
  }

  async function load(change?: { method: "rollback" | "purge"; row: Revision }) {
    if (request.current || (change && reference)) return;
    const controller = new AbortController();
    const { signal } = controller;
    request.current = controller;
    setPending(change?.method ?? "history");
    setSourceError("");
    setError("");
    setNotice("");
    setRestored(undefined);
    setPurge("");
    try {
      const link = change ? undefined : deliveryTarget;
      const mismatch = link && "dispatch" in link ? "派工时的记忆版本已不可用，请重新核对队列与项目记忆。"
        : link && "review" in link ? "复核时的记忆版本已不可用，请返回更新中心刷新复核状态。"
        : link && fromUpdates ? "记忆版本已变化，请返回更新中心重新核对。"
        : link ? "待审记录与记忆版本不一致，请返回待审中心刷新后重试。" : "当前项目已变化，请重新打开项目记忆。";
      if (change && onUpdate) {
        const { row, method } = change;
        const head = latest.get(row.entry.id);
        if (!head) throw new Error("请先刷新版本历史。");
        const result = await rpc<Snapshot & { entry?: Entry }>(token, "projectMemory/" + method, {
          id: row.entry.id, updated_at: head.entry.updated_at,
          ...(method === "rollback" ? { version: row.version } : { confirm: true }),
        }, signal);
        if (signal.aborted) return;
        if (result.workspace !== workspace || (method === "rollback" && result.entry?.id !== row.entry.id))
          throw new Error(mismatch);
        onUpdate(result, result.entry);
        setDeliveryTarget(undefined);
        if (method === "rollback") setRestored(result.entry);
        if (id && method === "purge") { onBack(); return; }
        setVersions(undefined);
        clearFilters();
        setNotice(method === "rollback" ? "已回滚到 v" + row.version + "，并保存为新版本。" : "已永久清除这条记忆的所有版本。");
      }
      const result = await rpc<History>(token, "projectMemory/history", id ? { id } : {}, signal);
      if (signal.aborted) return;
      if (result.workspace !== workspace || (id && result.versions.some(v => v.entry.id !== id))) throw new Error(mismatch);
      // A reply points at the exact version it saw. Never silently substitute
      // today's text or expose a note deleted since the disclosure opened.
      let selected = reference ? result.versions.find(row => row.version === reference.version
        && row.entry.updated_at === reference.updated_at && row.action !== "deleted") : result.versions[0];
      if (reference && (!selected || result.versions[0]?.action === "deleted"))
        throw new Error(reference.update ? "变更时的记忆版本已不可用，请刷新来源。" : "回答时的记忆版本已不可用，请刷新来源。");
      if (link) {
        const head = result.versions[0];
        // A dispatch pins an exact timestamp, even after another edit or a
        // rollback. Preserve sub-millisecond precision and never guess a match.
        const matches = "dispatch" in link
          ? result.versions.filter(row => row.entry.updated_at === link.dispatch.updated_at)
          : result.versions.filter(row => row.version === ("review" in link ? link.review.version : link.version));
        if (!head || matches.length !== 1 || matches[0].action === "deleted") throw new Error(mismatch);
        if ("dispatch" in link) {
          if (id !== link.dispatch.id || head.action === "deleted") throw new Error(mismatch);
        } else if ("review" in link) {
          const stamp = link.review;
          if (!id || id !== stamp.id || head.action === "deleted" || !stamp.updated_at ||
            !Number.isSafeInteger(stamp.version) || stamp.version < 1 || matches[0].entry.updated_at !== stamp.updated_at)
            throw new Error(mismatch);
        } else if (id !== link.note.id || head.version !== link.note.version ||
          head.entry.updated_at !== link.note.updated_at || (head.action === "deleted") !== link.note.deleted) {
          throw new Error(mismatch);
        }
        selected = matches[0];
        setQuery("");
        setFocusRequest(previous => previous + 1);
      }
      setVersions(result.versions);
      if (scope && !result.versions.some(row => row.entry.id === scope.id)) {
        setQuery(scope.query);
        setFilters(scope.filters);
        setScope(undefined);
      }
      const target = scope ? result.versions.find(row => row.entry.id === scope.id) : id ? selected : undefined;
      setOpen(target ? revisionKey(target) : "");
      if (list.current) list.current.scrollTop = 0;
    } catch (failure) {
      if (!signal.aborted) {
        if (deliveryTarget && !change) { setVersions(undefined); setOpen(""); setGraph(undefined); }
        (reference?.onUnavailable ?? setError)(errorText(failure));
      }
    } finally {
      if (request.current === controller) {
        request.current = null;
        setPending(undefined);
      }
    }
  }

  useEffect(() => {
    void load();
    return () => { request.current?.abort(); request.current = null; };
  }, [token, workspace, id, reference?.version, reference?.updated_at]);

  useEffect(() => {
    if (reference && versions) list.current?.querySelector('[data-reference="true"] .mt-summary')
      ?.scrollIntoView?.({ block: "nearest" });
  }, [versions, reference?.version, reference?.updated_at]);

  function showVersion(row?: Revision) {
    setGraph(undefined);
    setSourceError("");
    setPurge("");
    if (!row) return;
    if (!visible?.includes(row)) clearFilters();
    setOpen(revisionKey(row));
    setFocusRequest(previous => previous + 1);
  }

  useLayoutEffect(() => {
    if (!focusRequest) return;
    const target = list.current?.querySelector<HTMLButtonElement>('.mt-summary[aria-expanded="true"]');
    target?.focus({ preventScroll: true });
    target?.scrollIntoView?.({ block: "nearest" });
  }, [focusRequest]);

  function focusEntry(row: Revision) {
    setScope({ id: row.entry.id, query, key: revisionKey(row), filters });
    clearFilters();
    showVersion(row);
  }

  function returnToFeed() {
    if (!scope) return;
    setScope(undefined);
    setQuery(scope.query);
    setFilters(scope.filters);
    setOpen(scope.key);
    setPurge("");
    setSourceError("");
    setFocusRequest(previous => previous + 1);
  }

  const origin = activeId && first.get(activeId);
  const busy = !!pending;
  if (graph && !reference) {
    const head = graphHistory?.[0];
    const selected = graphHistory?.find(row => row.version === graph.version && row.action !== "deleted") ??
      graphHistory?.find(row => row.action !== "deleted");
    const back = graph.direct ? onBack : () => showVersion(selected);
    return <section className="sc-section pm-section mt" aria-label="记忆关系图" aria-busy={busy}>
      <div className="pm-heading">
        <button type="button" className="sc-icon-button" aria-label={graph.direct ? "返回项目记忆" : "返回时间线"}
          disabled={pending === "source"} onClick={back}><ArrowLeftIcon /></button>
        <div><h3>记忆关系图</h3><span className="pm-path" title={workspace}>{workspace}</span></div>
        <button type="button" className="sc-icon-button" aria-label="刷新关系图" title="刷新关系图"
          disabled={busy} onClick={() => void load()}><ReloadIcon /></button>
      </div>
      {error ? <p role="alert" className="pm-error">{error}</p>
        : pending === "history" || !graphHistory ? <p role="status">正在读取版本历史…</p>
        : !head || !selected ? <p role="status">这条记忆没有可查的版本。</p>
        : <Suspense fallback={<p role="status">正在打开关系图…</p>}>
          <MemoryGraph key={JSON.stringify([token, workspace, head.entry.id, head.entry.updated_at])}
            token={token} workspace={workspace} history={graphHistory} selected={selected} busy={busy}
            onVersion={version => { setGraph({ ...graph, version }); setSourceError(""); }}
            onHistory={() => showVersion(selected)} onRefresh={() => void load()} sourceError={sourceError}
            onSource={navigation ? openSource : undefined} />
        </Suspense>}
    </section>;
  }
  const backLabel = reference ? reference.update ? "返回变更记录" : "返回回答" : scope ? "返回项目时间线"
    : fromUpdates ? "返回更新中心" : fromInbox ? "返回待审中心" : "返回项目记忆";
  const heading = activeId ? "版本历史" : "项目记忆时间线";
  return <section className="sc-section pm-section mt" aria-label={heading} aria-busy={busy}>
    <div className="pm-heading">
      <button type="button" className="sc-icon-button" aria-label={backLabel} title={backLabel} onClick={scope ? returnToFeed : onBack}
        disabled={busy && (!!scope || pending !== "history")}><ArrowLeftIcon /></button>
      <div>
        <h3>{heading}</h3>
        <span className="pm-path" title={workspace}>{workspace}</span>
      </div>
      <button type="button" className="sc-icon-button" aria-label="刷新时间线" title="刷新时间线" onClick={() => void load()}
        disabled={busy}><ReloadIcon /></button>
    </div>
    {origin && <div className="mt-origin">
      <strong>{latest.get(origin.entry.id)?.entry.title}</strong>
      <span>{origin.action === "legacy" ? "最早可查" : "创建于"} <Timestamp value={origin.entry.updated_at} /> · {byline(origin.actor)}</span>
      {!reference && origin !== latest.get(origin.entry.id) && <div className="mt-jumps">
        <button className="sc-button" type="button" disabled={busy} onClick={() => showVersion(origin)}>
          {origin.action === "legacy" ? "查看最早记录" : "查看创建记录"}
        </button>
        <button className="sc-button" type="button" disabled={busy}
          onClick={() => showVersion(latest.get(origin.entry.id))}>查看最新记录</button>
      </div>}
    </div>}
    {!reference && (!id || (versions?.length ?? 0) > 1 || filters.action || filters.writer) && <div className="pm-toolbar mt-filters">
      <label>
        <MagnifyingGlassIcon />
        <input className="sc-input" type="search" aria-label="搜索记忆历史" placeholder="搜索标题、内容、会话或智能体" value={query}
          onChange={e => { setQuery(e.target.value); setPurge(""); }} />
      </label>
      {([["writer", "修改人", options.writers], ["action", "操作", options.actions]] as const).map(([key, label, items]) =>
        (items.length > 1 || filters[key]) && <select key={key} className="sc-input" aria-label={"按" + label + "筛选历史"}
          value={filters[key]} disabled={busy}
          onChange={event => { setFilters({ ...filters, [key]: event.currentTarget.value }); setPurge(""); }}>
          <option value="">全部{label}</option>
          {filters[key] && !items.some(item => item.value === filters[key]) && <option value={filters[key]}>原筛选项已移除</option>}
          {items.map(item => <option key={item.value} value={item.value}>{item.label}</option>)}
        </select>)}
      {(query || filters.writer || filters.action) && <button type="button" className="sc-button"
        onClick={clearFilters} disabled={busy}>清除筛选</button>}
    </div>}
    {error && <p className="pm-error" role="alert">{error}
      <button type="button" className="sc-button" disabled={busy} onClick={() => void load()}>刷新历史</button>
    </p>}
    {notice && <p className="pm-notice" role="status">{notice}</p>}
    {restored && versions && !reference && <MemoryDeliveries auto token={token} workspace={workspace} current={restored}
      busy={busy} onRefresh={() => void load()} />}
    {!versions && busy && <p className="sc-description" role="status">正在读取版本历史…</p>}
    {visible?.length === 0 && <p className="pm-empty">{versions?.length ? "没有匹配的版本" : "暂无记忆历史"}</p>}
    {!!visible?.length && <ol ref={list} className="mt-list">
      {visible.map(row => {
        const key = revisionKey(row);
        const expanded = open === key;
        const head = latest.get(row.entry.id)!;
        const current = head === row;
        const deleted = row.action === "deleted";
        const before = previous.get(key);
        const Icon = actions[row.action].Icon;
        const referenced = row.version === reference?.version;
        const reviewed = deliveryTarget && "review" in deliveryTarget && row.version === deliveryTarget.review.version;
        return <li key={key} data-action={row.action} data-current={current} data-reference={referenced || undefined}>
          <span className="mt-node"><Icon aria-hidden="true" /></span>
          <div className="mt-record">
            <button type="button" className="mt-summary" aria-expanded={expanded} disabled={busy}
              onClick={() => { setOpen(expanded ? "" : key); setPurge(""); setSourceError(""); }}>
              <span className="mt-line">
                <strong>v{row.version}</strong>
                <span>{changes(row, before)}</span>
                {referenced && <span className="mt-current">{reference?.update ? "变更记录中的版本" : "回答时的版本"}</span>}
                {reviewed && <span className="mt-current">复核依据</span>}
                {deliveryTarget && !("review" in deliveryTarget) && ("dispatch" in deliveryTarget
                  ? row.entry.updated_at === deliveryTarget.dispatch.updated_at && <span className="mt-current">派工依据</span>
                  : row.version === deliveryTarget.version && <span className="mt-current">{relations[deliveryTarget.relation]}</span>)}
                {current && <span className="mt-current">{deleted ? "已删除" : "当前版本"}</span>}
                <ChevronRightIcon aria-hidden="true" />
              </span>
              {(!activeId || reference || row.entry.title !== head.entry.title) && <b>{row.entry.title}</b>}
              <span>{byline(row.actor)}</span>
              <Timestamp value={row.entry.updated_at} />
            </button>
            {!reference && !current && !deleted && <button className="sc-button mt-rollback" type="button" disabled={busy || !!error}
              title={`恢复「${row.entry.title}」的标题和内容，保留全部历史`} onClick={() => void load({ method: "rollback", row })}>
              <CounterClockwiseClockIcon />回滚到 v{row.version}
            </button>}
            {!reference && current && deleted && purge !== key && <button className="sc-button sc-danger" type="button" disabled={busy || !!error}
              onClick={() => setPurge(key)}>永久清除</button>}
          </div>
          {expanded && !activeId && <button className="sc-button mt-graph" type="button" disabled={busy}
            onClick={() => focusEntry(row)}><ClockIcon aria-hidden="true" />只看这条记忆的版本</button>}
          {expanded && !reference && !deleted && <button className="sc-button mt-graph" type="button" disabled={busy || !!error}
            onClick={() => {
              setGraph({ id: row.entry.id, version: row.version });
              setPurge(""); setSourceError("");
            }}><MixIcon aria-hidden="true" />查看 v{row.version} 关系图</button>}
          {expanded && versions && <RevisionDetail row={row} before={before} history={versions} reviewed={reviewed}
            receipts={!reference && !error ? { token, workspace } : undefined}
            onSource={!reference && navigation ? openSource : undefined} busy={busy || !!navigation?.busy} sourceError={sourceError} />}
          {!reference && (expanded || purge === key) &&
            <MemoryImpact token={token} workspace={workspace} current={head.entry} version={deleted ? undefined : row.version}
              busy={busy} deliveriesVisible={restored?.id === head.entry.id} onRefresh={() => void load()}
              hint={deleted ? "查看删除前各版本的记录" : current ? undefined : "回滚前，可对照本版和当前版的记录"} />}
          {!reference && purge === key && <div className="mt-purge">
            <p>将永久清除「{row.entry.title}」的全部 {row.version} 个版本。清除后无法再恢复这条记忆。</p>
            <div className="pm-actions">
              <button className="sc-button" type="button" onClick={() => setPurge("")}>取消</button>
              <button className="sc-button sc-danger" type="button" onClick={() => void load({ method: "purge", row })}>确认永久清除</button>
            </div>
          </div>}
        </li>;
      })}
    </ol>}
  </section>;
}
