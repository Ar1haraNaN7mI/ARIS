import { useEffect, useId, useState } from "react";
import { ClockIcon, DrawingPinIcon } from "@radix-ui/react-icons";
import { validRecordTime } from "../recordTime";
import type { Entry, Snapshot } from "./ProjectMemory";

const modeLabels = { auto: "自动", pinned: "常驻", search_only: "仅检索" };
const modeHints = {
  auto: "根据本轮任务和会话背景自动匹配。",
  pinned: "每轮自动带入当前版本，修改后需重新设为常驻。",
  search_only: "仅在主动检索或交付复核时使用，修改正文后保留此设置。",
};
const modeNames = Object.keys(modeLabels) as RecallMode[];
const maxDays = 4294967295;
type RecallMode = keyof typeof modeLabels;
export type RecallRule = Pick<Entry, "id" | "updated_at"> & {
  mode: RecallMode; faded: boolean; blocked: boolean; last_used_at?: string | null;
};
export type RecallPolicy = { revision: string; fade_days: number; items: RecallRule[] };
export type PolicyChange = { action: "mode"; id: string; updated_at: string; mode: RecallMode }
  | { action: "fade"; fade_days: number };
export type RecallFilter = "all" | RecallMode | "faded";
export type FadeDraft = Pick<RecallPolicy, "revision" | "fade_days">;
export type EditingNotice = (editing: boolean, kind?: "fade") => void;
type Index = FadeDraft & { items: Map<string, RecallRule> };
const validDays = (value: number) => Number.isInteger(value) && value >= 0 && value <= maxDays;
const daysLabel = (value: number) => value ? value + " 天淡出" : "永不淡出";

export function validPolicy(policy?: RecallPolicy): policy is RecallPolicy {
  return !!policy && typeof policy.revision === "string" && !!policy.revision &&
    policy.revision.trim() === policy.revision && validDays(policy.fade_days) && Array.isArray(policy.items);
}

export function ruleMatches(item: RecallRule, entry: Entry, fadeDays: number) {
  return !!item && typeof item.id === "string" && !!item.id && item.id.trim() === item.id && item.id === entry.id &&
    validRecordTime(item.updated_at) && entry.updated_at === item.updated_at &&
    typeof entry.title === "string" && typeof entry.content === "string" && typeof entry.source === "string" &&
    modeNames.includes(item.mode) && typeof item.blocked === "boolean" && typeof item.faded === "boolean" &&
    (item.last_used_at == null || validRecordTime(item.last_used_at)) &&
    (!item.faded || (item.mode === "auto" && entry.source === "agent" && fadeDays > 0));
}

// Bind every editable rule to the exact list snapshot, including sub-millisecond timestamps.
export function policyIndex(snapshot: Snapshot | undefined, workspace: string): Index | undefined {
  const policy = snapshot?.recall_policy;
  if (!validPolicy(policy) || snapshot?.workspace !== workspace || snapshot.recall_policy_unavailable ||
      !Array.isArray(snapshot.entries) || snapshot.entries.length !== policy.items.length)
    return;
  const entries = new Map(snapshot.entries.map(entry => [entry.id, entry]));
  const items = new Map<string, RecallRule>();
  for (const item of policy.items) {
    const entry = entries.get(item?.id);
    if (!entry || items.has(item.id) || !ruleMatches(item, entry, policy.fade_days)) return;
    items.set(item.id, item);
  }
  return { revision: policy.revision, fade_days: policy.fade_days, items };
}

// A single-note history can refresh its rule in an otherwise unchanged list.
// Never combine different policy revisions into a new editable snapshot.
export function reconcileRestoredPolicy(snapshot: Snapshot, id: string, policy?: RecallPolicy): Snapshot {
  const previous = snapshot.recall_policy;
  if (!previous) return snapshot;
  if (validPolicy(policy) && policy.items.some(rule => rule?.id === id)) {
    const same = validPolicy(previous) && previous.revision === policy.revision && previous.fade_days === policy.fade_days;
    const recovered = same && policy.items.length === 1
      ? { ...policy, items: [...policy.items, ...previous.items.filter(item => item?.id !== id)] } : policy;
    const next = { ...snapshot, recall_policy: recovered };
    if (policyIndex(next, snapshot.workspace)) return next;
  }
  return { ...snapshot, recall_policy: undefined, recall_policy_unavailable: true };
}

export function checkPolicyReceipt(result: Snapshot, workspace: string, revision: string, change: PolicyChange) {
  if (result?.workspace !== workspace) throw new Error("项目目录已变化，请重新打开项目记忆。");
  const policy = policyIndex(result, workspace);
  if (!policy || policy.revision === revision || typeof result.inject !== "boolean" || typeof result.generate !== "boolean")
    throw new Error("无法核对最新记忆设置，请刷新列表。");
  if (change.action === "fade") {
    if (policy.fade_days !== change.fade_days) throw new Error("淡出天数与保存值不符，请刷新列表。");
    return "已设置自动记忆" + daysLabel(policy.fade_days);
  }
  const rule = policy.items.get(change.id);
  if (!rule || rule.updated_at !== change.updated_at || rule.mode !== change.mode || (rule.blocked && rule.mode === "pinned"))
    throw new Error("记忆版本或使用方式已变化，请刷新列表。");
  return "已设为" + modeLabels[rule.mode];
}

export function matchesPolicy(index: Index | undefined, id: string, filter: RecallFilter) {
  if (!index || filter === "all") return true;
  const item = index.items.get(id);
  return filter === "faded" ? item?.faded : item?.mode === filter;
}

export function PolicyTools({ index, filter, onFilter, onEdit, busy }: {
  index: Index; filter: RecallFilter; onFilter: (filter: RecallFilter) => void; onEdit: () => void; busy: boolean;
}) {
  const counts = { auto: 0, pinned: 0, search_only: 0, faded: 0 };
  for (const rule of index.items.values()) {
    counts[rule.mode]++;
    if (rule.faded) counts.faded++;
  }
  return <div className="pm-policy-tools">
    <select className="sc-select" aria-label="按记忆使用方式筛选" value={filter} disabled={busy}
      onChange={event => onFilter(event.target.value as RecallFilter)}>
      <option value="all">全部使用方式</option>
      {modeNames.map(key => <option value={key} key={key}>{modeLabels[key]} · {counts[key]}</option>)}
      <option value="faded">已淡出 · {counts.faded}</option>
    </select>
    <button type="button" className="sc-button" disabled={busy} onClick={onEdit}
      title="设置本项目自动生成的记忆多久后淡出">
      <ClockIcon aria-hidden="true" />{daysLabel(index.fade_days)}
    </button>
  </div>;
}

export function ModeBadge({ rule }: { rule?: RecallRule }) {
  if (!rule || (rule.mode === "auto" && !rule.faded)) return null;
  return <span className="pm-mode" data-mode={rule.mode}>
    {rule.mode === "pinned" && <DrawingPinIcon aria-hidden="true" />}
    {rule.faded ? "已淡出" : rule.blocked && rule.mode === "pinned" ? "常驻暂停" : modeLabels[rule.mode]}
  </span>;
}

export function ModeControl({ rule, busy, save, formatTime }: {
  rule: RecallRule; busy: boolean; save: (change: PolicyChange) => void; formatTime: (at: string) => string;
}) {
  const hint = useId();
  return <div className="pm-policy-mode">
    <div className="pm-filters" role="group" aria-label="记忆使用方式" aria-describedby={hint}>
      {modeNames.map(mode => <button type="button" key={mode} aria-pressed={rule.mode === mode} title={modeHints[mode]}
        disabled={busy || (mode === "pinned" && rule.blocked)}
        onClick={() => mode !== rule.mode && save({ action: "mode", id: rule.id, updated_at: rule.updated_at, mode })}>
        {modeLabels[mode]}
      </button>)}
      {rule.last_used_at && <small>最近使用 <time dateTime={rule.last_used_at}>{formatTime(rule.last_used_at)}</time></small>}
    </div>
    <p id={hint}>
      {rule.mode === "pinned" && rule.blocked ? "常驻已暂停，解除限制后自动恢复。"
        : rule.faded ? "已淡出，本轮直接匹配时才会自动带入。" : modeHints[rule.mode]}
      {rule.blocked && "过期、冲突或已合并的记忆无法设为常驻。"}
    </p>
  </div>;
}

export function FadeEditor({ initial, current, busy, cancel, save, onReviewEditing }: {
  initial: FadeDraft; current?: Index; busy: boolean; cancel: () => void;
  save: (change: PolicyChange) => void; onReviewEditing?: EditingNotice;
}) {
  const [basis, setBasis] = useState(initial);
  const [text, setText] = useState(String(initial.fade_days));
  const days = Number(text);
  const integer = /^\d+$/.test(text);
  const valid = integer && validDays(days);
  const dirty = text !== String(basis.fade_days);
  const changed = current && (current.revision !== basis.revision || current.fade_days !== basis.fade_days);
  const ready = current && !busy && !changed && valid && days !== basis.fade_days;
  const hint = useId();
  useEffect(() => {
    if (!dirty) return;
    onReviewEditing?.(true, "fade");
    return () => onReviewEditing?.(false);
  }, [dirty, onReviewEditing]);
  return <form className="pm-editor pm-fade" onSubmit={event => {
    event.preventDefault();
    if (ready) save({ action: "fade", fade_days: days });
  }}>
    <label>自动记忆淡出天数
      <input className="sc-input" autoFocus inputMode="numeric" value={text} disabled={busy}
        aria-invalid={!valid} aria-describedby={hint} onChange={event => setText(event.target.value)} />
    </label>
    <div id={hint}>
      <p>默认 90 天，填 0 永不淡出。只影响本项目中由智能体创建且设为「自动」的记忆，手动记忆照常使用。</p>
      <p>从最近一次更新、实际引用或主动检索命中开始计算。淡出后原文保留，仍可检索，只有本轮任务直接匹配时才会自动带入。</p>
    </div>
    {!valid && <strong role="alert">{integer ? "淡出天数过大，请填较小的天数。"
      : "请输入非负整数。填 0 表示永不淡出。"}</strong>}
    {changed && <div className="pm-conflict" role="alert">
      <strong>设置已更新，当前为 {daysLabel(current.fade_days)}。请核对后继续编辑。</strong>
      <button type="button" className="sc-button" disabled={busy}
        onClick={() => setBasis({ revision: current.revision, fade_days: current.fade_days })}>已核对，保留草稿</button>
    </div>}
    <div className="pm-actions">
      <button type="button" className="sc-button" disabled={busy} onClick={cancel}>取消</button>
      <button type="submit" className="sc-button sc-primary" disabled={!ready}>保存淡出设置</button>
    </div>
  </form>;
}
