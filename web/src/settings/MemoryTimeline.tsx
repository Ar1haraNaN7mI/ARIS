import { lazy, Suspense, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Difference } from "./MemoryDifference";
import { PartialLineage } from "./PartialLineage";
import { PartialRestore, type PartialSelection } from "./PartialRestore";
import { MemoryRange } from "./MemoryRange";
import { MergeReview } from "./MergeReview";
import { publishedInputs } from "./mergeReviewUsage";
import { timelineModels } from "./timelineModels";
import { labelIndex, labelOptions, relabel, saveVersionLabels, type LabelHistory } from "./labelHistory";
import { VersionLabels } from "./VersionLabels";
import { belongsTo, resolveRestore, restoreOrigin, type RestoreLink } from "./milestoneHistory";
import type { UpdateSearch } from "./updateIndex";
import { actionLabels, allChanges, changes, historyOptions, matchesChange, type HistoryFilters } from "./timelineFilters";
import { relations, type HistoryTarget } from "./inboxItems";
import {
  ArrowLeftIcon, CheckCircledIcon, ChevronRightIcon, ClockIcon, CounterClockwiseClockIcon,
  MagnifyingGlassIcon, MixIcon, Pencil1Icon, PlusIcon, ReloadIcon, ScissorsIcon, TrashIcon,
} from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import {
  branchOrigin, byline, checkMemorySource, contentTrace, filterRevisions, inBranchBatch, partialOrigin, proposalSources,
  resolveBranch, type BranchLink, type Revision,
} from "./memoryOrigins";
import { ConfirmationSource, OriginDetails, ProposalSource, Timestamp, type SourceProps } from "./MergedProposalSources";
import { MemoryImpact } from "./MemoryImpact";
import { MemoryDeliveries } from "./MemoryDeliveries";
import { currentMode, restoredMode, RollbackButton, timelineRules } from "./TimelineRecall";
import { checkPolicyReceipt, type RecallPolicy, type RecallRule } from "./MemoryRecallPolicy";
import { indexDecisions, matchesDecision, TimelineDecisions } from "./TimelineDecisions";
import type { DecisionLog } from "./reviewDecision";
import { MemoryNavigation, resolveMemoryTunnel } from "./MemoryNavigation";
import type { Destination } from "../ProjectSidebar";
import type { Team } from "../teamTypes";
import type { Entry, Snapshot } from "./ProjectMemory";
import "./project-memory.css";
import "./memory-timeline.css";

type History = LabelHistory & {
  workspace: string; versions: Revision[]; unavailable_entries?: number;
  decisions?: DecisionLog[]; decisions_unavailable?: boolean;
  recall_policy?: RecallPolicy; recall_policy_unavailable?: boolean;
};
const MemoryGraph = lazy(() => import("./MemoryGraph"));
type Props = {
  token: string;
  workspace: string;
  onBack: () => void;
  onDecision?: (log: DecisionLog) => void;
  onLabelsChanged?: (row: Revision, labels: string[]) => void;
  onBatchUpdates?: (restore: NonNullable<UpdateSearch["restore"]>) => void;
  onRestoredHead?: (id: string, current?: Entry, policy?: RecallPolicy) => void;
} & ({
  id?: string;
  initialGraph?: boolean;
  fromInbox?: boolean;
  fromUpdates?: boolean;
  delivery?: HistoryTarget;
  restoreLink?: RestoreLink;
  branchLink?: BranchLink;
  reference?: never;
  onUpdate: (snapshot: Snapshot, restored?: Entry) => void;
} | {
  id: string;
  initialGraph?: never;
  fromInbox?: never;
  fromUpdates?: never;
  delivery?: never;
  restoreLink?: never;
  branchLink?: never;
  reference: { version: number; updated_at: string; onUnavailable: (reason: string) => void;
    update?: boolean; fromThread?: boolean; previewTitle?: string; previewBase?: { version: number; updated_at: string }; snapshot?: Entry };
  onUpdate?: never;
});

const actionIcons = {
  created: PlusIcon, edited: Pencil1Icon, confirmed: CheckCircledIcon,
  rollback: CounterClockwiseClockIcon, deleted: TrashIcon, legacy: ClockIcon,
};
const revisionKey = ({ entry, version }: Revision) => entry.id + ":" + version;
const missingSnapshot = "快照原版本已不可用，请返回快照预览并刷新。";

function sameEntry(snapshot: Entry, entry?: Entry) {
  return !!snapshot && !!entry && snapshot.id === entry.id && snapshot.updated_at === entry.updated_at &&
    snapshot.title === entry.title && snapshot.content === entry.content && snapshot.source === entry.source;
}

// Single-note history is returned newest first with one row per version.
// A tombstone at the head is fine for a saved pin, never as the pin itself.
function snapshotMatches(history: History, workspace: string, snapshot: Entry, version: number) {
  if (history?.workspace !== workspace || history.unavailable_entries || !Array.isArray(history.versions)) return false;
  const rows = history.versions;
  const target = rows[rows.length - version];
  return target?.action !== "deleted" && sameEntry(snapshot, target?.entry) &&
    rows.every((row, index) => row?.version === rows.length - index && row.entry?.id === snapshot.id &&
      !!row.actor && Object.hasOwn(actionIcons, row.action) && [row.entry.title, row.entry.content,
        row.entry.source, row.entry.updated_at].every(field => typeof field === "string" && field.length > 0));
}

function RevisionDetail({ row, before, history, onSource, onVersion, busy, sourceError, receipts, reviewed, initialBase }: SourceProps & {
  onVersion?: (row: Revision) => void;
  row: Revision; before?: Revision; history: Revision[];
  sourceError?: string; reviewed?: boolean; initialBase?: number;
}) {
  const { entry } = row;
  const [compare, setCompare] = useState<number | undefined>(initialBase);
  const [compareCurrent, setCompareCurrent] = useState(!!reviewed);
  const earlier = useMemo(() => history.filter(item => item.entry.id === entry.id &&
    item.version < row.version && item.action !== "deleted"), [history, entry.id, row.version]);
  const { source, confirmation } = useMemo(() => contentTrace(row, history), [row, history]);
  const proposals = proposalSources(source);
  const base = row.action === "deleted" ? undefined : earlier.find(item => item.version === compare) ?? earlier[0];
  const head = history.find(item => item.entry.id === entry.id);
  const current = head && head !== row && head.action !== "deleted" && row.action !== "deleted" ? head : undefined;
  const compared = compareCurrent && current;
  const previous = compared ? entry : base?.entry;
  const next = compared ? compared.entry : entry;
  const versions: [number, number] | undefined = compared ? [row.version, compared.version]
    : base && (base !== before || base.version + 1 !== row.version) ? [base.version, row.version] : undefined;
  return <div className="mt-detail">
    {confirmation && <ConfirmationSource confirmation={confirmation} busy={busy} onSource={onSource} />}
    {source !== row && <p className="mt-restored">内容来自 v{source.version} · {byline(source.actor)}</p>}
    <PartialLineage source={source} history={history} onVersion={onVersion} busy={busy} />
    {receipts && proposals.length > 0 && <MergeReview {...receipts} memoryId={source.entry.id}
      stamp={source.entry.updated_at} drafts={publishedInputs(proposals)} text={source.entry}
      published={source.version} disabled={busy} />}
    {proposals.map(proposal => <ProposalSource key={proposal.id} source={source} proposal={proposal}
      receipts={receipts} busy={busy} onSource={onSource} />)}
    {current && <button type="button" className="sc-button mt-compare-current" disabled={busy}
      aria-pressed={!!compared} onClick={() => setCompareCurrent(!compared)}>
      {compared ? "返回 v" + row.version + " 详情" : "与当前版本 v" + current.version + " 对比"}
    </button>}
    {!compared && base && earlier.length > 1 && <label className="mt-compare">
      与 v{row.version} 对比
      <select aria-label="选择对比版本" value={base.version} disabled={busy}
        onChange={event => setCompare(Number(event.currentTarget.value))}>
        {earlier.map(item => <option key={item.version} value={item.version}>
          v{item.version} · {item.entry.title} · {actionLabels[item.action]} · {byline(item.actor)}
        </option>)}
      </select>
    </label>}
    {versions && previous?.title === next.title && previous.content === next.content &&
      <p>v{versions[0]} 和 v{versions[1]} 的标题与正文相同。</p>}
    {versions && versions[1] > versions[0] + 1 &&
      <MemoryRange key={versions.join("-")} history={history} id={entry.id} from={versions[0]} to={versions[1]} />}
    {previous && previous.title !== next.title &&
      <Difference field="标题" before={previous.title} after={next.title} versions={versions} />}
    {previous && previous.content !== next.content
      ? <Difference field="内容" before={previous.content} after={next.content} versions={versions} />
      : <div className="mt-text"><small>{row.action === "deleted" ? "删除前的内容" : "本版内容"}</small>
          <p>{row.action === "deleted" ? before?.entry.content || entry.content : entry.content}</p></div>}
    {previous?.source === "agent" && next.source === "user" &&
      <p>{versions ? "v" + versions[0] + " 由智能体维护，v" + versions[1] + " 由用户维护。" : "这条记忆已由用户确认，后续由用户维护。"}</p>}
    {!proposals.length && <OriginDetails source={source} receipts={receipts} busy={busy} onSource={onSource} />}
    {sourceError && <p className="pm-error" role="alert">{sourceError}</p>}
  </div>;
}

export function MemoryTimeline(props: Props) {
  const { token, workspace, id, reference } = props;
  // Retire the entire disclosure before showing a new project or a read-only reference.
  return <Timeline key={JSON.stringify([token, workspace, id, reference?.version, reference?.updated_at,
    reference?.snapshot !== undefined, reference?.previewTitle, reference?.previewBase?.version, reference?.previewBase?.updated_at, props.delivery, props.restoreLink, props.branchLink])} {...props} />;
}

function Timeline({ token, workspace, id, onBack, onUpdate, onRestoredHead, onDecision, onLabelsChanged, onBatchUpdates, reference, initialGraph, fromInbox, fromUpdates, delivery, restoreLink, branchLink }: Props) {
  const navigation = useContext(MemoryNavigation);
  const [loaded, setHistory] = useState<History>();
  const snapshot = reference?.snapshot;
  const fromSnapshot = snapshot !== undefined;
  // A caller can replace the preview text without changing its version key.
  // Withdraw the previous disclosure immediately, before the next request.
  const history = !fromSnapshot || (loaded && reference && sameEntry(snapshot, loaded.versions.at(-reference.version)?.entry))
    ? loaded : undefined;
  const versions = history?.versions;
  const missing = history?.unavailable_entries ?? 0;
  const [query, setQuery] = useState("");
  // Keep the project-wide search intact when following a renamed entry.
  // Only the view changes. The full feed still guards mutations and diffs.
  const [filters, setFilters] = useState(allChanges);
  const [scope, setScope] = useState<{ id: string; query: string; key: string; filters: HistoryFilters }>();
  const activeId = id ?? scope?.id;
  const [open, setOpen] = useState("");
  const [partialRow, setPartialRow] = useState<Revision>();
  const [purge, setPurge] = useState("");
  const [pending, setPending] = useState<"history" | "rollback" | "restorePartial" | "purge" | "source" | "labels" | "pin">();
  const [labelNotice, setLabelNotice] = useState("");
  const [editingLabels, setEditingLabels] = useState(false);
  const [sourceError, setSourceError] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [restored, setRestored] = useState<{
    entry: Entry; target: number; previousStamp: string; undo: boolean; previousRule?: RecallRule;
    selection?: Pick<PartialSelection, "title" | "parts"> & { baseVersion: number };
  }>();
  const [graph, setGraph] = useState<{ id: string; version?: number; direct?: boolean } | undefined>(
    () => initialGraph && id ? { id, direct: true } : undefined);
  const graphHistory = useMemo(() => graph && versions?.filter(row => row.entry.id === graph.id),
    [versions, graph?.id]);
  const [focusRequest, setFocusRequest] = useState(0);
  const [deliveryTarget, setDeliveryTarget] = useState(delivery);
  const [related, setRelated] = useState<RestoreLink | BranchLink>();
  const relatedChanged = useRef(false);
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

  const policy = !reference && !error && pending !== "history" && !history?.recall_policy_unavailable
    ? history?.recall_policy : undefined;
  const rules = useMemo(() => timelineRules(policy, latest), [policy, latest]);
  const scoped = useMemo(() => scope ? versions?.filter(row => row.entry.id === scope.id) : versions, [versions, scope]);
  const options = useMemo(() => historyOptions(scoped ?? []), [scoped]);
  const models = useMemo(() => timelineModels(reference ? [] : scoped ?? []), [scoped, !!reference]);
  const labels = useMemo(() => labelIndex(reference ? undefined : history), [history, !!reference]);
  const tags = useMemo(() => labelOptions(labels, scoped ?? []), [labels, scoped]);
  const decisions = useMemo(() => indexDecisions(versions ?? [],
    !reference && pending !== "history" && !error && !history?.decisions_unavailable ? history?.decisions : undefined),
    [history, versions, reference, error, pending]);
  // Keyword search includes the entire history. For follow-up, only the
  // last decision on the actual head counts, even after a text-only rollback.
  const accepted = useMemo(() => {
    const byVersion = new Map<Revision, DecisionLog[]>();
    let count = 0;
    for (const [row, logs] of decisions) {
      if ((activeId && row.entry.id !== activeId) || latest.get(row.entry.id) !== row) continue;
      const open = logs.filter(log => log.events.at(-1)?.status === "accepted");
      if (open.length) byVersion.set(row, open);
      count += open.length;
    }
    return { byVersion, count };
  }, [activeId, decisions, latest]);
  const shownDecisions = filters.accepted ? accepted.byVersion : decisions;
  // An impact check always covers the whole restore. A search or writer
  // filter changes the rows on screen, never the scope of the handoff.
  const batchUpdates = useMemo(() => {
    const mark = filters.batch;
    if (!mark || !versions || reference || id) return;
    const notes = versions.filter(row => belongsTo(row, mark)).map(({ entry, version }) => ({
      id: entry.id, updated_at: entry.updated_at, version,
    }));
    if (!notes.length || new Set(notes.map(n => n.id)).size !== notes.length) return;
    return { ...mark, notes };
  }, [filters.batch, versions, reference, id]);
  const visible = useMemo(() => {
    const term = query.trim().toLocaleLowerCase();
    // Search the full chain before filtering so an omitted author or
    // proposal does not break the ancestry of a visible rollback.
    let rows = scoped;
    if (scoped && term) {
      rows = filterRevisions(scoped, term);
      if (shownDecisions.size || labels.byRow.size) {
        const matches = new Set(rows);
        rows = scoped.filter(row => matches.has(row) || shownDecisions.get(row)?.some(log => matchesDecision(log, term)) ||
          labels.byRow.get(row)?.some(label => label.toLocaleLowerCase().includes(term)));
      }
    }
    const batch = filters.batch;
    if (batch) rows = rows?.filter(row => belongsTo(row, batch));
    const branch = filters.branch;
    if (branch) rows = rows?.filter(row => inBranchBatch(row, branch));
    if (filters.accepted) rows = rows?.filter(row => shownDecisions.has(row));
    if (filters.model) rows = rows?.filter(row => models.byRow.get(row)?.has(filters.model));
    if (filters.label) rows = rows?.filter(row => {
      const values = labels.byRow.get(row);
      return filters.label === "*" ? !!values?.length : values?.includes(filters.label.slice(1));
    });
    return filters.writer || filters.action ? rows?.filter(row => matchesChange(row, filters)) : rows;
  }, [scoped, query, filters, shownDecisions, models, labels]);
  useEffect(() => {
    if (partialRow && (open !== revisionKey(partialRow) || !visible?.includes(partialRow))) setPartialRow(undefined);
  }, [partialRow, open, visible]);

  function clearFilters() {
    setFilters(allChanges);
    setQuery("");
    setPurge("");
  }

  function applyLabels(row: Revision, values: string[], notice: string) {
    setHistory(current => current === history && current?.versions.includes(row)
      ? relabel(current, row, values) : current);
    setLabelNotice("「" + row.entry.title + "」v" + row.version + " · " + notice);
    onLabelsChanged?.(row, values);
  }

  async function editLabels(row: Revision, values: string[], expected: string[]) {
    if (request.current || reference || !labels.enabled || labels.unavailable.has(row.entry.id) ||
        history?.workspace !== workspace || !history.versions.includes(row) || error)
      throw new Error("版本记录已变化，请重新打开这条记忆。");
    const controller = request.current = new AbortController();
    setPending("labels");
    setLabelNotice("");
    setPurge("");
    try {
      await saveVersionLabels(token, workspace, row, expected, values, controller.signal);
      controller.signal.throwIfAborted();
      applyLabels(row, values, values.length ? "标签已保存" : "标签已清空");
    } finally {
      if (request.current === controller) {
        request.current = null;
        setPending(undefined);
      }
    }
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
      if (target.origin?.evidence || target.origin?.review || target.origin?.dispatch || target.origin?.proposalReview) {
        const { team } = await rpc<{ team: Team }>(token, "teams/inspect", { id: target.id, workspace }, signal);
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

  async function load(change?: { method: "rollback" | "purge"; row: Revision; undo?: boolean }
    | { method: "restorePartial"; row: Revision; selection: PartialSelection }) {
    if (request.current || (change && reference)) return;
    const controller = new AbortController();
    const { signal } = controller;
    request.current = controller;
    setPending(change?.method ?? "history");
    setSourceError("");
    setError("");
    setNotice("");
    setLabelNotice("");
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
        const selection = change.method === "restorePartial" ? change.selection : undefined;
        if (selection && (partialRow !== row || row.action === "deleted" || head.action === "deleted" ||
            row.version >= head.version)) throw new Error("请刷新版本历史后重新选择要恢复的改动。");
        const result = await rpc<Snapshot & { entry?: Entry }>(token, "projectMemory/" + method, {
          id: row.entry.id, updated_at: head.entry.updated_at,
          ...(method === "purge" ? { confirm: true } : { workspace, version: row.version }),
          ...(selection && { digest: selection.digest, title: selection.title, parts: selection.parts }),
        }, signal);
        if (signal.aborted) return;
        if (result.workspace !== workspace || (method !== "purge" && result.entry?.id !== row.entry.id))
          throw new Error(mismatch);
        if (selection && (!result.entry || result.entry.source !== "user" ||
            result.entry.updated_at === head.entry.updated_at || result.entry.title !== selection.expectedTitle ||
            result.entry.content !== selection.expectedContent))
          throw new Error("无法核对本次局部回滚的结果，请刷新历史后查看最新版本。");
        setPartialRow(undefined);
        onUpdate(result, result.entry);
        setDeliveryTarget(undefined);
        if (method !== "purge" && result.entry) {
          setRestored({ entry: result.entry, target: row.version, previousRule: rules.get(row.entry.id),
            previousStamp: head.entry.updated_at, undo: change.method === "rollback" && !!change.undo,
            selection: selection && { title: selection.title, parts: selection.parts, baseVersion: head.version } });
        }
        if (id && method === "purge") { onBack(); return; }
        setHistory(undefined);
        clearFilters();
        setNotice(selection ? "已从 v" + row.version + " 恢复所选内容，并保存为新版本。" :
          change.method === "rollback" ? (change.undo ? "已撤销回滚，恢复了 v" : "已回滚到 v") +
          row.version + "，并保存为新版本。" : "已永久清除这条记忆的所有版本。");
      }
      if (reference && fromSnapshot && (!workspace || !id || id !== snapshot?.id ||
          !reference.updated_at || reference.updated_at !== snapshot.updated_at ||
          !Number.isSafeInteger(reference.version) || reference.version < 1)) throw new Error(missingSnapshot);
      const params = reference ? { id, references_only: true } : id ? { id } : {};
      const result = await rpc<History>(token, "projectMemory/history", params, signal);
      if (signal.aborted) return;
      if (reference && fromSnapshot) {
        if (!snapshotMatches(result, workspace, snapshot, reference.version)) throw new Error(missingSnapshot);
      } else if (result.workspace !== workspace || (id && result.versions.some(v => v.entry.id !== id))) throw new Error(mismatch);
      // The write snapshot can predate a concurrent edit or deletion. Reuse
      // the verified history read to refresh this note in the parent list.
      if (change && change.method !== "purge") {
        const restoredId = change.row.entry.id;
        const head = result.versions.find(row => row.entry.id === restoredId);
        // An omitted log is not a deletion. Keep the write receipt until
        // the next successful read identifies the head unambiguously.
        if (head || !result.unavailable_entries)
          onRestoredHead?.(restoredId, head && head.action !== "deleted" ? head.entry : undefined,
            result.recall_policy_unavailable ? undefined : result.recall_policy);
      }
      // A reply points at the exact version it saw. Never silently substitute
      // today's text or expose a note deleted since the disclosure opened.
      let selected = reference ? result.versions.find(row => row.version === reference.version
        && row.entry.updated_at === reference.updated_at && row.action !== "deleted") : result.versions[0];
      if (reference && (!selected || (!fromSnapshot && result.versions[0]?.action === "deleted") ||
          (reference.previewTitle !== undefined && selected.entry.title !== reference.previewTitle)))
        throw new Error(reference.previewTitle !== undefined ? "预览时的记忆版本已不可用，请重新预览。"
          : (reference.update ? "变更" : reference.fromThread ? "提问" : "回答") + "时的记忆版本已不可用，请刷新来源。");
      const previous = reference?.previewBase;
      if (reference && previous && (previous.version >= reference.version ||
          !result.versions.some(v => v.version === previous.version && v.entry.updated_at === previous.updated_at &&
            v.action !== "deleted"))) {
        throw new Error(reference.update ? "变更前的版本已不可用，请刷新来源。" : "上次预览的版本已不可用，请重新预览。");
      }
      if (link) {
        const head = result.versions[0];
        // A dispatch pins an exact timestamp, even after another edit or a
        // rollback. Preserve sub-millisecond precision and never guess a match.
        const matches = "dispatch" in link
          ? result.versions.filter(row => row.entry.updated_at === link.dispatch.updated_at)
          : result.versions.filter(row => row.version === ("review" in link ? link.review.version : link.version));
        if (!head || matches.length !== 1 || matches[0].action === "deleted") throw new Error(mismatch);
        selected = matches[0];
        if ("dispatch" in link) {
          if (id !== link.dispatch.id || head.action === "deleted") throw new Error(mismatch);
        } else if ("review" in link) {
          const stamp = link.review;
          if (!id || id !== stamp.id || head.action === "deleted" || !stamp.updated_at ||
            !Number.isSafeInteger(stamp.version) || stamp.version < 1 || matches[0].entry.updated_at !== stamp.updated_at)
            throw new Error(mismatch);
          if (link.comparison) {
            // A comparison is anchored to two revisions. Never substitute a
            // newer edit for the revision actually reviewed by KEI.
            const { from } = link.comparison;
            const previous = result.versions.filter(row => row.version === from);
            if (head !== matches[0] || !Number.isSafeInteger(from) || from < 1 || from >= head.version ||
              previous.length !== 1 || previous[0].action === "deleted") throw new Error(mismatch);
            selected = previous[0];
          }
        } else if (id !== link.note.id || head.version !== link.note.version ||
          head.entry.updated_at !== link.note.updated_at || (head.action === "deleted") !== link.note.deleted) {
          throw new Error(mismatch);
        }
        setQuery("");
        setFocusRequest(previous => previous + 1);
      }
      let restoredFocus: Revision | undefined;
      if (!history && restoreLink && !change && !reference && !id) {
        const match = resolveRestore(result.versions, restoreLink);
        if (!match) throw new Error("无法核对这次快照恢复的完整记录，请刷新时间线或返回查看记忆历史。");
        setFilters({ ...allChanges, batch: match.mark });
        restoredFocus = match.focus;
      }
      if (!history && branchLink && !change && !reference && !id) {
        restoredFocus = resolveBranch(result.versions, branchLink);
        if (!restoredFocus) throw new Error("无法核对这次分支合并的版本，请刷新时间线或返回查看记忆历史。");
        setFilters({ ...allChanges, branch: { name: branchLink.name, batch: branchLink.batch } });
      }
      setHistory(reference ? { workspace, versions: result.versions } : result);
      if (scope && !result.versions.some(row => row.entry.id === scope.id)) {
        setQuery(scope.query);
        setFilters(scope.filters);
        setScope(undefined);
      }
      const target = scope ? result.versions.find(row => row.entry.id === scope.id) : id ? selected : restoredFocus;
      const editing = !change && !reference && editingLabels && open
        ? result.versions.find(row => revisionKey(row) === open) : undefined;
      if (editing && (filters.label || query)) {
        // A concurrent removal can make the draft disappear from its own
        // search results. Keep the editor open until the user resolves it.
        const values = labelIndex(result).byRow.get(editing) ?? [];
        if (filters.label && !(filters.label === "*" ? values.length : values.includes(filters.label.slice(1))))
          setFilters(current => ({ ...current, label: "" }));
        const term = query.trim().toLocaleLowerCase();
        if (term && !values.some(s => s.toLocaleLowerCase().includes(term)) &&
            !filterRevisions(result.versions, term).includes(editing)) setQuery("");
      }
      setOpen(editing ? open : target ? revisionKey(target) : "");
      if (list.current) list.current.scrollTop = 0;
    } catch (failure) {
      if (!signal.aborted) {
        if ((deliveryTarget && !change) || fromSnapshot) { setHistory(undefined); setOpen(""); setGraph(undefined); }
        const reason = errorText(failure);
        (reference?.onUnavailable ?? setError)(fromSnapshot && reason !== missingSnapshot
          ? "暂时无法核对快照原版本，请返回快照预览并刷新。" : reason);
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
  }, [token, workspace, id, reference?.version, reference?.updated_at,
    snapshot?.id, snapshot?.updated_at, snapshot?.title, snapshot?.content, snapshot?.source]);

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
    setLabelNotice("");
    setScope({ id: row.entry.id, query, key: revisionKey(row), filters });
    clearFilters();
    showVersion(row);
  }

  function returnToFeed() {
    if (!scope) return;
    setScope(undefined);
    setLabelNotice("");
    setQuery(scope.query);
    setFilters(scope.filters);
    setOpen(scope.key);
    setPurge("");
    setSourceError("");
    setFocusRequest(previous => previous + 1);
  }

  const origin = activeId && first.get(activeId);
  const citedVersion = reference && versions?.find(row => row.entry.id === activeId &&
    row.version === reference.version && row.entry.updated_at === reference.updated_at);
  const hasCreation = origin && origin.action === "created" && origin.version === 1;
  // The history read can race a second editor. Never let an undo target
  // their edit or turn restoration of a deleted note into a delete action.
  const receipt = !activeId || activeId === restored?.entry.id ? restored : undefined;
  const headAfter = receipt && latest.get(receipt.entry.id);
  const partial = headAfter && partialOrigin(headAfter);
  const restoredSource = receipt?.selection
    ? partial && partial.from_version === receipt.target && partial.base_version === receipt.selection.baseVersion &&
      partial.title === receipt.selection.title &&
      partial.parts.length === receipt.selection.parts.length &&
      partial.parts.every((part, i) => part === receipt.selection?.parts[i])
    : headAfter?.action === "rollback" && headAfter.restored_from === receipt?.target;
  const saved = restoredSource && headAfter && receipt && sameEntry(receipt.entry, headAfter.entry) ? headAfter : undefined;
  const savedRule = saved?.entry.source === "user" && saved.actor.kind === "user" ? rules.get(saved.entry.id) : undefined;
  const prior = saved && previous.get(revisionKey(saved));
  // Version numbers repeat across notes. Keep the receipt link available
  // to reveal a filtered-out restore, but only undo a visible revision.
  const undoTarget = prior && saved && visible?.includes(saved) && !receipt?.undo && prior.action !== "deleted" &&
    prior.version + 1 === saved.version && prior.entry.updated_at === receipt?.previousStamp ? prior : undefined;
  const busy = !!pending;
  const canRepin = !reference && saved && savedRule?.mode === "auto" && !savedRule.blocked &&
    receipt?.previousRule?.mode === "pinned" && policy;
  async function repin() {
    if (!canRepin || !policy || !saved || !onUpdate || request.current) return;
    const { entry } = saved;
    const change = { action: "mode", id: entry.id, updated_at: entry.updated_at, mode: "pinned" } as const;
    const controller = request.current = new AbortController();
    setPending("pin");
    try {
      const result = await rpc<Snapshot>(token, "projectMemory/setRecallPolicy",
        { workspace, revision: policy.revision, ...change }, controller.signal);
      if (controller.signal.aborted) return;
      checkPolicyReceipt(result, workspace, policy.revision, change);
      if (!sameEntry(entry, result.entries.find(e => e.id === entry.id)))
        throw new Error("回滚后的内容已变化，请刷新历史。");
      onUpdate(result);
      setHistory(current => current && { ...current, recall_policy: result.recall_policy });
    } catch (failure) {
      if (!controller.signal.aborted) {
        onRestoredHead?.(entry.id, entry);
        setError(errorText(failure) || "常驻设置暂时无法核对，请刷新历史。");
      }
    } finally {
      if (request.current === controller) {
        request.current = null;
        setPending(undefined);
      }
    }
  }
  function showBatch(row: Revision) {
    const mark = restoreOrigin(row) ?? branchOrigin(row);
    if (!mark || reference || busy) return;
    if (id) {
      relatedChanged.current = false;
      setRelated({ ...mark, fromTimeline: true, stamps: [{ id: row.entry.id, updated_at: row.entry.updated_at }] });
      return;
    }
    setScope(undefined);
    clearFilters();
    setFilters("name" in mark ? { ...allChanges, branch: mark } : { ...allChanges, batch: mark });
    setOpen(revisionKey(row));
    setFocusRequest(previous => previous + 1);
  }

  if (related && id && !reference) return <MemoryTimeline token={token} workspace={workspace}
    {...("name" in related ? { branchLink: related } : { restoreLink: related })}
    onUpdate={(next, entry) => { relatedChanged.current = true; onUpdate(next, entry); }}
    onRestoredHead={onRestoredHead} onDecision={onDecision} onBatchUpdates={onBatchUpdates}
    onLabelsChanged={(row, values) => {
      const local = versions?.find(item => item.entry.id === row.entry.id && item.version === row.version &&
        item.entry.updated_at === row.entry.updated_at);
      if (local && labels.enabled && !labels.unavailable.has(local.entry.id))
        applyLabels(local, values, "已同步最新标签");
    }}
    onBack={() => {
      setRelated(undefined);
      if (relatedChanged.current) void load();
    }} />;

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
        : !head || !selected ? <p role="status">{missing > 0
          ? "暂时无法核对这条记忆的版本，请刷新关系图。" : "这条记忆没有可查的版本。"}</p>
        : <Suspense fallback={<p role="status">正在打开关系图…</p>}>
          <MemoryGraph key={JSON.stringify([token, workspace, head.entry.id, head.entry.updated_at])}
            token={token} workspace={workspace} history={graphHistory} selected={selected} busy={busy}
            onVersion={version => { setGraph({ ...graph, version }); setSourceError(""); }}
            onHistory={() => showVersion(selected)} onRefresh={() => void load()} sourceError={sourceError}
            onSource={navigation ? openSource : undefined} />
        </Suspense>}
    </section>;
  }
  const referenceLabels = fromSnapshot ? { back: "返回快照预览", name: "快照", badge: "快照中的版本" }
    : reference?.previewTitle !== undefined ? { back: "返回记忆预览", name: "预览", badge: "预览时的版本" }
    : reference?.update ? { back: "返回变更记录", name: "变更", badge: "变更记录中的版本" }
    : reference?.fromThread ? { back: "返回稿件协商", name: "随稿", badge: "提问时的随稿版本" }
    : { back: "返回回答", name: "回答", badge: "回答时的版本" };
  const backLabel = reference ? referenceLabels.back : scope ? "返回项目时间线"
    : restoreLink ? restoreLink.batch ? "返回版本历史" : restoreLink.fromTimeline ? "返回项目记忆" : "返回项目快照"
    : branchLink ? branchLink.fromTimeline ? "返回版本历史" : "返回记忆分支"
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
      <span>{hasCreation ? "创建于" : "最早可查"} <Timestamp value={origin.entry.updated_at} /> · {byline(origin.actor)}</span>
      {origin !== latest.get(origin.entry.id) && <div className="mt-jumps">
        <button className="sc-button" type="button" disabled={busy} onClick={() => showVersion(origin)}>
          {hasCreation ? "查看创建记录" : "查看最早记录"}
        </button>
        {citedVersion && <button className="sc-button" type="button" disabled={busy}
          onClick={() => showVersion(citedVersion)}>回到{referenceLabels.name}版本 v{citedVersion.version}</button>}
        <button className="sc-button" type="button" disabled={busy}
          onClick={() => showVersion(latest.get(origin.entry.id))}>查看最新记录</button>
      </div>}
    </div>}
    {!reference && (!id || (versions?.length ?? 0) > 1 || !!decisions.size || models.options.length > 0 || tags.length > 0 ||
      filters.action || filters.writer || filters.model || filters.label || filters.accepted) && <div className="pm-toolbar mt-filters">
      <label>
        <MagnifyingGlassIcon />
        <input className="sc-input" type="search" aria-label="搜索记忆历史"
          placeholder={tags.length ? "搜索标签、内容、分支或会话" : decisions.size ?
            "搜索记忆、分支、会话或复核记录" : "搜索标题、内容、分支或智能体"} value={query} disabled={pending === "labels"}
          onChange={e => { setQuery(e.target.value); setPurge(""); }} />
      </label>
      {([["writer", "修改人", options.writers], ["action", "操作", options.actions],
        ["model", "参与模型", models.options], ["label", "标签", tags]] as const).map(([key, label, items]) =>
        (items.length > (key === "model" ? 0 : 1) || filters[key]) && <select key={key} className="sc-input" aria-label={"按" + label + "筛选历史"}
          value={filters[key]} disabled={busy}
          onChange={event => { setFilters({ ...filters, [key]: event.currentTarget.value }); setPurge(""); }}>
          <option value="">全部{label}</option>
          {filters[key] && !items.some(item => item.value === filters[key]) && <option value={filters[key]}>原筛选项已移除</option>}
          {items.map(item => <option key={item.value} value={item.value}>{item.label}</option>)}
        </select>)}
      {(accepted.count > 0 || filters.accepted) && <button type="button" className="sc-button"
        aria-pressed={filters.accepted} disabled={busy} title="只看当前版本中处理状态仍为已采纳的建议"
        onClick={() => { setFilters({ ...filters, accepted: !filters.accepted }); setPurge(""); }}>
        当前已采纳 · {accepted.count} 条
      </button>}
      {(query || filters.writer || filters.action || filters.model || filters.label || filters.batch || filters.branch || filters.accepted) && <button type="button" className="sc-button"
        onClick={clearFilters} disabled={busy}>清除筛选</button>}
      {filters.branch && <div className="mt-model-caption" role="status">
        分支「{filters.branch.name}」同批合并 · 匹配 {visible?.length ?? 0} 条记忆
        <button type="button" className="sc-button mt-release-batch" disabled={busy}
          onClick={() => setFilters({ ...filters, branch: undefined })}>退出批次</button>
      </div>}
      {filters.batch && <div className="mt-model-caption" role="status">
        同批快照恢复 · 匹配 {visible?.length ?? 0} 条记忆
        {onBatchUpdates && batchUpdates && !missing && <button type="button" className="sc-button mt-release-batch"
          disabled={busy || !!error} onClick={() => onBatchUpdates(batchUpdates)}>
          核对整批影响 · {batchUpdates.notes.length} 条
        </button>}
        <button type="button" className="sc-button mt-release-batch" disabled={busy}
          onClick={() => setFilters({ ...filters, batch: undefined })}>退出批次</button>
      </div>}
      {filters.model && <div className="mt-model-caption" role="status">
        {filters.model} · 匹配 {visible?.length ?? 0} 个版本。按写入和投稿时记录的模型筛选，确认和回滚沿用原稿来源。
      </div>}
    </div>}
    {error && <p className="pm-error" role="alert">{error}
      <button type="button" className="sc-button" disabled={busy} onClick={() => void load()}>刷新历史</button>
    </p>}
    {notice && (!restored || receipt) && <div className="pm-notice mt-receipt">
      <span role="status">{receipt && !activeId && `「${receipt.entry.title}」`}{notice}{receipt && versions && !saved && " 当前记录已变化，请以最新历史为准。"}
        {savedRule && <span className="mt-restored-mode">{restoredMode(savedRule, receipt?.previousRule)}</span>}
      </span>
      {saved && <div className="mt-jumps">
        <button type="button" className="sc-button" disabled={busy}
          onClick={() => showVersion(saved)}>查看新版本 v{saved.version}</button>
        {canRepin && <button type="button" className="sc-button" disabled={busy} onClick={() => void repin()}>
          重新常驻 v{saved.version}
        </button>}
        {undoTarget && <RollbackButton row={undoTarget} undo rule={savedRule} busy={busy || !!error}
          onRestore={() => void load({ method: "rollback", row: undoTarget, undo: true })} />}
      </div>}
    </div>}
    {!error && !activeId && missing > 0 && <p className="mi-warning" role="status">
      有 {missing} 条记忆的版本记录暂时无法读取。{versions?.length
        ? "其余记忆仍可查看和回滚。" : "请检查项目的记忆历史文件后刷新时间线。"}
    </p>}
    {labelNotice && <div role="status" className="pm-notice mt-label-notice">{labelNotice}</div>}
    {!!labels.unavailable.size && (!activeId || labels.unavailable.has(activeId)) &&
      <p className="mi-warning" role="status">部分标签暂时无法读取。版本仍可查看和回滚。</p>}
    {!error && history?.decisions_unavailable && <p className="sc-description" role="status">
      暂时无法读取复核记录，仍可查看记忆版本。
    </p>}
    {saved && !reference && <MemoryDeliveries auto token={token} workspace={workspace} current={saved.entry}
      busy={busy} onRefresh={() => void load()} />}
    {!versions && busy && <p className="sc-description" role="status">正在读取版本历史…</p>}
    {visible?.length === 0 && (!!versions?.length || !missing) &&
      <p className="pm-empty">{versions?.length ? "没有匹配的版本" : "暂无记忆历史"}</p>}
    {!!visible?.length && <ol ref={list} className="mt-list">
      {visible.map(row => {
        const key = revisionKey(row);
        const logs = shownDecisions.get(row);
        const expanded = open === key;
        const mark = !reference && restoreOrigin(row);
        const branch = !reference && branchOrigin(row);
        const versionTags = labels.byRow.get(row);
        const labelError = labels.unavailable.has(row.entry.id);
        const contributions = filters.model ? models.byRow.get(row)?.get(filters.model) : undefined;
        const head = latest.get(row.entry.id)!;
        const current = head === row;
        const rule = rules.get(row.entry.id);
        const deleted = row.action === "deleted";
        const selectable = !reference && !current && !deleted && head.action !== "deleted" && row.version < head.version &&
          (row.entry.title !== head.entry.title || row.entry.content !== head.entry.content);
        const selecting = selectable && expanded && partialRow === row;
        const before = previous.get(key);
        const Icon = partialOrigin(row) ? ScissorsIcon : actionIcons[row.action];
        const referenced = row.version === reference?.version;
        const reviewed = deliveryTarget && "review" in deliveryTarget && row.version === deliveryTarget.review.version;
        const sourceVersion = deliveryTarget && "review" in deliveryTarget && row.version === deliveryTarget.comparison?.from;
        return <li key={key} data-action={row.action} data-current={current} data-reference={referenced || undefined}>
          <span className="mt-node"><Icon aria-hidden="true" /></span>
          <div className="mt-record">
            <button type="button" className="mt-summary" aria-expanded={expanded} disabled={busy}
              onClick={() => { setOpen(expanded ? "" : key); setPurge(""); setSourceError(""); }}>
              <span className="mt-line">
                <strong>v{row.version}</strong>
                <span>{changes(row, before)}</span>
                {branch && <span className="mt-current">分支 · {branch.name}</span>}
                {referenced && <span className="mt-current">{referenceLabels.badge}</span>}
                {reviewed && <span className="mt-current">复核依据</span>}
                {logs && <span className="mt-current">复核记录 {logs.reduce((n, log) => n + log.events.length, 0)} 条</span>}
                {sourceVersion && <span className="mt-current">原稿依据</span>}
                {deliveryTarget && !("review" in deliveryTarget) && ("dispatch" in deliveryTarget
                  ? row.entry.updated_at === deliveryTarget.dispatch.updated_at && <span className="mt-current">派工依据</span>
                  : row.version === deliveryTarget.version && <span className="mt-current">{relations[deliveryTarget.relation]}</span>)}
                {current && <span className="mt-current">{deleted ? "已删除" : "当前版本"}</span>}
                {current && rule && <span className="mt-current">使用方式 · {currentMode(rule)}</span>}
                <ChevronRightIcon aria-hidden="true" />
              </span>
              {(!activeId || reference || row.entry.title !== head.entry.title) && <b>{row.entry.title}</b>}
              {!!versionTags?.length && <span className="mt-labels">
                {versionTags.map(name => <span key={name} data-match={filters.label === "#" + name || undefined}>{name}</span>)}
              </span>}
              {labelError && <span className="mi-warning">标签不可用</span>}
              <span>{byline(row.actor)}</span>
              {!!contributions?.length && <span className="mt-model-origin">
                {contributions[0]}{contributions.length > 1 && " · 共 " + contributions.length + " 处"}
              </span>}
              <Timestamp value={row.entry.updated_at} />
            </button>
            {!reference && !current && !deleted && <RollbackButton row={row} rule={rule} busy={busy || !!error}
              selecting={selecting} onPartial={!selectable ? undefined : () => {
                if (!selecting) showVersion(row);
                setPartialRow(selecting ? undefined : row);
              }}
              onRestore={() => void load({ method: "rollback", row })} />}
            {!reference && current && deleted && purge !== key && <button className="sc-button sc-danger" type="button" disabled={busy || !!error}
              onClick={() => setPurge(key)}>永久清除</button>}
          </div>
          {selecting && !error && <PartialRestore token={token} workspace={workspace} head={head}
            source={row} busy={busy || !!navigation?.busy} onCancel={() => setPartialRow(undefined)}
            onApply={selection => void load({ method: "restorePartial", row, selection })} />}
          {expanded && mark && <div className="mt-batch">
            {!filters.batch && <button type="button" className="sc-button" disabled={busy || !!error}
              onClick={() => showBatch(row)}>查看同批恢复</button>}
            <details><summary>快照与恢复批次</summary>
              <div>快照 ID　{mark.id}</div><div>批次 ID　{mark.batch}</div>
            </details>
          </div>}
          {expanded && branch && <div className="mt-batch">
            {!filters.branch && <button type="button" className="sc-button" disabled={busy || !!error}
              onClick={() => showBatch(row)}>查看同批合并</button>}
            <details><summary>分支与合并批次</summary>
              <div>分支名　{branch.name}</div><div>批次 ID　{branch.batch}</div>
            </details>
          </div>}
          {expanded && !deleted && labels.enabled && !labelError &&
            <VersionLabels key={JSON.stringify([key, row.entry.updated_at])}
              labels={versionTags ?? []} suggestions={labels.suggestions}
              version={row.version} disabled={busy || !!error} onEditing={setEditingLabels}
              onAdopt={latest => applyLabels(row, latest, "已同步最新标签")}
              onSave={(values, expected) => editLabels(row, values, expected)} />}
          {expanded && contributions && contributions.length > 1 && <details className="mt-model-details">
            <summary>{filters.model} 的全部参与记录</summary>
            {contributions.map((line, index) => <div key={index}>{line}</div>)}
          </details>}
          {expanded && !activeId && <button className="sc-button mt-graph" type="button" disabled={busy}
            onClick={() => focusEntry(row)}><ClockIcon aria-hidden="true" />只看这条记忆的版本</button>}
          {expanded && !reference && !deleted && <button className="sc-button mt-graph" type="button" disabled={busy || !!error}
            onClick={() => {
              setGraph({ id: row.entry.id, version: row.version });
              setPurge(""); setSourceError("");
            }}><MixIcon aria-hidden="true" />查看 v{row.version} 关系图</button>}
          {expanded && logs && <TimelineDecisions logs={logs} token={token} workspace={workspace}
            disabled={busy} onOpen={current && !busy ? onDecision : undefined} />}
          {expanded && !selecting && versions && <RevisionDetail row={row} before={before} history={versions}
            onVersion={!reference ? showVersion : undefined} reviewed={reviewed || sourceVersion}
            initialBase={referenced ? reference?.previewBase?.version : undefined}
            receipts={!reference && !error ? { token, workspace } : undefined}
            onSource={(!reference || fromSnapshot) && navigation ? openSource : undefined}
            busy={busy || !!navigation?.busy} sourceError={sourceError} />}
          {!reference && (expanded || purge === key) &&
            <MemoryImpact token={token} workspace={workspace} current={head.entry} version={deleted ? undefined : row.version}
              busy={busy} deliveriesVisible={saved === head} onRefresh={() => void load()}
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
