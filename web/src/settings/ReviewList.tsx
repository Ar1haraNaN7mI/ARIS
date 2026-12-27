import { useContext, useState } from "react";
import { ArrowLeftIcon, MagnifyingGlassIcon } from "@radix-ui/react-icons";
import type { SyncState } from "./MemorySync";
import { MemoryReview, type ReviewControls } from "./MemoryReview";
import { decisionLogs } from "./ReviewDecisionCard";
import { decisionKey, decisionLabels, isClosedDecision, type DecisionFilter,
  type DecisionLog, type DecisionStatus } from "./reviewDecision";
import { duplicateTags } from "./teamLabels";
import { QueueContext } from "./queuePlan";
import { ReviewPreparation } from "./ReviewPreparation";
import type { SelectedCheck } from "./reviewPlan";

const filters = { open: "待跟进", all: "全部建议", pending: "未处理", ...decisionLabels };
type Filter = DecisionFilter["state"];

export function reviewList(notes: SyncState["notes"]) {
  const counts = Object.fromEntries(Object.keys(filters).map(key => [key, 0])) as Record<Filter, number>;
  const tags = duplicateTags(notes.map(n => ({ team_id: n.id, name: n.title })));
  let invalid = 0;
  const groups = notes.flatMap(note => {
    const result = note.result;
    if (!note.enabled || note.status !== "complete" || !result?.checks?.length || result.version !== note.version) return [];
    const logs = decisionLogs(note, result);
    if (!logs) { invalid++; return []; }
    const title = note.title + (tags.has(note.id) ? " · " + tags.get(note.id) : "");
    const common = [title, note.id, result.model, result.returned_model].join(" ").toLocaleLowerCase();
    const items = result.checks.map(check => {
      const log = logs.get(check.id);
      const status = log?.events.at(-1)?.status;
      counts.all++;
      counts[status ?? "pending"]++;
      if (!isClosedDecision(status)) counts.open++;
      const text = [check.id, check.conversation, check.role, check.agent_id, check.reason,
        check.action, ...check.files, ...(log?.events.map(event => event.note) ?? [])].join(" ").toLocaleLowerCase();
      const accepted: SelectedCheck | undefined = log && status === "accepted" ? {
        title: note.title, check,
        request: { pointer: { id: note.id, version: note.version, updated_at: note.updated_at,
          reviewed_at: result.at, check_id: check.id }, expected_sequence: log.events.length },
      } : undefined;
      return { key: decisionKey(note, result.at, check.id), id: check.id, status, text, accepted };
    });
    return [{ note, result, title, items, common }];
  });
  return { groups, counts, invalid };
}

function matches(status: DecisionStatus | undefined, filter: Filter) {
  return filter === "all" || (filter === "open" && !isClosedDecision(status)) || (status ?? "pending") === filter;
}

type Props = {
  list: ReturnType<typeof reviewList>; controls: ReviewControls; filter: DecisionFilter;
  change: (next?: DecisionFilter) => void;
};

export function ReviewList({ list, controls, filter, change }: Props) {
  const queue = useContext(QueueContext);
  const { groups, counts, invalid } = list;
  const disabled = controls.disabled || !!controls.editing;
  const [notice, setNotice] = useState("");
  const words = filter.query.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean);
  function update(next: DecisionFilter) { setNotice(""); change(next); }
  let total = 0;
  const selected: SelectedCheck[] = [];
  const visible = groups.flatMap(group => {
    // A refresh during conflict resolution may change a card's status.
    // Keep the unsaved editor mounted until the user saves or cancels.
    const show = new Set(group.items.filter(item => filter.focus
      ? item.key === filter.focus && !!item.status
      : item.key === controls.editing ||
        (matches(item.status, filter.state) && words.every(word => group.common.includes(word) || item.text.includes(word))))
      .map(item => item.id));
    total += show.size;
    for (const item of group.items) if (item.accepted && show.has(item.id)) selected.push(item.accepted);
    return show.size ? [{ ...group, show }] : [];
  });
  const saved = (log: DecisionLog) => {
    const last = log.events.at(-1)!;
    setNotice(matches(last.status, filter.state) ? "" :
      log.check.conversation + " · " + log.check.role + " · " + log.check.id + " " + decisionLabels[last.status] + "，已移出当前筛选。");
    controls.onSaved(log);
  };
  return <div className="msync-browser" role="region" aria-label="项目复核建议">
    <div className="msync-line">
      <button type="button" className="mu-link" disabled={disabled} onClick={() => change()}>
        <ArrowLeftIcon aria-hidden="true" />返回复核设置
      </button>
      <span>当前版本 · {visible.length} 条记忆 · {total} 条建议</span>
    </div>
    {filter.focus ? <div className="msync-line">
      {total ? <span>来自版本历史</span> :
        <span role="status">这条处理记录已不属于当前复核，请返回版本历史查看原记录。</span>}
      <button className="mu-link" type="button" disabled={disabled} onClick={() => update({ state: "all", query: "" })}>
        查看全部建议</button>
    </div> : <div className="msync-fields">
      <label><MagnifyingGlassIcon aria-hidden="true" />
        <input type="search" className="sc-input" value={filter.query} disabled={disabled}
          aria-label="搜索复核建议" placeholder="记忆、角色、文件或备注"
          onChange={e => update({ ...filter, query: e.currentTarget.value })} />
      </label>
      <select className="sc-input" aria-label="按处理状态筛选" disabled={disabled} value={filter.state}
        onChange={e => update({ ...filter, state: e.currentTarget.value as Filter })}>
        {Object.entries(filters).map(([state, name]) =>
          <option key={state} value={state}>{name} · {counts[state as Filter]}</option>)}
      </select>
    </div>}
    {notice && !controls.editing && <div role="status">{notice}</div>}
    {!!invalid && <p className="msync-warn">有 {invalid} 条记忆的记录无法核对，请刷新复核状态。</p>}
    {selected.length > 0 && !controls.editing && <ReviewPreparation
      key={JSON.stringify([queue?.epoch, filter, selected.map(item => item.request)])}
      controls={controls} selected={selected} titles={new Map(visible.map(g => [g.note.id, g.title]))} />}
    {!total && !filter.focus && <p>{filter.state === "open" && !words.length ? "当前没有待跟进的建议。" : "没有匹配的建议。"}
      <button className="mu-link" type="button" disabled={disabled} onClick={() => update({ state: "all", query: "" })}>
        查看全部建议</button></p>}
    <div className="msync-list">
      {visible.map(({ note, result, show, title }) => <div key={note.id} className="msync-item">
        <strong>{title}</strong>
        <MemoryReview key={JSON.stringify([note.version, note.updated_at, result.at])} result={result}
          note={note} show={show} controls={{ ...controls, onSaved: saved, onHistory: (id, target) =>
            controls.onHistory(id, { ...target, list: filter }) }} />
      </div>)}
    </div>
  </div>;
}
