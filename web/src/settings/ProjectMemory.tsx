import { lazy, Suspense, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  ActivityLogIcon, BellIcon, ChevronRightIcon, ClockIcon, CopyIcon, CounterClockwiseClockIcon, ExclamationTriangleIcon, MagnifyingGlassIcon, MixerHorizontalIcon,
  LayersIcon, MixIcon, Pencil1Icon, PlusIcon, ReloadIcon, ResetIcon, Share2Icon, TrashIcon, UpdateIcon,
} from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { MemoryRecallPreview } from "../MemoryRecallPreview";
import {
  checkPolicyReceipt, FadeEditor, matchesPolicy, ModeBadge, ModeControl, policyIndex, PolicyTools, reconcileRestoredPolicy,
  type EditingNotice, type FadeDraft, type PolicyChange, type RecallFilter, type RecallPolicy,
} from "./MemoryRecallPolicy";
import type { AttentionDestination, SuggestionTarget } from "../projectAttention";
import { MemoryImpact } from "./MemoryImpact";
import { MemoryDeliveries } from "./MemoryDeliveries";
import { MemoryTimeline } from "./MemoryTimeline";
import type { BranchLink } from "./memoryOrigins";
import { MemoryMilestones } from "./MemoryMilestones";
import type { RestoreLink } from "./milestoneHistory";
import { MemoryReading } from "./MemoryNavigation";
import { MemoryProposals, type ProposalTarget } from "./MemoryProposals";
import { MemoryInbox } from "./MemoryInbox";
import { MemoryUpdates } from "./MemoryUpdates";
import type { SyncView } from "./MemorySync";
import type { UpdateSearch } from "./updateIndex";
import type { HistoryTarget, InboxSearch, ReviewedVersion } from "./inboxItems";
import { decisionKey } from "./reviewDecision";
import { ProjectQueue } from "./RefreshQueue";
import type { QueueReturn } from "./queuePlan";
import "./project-memory.css";

const MemoryBranches = lazy(() => import("./MemoryBranches").then(({ MemoryBranches }) => ({ default: MemoryBranches })));

export type Entry = {
  id: string;
  title: string;
  content: string;
  source: string;
  updated_at: string;
};
export type Issue = {
  id: string;
  kind: "merged" | "duplicate" | "expired" | "conflict";
  entry_id: string;
  related_id?: string | null;
  reason: string;
};
type Review = { reviewed_at?: string | null; issues: Issue[] };
export type Snapshot = {
  entries: Entry[]; workspace: string; inject: boolean; generate: boolean; review?: Review | null;
  proposal_counts?: Record<string, number>;
  recall_policy?: RecallPolicy;
  recall_policy_unavailable?: boolean;
};
type Draft = Pick<Entry, "title" | "content"> & Partial<Pick<Entry, "id" | "updated_at">>;
type Props = {
  token: string; workspace: string; inject?: boolean; generate?: boolean;
  attention?: AttentionDestination;
  onReviewEditing?: EditingNotice;
};
type Operation = "read" | "save" | "delete" | "dismiss" | "policy";
const filters = { all: "全部", pending: "待确认", merged: "已合并" };
type Filter = keyof typeof filters;
const types = {
  conflict: { title: "内容冲突", Icon: ExclamationTriangleIcon },
  expired: { title: "可能过期", Icon: ClockIcon },
  duplicate: { title: "疑似重复", Icon: CopyIcon },
  merged: { title: "已合并", Icon: MixerHorizontalIcon },
};
const sourceLabels = new Map([["agent", "智能体"], ["admin", "管理员"], ["user", "用户"]]);
const dateFormat = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
function formatTime(value: string) {
  const date = new Date(value);
  return Number.isFinite(date.getTime()) ? dateFormat.format(date) : value;
}

// Review decisions refer to specific revisions of both records.
function revise(snapshot: Snapshot, id: string, entry?: Entry): Snapshot {
  const entries = snapshot.entries.filter(item => item.id !== id);
  if (entry) entries.unshift(entry);
  const review = snapshot.review;
  return {
    ...snapshot, entries,
    // A partial receipt does not attest to the new policy revision.
    recall_policy: undefined,
    recall_policy_unavailable: !!snapshot.recall_policy || snapshot.recall_policy_unavailable,
    review: review && { ...review, issues: review.issues.filter(item => item.entry_id !== id && item.related_id !== id) },
  };
}

function memoryRows(snapshot?: Snapshot) {
  const rows = new Map((snapshot?.entries ?? []).map(entry => [entry.id, {
    entry, notices: [] as { issue: Issue; other?: Entry }[],
  }]));
  for (const issue of snapshot?.review?.issues ?? []) {
    const row = rows.get(issue.entry_id);
    const other = issue.related_id ? rows.get(issue.related_id) : undefined;
    if (!row || (issue.related_id && !other)) continue;
    row.notices.push({ issue, other: other?.entry });
    // The original that absorbed a merged copy remains an independent active note.
    if (other && (issue.kind === "conflict" || issue.kind === "duplicate")) other.notices.push({ issue, other: row.entry });
  }
  return [...rows.values()]
    .sort((a, b) => Date.parse(b.entry.updated_at) - Date.parse(a.entry.updated_at))
    .map(row => ({
      ...row,
      pending: row.notices.some(({ issue }) => issue.kind !== "merged"),
      merged: row.notices.some(({ issue }) => issue.kind === "merged"),
    }));
}

function MemoryNotice({ issue, other, busy, dismiss }: {
  issue: Issue; other?: Entry; busy: boolean; dismiss: (issue: Issue) => void;
}) {
  const merged = issue.kind === "merged";
  const { Icon, title } = types[issue.kind];
  return <div className="pm-review" data-kind={issue.kind}>
    <div className="pm-review-head">
      <strong><Icon aria-hidden="true" />{title}</strong>
      <button type="button" className="sc-button" disabled={busy} onClick={() => dismiss(issue)}>
        {merged && <ResetIcon aria-hidden="true" />}{merged ? "撤销合并" : "忽略提醒"}
      </button>
    </div>
    <p>{issue.reason}</p>
    {other && <div className="pm-other">
      <span>{merged ? "合并至" : "对照"} · {sourceLabels.get(other.source) ?? other.source} · {formatTime(other.updated_at)}</span>
      <strong>{other.title}</strong>
      <p>{other.content}</p>
    </div>}
  </div>;
}

export function ProjectMemory(props: Props) {
  // Changing projects must discard previous drafts as well as in-flight responses.
  return <MemoryEditor key={JSON.stringify([props.token, props.workspace])} {...props} />;
}

function MemoryEditor({ token, workspace, inject, generate, attention, onReviewEditing }: Props) {
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [mode, setMode] = useState<RecallFilter>("all");
  const [fade, setFade] = useState<FadeDraft>();
  const [policyFailed, setPolicyFailed] = useState(false);
  const [draft, setDraft] = useState<Draft>();
  const [remove, setRemove] = useState<Entry>();
  const [pending, setPending] = useState<Operation>();
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [revised, setRevised] = useState<Entry>();
  const [expanded, setExpanded] = useState("");
  const [timeline, setTimeline] = useState<{ id?: string; graph?: boolean; delivery?: HistoryTarget; restore?: RestoreLink; branch?: BranchLink }>();
  const [branches, setBranches] = useState(false);
  const [proposals, setProposals] = useState<{ id: string; target?: ProposalTarget }>();
  // A reminder seeds normal navigation once. Returning to the main list or
  // changing projects must not recreate its filters.
  const page = attention?.workspace === workspace ? attention.page : undefined;
  const [milestones, setMilestones] = useState<boolean | SuggestionTarget>(() =>
    page === "milestones" ? attention?.suggestion ?? true : false);
  const [inbox, setInbox] = useState<InboxSearch | undefined>(() =>
    page === "proposals" || page === "issues" ? { filter: page, query: "" } : undefined);
  const [inboxOpen, setInboxOpen] = useState(!!inbox);
  const [initialSync, setInitialSync] = useState<SyncView | undefined>(() =>
    page === "reviews" || page === "accepted" || page === "sync" ? page : undefined);
  const [updates, setUpdates] = useState<UpdateSearch | undefined>(() => page === "updates"
    ? { filter: "pending", query: "", note: "", conversation: attention?.conversation }
    : initialSync ? { filter: "all", query: "", note: "" } : undefined);
  const [reviewReturn, setReviewReturn] = useState<ReviewedVersion>();
  const [queueReturn, setQueueReturn] = useState<QueueReturn>();
  // Reopen once, only when returning directly from a dispatch link.
  useEffect(() => { if (queueReturn) setQueueReturn(undefined); }, [queueReturn]);
  const request = useRef<AbortController | null>(null);
  const scope = workspace.split(/[\\/]/).filter(Boolean).at(-1) || workspace;

  const rows = useMemo(() => memoryRows(snapshot), [snapshot]);
  const policy = useMemo(() => !policyFailed ? policyIndex(snapshot, workspace) : undefined,
    [snapshot, workspace, policyFailed]);
  const groups = useMemo(() => ({
    all: rows, pending: rows.filter(row => row.pending), merged: rows.filter(row => row.merged),
  }), [rows]);
  const visible = useMemo(() => {
    const text = query.trim().toLocaleLowerCase();
    return groups[filter].filter(({ entry }) => matchesPolicy(policy, entry.id, mode) && (!text ||
      [entry.title, entry.content].some(field => field.toLocaleLowerCase().includes(text))));
  }, [groups, query, filter, policy, mode]);

  function clearStatus() {
    setError("");
    setNotice("");
    setRevised(undefined);
  }
  async function run(operation: Operation, action: (signal: AbortSignal) => Promise<void>) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    clearStatus();
    setPending(operation);
    try {
      await action(controller.signal);
    } catch (failure) {
      if (!controller.signal.aborted) setError(errorText(failure));
    } finally {
      if (request.current === controller) {
        request.current = null;
        setPending(undefined);
      }
    }
  }

  async function loadSnapshot(signal: AbortSignal, issue?: Issue) {
    try {
      const result = issue
        ? await rpc<Snapshot>(token, "projectMemory/dismiss", { id: issue.id }, signal)
        : await rpc<Snapshot>(token, "projectMemory/list", {}, signal);
      if (signal.aborted) return;
      if (result.workspace !== workspace) throw new Error("项目目录已变化，请重新打开项目记忆。");
      setSnapshot(result);
      setPolicyFailed(false);
      if (issue) setNotice(issue.kind === "merged" ? "已撤销合并，两条记忆可独立使用" : "已忽略这条提醒，原文保留");
    } catch (failure) {
      if (snapshot?.recall_policy && !signal.aborted) setPolicyFailed(true);
      throw failure;
    }
  }
  function refresh(issue?: Issue) {
    setRemove(undefined);
    void run(issue ? "dismiss" : "read", signal => loadSnapshot(signal, issue));
  }
  const needsList = !snapshot && !inboxOpen && !updates && !timeline && !proposals;
  useEffect(() => { if (needsList) refresh(); }, [needsList]);
  useEffect(() => {
    return () => {
      request.current?.abort();
      request.current = null;
    };
  }, []);

  const latest = draft?.id ? snapshot?.entries.find(row => row.id === draft.id) : undefined;
  const editingRule = latest && policy?.items.get(latest.id);
  const changed = !!draft?.id && latest?.updated_at !== draft.updated_at;
  const valid = draft && draft.title.trim() && draft.content.trim() && !changed && !pending;

  function changePolicy(change: PolicyChange) {
    if (!policy || pending || remove || draft) return;
    if (change.action === "mode") {
      const rule = policy.items.get(change.id);
      if (fade || !rule || rule.updated_at !== change.updated_at || rule.mode === change.mode ||
          (change.mode === "pinned" && rule.blocked)) return;
    } else if (!fade || change.fade_days === policy.fade_days) return;
    void run("policy", async signal => {
      try {
        const result = await rpc<Snapshot>(token, "projectMemory/setRecallPolicy",
          { workspace, revision: policy.revision, ...change }, signal);
        if (signal.aborted) return;
        const message = checkPolicyReceipt(result, workspace, policy.revision, change);
        setSnapshot(result);
        setFade(undefined);
        setNotice(message);
      } catch (failure) {
        // The server may have saved successfully before a read or transport failure.
        if (!signal.aborted) setPolicyFailed(true);
        throw failure;
      }
    });
  }

  function save(event: FormEvent) {
    event.preventDefault();
    if (!draft || !valid || !snapshot) return;
    void run("save", async signal => {
      const result = await rpc<{ entry: Entry }>(token, "projectMemory/save", {
        ...draft, title: draft.title.trim(),
      }, signal);
      if (signal.aborted) return;
      setSnapshot(revise(snapshot, result.entry.id, result.entry));
      setFilter("all");
      setMode("all");
      setExpanded(result.entry.id);
      setQuery("");
      setDraft(undefined);
      if (draft.id && draft.id === result.entry.id && draft.updated_at !== result.entry.updated_at)
        setRevised(result.entry);
      setNotice("已保存到当前项目");
      if (snapshot.recall_policy) await loadSnapshot(signal);
    });
  }

  function deleteEntry() {
    if (!remove || !snapshot) return;
    const { id, updated_at } = remove;
    void run("delete", async signal => {
      const result = await rpc<{ ok: boolean }>(token, "projectMemory/delete", { id, updated_at }, signal);
      if (signal.aborted) return;
      if (!result.ok) throw new Error("删除未完成，请刷新项目记忆。");
      setSnapshot(revise(snapshot, id));
      setRemove(undefined);
      setExpanded("");
      setNotice("已删除这条项目记忆");
      if (snapshot.recall_policy) await loadSnapshot(signal);
    });
  }

  function openTimeline(id?: string, graph = false, delivery?: HistoryTarget) {
    clearStatus();
    setRemove(undefined);
    setInitialSync(undefined);
    setTimeline({ id, graph, delivery });
  }

  function openUpdates(note = "") {
    clearStatus();
    setRemove(undefined);
    setUpdates({ filter: "all", query: "", note });
  }

  if (proposals) return <MemoryReading.Provider value={inject ?? snapshot?.inject}>
    <MemoryProposals token={token} workspace={workspace} {...proposals}
    onBack={() => setProposals(undefined)}
    onChange={(current, count) => setSnapshot(previous => {
      if (!previous) return;
      const same = previous.entries.some(item => item.id === current.id && item.updated_at === current.updated_at);
      return { ...(same ? previous : revise(previous, current.id, current)),
        proposal_counts: { ...previous.proposal_counts, [current.id]: count } };
    })}
    onMerged={(result, entry, name) => {
      setSnapshot(result);
      setExpanded(entry.id);
      setQuery("");
      setFilter("all");
      setMode("all");
      setRevised(entry);
      setNotice("已将「" + name + "」合并到正式记忆。");
      setInboxOpen(false);
      setProposals(undefined);
    }} />
  </MemoryReading.Provider>;

  if (branches && !timeline && snapshot) return <MemoryReading.Provider value={inject ?? snapshot.inject}>
    <Suspense fallback={<p role="status">正在打开记忆分支…</p>}>
      <MemoryBranches token={token} workspace={workspace} entries={snapshot.entries}
        onBack={() => { setBranches(false); refresh(); }}
        onUpdate={result => {
          setSnapshot(result);
          setExpanded("");
          setQuery("");
          setFilter("all");
          setMode("all");
        }}
        onHistory={branch => setTimeline({ branch })} />
    </Suspense>
  </MemoryReading.Provider>;

  if (milestones && !timeline && !updates && snapshot) return <MemoryMilestones token={token} workspace={workspace}
    initialSuggestion={typeof milestones === "object" ? milestones : undefined}
    entries={snapshot.entries} onBack={() => {
      setMilestones(false);
      // Other sessions can keep editing while an older batch is open. This
      // also reconciles a restore whose response was lost after publication.
      refresh();
    }}
    onRefresh={async signal => {
      const refreshed = await rpc<Snapshot>(token, "projectMemory/list", {}, signal);
      signal.throwIfAborted();
      if (refreshed.workspace !== workspace || !Array.isArray(refreshed.entries))
        throw new Error("项目目录已变化，请重新打开项目记忆。");
      setSnapshot(refreshed);
    }}
    onUpdate={result => {
      setSnapshot(result);
      setExpanded("");
      setQuery("");
      setFilter("all");
      setMode("all");
    }}
    onHistory={(id, restored) => {
      setMilestones(true);
      setTimeline({ restore: {
        id, stamps: restored.map(({ id, updated_at }) => ({ id, updated_at })),
      } });
    }} />;

  if (timeline) return <MemoryTimeline token={token} workspace={workspace} id={timeline.id} initialGraph={timeline.graph}
    restoreLink={timeline.restore} branchLink={timeline.branch}
    onBatchUpdates={inboxOpen || updates ? undefined : restore => {
      setBranches(false);
      setUpdates({ filter: "all", query: "", note: "", restore });
      setTimeline(undefined);
    }}
    fromInbox={inboxOpen} fromUpdates={!!updates}
    delivery={timeline.delivery}
    onDecision={inboxOpen ? undefined : log => {
      setBranches(false);
      setMilestones(false);
      const { id, version, updated_at } = log;
      if (!updates || updates.conversation || updates.restore) openUpdates(id);
      setReviewReturn({ review: { id, version, updated_at },
        list: { state: "all", query: "", focus: decisionKey(log, log.reviewed_at, log.check.id) } });
      setTimeline(undefined);
    }}
    onBack={() => {
      if (timeline.delivery && "dispatch" in timeline.delivery)
        setQueueReturn(timeline.delivery.wasActive ? "active" : "settled");
      setReviewReturn(timeline.delivery && "review" in timeline.delivery && timeline.delivery.comparison
        ? timeline.delivery : undefined);
      setTimeline(undefined);
    }}
    onUpdate={(result, restored) => {
      setSnapshot(result);
      if (restored) {
        setExpanded(restored.id);
        setQuery("");
        setFilter("all");
        setMode("all");
      }
    }}
    onRestoredHead={(id, current, policy) => {
      setSnapshot(previous => {
        if (!previous) return previous;
        if (previous.entries.find(row => row.id === id)?.updated_at !== current?.updated_at) return revise(previous, id, current);
        return current ? reconcileRestoredPolicy(previous, id, policy) : previous;
      });
      if (!current) setExpanded("");
    }} />;

  if (updates) return <MemoryUpdates token={token} workspace={workspace} search={updates}
    onSearch={next => { if (!next.restore) setMilestones(false); setUpdates(next); }}
    onReviewEditing={onReviewEditing} initialSync={initialSync}
    reopen={queueReturn} reviewReturn={reviewReturn}
    onBack={() => {
      if (updates.restore) setTimeline({ restore: {
        id: updates.restore.id, stamps: updates.restore.notes, fromTimeline: !milestones,
      } });
      setInitialSync(undefined);
      setReviewReturn(undefined);
      setUpdates(undefined);
    }}
    onHistory={(id, target) => openTimeline(id, false, target)} />;

  if (inbox && inboxOpen) return <MemoryReading.Provider value={inject ?? snapshot?.inject}>
    <MemoryInbox token={token} workspace={workspace} search={inbox} onSearch={setInbox}
    reopen={queueReturn}
    onBack={() => { setInboxOpen(false); setInbox(undefined); }}
    onHistory={(id, target) => openTimeline(id, false, target)} onProposal={(id, target) => setProposals({ id, target })}
    onEntry={(result, id) => {
      setSnapshot(result);
      setExpanded(id);
      setFilter("all");
      setMode("all");
      setQuery(result.entries.find(item => item.id === id)?.title ?? "");
      setInboxOpen(false);
    }} />
  </MemoryReading.Provider>;

  return (
    <section className="sc-section pm-section" aria-label="长期记忆" aria-busy={!!pending}>
      <div className="pm-heading pm-main-heading">
        <div>
          <h3>{scope}</h3>
          <span className="pm-path" title={workspace}>{workspace}</span>
        </div>
        {!draft && !fade && <button type="button" className="sc-button inbox-entry" disabled={!!pending} onClick={() => {
          clearStatus();
          setRemove(undefined);
          setInbox(inbox ?? { filter: "all", query: "" });
          setInboxOpen(true);
        }}><BellIcon />{inbox ? "返回待审中心" : "待审中心"}</button>}
        {!draft && !fade && <button type="button" className="sc-button" title="跨会话核对记忆版本与受影响的交付"
          disabled={!!pending} onClick={() => openUpdates()}><UpdateIcon />更新中心</button>}
        {!draft && !fade && <button type="button" className="sc-button" disabled={!!pending} onClick={() => openTimeline()}>
          <ActivityLogIcon />时间线
        </button>}
        {!draft && !fade && <button type="button" className="sc-button" title="核对并合并同一分支下的所有备选方案"
          disabled={!!pending || !snapshot} onClick={() => {
            clearStatus();
            setRemove(undefined);
            setBranches(true);
          }}><Share2Icon />记忆分支</button>}
        {!draft && !fade && <button type="button" className="sc-button" title="保存多条记忆的版本，查看差异并一起恢复"
          disabled={!!pending || !snapshot} onClick={() => {
            clearStatus();
            setRemove(undefined);
            setMilestones(true);
          }}><LayersIcon />项目快照</button>}
        <button type="button" className="sc-icon-button" aria-label="刷新项目记忆" title="刷新项目记忆"
          disabled={!!pending} onClick={() => refresh()}><ReloadIcon /></button>
      </div>
      <p className="sc-description">
        这些记忆由本项目的会话和智能体共享。
        {snapshot && <>
          {(inject ?? snapshot.inject) ? "任务可读取记忆" : "任务读取已关闭"}
          {" · "}{(generate ?? snapshot.generate) ? "自动保存已开启" : "自动保存已关闭"}
        </>}
      </p>
      <ProjectQueue token={token} workspace={workspace} titles={snapshot?.entries}
        reopen={queueReturn}
        onHistory={(id, target) => openTimeline(id, false, target)}
        blocked={!!pending || !!remove || !!draft || !!fade}>
      {error && <div className="pm-error" role="alert">
        <span>{error}</span>
        <button type="button" className="sc-button" onClick={() => refresh()}>刷新列表</button>
      </div>}
      {notice && <p className="pm-notice" role="status">{notice}</p>}
      {!policy && !error && !pending && (policyFailed || snapshot?.recall_policy_unavailable || snapshot?.recall_policy || fade) &&
        <p className="pm-notice" role="status">记忆使用设置暂不可用，请刷新项目记忆。仍可编辑原文。</p>}
      {revised && !draft && <MemoryDeliveries auto token={token} workspace={workspace} current={revised}
        busy={!!pending} onRefresh={() => refresh()} />}
      {pending === "read" && !snapshot && <p className="sc-description" role="status">正在读取项目记忆…</p>}
      {fade ? <FadeEditor initial={fade} current={policy} busy={!!pending} onReviewEditing={onReviewEditing}
        save={changePolicy} cancel={() => { setFade(undefined); clearStatus(); }} /> : draft ? (
        <form className="pm-editor" onSubmit={save}>
          <label>记忆标题
            <input className="sc-input" autoFocus required disabled={!!pending} value={draft.title}
              placeholder="例如，市场报告的数据口径"
              onChange={event => setDraft({ ...draft, title: event.target.value })} />
          </label>
          <label>内容
            <textarea className="sc-textarea" required disabled={!!pending} rows={6}
              placeholder="写下长期有效的约定、已确认的事实或决定。"
              value={draft.content} onChange={event => setDraft({ ...draft, content: event.target.value })} />
          </label>
          {!changed && editingRule?.mode === "pinned" && <small>保存新版本后将恢复自动匹配，需重新设置常驻。</small>}
          {!changed && editingRule?.mode === "search_only" && <small>保存新版本后仍为仅检索。</small>}
          {changed && <div className="pm-conflict" role="alert">
            {latest ? <>
              <strong>这条记忆已更新，请对照最新内容修改草稿。</strong>
              <p>{latest.title}</p><p>{latest.content}</p>
              <button className="sc-button" type="button" disabled={!!pending}
                onClick={() => setDraft({ ...draft, updated_at: latest.updated_at })}>已核对，继续编辑草稿</button>
            </> : <>
              <p>原记忆已删除，你还可以保留这份草稿。</p>
              <button className="sc-button" type="button" disabled={!!pending}
                onClick={() => setDraft({ title: draft.title, content: draft.content })}>改为新增记忆</button>
            </>}
          </div>}
          {latest && <MemoryImpact token={token} workspace={workspace} current={latest} busy={!!pending}
            dirty={changed || draft.title !== latest.title || draft.content !== latest.content}
            hint="保存只影响后续读取，可先查看哪些任务收到了原版" onRefresh={() => refresh()} />}
          <div className="pm-actions">
            <button type="button" className="sc-button" disabled={!!pending}
              onClick={() => { setDraft(undefined); clearStatus(); }}>取消</button>
            <button type="submit" className="sc-button sc-primary" disabled={!valid}>
              {pending === "save" ? "保存中…" : "保存记忆"}
            </button>
          </div>
        </form>
      ) : snapshot && <>
        <div className="pm-toolbar">
          <label>
            <MagnifyingGlassIcon />
            <input type="search" className="sc-input" aria-label="搜索项目记忆" placeholder="搜索标题或内容，或输入任务预览"
              value={query} onChange={event => { setQuery(event.target.value); setRemove(undefined); clearStatus(); }} />
          </label>
          <MemoryRecallPreview settings token={token} workspace={workspace} query={query} disabled={!!pending} />
          <button type="button" className="sc-button sc-primary" disabled={!!pending}
            onClick={() => { clearStatus(); setRemove(undefined); setDraft({ title: "", content: "" }); }}>
            <PlusIcon />添加记忆
          </button>
        </div>
        {(snapshot.review || policy) && <div className="pm-filter-row">
          {snapshot.review && <div className="pm-filters" role="group" aria-label="按整理结果筛选记忆">
            {(Object.keys(filters) as Filter[]).map(key => <button type="button" key={key}
              aria-pressed={filter === key} disabled={!!pending} onClick={() => {
                setFilter(key); setRemove(undefined); clearStatus();
              }}>{filters[key]} <span>{groups[key].length}</span></button>)}
            {snapshot.review.reviewed_at && <small>上次整理 {formatTime(snapshot.review.reviewed_at)}</small>}
          </div>}
          {policy && <PolicyTools index={policy} filter={mode} busy={!!pending || !!remove}
            onFilter={next => { setMode(next); clearStatus(); }}
            onEdit={() => {
              clearStatus();
              setFade({ revision: policy.revision, fade_days: policy.fade_days });
            }} />}
        </div>}
        <div className="pm-list" aria-label="已保存的项目记忆">
          {!visible.length && <p className="pm-empty">
            {filter !== "all" && !groups[filter].length ? `暂无${filters[filter]}的记忆`
              : snapshot.entries.length ? "没有匹配的记忆" : (generate ?? snapshot.generate)
              ? <>还没有项目记忆。可手动添加，或在聊天中发送 <code>记住：品牌主色 | 天青色</code></>
              : "还没有项目记忆。可以先添加一条约定，留给下次对话和其他智能体使用。"}
          </p>}
          {visible.map(({ entry: row, notices }) => {
            const open = expanded === row.id;
            const rule = policy?.items.get(row.id);
            const count = snapshot.proposal_counts?.[row.id] ?? 0;
            return <article key={row.id} className="pm-item">
              <button className="pm-summary" type="button" aria-expanded={open} disabled={!!pending}
                onClick={() => { setExpanded(open ? "" : row.id); setRemove(undefined); clearStatus(); }}>
                <ChevronRightIcon />
                <span>{row.title}
                  <small>{sourceLabels.get(row.source) ?? row.source} · <time dateTime={row.updated_at}>{formatTime(row.updated_at)}</time>
                    <ModeBadge rule={rule} />
                    {count > 0 && <span className="pm-kind">{count} 个待合并方案</span>}
                    {[...new Set(notices.map(({ issue }) => issue.kind))].map(kind =>
                      <span className="pm-kind" key={kind} data-kind={kind}>{types[kind].title}</span>)}
                  </small>
                </span>
              </button>
              {open && <div className="pm-detail">
                <p>{row.content}</p>
                {rule && <ModeControl rule={rule} busy={!!pending || !!remove} save={changePolicy} formatTime={formatTime} />}
                {notices.map(({ issue, other }) => <MemoryNotice key={issue.id} issue={issue} other={other}
                  busy={!!pending || !!remove} dismiss={refresh} />)}
                {!!notices.length && row.source === "user" && <small className="pm-protected">由你设置，自动整理会保留原文。</small>}
                <MemoryImpact token={token} workspace={workspace} current={row} busy={!!pending} deliveriesVisible={revised?.id === row.id}
                  hint={remove ? "删除前，可查看哪些会话收到过这条记忆" : undefined} onRefresh={() => refresh()} />
                {remove?.id === row.id ? (
                  <div className="pm-actions">
                    <span>删除这条记忆？正文可从时间线恢复。复核建议、处理记录和备注将永久清除。</span>
                    <button className="sc-button" type="button" disabled={!!pending}
                      onClick={() => { setRemove(undefined); clearStatus(); }}>取消</button>
                    <button className="sc-button sc-danger" type="button" disabled={!!pending} onClick={deleteEntry}>
                      {pending === "delete" ? "删除中…" : "确认删除"}
                    </button>
                  </div>
                ) : (
                  <div className="pm-actions">
                    <button className="sc-button" type="button" disabled={!!pending}
                      onClick={() => { clearStatus(); setProposals({ id: row.id }); }}><CopyIcon />备选方案</button>
                    <button className="sc-button" type="button" disabled={!!pending}
                      onClick={() => openTimeline(row.id)}><CounterClockwiseClockIcon />版本历史</button>
                    <button className="sc-button" type="button" disabled={!!pending}
                      onClick={() => openUpdates(row.id)}><UpdateIcon />查阅情况</button>
                    <button className="sc-button pm-history" type="button" disabled={!!pending}
                      onClick={() => openTimeline(row.id, true)}><MixIcon />关系图</button>
                    <button className="sc-button" type="button" disabled={!!pending} onClick={() => {
                      clearStatus();
                      const { id, title, content, updated_at } = row;
                      setDraft({ id, title, content, updated_at });
                    }}><Pencil1Icon />编辑</button>
                    <button className="sc-button sc-danger" type="button" disabled={!!pending}
                      onClick={() => { clearStatus(); setRemove(row); }}><TrashIcon />删除</button>
                  </div>
                )}
              </div>}
            </article>;
          })}
        </div>
      </>}
      </ProjectQueue>
    </section>
  );
}
