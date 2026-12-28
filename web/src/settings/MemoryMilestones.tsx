import { useEffect, useRef, useState } from "react";
import { ArrowLeftIcon, ChevronRightIcon, ClockIcon, CounterClockwiseClockIcon, MagnifyingGlassIcon, PlusIcon, ReloadIcon, TrashIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { Difference } from "./MemoryDifference";
import { MemoryImpact } from "./MemoryImpact";
import { MemoryTimeline } from "./MemoryTimeline";
import { ReviewerSuggestions, ReviewSuggestion, versionLabel, type Suggestion } from "./MilestoneSuggestions";
import { Timestamp } from "./MergedProposalSources";
import type { Entry, Snapshot } from "./ProjectMemory";
import "./project-memory.css";
import "./memory-timeline.css";
import "./memory-milestones.css";

type Props = {
  token: string; workspace: string; entries: Entry[];
  onBack: () => void; onUpdate: (snapshot: Snapshot) => void; onRefresh: (signal: AbortSignal) => Promise<void>;
  onHistory?: (id: string, restored: Entry[]) => void;
  initialSuggestion?: { id: string; review_id: string };
};
export type Milestone = { id: string; name: string; created_at: string; count: number };
type PickStamp = Pick<Entry, "id" | "updated_at">;
const labels = { changed: "有修改", deleted: "已删除", unchanged: "无变化", conflict: "有冲突", unavailable: "不可用" };
type Item = { status: keyof typeof labels; version: number; current_version?: number; current?: Entry; target?: Entry; reason?: string };
export type Preview = { milestone: Milestone; guard: string; restorable: boolean; items: Item[] };
type Selection = { kind: "snapshot"; value: Milestone } | { kind: "suggestion"; value: Suggestion };
type Overview = { milestones: Milestone[]; suggestions?: Suggestion[]; suggestions_unavailable?: boolean };
type Operation = "list" | "refresh" | "create" | "preview" | "restore" | "remove" | "accept" | "dismiss";
const mismatch = "快照记录与当前项目不一致，请刷新后重试。";
const saving = (item: Item) => item.status === "changed" || item.status === "deleted";
const blocked = (item: Item) => item.status === "conflict" || item.status === "unavailable";
const stamp = ({ id, updated_at }: Entry): PickStamp => ({ id, updated_at });
const present = (s: unknown) => typeof s === "string" && s.trim().length > 0;
const valid = (m: Milestone) => present(m?.id) && present(m.name) && present(m.created_at) && Number.isSafeInteger(m.count) && m.count > 0;
const note = (e: Entry) => present(e?.id) && present(e.title) && typeof e.content === "string" && present(e.updated_at);
const validSuggestion = (row: Suggestion) => valid(row) && present(row.reason) && present(row.kind) && present(row.review_id);

// Only a complete preview of the chosen snapshot can enable a write. The
// service compares the guard to the current heads again under the project lock.
function checked(m: Milestone, preview: Preview) {
  const ref = preview?.milestone;
  if (!valid(ref) || ref.id !== m.id || ref.name !== m.name || ref.created_at !== m.created_at || ref.count !== m.count ||
      !Array.isArray(preview.items) || preview.items.length !== m.count) throw new Error(mismatch);
  const ids = new Set<string>();
  for (const item of preview.items) {
    if (!item || !Object.hasOwn(labels, item.status) || !Number.isSafeInteger(item.version) || item.version < 1 ||
        (item.current_version != null && !Number.isSafeInteger(item.current_version)) ||
        (item.reason != null && typeof item.reason !== "string") || (item.current && !note(item.current)) ||
        (item.target && (!note(item.target) || ids.has(item.target.id)))) throw new Error(mismatch);
    if (!blocked(item) && (!item.target || (item.status === "deleted" ? !!item.current :
      item.current?.id !== item.target.id))) throw new Error(mismatch);
    if (item.target && item.current) {
      if (item.target.id !== item.current.id) throw new Error(mismatch);
      const same = item.target.title === item.current.title && item.target.content === item.current.content;
      if ((item.status === "unchanged" && !same) || (item.status === "changed" && same)) throw new Error(mismatch);
    }
    if (item.target) ids.add(item.target.id);
  }
  return preview;
}

function CreateSnapshot({ entries, busy, submit }: {
  entries: Entry[]; busy: boolean; submit: (name: string, entries: PickStamp[]) => void;
}) {
  const [name, setName] = useState("");
  const [query, setQuery] = useState("");
  const [selection, setSelection] = useState(new Map<string, string>());
  const term = query.trim().toLocaleLowerCase();
  const visible = entries.filter(entry => !term ||
    [entry.title, entry.content].some(value => value.toLocaleLowerCase().includes(term)));
  const picked = (entry: Entry) => selection.get(entry.id) === entry.updated_at;
  const chosen = entries.filter(picked);
  const stale = selection.size - chosen.length;
  const hidden = chosen.length - visible.filter(picked).length;
  const all = visible.length > 0 && visible.every(picked);

  function toggle(rows: Entry[], add: boolean) {
    const next = new Map(selection);
    for (const row of rows) {
      if (add) next.set(row.id, row.updated_at);
      else next.delete(row.id);
    }
    setSelection(next);
  }
  return <div className="ms-create">
    <label className="sc-field">快照名称
      <input autoFocus className="sc-input" value={name} disabled={busy} placeholder="例如，发布前的产品口径"
        onChange={e => setName(e.target.value)} />
    </label>
    <div className="pm-toolbar">
      <label><MagnifyingGlassIcon aria-hidden="true" />
        <input type="search" className="sc-input" aria-label="筛选待保存的记忆" placeholder="搜索标题或正文"
          disabled={busy} value={query} onChange={e => setQuery(e.target.value)} />
      </label>
      <button className="sc-button" type="button" disabled={busy || !visible.length} onClick={() => toggle(visible, !all)}>
        {all ? "取消全选" : "全选"}{term && "匹配项"}
      </button>
    </div>
    <div className="pm-list" role="group" aria-label="选择记忆">
      {!visible.length && <p className="pm-empty">{entries.length ? "没有匹配的记忆" : "当前项目暂无可保存的记忆"}</p>}
      {visible.map(entry => <div className="ms-pick" key={entry.id}>
        <label>
          <input type="checkbox" checked={picked(entry)} disabled={busy} aria-label={entry.title}
            onChange={event => toggle([entry], event.target.checked)} />
          <span>{entry.title} <small><Timestamp value={entry.updated_at} /></small></span>
        </label>
        <details><summary>查看原文</summary><p>{entry.content}</p></details>
      </div>)}
    </div>
    {stale > 0 && <div className="pm-error" role="alert">
      <span>{stale} 条已选记忆已更新或移除，请重新选择。</span>
      <button type="button" className="sc-button" disabled={busy}
        onClick={() => setSelection(new Map(chosen.map(e => [e.id, e.updated_at])))}>移除失效选择</button>
    </div>}
    <div className="pm-actions">
      <span>已选 {chosen.length} 条{hidden > 0 && "，含筛选外 " + hidden + " 条"}</span>
      <button type="button" className="sc-button" disabled={busy || !selection.size} onClick={() => setSelection(new Map())}>清空选择</button>
      <button type="button" className="sc-button sc-primary" disabled={busy || !name.trim() || !chosen.length || !!stale}
        onClick={() => submit(name.trim(), chosen.map(stamp))}>保存快照</button>
    </div>
  </div>;
}

type Inspection = Pick<Props, "token" | "workspace"> & { busy: boolean; recheck: () => void };
type OpenSource = (version: number, entry: Entry, button: HTMLButtonElement) => void;
function CompareItem({ item, inspection, label = "快照", source, busy }: {
  item: Item; inspection?: Inspection; label?: string; source: OpenSource; busy: boolean;
}) {
  const [open, setOpen] = useState(false);
  const { current, target, version, current_version: head } = item;
  const currentName = !current ? "当前已删除" : head ? "当前 v" + head : "当前";
  const targetName = label + " v" + version;
  const names: [string, string] = inspection ? [currentName, targetName] : [targetName, currentName];
  const [from, to] = inspection ? [current, target] : [target, current];
  return <div className="pm-item">
    <button type="button" className="pm-summary" disabled={!target} aria-expanded={open} onClick={() => setOpen(!open)}>
      <ChevronRightIcon aria-hidden="true" />
      <span>{target?.title ?? current?.title ?? "原记忆不可用"}
        <small>{!target ? targetName : names.join(" → ")}</small>
      </span>
      <span className="ms-status" data-blocked={blocked(item)}>{labels[item.status]}</span>
    </button>
    {item.reason && <p className="ms-reason">{item.reason}</p>}
    {open && target && <div className="mt-detail">
      {from && to && from.title !== to.title &&
        <Difference field="标题" labels={names} before={from.title} after={to.title} />}
      {from && to && from.content !== to.content
        ? <Difference field="正文" labels={names} before={from.content} after={to.content} />
        : <><small>{targetName} · <Timestamp value={target.updated_at} /></small><p>{target.content}</p></>}
      <button type="button" className="sc-button ms-source" disabled={busy}
        onClick={event => source(version, target, event.currentTarget)}>
        <ClockIcon aria-hidden="true" />查看 v{version} 的来源和修改记录
      </button>
      {inspection && current && item.status === "changed" &&
        <MemoryImpact token={inspection.token} workspace={inspection.workspace}
          current={current} busy={inspection.busy} onRefresh={inspection.recheck}
          hint="查看哪些会话、智能体和交付使用了当前版本" />}
    </div>}
  </div>;
}

function SuggestedVersions({ preview, row, busy, source }: {
  preview: Preview; row: Suggestion; busy: boolean; source: OpenSource;
}) {
  const [hideUnchanged, setHideUnchanged] = useState(false);
  const counts = { changed: 0, deleted: 0, unchanged: 0, conflict: 0, unavailable: 0 };
  for (const item of preview.items) counts[item.status]++;
  const mixed = counts.unchanged > 0 && counts.unchanged < preview.items.length;
  return <>
    <div className="ms-count">
      <span>{(Object.keys(counts) as Item["status"][]).filter(status => counts[status])
        .map(status => labels[status] + " " + counts[status] + " 条").join(" · ")}</span>
      {mixed && <label><input type="checkbox" disabled={busy} checked={hideUnchanged}
        onChange={event => setHideUnchanged(event.target.checked)} />隐藏无变化项</label>}
    </div>
    <div className="pm-list">
      {preview.items.map((item, i) => (!hideUnchanged || item.status !== "unchanged") &&
        <CompareItem key={item.target?.id ?? i} item={item} label={versionLabel(row)} source={source} busy={busy} />)}
    </div>
  </>;
}

function RestorePreview({ preview, inspection, restore, source }: {
  preview: Preview; inspection: Inspection; restore: () => void; source: OpenSource;
}) {
  const { busy } = inspection;
  const [confirm, setConfirm] = useState(false);
  const [changesOnly, setChangesOnly] = useState(false);
  const { items, guard, restorable } = preview;
  const changed = items.filter(saving).length;
  const missing = items.filter(blocked).length;
  const deleted = items.filter(item => item.status === "deleted").length;
  const available = !missing && changed > 0 && restorable === true && present(guard);
  return <>
    <div className="ms-count">
      <span>修改 {changed - deleted} 条 · 恢复已删除 {deleted} 条 · 无变化 {items.length - changed - missing} 条</span>
      {!!(changed + missing) && changed + missing < items.length && <label>
        <input type="checkbox" checked={changesOnly} onChange={e => setChangesOnly(e.target.checked)} />隐藏无变化项
      </label>}
    </div>
    {!!missing && <p role="alert" className="pm-error">{missing} 条记忆有冲突或不可用，已暂停整组恢复。</p>}
    {!missing && !changed && <p role="status" className="pm-notice">所有记忆都与快照一致，无需恢复。</p>}
    {!missing && !!changed && !available && <p role="alert" className="pm-error">本次预览无法用于恢复，请刷新预览。</p>}
    <div className="pm-list">
      {items.map((item, i) => (!changesOnly || item.status !== "unchanged") &&
        <CompareItem key={item.target?.id ?? i} item={item} inspection={inspection} source={source} busy={busy} />)}
    </div>
    {available && (confirm
      ? <div className="ms-confirm">
        <p>将为「{preview.milestone.name}」中有变动的 {changed} 条记忆各保存一个由你维护的新版本。原有版本保留，其他记忆保持不变。</p>
        <div className="pm-actions">
          <button type="button" className="sc-button" disabled={busy} onClick={() => setConfirm(false)}>取消</button>
          <button type="button" className="sc-button sc-primary" disabled={busy} onClick={restore}>确认恢复 {changed} 条</button>
        </div>
      </div>
      : <div className="pm-actions">
        <button type="button" className="sc-button" disabled={busy} onClick={() => setConfirm(true)}>
          <CounterClockwiseClockIcon />恢复 {changed} 条记忆
        </button>
      </div>)}
  </>;
}

export function MemoryMilestones(props: Props) {
  const { workspace, token, initialSuggestion: target } = props;
  return <MilestonePanel key={JSON.stringify([workspace, token, target?.id, target?.review_id])} {...props} />;
}

function MilestonePanel({ workspace, token, entries, onBack, onUpdate, onRefresh, onHistory, initialSuggestion }: Props) {
  const [list, setList] = useState<Milestone[]>();
  const [suggestions, setSuggestions] = useState<Suggestion[]>([]);
  const [unavailable, setUnavailable] = useState(false);
  const [creating, setCreating] = useState(false);
  const [selection, setSelection] = useState<Selection>();
  const selected = selection?.value;
  const candidate = selection?.kind === "suggestion" ? selection.value : undefined;
  const [preview, setPreview] = useState<Preview>();
  const [origin, setOrigin] = useState<{ entry: Entry; version: number }>();
  const sourceButton = useRef<HTMLButtonElement | null>(null);
  const openSource: OpenSource = (version, entry, button) => {
    if (request.current) return;
    sourceButton.current = button;
    setOrigin({ entry, version });
  };
  useEffect(() => {
    if (origin || !sourceButton.current) return;
    sourceButton.current.focus();
    sourceButton.current = null;
  }, [origin]);
  const [remove, setRemove] = useState<Milestone>();
  const [pending, setPending] = useState<Operation>();
  const [notice, setNotice] = useState("");
  const [receipt, setReceipt] = useState<{ id: string; restored: Entry[] }>();
  const [error, setError] = useState("");
  const [query, setQuery] = useState("");
  const request = useRef<AbortController | null>(null);
  const busy = !!pending;
  const term = query.trim().toLocaleLowerCase();
  const filtered = list?.filter(m => m.name.toLocaleLowerCase().includes(term));
  const suggested = suggestions.filter(m => m.name.toLocaleLowerCase().includes(term));

  function clear() {
    setNotice("");
    setReceipt(undefined);
    setError("");
    setRemove(undefined);
  }

  async function run(op: Operation, task: (signal: AbortSignal) => Promise<void>) {
    if (request.current) return;
    const controller = request.current = new AbortController();
    clear();
    setPending(op);
    try {
      await task(controller.signal);
    } catch (failure) {
      if (!controller.signal.aborted) setError(errorText(failure));
    } finally {
      if (request.current === controller) {
        request.current = null;
        setPending(undefined);
      }
    }
  }

  async function call<T>(method: string, data: object, signal: AbortSignal) {
    const result = await rpc<T & { workspace: string }>(token, "projectMemory/" + method, { workspace, ...data }, signal);
    signal.throwIfAborted();
    if (result?.workspace !== workspace) throw new Error(mismatch);
    return result;
  }

  async function readList(signal: AbortSignal) {
    const { milestones, suggestions: rows = [], suggestions_unavailable } = await call<Overview>("milestones", {}, signal);
    if (!Array.isArray(milestones) || !milestones.every(valid)) throw new Error(mismatch);
    const savedIds = new Set(milestones.map(m => m.id));
    if (savedIds.size !== milestones.length) throw new Error(mismatch);
    setList(milestones);
    // A damaged review store must never hide already saved snapshots.
    const broken = !!suggestions_unavailable || !Array.isArray(rows) || !rows.every(validSuggestion) ||
      rows.some(row => savedIds.has(row.id)) || new Set(rows.map(row => row.id)).size !== rows.length;
    setSuggestions(broken ? [] : rows);
    setUnavailable(broken);
    return { milestones, rows, broken };
  }

  function load(target?: Props["initialSuggestion"]) {
    return run("list", async signal => {
      const { milestones, rows, broken } = await readList(signal);
      if (!target) return;
      const saved = milestones.find(item => item.id === target.id);
      if (saved) {
        setNotice("这条建议已保存为「" + saved.name + "」。");
        return;
      }
      if (broken) return;
      // A workflow review may outlive its suggestion. Never substitute the
      // newest suggestion, a matching title, or a different review's record.
      const row = rows.find(item => item.id === target.id && item.review_id === target.review_id);
      if (!row) {
        setNotice("这条建议可能已保存、已忽略或已过期，请查看已保存的快照。");
        return;
      }
      signal.throwIfAborted();
      setPending("preview");
      await readPreview({ kind: "suggestion", value: row }, signal);
    });
  }
  useEffect(() => {
    // Only the initial navigation follows a review link. Returning to the
    // list or explicitly reloading it must not reopen the detail.
    void load(initialSuggestion);
    return () => { request.current?.abort(); request.current = null; };
  }, []);

  function create(name: string, picks: PickStamp[]) {
    void run("create", async signal => {
      const { milestone } = await call<{ milestone: Milestone }>("createMilestone", { name, entries: picks }, signal);
      if (!valid(milestone) || milestone.name !== name || milestone.count !== picks.length) throw new Error(mismatch);
      setList(previous => [milestone, ...(previous ?? []).filter(m => m.id !== milestone.id)]);
      setQuery("");
      setCreating(false);
      setNotice("已保存「" + milestone.name + "」，共 " + milestone.count + " 条记忆。");
      // The store retires pending suggestions if their exact pin set was
      // saved manually. Only a same-sized set could have been retired.
      if (suggestions.some(row => row.count === milestone.count)) {
        try { await readList(signal); }
        catch {
          signal.throwIfAborted();
          setSuggestions([]);
          setUnavailable(true);
        }
      }
    });
  }

  async function readPreview(next: Selection, signal: AbortSignal) {
    setSelection(next);
    setPreview(undefined);
    const method = next.kind === "suggestion" ? "previewSuggestion" : "previewMilestone";
    const result = await call<{ preview: Preview }>(method, { id: next.value.id }, signal);
    setPreview(checked(next.value, result.preview));
  }

  function inspect(next: Selection) {
    void run("preview", signal => readPreview(next, signal));
  }

  function accept(row: Suggestion, name: string, guard: string) {
    void run("accept", async signal => {
      // Keep the draft name after a rejected save, but never reuse a consumed preview.
      setPreview(undefined);
      const { milestone } = await call<{ milestone: Milestone }>("acceptSuggestion", { id: row.id, guard, name }, signal);
      if (!valid(milestone) || milestone.id !== row.id || milestone.name !== name || milestone.count !== row.count ||
          list?.some(saved => saved.id === milestone.id)) throw new Error(mismatch);
      setSuggestions(previous => previous.filter(item => item.id !== row.id));
      setList(previous => [milestone, ...(previous ?? [])]);
      setQuery("");
      setSelection(undefined);
      setNotice("已将建议中的 " + row.count + " 条记忆保存为「" + name + "」，当前记忆保持不变。");
    });
  }

  function dismiss(row: Suggestion) {
    void run("dismiss", async signal => {
      setPreview(undefined);
      const reply = await call<{ id: string }>("dismissSuggestion", { id: row.id }, signal);
      if (reply.id !== row.id) throw new Error(mismatch);
      setSuggestions(previous => previous.filter(item => item.id !== row.id));
      setSelection(undefined);
      setNotice("已忽略「" + row.name + "」的快照建议。");
    });
  }

  function restore(m: Milestone, plan: Preview) {
    void run("restore", async signal => {
      // Never reuse a guard after a rejected or unacknowledged restore.
      setPreview(undefined);
      const reply = await call<Snapshot & { restored: Entry[] }>("restoreMilestone", { id: m.id, guard: plan.guard }, signal);
      const { restored, ...snapshot } = reply;
      const targets = new Map(plan.items.filter(saving).map(item => [item.target!.id, item]));
      if (!Array.isArray(snapshot.entries) || !snapshot.entries.every(note) ||
          !Array.isArray(restored) || targets.size !== restored.length ||
          restored.some(row => {
            const item = targets.get(row?.id);
            const target = item?.target;
            if (!target || !note(row) || row.source !== "user" || target.content !== row.content || target.title !== row.title ||
                target.updated_at === row.updated_at || item?.current?.updated_at === row.updated_at) return true;
            return !targets.delete(row.id);
          })) throw new Error("无法核对完整恢复结果，请刷新预览。");
      signal.throwIfAborted();
      onUpdate(snapshot);
      setSelection(undefined);
      if (onHistory) setReceipt({ id: m.id, restored });
      setNotice("已恢复「" + m.name + "」中的 " + restored.length + " 条记忆，可在时间线查看新版本。");
    });
  }

  function discard(m: Milestone) {
    void run("remove", async signal => {
      const reply = await call<{ id: string }>("removeMilestone", { id: m.id }, signal);
      if (reply.id !== m.id) throw new Error(mismatch);
      setList(previous => previous?.filter(row => row.id !== m.id));
      setNotice("已删除快照「" + m.name + "」，记忆和版本历史已保留。");
    });
  }

  const heading = candidate ? "快照建议" : selected ? "恢复预览" : creating ? "新建快照" : "项目快照";
  const back = selected || creating ? "返回快照列表" : "返回项目记忆";
  const refresh = selected ? "刷新预览" : creating ? "刷新待选记忆" : "刷新快照列表";
  // Keep the form and expanded comparisons mounted while inspecting an
  // original revision. The preview guard is rechecked by the service on save.
  return <>
    {origin && <MemoryTimeline token={token} workspace={workspace} id={origin.entry.id}
      reference={{ snapshot: origin.entry, version: origin.version, updated_at: origin.entry.updated_at,
        onUnavailable: reason => {
          setOrigin(undefined);
          setPreview(undefined);
          setError(reason);
        } }}
      onBack={() => setOrigin(undefined)} />}
    <section className="sc-section pm-section ms-panel" aria-label="项目快照" aria-busy={busy} hidden={!!origin}>
    <div className="pm-heading">
      <button type="button" className="sc-icon-button" disabled={busy && pending !== "list"}
        aria-label={back} title={back} onClick={() => {
          if (!selected && !creating) return onBack();
          clear();
          setSelection(undefined);
          setPreview(undefined);
          setCreating(false);
        }}><ArrowLeftIcon /></button>
      <div><h3>{heading}</h3><span className="pm-path" title={workspace}>{workspace}</span></div>
      {!creating && !selected && <button className="sc-button" type="button" disabled={busy || !list}
        onClick={() => { clear(); setCreating(true); }}><PlusIcon />新建快照</button>}
      <button type="button" className="sc-icon-button" title={refresh} aria-label={refresh}
        disabled={busy} onClick={() => {
          if (selection) inspect(selection);
          else if (creating) void run("refresh", onRefresh);
          else void load();
        }}><ReloadIcon /></button>
    </div>
    <p className="sc-description">{candidate
      ? "快照只记录建议中的历史版本，当前记忆和已删除状态保持不变。"
      : "快照只记录选中记忆的版本。恢复时保留后来新增的记忆，跳过无变化的条目。"}</p>
    {error && <p className="pm-error" role="alert">{error}</p>}
    {notice && <div className="pm-notice pm-actions">
      <span role="status">{notice}</span>
      {receipt && onHistory && <button type="button" className="sc-button" disabled={busy}
        onClick={() => onHistory(receipt.id, receipt.restored)}>查看本次恢复</button>}
    </div>}
    {busy && <p role="status" className="sc-description">{pending === "restore" ? "正在恢复记忆…" :
      pending === "preview" ? "正在核对版本…" : pending === "remove" ? "正在删除快照…" :
      pending === "dismiss" ? "正在忽略建议…" : pending === "create" || pending === "accept" ? "正在保存快照…" : "正在读取…"}</p>}
    {!creating && !selected && list && (list.length + suggestions.length > 1 || query) && <div className="pm-toolbar">
      <label><MagnifyingGlassIcon aria-hidden="true" />
        <input type="search" className="sc-input" aria-label="搜索快照名称" placeholder="搜索快照名称" value={query}
          disabled={busy} onChange={e => { clear(); setQuery(e.target.value); }} />
      </label>
    </div>}
    {!creating && !selected && unavailable &&
      <p role="status" className="pm-error">Reviewer 建议暂时无法读取，已保存的快照仍可使用。</p>}
    {!creating && !selected && suggested.length > 0 && <>
      <ReviewerSuggestions rows={suggested} busy={busy} dismiss={dismiss}
        open={value => inspect({ kind: "suggestion", value })} />
      <h4>已保存快照</h4>
    </>}
    {creating ? <CreateSnapshot entries={entries} busy={busy} submit={create} />
      : selection ? <>
        {candidate ? <ReviewSuggestion key={candidate.id} row={candidate} saved={list ?? []}
          preview={preview} busy={busy} dismiss={dismiss} accept={(name, guard) => accept(candidate, name, guard)}>
          {preview && <SuggestedVersions key={preview.guard} preview={preview}
            row={candidate} source={openSource} busy={busy} />}
        </ReviewSuggestion> : <div>
          <strong>{selection.value.name}</strong>
          <small className="ms-created"><Timestamp value={selection.value.created_at} /> · {selection.value.count} 条记忆</small>
          {preview && <RestorePreview key={preview.guard} preview={preview} source={openSource}
            inspection={{token, workspace, busy, recheck: () => inspect(selection)}}
            restore={() => restore(selection.value, preview)} />}
        </div>}
        {!preview && !busy && <button type="button" className="sc-button" onClick={() => inspect(selection)}>重新核对版本</button>}
      </>
      : filtered && (!filtered.length ? <p className="pm-empty">{query
        ? "没有匹配的快照" : "暂无快照。重要改动前，可先保存一组记忆的当前版本。"}</p> :
        <div className="pm-list">
          {filtered.map(m => <div className="pm-item" key={m.id}>
            <div className="ms-row">
              <button type="button" className="pm-summary" disabled={busy} onClick={() => inspect({ kind: "snapshot", value: m })}>
                <ChevronRightIcon aria-hidden="true" /><span>{m.name}
                  <small><Timestamp value={m.created_at} /> · {m.count} 条记忆 · 查看差异</small>
                </span>
              </button>
              <button type="button" className="sc-icon-button sc-danger" aria-label={"删除快照 " + m.name} title="删除快照"
                disabled={busy} onClick={() => { clear(); setRemove(m); }}><TrashIcon /></button>
            </div>
            {remove?.id === m.id && <div className="ms-confirm">
              <p>删除快照「{m.name}」？项目记忆与每条记忆的历史版本都会保留。</p>
              <div className="pm-actions">
                <button className="sc-button" type="button" onClick={() => setRemove(undefined)}>取消</button>
                <button className="sc-button sc-danger" type="button" onClick={() => discard(m)}>确认删除快照</button>
              </div>
            </div>}
          </div>)}
        </div>)}
    </section>
  </>;
}
