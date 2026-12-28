import { useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { ArrowLeftIcon, ArrowTopRightIcon, ChatBubbleIcon, MagnifyingGlassIcon, ReloadIcon, StackIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { InboxBatch, useBatchChoice } from "./InboxBatch";
import { inspectMemoryDelivery, MemoryNavigation } from "./MemoryNavigation";
import { ProjectQueue } from "./RefreshQueue";
import { MemorySync, type SyncView } from "./MemorySync";
import { UpdateEvidence } from "./UpdateEvidence";
import { selectUpdates, updateFilters, updateIndex, type UpdateGroup, type Updates, type UpdateSearch } from "./updateIndex";
import type { Delivery, HistoryTarget, ReviewedVersion } from "./inboxItems";
import type { QueueReturn } from "./queuePlan";
import type { Snapshot } from "./ProjectMemory";
import "./memory-updates.css";

type Props = {
  token: string; workspace: string; search: UpdateSearch; reopen?: QueueReturn;
  reviewReturn?: ReviewedVersion;
  initialSync?: SyncView;
  onReviewEditing?: (editing: boolean) => void;
  onSearch: (search: UpdateSearch) => void; onBack: () => void;
  onHistory: (id: string, target?: HistoryTarget) => void;
};
const time = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "medium" });
const pageSize = 10;

function Conversation({ group, token, workspace, busy, onHistory, inspect }: Pick<Props, "token" | "workspace" | "onHistory"> & {
  group: UpdateGroup; busy: boolean; inspect?: (team: Delivery) => void;
}) {
  const { team, name, archived, items } = group;
  const choice = useBatchChoice(team);
  const Icon = group.kind === "chat" ? ChatBubbleIcon : StackIcon;
  const [limit, setLimit] = useState(pageSize);
  const linked = team && items.some(item => item.lane);
  return <article className="inbox-item mu-group" aria-label={name}>
    <div className="mi-line">
      {choice?.checkbox}<Icon aria-hidden="true" /><strong title={group.id}>{name}</strong>
      {archived && <span>已归档</span>}
      {choice && team && <span>全队 {team.plan.length} 个角色待更新</span>}
      {linked && !archived && team.revision && inspect && <button type="button" className="sc-button" disabled={busy}
        onClick={() => inspect(team)} aria-label={"查看交付依赖 · " + name}>查看交付依赖<ArrowTopRightIcon aria-hidden="true" /></button>}
    </div>
    {linked && !archived && team.blocked && <div className="mi-warning">{team.blocked}</div>}
    {items.slice(0, limit).map(item => <UpdateEvidence key={item.key} item={item} token={token}
      workspace={workspace} busy={busy} archived={archived} onHistory={onHistory} />)}
    {limit < items.length && <button type="button" className="mu-link" onClick={() => setLimit(v => v + pageSize)}>
      显示更多记录 · 还有 {items.length - limit} 条</button>}
  </article>;
}

// The updates report intentionally omits unused notes. For those alone,
// verify the live stamp in one local read. Never manufacture a missing link.
async function includeUnused(report: Updates, restore: NonNullable<UpdateSearch["restore"]>,
    token: string, signal: AbortSignal): Promise<Updates> {
  const seen = new Set(report.notes.map(n => n.id));
  for (const reader of report.readers) seen.add(reader.note_id);
  for (const team of report.teams) for (const lane of team.lanes)
    for (const source of lane.memories) seen.add(source.id);
  const missing = restore.notes.filter(n => !seen.has(n.id));
  if (!missing.length || report.incomplete) return report;
  const current = await rpc<Snapshot>(token, "projectMemory/list", {}, signal);
  signal.throwIfAborted();
  if (current?.workspace !== report.workspace || !Array.isArray(current.entries))
    throw new Error("无法核对本次恢复的记忆，请刷新更新中心。");
  const wanted = new Map(missing.map(n => [n.id, n]));
  const extras = current.entries.flatMap(entry => {
    const stamp = wanted.get(entry.id);
    if (!stamp || stamp.updated_at !== entry.updated_at || !entry.title) return [];
    return [{ id: entry.id, title: entry.title, version: stamp.version, updated_at: entry.updated_at, deleted: false }];
  });
  return { ...report, notes: [...report.notes, ...extras] };
}

export function MemoryUpdates(props: Props) {
  return <Center key={JSON.stringify([props.workspace, props.token, props.search.restore])} {...props} />;
}

function Center({ token, workspace, search, onSearch, onHistory, onBack, reopen, reviewReturn, initialSync, onReviewEditing }: Props) {
  const [report, setReport] = useState<Updates>();
  const [pending, setPending] = useState("");
  const [editing, setEditing] = useState(false);
  const editingChanged = useCallback((active: boolean) => {
    setEditing(active);
    onReviewEditing?.(active);
  }, [onReviewEditing]);
  const [error, setError] = useState("");
  const navigation = useContext(MemoryNavigation);
  const loading = !!pending || !!navigation?.busy;
  const busy = loading || editing;
  const request = useRef<AbortController | null>(null);
  const data = useMemo(() => report && updateIndex(report), [report]);
  const visible = useMemo(() => data && selectUpdates(data, search), [data, search]);
  const { conversation, restore } = search;
  const scoped = visible?.restoreScope;
  const back = restore ? "返回恢复批次" : "返回项目记忆";
  const scopedPending = conversation && search.filter === "pending" && !search.note && !search.query.trim();
  const stamp = report && new Date(report.generated_at);
  const change = (values: Partial<UpdateSearch>) => onSearch({ ...search, ...values });

  async function run(label: string, action: (signal: AbortSignal) => Promise<void>) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setPending(label);
    setError("");
    try {
      await action(controller.signal);
    } catch (reason) {
      if (!controller.signal.aborted) setError(errorText(reason) || "读取失败，请刷新更新中心。");
    } finally {
      if (controller === request.current) { request.current = null; setPending(""); }
    }
  }

  function load() {
    if (request.current) return;
    setReport(undefined);
    void run("正在核对项目记忆、会话和交付…", async signal => {
      const value = await rpc<Updates>(token, "projectMemory/updates", {}, signal);
      if (signal.aborted) return;
      if (value?.workspace !== workspace) throw new Error("项目已切换，请重新打开更新中心。");
      if (![value.notes, value.readers, value.teams, value.warnings].every(Array.isArray))
        throw new Error("记忆与交付记录缺失，请刷新后重试。");
      const result = restore ? await includeUnused(value, restore, token, signal) : value;
      if (!signal.aborted) setReport(result);
    });
  }

  useEffect(() => {
    load();
    return () => { request.current?.abort(); request.current = null; };
  }, []);

  return <section className="sc-section pm-section inbox-panel mu-panel" aria-label="项目记忆更新中心" aria-busy={loading}>
    <div className="pm-heading">
      <button type="button" className="sc-icon-button" aria-label={back} title={back}
        disabled={editing} onClick={onBack}><ArrowLeftIcon /></button>
      <div><h3>更新中心</h3>
        {data && <span>{(conversation || restore) && "全项目 "}{data.groups.length} 个会话 · 涉及 {data.notes.size} 条记忆
          {stamp && Number.isFinite(stamp.getTime()) && " · " + time.format(stamp) + " 核对"}</span>}
      </div>
      <button type="button" className="sc-icon-button" disabled={busy} aria-label="刷新更新中心" title="刷新更新中心"
        onClick={load}><ReloadIcon /></button>
    </div>
    {restore && <div className="mu-restore">
      <div className="mi-line">
        <strong>本次快照恢复 · {restore.notes.length} 条记忆</strong>
        <button type="button" className="mu-link" disabled={busy}
          onClick={() => change({ restore: undefined, query: "", note: "", filter: "all" })}>查看整个项目</button>
      </div>
      {scoped && (scoped.blocked ? <p className="mi-warning" role="status">
        {scoped.stale ? scoped.stale + " 条记忆已变化、移除或无法核对。" : "部分交付依据无法核对。"}
        已暂停本批估算和派工，可查看仍匹配的记录。
      </p> : <p className="mi-note">已核对 {scoped.current.size} 条记忆的恢复版本。按关联记忆筛选团队，估算和派工包含所选团队的全部待更新角色。</p>)}
    </div>}
    {conversation && <div className="mi-line">
      <strong title={conversation.id}>仅看{conversation.kind === "team" ? "团队" : "聊天"} · {visible?.scoped?.name || conversation.id}</strong>
      <button type="button" className="mu-link" disabled={busy}
        onClick={() => change({ conversation: undefined })}>查看全部会话</button>
    </div>}
    <div className="pm-toolbar">
      <label><MagnifyingGlassIcon aria-hidden="true" />
        <input type="search" className="sc-input" aria-label="搜索查阅与交付记录" value={search.query}
          onChange={event => change({ query: event.currentTarget.value })} placeholder="搜索团队、角色、文件或模型" />
      </label>
      <select className="sc-input" aria-label="按项目记忆筛选" value={search.note} disabled={editing}
        onChange={event => change({ note: event.currentTarget.value })}>
        <option value="">{restore ? "本批全部记忆" : "全部记忆"}</option>
        {search.note && (!data?.notes.has(search.note) || (scoped && !scoped.current.has(search.note))) &&
          <option value={search.note}>所选记忆暂无记录</option>}
        {report?.notes.filter(note => !scoped || scoped.current.has(note.id)).map(note => <option key={note.id} value={note.id}>
          {note.title} · v{note.version}{note.deleted ? " · 已删除" : ""}
          {data?.noteTags.has(note.id) && " · " + data.noteTags.get(note.id)}
        </option>)}
      </select>
    </div>
    <ProjectQueue token={token} workspace={workspace} blocked={busy} titles={report?.notes} tags={data?.tags} conversation={conversation}
      restore={restore && { notes: restore.notes, teams: visible?.teams ?? [] }}
      onHistory={onHistory} onFinished={load} reopen={reopen}>
      {!conversation && !restore && <MemorySync token={token} workspace={workspace} busy={loading} selectedNote={search.note}
        reviewReturn={reviewReturn} initialSync={initialSync}
        onEditing={editingChanged}
        onHistory={onHistory} onReceipts={note => { change({ filter: "all", query: "", note }); load(); }} />}
      {pending && <p role="status">{pending}</p>}
      {error && <div className="pm-error" role="alert">{error}</div>}
      {data && report && visible && <>
        <div className="pm-filters" role="group" aria-label="筛选更新记录">
          {(Object.keys(updateFilters) as UpdateSearch["filter"][]).map(key => <button key={key} type="button"
            aria-pressed={search.filter === key} onClick={() => change({ filter: key })}>
            {updateFilters[key]} <span>{visible.counts[key]}</span>
          </button>)}
        </div>
        <p className="mi-note">每位角色对一条记忆计一条记录。查阅按检索、引用和成果读取回执统计，交付按交稿时的依据单独核对。</p>
        {(report.incomplete || data.warnings.length > 0) && <div className="mi-warning" role="status">
          部分记录不完整，数量仅含可核对的记录。
          {data.warnings.map(warning => <div key={warning}>{warning}</div>)}
        </div>}
        {!visible.groups.length && <div className="pm-empty">
          {restore && !search.note && !search.query && search.filter === "all"
            ? <span role="status">{scoped?.blocked ? "暂未查到可核对的关联记录。" : "本批记忆暂无关联的会话或交付。"}</span>
            : scopedPending ? <span role="status">{report.incomplete || data.warnings.length
            ? "记录不完整，暂未查到此会话的待处理事项。" : "此会话已无待处理事项。"}</span>
          : data.groups.length || search.note || search.query || search.filter !== "all" ? <>
            暂无匹配的记录。
            <button className="mu-link" type="button" disabled={editing && !!search.note}
              onClick={() => change({ filter: "all", note: "", query: "" })}>清除筛选</button>
          </> : "本项目暂未查到记忆接收记录或受影响的交付。"}
        </div>}
        <InboxBatch token={token} workspace={workspace} teams={visible.teams}
          search={{ query: search.query, filter: JSON.stringify([search.filter, search.note, conversation, restore, scoped?.blocked]) }}>
          {visible.groups.map(group => <Conversation key={JSON.stringify([group.key, search])} group={group}
            token={token} workspace={workspace} busy={busy} onHistory={onHistory}
            inspect={navigation && (team => void run("正在核对交付依赖…", signal =>
              inspectMemoryDelivery(token, workspace, team, navigation, signal)))} />)}
        </InboxBatch>
      </>}
    </ProjectQueue>
  </section>;
}
