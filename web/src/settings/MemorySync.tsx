import { useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ChevronRightIcon, PauseIcon, ReaderIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { invalidateAttention } from "../projectAttention";
import { upperPrice } from "../publicPrice";
import { Toggle } from "./Controls";
import type { HistoryTarget, ReviewedVersion } from "./inboxItems";
import { MemoryReview, type Review, type ReviewControls } from "./MemoryReview";
import type { DecisionFilter, DecisionLog } from "./reviewDecision";
import { reviewList, ReviewList } from "./ReviewList";
import { duplicateTags } from "./teamLabels";
import "./memory-sync.css";

const states = {
  notify: "只提醒", watching: "等待新版", pending: "待复核", paused: "已暂停", reviewing: "复核中",
  complete: "已复核", skipped: "已跳过", blocked: "需处理", failed: "复核失败",
};
type Note = {
  id: string; title: string; version: number; updated_at: string; enabled: boolean; after_version: number | null;
  status: keyof typeof states; reason?: string | null; result?: Review | null;
};
type Profile = { id: string; name: string; model: string; ready: boolean; priced: boolean };
export type SyncState = {
  workspace: string; revision: string; paused: boolean; profile_id: string | null; model: string | null;
  budget_usd: number | null; day: string; spent_usd: number; can_review: boolean; scheduler_enabled: boolean;
  profiles: Profile[]; notes: Note[];
};
export type SyncView = "reviews" | "accepted" | "sync";
type Props = {
  token: string; workspace: string; busy: boolean; selectedNote: string;
  reviewReturn?: ReviewedVersion;
  initialSync?: SyncView;
  onEditing?: (editing: boolean) => void;
  onHistory: (id: string, target?: HistoryTarget) => void; onReceipts: (id: string) => void;
};
type Draft = { revision: string; binding: string; limit: string; ids: Set<string> };
const binding = (id: string | null, model: string | null) => id && model ? JSON.stringify([id, model]) : "";
const savedIds = (value: SyncState) => value.notes.filter(n => n.enabled).map(n => n.id);
const inProgress = (note: Note) => note.status === "pending" || note.status === "reviewing";
function draftFor(value: SyncState): Draft {
  return { revision: value.revision, binding: binding(value.profile_id, value.model),
    limit: String(value.budget_usd ?? ""), ids: new Set(savedIds(value)) };
}

function checkSnapshot(value: SyncState, workspace: string) {
  if (value?.workspace !== workspace) throw new Error("项目已切换，请重新打开更新中心。");
  if (!value.revision || !Array.isArray(value.notes) || !Array.isArray(value.profiles))
    throw new Error("复核配置缺失，请刷新后重试。");
}

function Settings({ value, draft, disabled, selectedNote, onHistory, onReceipts, edit, save, pause, prices, reset, controls }: {
  value: SyncState; draft?: Draft; disabled: boolean; edit: (draft: Draft) => void;
  controls: ReviewControls;
  save: (params: Record<string, unknown>) => void; pause: () => void; prices: () => void; reset: () => void;
} & Pick<Props, "selectedNote" | "onHistory" | "onReceipts">) {
  const current = draft ?? draftFor(value);
  const stale = current.revision !== value.revision;
  const { profiles, notes, paused, spent_usd, budget_usd } = value;
  const enabled = savedIds(value).length;
  const count = current.ids.size;
  const profile = profiles.find(p => binding(p.id, p.model) === current.binding);
  const limit = Number(current.limit);
  const validLimit = Number.isFinite(limit) && limit > 0;
  const withdrawing = count < enabled && current.binding === binding(value.profile_id, value.model)
    && limit === budget_usd && notes.every(n => n.enabled || !current.ids.has(n.id));
  const valid = count ? withdrawing || (value.can_review && profile?.ready && profile.priced && validLimit) : enabled > 0;
  const profileTags = duplicateTags(profiles.map(p => ({ team_id: p.id, name: p.name + " · " + p.model })));
  const noteTags = duplicateTags(notes.map(n => ({ team_id: n.id, name: n.title })));
  const order = selectedNote ? notes.slice().sort((a, b) => Number(b.id === selectedNote) - Number(a.id === selectedNote)) : notes;
  const locked = disabled || stale;
  const submit = () => {
    if (locked || !valid) return;
    save({ revision: current.revision, paused: !!count && withdrawing && paused,
      profile_id: count ? profile?.id ?? value.profile_id : null,
      model: count ? profile?.model ?? value.model : null, budget_usd: count ? limit : null,
      note_ids: notes.filter(n => current.ids.has(n.id)).map(n => n.id) });
  };
  return <>
    <div className="msync-line">
      <strong>{value.day} UTC · 已用及预留 {upperPrice(spent_usd)}{budget_usd != null && " / " + upperPrice(budget_usd)}</strong>
      {!!enabled && !paused && <button type="button" className="sc-button" disabled={disabled} onClick={pause}>
        <PauseIcon aria-hidden="true" />暂停自动复核</button>}
    </div>
    {budget_usd != null && budget_usd > 0 && <progress aria-label="每日复核预算" value={Math.min(spent_usd, budget_usd)} max={budget_usd} />}
    <p>新开启的记忆从下次变更起生效。若有回答或交付受影响，ARIS 会将新旧记忆、相关回答或交付路径发给所选 KEI 模型。复核只生成建议，文件和任务保持原样。</p>
    {paused && <p>已暂停新请求，已发出的请求照常结算。恢复后会检查暂停期间的最新版本。</p>}
    {!value.scheduler_enabled && <div className="msync-warn">本项目后台调度已关闭，自动复核将在调度恢复后运行。</div>}
    <div className="msync-fields">
      <label>KEI 复核模型
        <select className="sc-input" value={current.binding} disabled={locked}
          onChange={e => edit({ ...current, binding: e.currentTarget.value })}>
          <option value="">请选择模型</option>
          {current.binding && !profile && <option value={current.binding} disabled>{value.model} · 原绑定已失效</option>}
          {profiles.map(p => <option key={binding(p.id, p.model)} value={binding(p.id, p.model)} disabled={!p.ready || !p.priced}>
            {p.name} · {p.model}{profileTags.has(p.id) && " · " + profileTags.get(p.id)}
            {!p.ready ? " · 未就绪" : !p.priced ? " · 缺公开价" : ""}
          </option>)}
        </select>
      </label>
      <label>每日复核上限（USD）
        <input className="sc-input" type="number" inputMode="decimal" min="0" step="any" placeholder="大于 0"
          value={current.limit} disabled={locked} aria-invalid={!!current.limit && !validLimit}
          onChange={e => edit({ ...current, limit: e.currentTarget.value })} />
      </label>
    </div>
    <div className="msync-line">
      <span>复核费用按 KEI 公开价单独估算，每天 UTC 00:00 重置。</span>
      <button type="button" className="mu-link" disabled={disabled} onClick={prices}>刷新 KEI 公开价</button>
    </div>
    {!value.can_review && <div className="msync-warn">当前运行权限未开放自动复核。</div>}
    {!profiles.some(p => p.ready) && <div className="msync-warn">请先在模型设置中连接 KEI API。</div>}
    {current.binding && !profile?.ready && <div className="msync-warn">原绑定不可用，请重新选择复核模型。</div>}
    {((profile?.ready && !profile.priced) || (profiles.some(p => p.ready) && !profiles.some(p => p.ready && p.priced))) &&
      <div className="msync-warn">缺少可用价格，请刷新 KEI 公开价或更换模型。</div>}
    <div className="msync-list" key={selectedNote} role="group" aria-label="逐条设置自动复核">
      {!notes.length && <p>项目中暂无可复核的记忆。</p>}
      {order.map(note => {
        const checked = current.ids.has(note.id);
        const name = note.title + (noteTags.has(note.id) ? " · " + noteTags.get(note.id) : "");
        return <div className="msync-item" key={note.id} data-selected={note.id === selectedNote}>
          <div className="msync-line">
            <strong>{name} · v{note.version}</strong>
            <span data-state={note.status}>{note.enabled === checked ? states[note.status] : checked ? "待开启" : "待改为只提醒"}</span>
            <Toggle label={"自动复核 · " + name} checked={checked} disabled={locked}
              onChange={next => {
                const ids = new Set(current.ids);
                if (next) ids.add(note.id); else ids.delete(note.id);
                edit({ ...current, ids });
              }} />
          </div>
          <div className="msync-links">
            {note.after_version != null && note.enabled && <span>自 v{note.after_version} 之后</span>}
            <button type="button" className="mu-link" disabled={disabled || !!draft} aria-label={"版本历史 · " + name}
              title={draft ? "请先保存或放弃更改" : undefined}
              onClick={() => note.result ? onHistory(note.id, {
                review: { id: note.id, updated_at: note.updated_at, version: note.result.version },
              }) : onHistory(note.id)}>版本历史</button>
            <button type="button" className="mu-link" disabled={disabled} aria-label={"查看回执 · " + name}
              onClick={() => onReceipts(note.id)}>查看回执</button>
          </div>
          {note.reason && <div data-state={note.status}>{note.reason}</div>}
          {note.enabled && !checked && <div className="msync-warn">
            保存后将永久清除这条记忆的复核建议、处理记录和备注。暂停自动复核可以保留这些记录。
          </div>}
          {note.result && <MemoryReview key={JSON.stringify([note.version, note.updated_at, note.result.at])}
            result={note.result} note={note} controls={controls} />}
        </div>;
      })}
    </div>
    {stale && <div role="alert" className="msync-warn">项目记忆或复核设置有更新，请放弃本次更改后重新选择。</div>}
    <div className="msync-line">
      <span>{!count ? "全部只提醒" : "已选 " + count + " 条"}
        {count > 0 && !withdrawing && (!profile || !validLimit) && " · 请选择模型并填写正数上限"}</span>
      {draft && <button type="button" className="mu-link" disabled={disabled} onClick={reset}>放弃更改</button>}
      <button type="button" className="sc-button sc-primary" disabled={locked || !valid || (!draft && !paused)} onClick={submit}>
        {!count ? "保存为只提醒" : paused && !withdrawing ? "保存并恢复复核" : enabled ? "保存复核设置" : "保存并启用复核"}
      </button>
    </div>
  </>;
}

export function MemorySync(props: Props) {
  return <Panel key={JSON.stringify([props.token, props.workspace])} {...props} />;
}

function Panel({ token, workspace, busy, selectedNote, onHistory, onReceipts, reviewReturn, initialSync, onEditing }: Props) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [returning, setReturning] = useState(reviewReturn);
  const [filter, setFilter] = useState<DecisionFilter | undefined>(() => reviewReturn ? reviewReturn.list
    : initialSync === "reviews" || initialSync === "accepted"
      ? { state: initialSync === "reviews" ? "open" : "accepted", query: "" } : undefined);
  const openOnLoad = useRef(!!reviewReturn || !!initialSync);
  const [value, setValue] = useState<SyncState>();
  const list = useMemo(() => open && value ? reviewList(value.notes) : undefined, [open, value]);
  const [draft, setDraft] = useState<Draft>();
  const [checking, setChecking] = useState(false);
  const [editing, setEditing] = useState<string>();
  const [pending, setPending] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const request = useRef<AbortController | null>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const unavailable = busy || checking || !!pending || !token || !workspace;
  const disabled = unavailable || !!editing;
  useLayoutEffect(() => () => request.current?.abort(), []);
  useLayoutEffect(() => {
    if (!editing || !onEditing) return;
    onEditing(true);
    return () => onEditing(false);
  }, [editing, onEditing]);

  function applyDecision(log: DecisionLog) {
    setValue(state => state && ({ ...state, notes: state.notes.map(note => {
      const result = note.result;
      if (note.id !== log.id || note.version !== log.version || note.updated_at !== log.updated_at ||
          !result || result.at !== log.reviewed_at) return note;
      const keep = result.decisions?.filter(item => item.check.id !== log.check.id) ?? [];
      return { ...note, result: { ...result, decisions: [...keep, log] } };
    }) }));
  }

  // Follow a reminder or return from history once the update index is ready.
  // Never reopen the panel after the user has closed it.
  useLayoutEffect(() => {
    if (open) openOnLoad.current = false;
    if (!openOnLoad.current || disabled) return;
    const timer = setTimeout(() => { setOpen(true); void run("load"); }, 0);
    return () => clearTimeout(timer);
  }, [open, disabled]);

  const reviewing = useRef(new Map<string, Note>());
  useLayoutEffect(() => {
    if (!value) return;
    const active = value.notes.filter(inProgress);
    // Pausing, withdrawing a watch or editing the note is not a completed batch.
    if (!active.length && reviewing.current.size && value.notes.some(note => {
      const prior = reviewing.current.get(note.id);
      return prior && prior.version === note.version && prior.updated_at === note.updated_at &&
        ["complete", "failed", "skipped", "blocked"].includes(note.status);
    })) invalidateAttention(workspace);
    reviewing.current = new Map(active.map(note => [note.id, note]));
  }, [value, workspace]);

  // Only follow work already in the local queue. Edits, manual actions and
  // navigation retire any pending read before it can replace the selection.
  useLayoutEffect(() => {
    if (!open || disabled || draft || error || !value?.scheduler_enabled ||
      !value.notes.some(inProgress)) return;
    const controller = new AbortController();
    const { signal } = controller;
    const timer = setTimeout(async () => {
      try {
        const next = await rpc<SyncState>(token, "projectMemory/sync", {}, signal);
        if (signal.aborted) return;
        checkSnapshot(next, workspace);
        setValue({ ...next });
      } catch (reason) {
        if (!signal.aborted) {
          setValue(undefined);
          setError(errorText(reason) || "请刷新复核状态。");
        }
      }
    }, 5000);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [open, disabled, draft, error, token, workspace, value]);

  async function run(action: "load" | "prices" | "pause" | "save", params?: Record<string, unknown>) {
    if (disabled || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    // The CLI or another window may already have withdrawn the watch.
    // Only a fresh snapshot may show private notes. Keep the settings draft.
    setValue(undefined);
    setPending(action === "prices" ? "正在刷新 KEI 公开价…" : params ? "正在保存…" : "正在读取复核状态…");
    setError("");
    setNotice("");
    try {
      if (action === "prices") await rpc(token, "kei/routing/prices", {}, signal);
      if (signal.aborted) return;
      const next = await rpc<SyncState>(token, params ? "projectMemory/setSync" : "projectMemory/sync", params ?? {}, signal);
      if (signal.aborted) return;
      checkSnapshot(next, workspace);
      setValue(next);
      if (action === "save") { setDraft(undefined); setNotice("复核设置已保存。"); }
      if (action === "pause") {
        if (draft && draft.revision === value?.revision) setDraft({ ...draft, revision: next.revision });
        setNotice("已暂停后续复核。");
      }
      if (action === "prices") setNotice("KEI 公开价已刷新。");
    } catch (e) {
      if (!signal.aborted) setError(errorText(e) || "复核设置加载失败，请刷新后重试。");
    } finally {
      if (!signal.aborted) { request.current = null; setPending(""); }
    }
  }

  function pause() {
    if (!value || value.paused) return;
    // A pause only applies to the saved configuration, never to an unfinished draft.
    void run("pause", { revision: value.revision, paused: true, profile_id: value.profile_id,
      model: value.model, budget_usd: value.budget_usd, note_ids: savedIds(value) });
  }
  function edit(next?: Draft) {
    const original = value && draftFor(value);
    const unchanged = next && original && next.revision === original.revision && next.binding === original.binding &&
      next.limit === original.limit && next.ids.size === original.ids.size && [...next.ids].every(id => original.ids.has(id));
    setDraft(unchanged ? undefined : next);
    setNotice("");
  }
  const enabled = value && savedIds(value).length;
  const controls = { token, workspace, disabled: unavailable, dirty: !!draft, setChecking,
    onHistory, returning, editing, setEditing, onSaved: applyDecision };
  return <div className="msync">
    <div className="msync-line">
      <button className="msync-toggle" ref={toggle} type="button" aria-expanded={open} aria-controls={id} disabled={!!editing || (!open && disabled)}
        onClick={() => { setReturning(undefined); setOpen(!open); if (!open) void run("load"); }}>
        <ReaderIcon aria-hidden="true" />自动复核项目记忆<ChevronRightIcon aria-hidden="true" />
      </button>
      <span>{draft && "有更改未保存 · "}{editing && "正在编辑处理记录 · "}{value && (value.paused ? "已暂停" : enabled ? enabled + " 条已开启" : "只提醒")}</span>
      {open && <button type="button" className="sc-icon-button" aria-label="刷新复核状态" title="刷新复核状态"
        disabled={disabled} onClick={() => void run("load")}><ReloadIcon /></button>}
    </div>
    <div id={id} hidden={!open} className="msync-body" aria-busy={!!pending}>
      {(pending || notice) && <div role="status">{pending || notice}</div>}
      {error && <div className="pm-error" role="alert">{error}{" "}
        <button type="button" className="mu-link" disabled={disabled} onClick={() => void run("load")}>重试读取</button>
      </div>}
      {open && list && !filter && list.counts.all > 0 && <button className="mu-link msync-browse"
        type="button" disabled={disabled || !!draft}
        onClick={() => setFilter({ state: list.counts.open ? "open" : "all", query: "" })}>
        查看建议清单 · {list.counts.open} 条待跟进
      </button>}
      {open && filter && list && <ReviewList filter={filter} list={list} controls={controls}
        change={next => { setReturning(undefined); setFilter(next); }} />}
      {value && open && !filter && <Settings value={value} draft={draft} selectedNote={returning?.review.id ?? selectedNote} disabled={disabled}
        controls={controls}
        onHistory={onHistory} onReceipts={note => { onReceipts(note); setReturning(undefined); setOpen(false); toggle.current?.focus(); }}
        edit={edit} reset={() => edit()} save={params => void run("save", params)} pause={pause} prices={() => void run("prices")} />}
    </div>
  </div>;
}
