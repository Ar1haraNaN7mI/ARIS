import { useMemo, useState } from "react";
import {
  ActivityLogIcon, ArrowTopRightIcon, ChatBubbleIcon, CheckCircledIcon, FileTextIcon,
  Link2Icon, MagnifyingGlassIcon, PersonIcon, ReaderIcon, ResetIcon,
} from "@radix-ui/react-icons";
import type { Destination } from "../ProjectSidebar";
import { groupRows, impactFilters, matchesImpact, MemoryActivity, useMemoryImpact, type Filter, type ImpactRow } from "./MemoryImpact";
import { byline, contentTrace, proposalSources, sourceTarget, type MergedProposal, type Revision } from "./memoryOrigins";
import { PartialLineage } from "./PartialLineage";
import { ConfirmationSource, ProposalSource } from "./MergedProposalSources";
import { MemoryPublicationTrail, ReadingBadges } from "./MemoryPublicationMap";
import { publicationTrail, recipientKey, type Report, type Status, type Trail } from "./memoryPublicationTrail";
import "./memory-graph.css";

type Props = {
  workspace: string; token: string; history: Revision[]; selected: Revision; busy: boolean;
  onHistory: () => void; onVersion: (version: number) => void; onRefresh: () => void;
  onSource?: (target: Destination) => void; sourceError: string;
};

type Group = [string, ImpactRow[]];
type Branch = { key: string; groups: Group[] };
const date = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
const batch = 5;

// Role IDs are local to a team. A standalone chat and an Admin session
// without a role ID are still distinct recipients. Never merge on display names.
function branches(groups: Group[]) {
  const index = new Map<string, Branch>();
  for (const group of groups) {
    const row = group[1][0];
    const key = recipientKey(row);
    const branch = index.get(key);
    if (branch) branch.groups.push(group);
    else index.set(key, { key, groups: [group] });
  }
  return [...index.values()];
}

function Source({ source, selected, onSource, sourceError, busy, expanded, choose }: Props & {
  source: Revision; expanded?: MergedProposal; choose: (item?: MergedProposal) => void;
}) {
  const proposals = proposalSources(source);
  if (proposals.length) return <div className="mg-source">
    <div className="mg-label"><PersonIcon />合并来源 · {proposals.length} 个方案
      {source !== selected && <b>v{source.version}</b>}</div>
    <span>合并人 · {byline(source.actor)}</span>
    {proposals.map(proposal => {
      const target = sourceTarget(proposal.author, source, proposal);
      const active = expanded === proposal;
      return <div className="mg-contributor" key={proposal.id} role="group" aria-label={"方案来源 · " + proposal.name}>
        <strong>「{proposal.name}」 · 第 {proposal.version} 稿</strong>
        <span>提交者 · {byline(proposal.author)}</span>
        <span>{proposal.adjusted ? "合并时有调整" : "合并时沿用原稿"}</span>
        <button type="button" className="mg-link" disabled={busy} aria-expanded={active}
          onClick={() => choose(active ? undefined : proposal)}><ActivityLogIcon />{active ? "收起稿次和回执" : "查看稿次和回执"}</button>
        {target && onSource && <button type="button" className="mg-link" disabled={busy}
          onClick={() => onSource(target)}>打开方案提交会话<ArrowTopRightIcon /></button>}
      </div>;
    })}
    {sourceError && <div role="alert" className="pm-error">{sourceError}</div>}
  </div>;
  const actor = source.actor;
  const target = sourceTarget(actor, source);
  const evidence = actor.evidence;
  const savedBy = actor.kind === "user" ? "用户保存" : actor.kind === "agent"
    ? actor.agent_name || actor.agent_id || "智能体引用" : "来源未知";
  const Icon = evidence ? (evidence.kind === "decision" ? CheckCircledIcon : FileTextIcon) : PersonIcon;
  return <div className="mg-source">
    <div className="mg-label"><Icon />{evidence ? evidence.kind === "decision" ? "双方确认的决定" : "协作交付" : "内容来源"}
      {source !== selected && <b>v{source.version}</b>}</div>
    {evidence && <><strong>{evidence.topic}</strong>
      <span>{evidence.from_name} {evidence.kind === "decision" ? "⇄" : "→"} {evidence.to_name}</span></>}
    <span>{evidence ? [savedBy, actor.team_name || actor.team_id, actor.model].filter(Boolean).join(" · ") : byline(actor)}</span>
    {target && onSource && <button type="button" className="mg-link" disabled={busy}
      onClick={() => onSource(target)}>{evidence ? "查看协作原文" : "打开来源会话"}<ArrowTopRightIcon /></button>}
    {sourceError && <div role="alert" className="pm-error">{sourceError}</div>}
  </div>;
}

function Receiver({ branch, active, disabled, onSelect, statuses }: {
  branch: Branch; active: boolean; disabled: boolean; onSelect: () => void; statuses?: Set<Status>;
}) {
  const { groups } = branch;
  const [row] = groups[0][1];
  const cited = groups.filter(([, items]) => items.some(item => item.cited)).length;
  const published = groups.some(([, items]) => items.some(item => item.delivery));
  const live = groups.some(([, [item]]) => item.active);
  const models = [...new Set(groups.flatMap(([, [item]]) => item.model_id ? [item.model_id] : []))];
  const Icon = row.kind === "chat" ? ChatBubbleIcon : PersonIcon;
  return <div className="mg-branch">
    <button type="button" className="mg-receiver" aria-pressed={active} disabled={disabled} onClick={onSelect}
      title={row.session_id}>
      <strong><Icon /><span>{row.agent_name || row.agent_id || (row.kind === "chat" ? "独立聊天" : "团队会话")}</span>
        <small>{groups.length} 条</small></strong>
      <span>{row.name || row.id}{row.archived && " · 已归档"}</span>
      {!!models.length && <span className="mg-model">指派 {models.join(" / ")}</span>}
      <span className="mg-tags">
        {live && <b>执行中</b>}
        {!!cited && <b>明确引用 {cited}</b>}
        {published && <b>最终稿</b>}
        {groups.some(([, items]) => items.some(item => item.searched)) && <span>检索命中</span>}
        {groups.some(([, items]) => items.some(item => item.via_results?.length)) && <b>经项目成果</b>}
        {groups.some(([, items]) => items.some(item => item.provided)) && <span>系统提供</span>}
      </span>
      <ReadingBadges statuses={statuses} />
    </button>
  </div>;
}

function VersionMap({ props, groups, plan, jump, checkedAt }: {
  props: Props; groups: Group[]; plan?: Trail; jump?: (row: ImpactRow) => void; checkedAt: Date;
}) {
  const { history, selected, busy, onHistory, token, workspace } = props;
  const { source, confirmation } = useMemo(() => contentTrace(selected, history), [selected, history]);
  const [proposalId, setProposalId] = useState<string>();
  const expanded = proposalSources(source).find(proposal => proposal.id === proposalId);
  const [key, setKey] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [query, setQuery] = useState("");
  const [shown, setShown] = useState(batch);
  const [limit, setLimit] = useState(batch);
  const [report, setReport] = useState<Report>();
  const byReader = useMemo(() => {
    const map = new Map<string, Set<Status>>();
    if (report && plan) for (const route of plan.routes) {
      const state = report.states.get(route.key);
      if (!state) continue;
      const statuses = map.get(route.recipient) ?? new Set<Status>();
      statuses.add(state);
      map.set(route.recipient, statuses);
    }
    return map;
  }, [plan, report]);
  const term = query.trim().toLocaleLowerCase();
  const indirect = groups.some(([, rows]) => rows.some(row => row.via_results?.length));
  const filtered = useMemo(() => groups.filter(([, rows]) => rows.some(row =>
    matchesImpact(row, filter, term))), [groups, term, filter]);
  const recipients = useMemo(() => branches(filtered), [filtered]);
  const selectedBranch = recipients.find(branch => branch.key === key);
  const visible = selectedBranch?.groups ?? filtered;
  const { entry } = selected;
  function reset() { setKey(""); setLimit(batch); setShown(batch); }
  const stamp = new Date(entry.updated_at);
  return <>
    {plan && plan.routes.length > 0 && <MemoryPublicationTrail plan={plan} token={token} busy={busy}
      scope={{ workspace, id: entry.id, updatedAt: history[0].entry.updated_at, head: history[0].version,
        version: selected.version, stamp: entry.updated_at }}
      jump={jump} refresh={props.onRefresh} report={report} setReport={setReport} />}
    {!!groups.length && <div className="mg-filter">
      <label><MagnifyingGlassIcon /><input className="sc-input" type="search" aria-label="搜索接收者"
        disabled={busy} placeholder={indirect ? "会话、角色、模型或来源文件" : "会话、智能体或模型"} value={query}
        onChange={event => { setQuery(event.target.value); reset(); }} /></label>
      <select aria-label="筛选关系记录" value={filter} disabled={busy}
        onChange={event => { setFilter(event.target.value as Filter); reset(); }}>
        {Object.entries(impactFilters).map(([value, name]) => <option key={value} value={value}>{name}</option>)}
      </select>
    </div>}
    <div className="mg-flow" role="group" aria-label="来源、记忆版本与接收者">
      <div className="mg-origin">
        <Source {...props} source={source} expanded={expanded} choose={item => setProposalId(item?.id)} />
        <div className="mg-version">
          <div className="mg-label"><ReaderIcon />v{selected.version}
            {history[0] === selected && <b>当前版本</b>}</div>
          <strong>{entry.title}</strong>
          <PartialLineage source={source} history={history} busy={busy} onVersion={row => props.onVersion(row.version)} />
          {selected.action === "rollback" && <span>{byline(selected.actor)} · 回滚至 v{selected.restored_from}</span>}
          {confirmation && <ConfirmationSource confirmation={confirmation} busy={busy} onSource={props.onSource} />}
          <time dateTime={entry.updated_at}>{Number.isFinite(stamp.getTime()) ? date.format(stamp) : entry.updated_at}</time>
          <button type="button" className="mg-link" disabled={busy} onClick={onHistory}>
            <ActivityLogIcon />查看本版与历史</button>
        </div>
      </div>
      {recipients.length ? <div className="mg-tree">
        {recipients.slice(0, shown).map(branch => <Receiver branch={branch} key={branch.key}
          active={branch === selectedBranch} disabled={busy} statuses={byReader.get(branch.key)}
          onSelect={() => { setKey(key === branch.key ? "" : branch.key); setLimit(batch); }} />)}
      </div> : <p role="status" className="mg-empty">{groups.length ? "未找到符合筛选的接收者" : "本版暂无接收记录"}</p>}
    </div>
    {expanded && <div className="mt-detail mg-submissions">
      <ProposalSource key={expanded.id} source={source} proposal={expanded}
        busy={busy} receipts={{ token, workspace }} onSource={props.onSource} />
    </div>}
    {recipients.length > shown && <button type="button" className="mg-link mg-more" onClick={() => setShown(shown + batch)}>
      更多接收者（剩余 {recipients.length - shown}）</button>}
    <details className="mg-note"><summary>查看 v{selected.version} 原文</summary><p>{entry.content}</p></details>
    <div className="mg-count">
      <strong role="status">{selectedBranch ? 1 : recipients.length} 个接收会话 · {visible.length} 条记录</strong>
      {(key || query || filter !== "all") && <button type="button" className="mg-link" disabled={busy}
        onClick={() => { reset(); setFilter("all"); setQuery(""); }}><ResetIcon />重置筛选</button>}
    </div>
    {visible.slice(0, limit).map(([id, rows]) =>
      <MemoryActivity key={id} token={token} workspace={workspace} rows={rows} current={history[0].entry} stamp={entry.updated_at}
        deleted={history[0].action === "deleted"} disabled={busy} onOpen={jump ? () => jump(rows[0]) : undefined} />)}
    {visible.length > limit && <button type="button" className="sc-button" onClick={() => setLimit(limit + batch)}>
      查看更多记录（剩余 {visible.length - limit} 条）</button>}
    {visible.some(([, [row]]) => row.archived) && <p>已归档会话可从项目侧栏恢复。</p>}
    <p className="mi-note">点击接收者可筛选记录。明确引用以回答中的标记为准，系统提供和检索命中仅表示已传入该轮。</p>
    {indirect && <p className="mi-note">经项目成果表示本轮读取过与该版本相关的交付。展开可查看原团队、作者和文件。</p>}
    <p className="mi-note">查询于 {date.format(checkedAt)} · 执行状态仅覆盖本机，刷新可更新</p>
  </>;
}

export default function MemoryGraph(props: Props) {
  const { token, workspace, history, selected, busy, onVersion, onRefresh } = props;
  const head = history[0];
  const { data, failure, stale, locked, jump } = useMemoryImpact({ token, workspace, current: head.entry, busy }, true);
  const groups = useMemo(() => groupRows(data?.rows.filter(row => row.version === selected.version) ?? []),
    [data, selected.version]);
  // Preserve the original receipt order for comparison, independent of active-first sorting and UI filters.
  const plan = useMemo(() => data && !data.deleted ? publicationTrail(data.rows, selected.version) : undefined,
    [data, selected.version]);
  if (stale || (data && (data.latest_version !== head.version || data.deleted !== (head.action === "deleted"))))
    return <div className="pm-error" role="alert">记忆版本已变化，请刷新关系图。
      <button type="button" className="sc-button" disabled={locked} onClick={onRefresh}>重新读取</button></div>;
  return <div className="mi mg">
    {failure && <div className="pm-error" role="alert">{failure}
      <button type="button" className="sc-button" disabled={locked} onClick={onRefresh}>重新读取</button></div>}
    {data ? <>
      {head.action === "deleted" && <p className="mi-warning">这条记忆已删除，仅显示删除前的记录。</p>}
      {data.incomplete && <p role="status" className="mi-warning">部分记录未能读取，图中仅显示已查到的关联。</p>}
      <label className="mg-picker"><Link2Icon />记忆版本
        <select aria-label="关系图版本" disabled={locked} value={selected.version}
          onChange={event => onVersion(Number(event.currentTarget.value))}>
          {history.filter(row => row.action !== "deleted").map(row => <option value={row.version} key={row.version}>
            v{row.version} · {row.entry.title}{row === head && " · 当前版本"}
          </option>)}
        </select>
      </label>
      <VersionMap key={selected.version} props={{ ...props, busy: locked }} groups={groups} plan={plan}
        jump={jump} checkedAt={data.checkedAt} />
    </> : !failure && <p role="status">正在查找接收过这条记忆的会话…</p>}
  </div>;
}
