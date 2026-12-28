import { useContext, useEffect, useMemo, useRef, useState } from "react";
import { ArrowLeftIcon, ArrowTopRightIcon, MagnifyingGlassIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { RefreshEstimate } from "../RefreshEstimate";
import { MemoryResultSources } from "../MemoryResultSources";
import { InboxBatch, useBatchChoice } from "./InboxBatch";
import { InboxAuthorReview, ReviewFilters } from "./InboxAuthorReviews";
import { readInbox, useInboxReviewUpdates } from "./inboxReviewUpdates";
import { ProjectQueue } from "./RefreshQueue";
import type { QueueReturn } from "./queuePlan";
import { byline } from "./memoryOrigins";
import { inspectMemoryDelivery, MemoryNavigation } from "./MemoryNavigation";
import type { ProposalTarget } from "./MemoryProposals";
import type { Issue, Snapshot } from "./ProjectMemory";
import {
  changes, deliveryVersion, filters, inboxItems, issueNames, relations, selectInbox, statuses,
  type Delivery, type HistoryTarget, type Inbox, type InboxSearch, type Note,
} from "./inboxItems";
import "./memory-inbox.css";

type Props = {
  token: string; workspace: string; search: InboxSearch;
  reopen?: QueueReturn;
  onSearch: (search: InboxSearch) => void; onBack: () => void;
  onHistory: (id: string, target?: HistoryTarget) => void; onEntry: (snapshot: Snapshot, id: string) => void;
  onProposal: (id: string, proposal: ProposalTarget) => void;
};
type Links = {
  notes: Map<string, Note>; busy: boolean; history: Props["onHistory"];
  handle: (note: Note, issue?: Issue) => void;
};
const date = new Intl.DateTimeFormat("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
function timestamp(value: string) {
  const at = new Date(value);
  return Number.isFinite(at.getTime()) ? date.format(at) : value;
}

function NoteLinks({ id, links, issue }: { id: string; links: Links; issue?: Issue }) {
  const note = links.notes.get(id);
  if (!note) return <span className="mi-warning">记忆资料缺失</span>;
  return <div className="inbox-note">
    <span>{note.title} · v{note.version}{note.deleted ? " · 已删除" : ""}</span>
    {!note.deleted && <button type="button" disabled={links.busy} onClick={() => links.handle(note, issue)}
      aria-label={"处理记忆 · " + note.title}>处理记忆</button>}
    <button type="button" disabled={links.busy} onClick={() => links.history(id)}
      aria-label={"版本历史 · " + note.title}>版本历史</button>
  </div>;
}

function TeamReview({ team, kind, links, token, workspace, inspect }: {
  team: Delivery; kind: "update" | "review" | "archived"; links: Links; token: string; workspace: string;
  inspect?: (team: Delivery) => void;
}) {
  const memories = team.lanes.flatMap(lane => lane.memories);
  const name = team.name || team.team_id;
  const choice = useBatchChoice(team);
  return <>
    <div className="mi-line">
      {choice?.checkbox}<span className="inbox-tag">{filters[kind]}</span><strong title={team.team_id}>{name}</strong>
      {kind === "update" && <span>全队 {team.plan.length} 个角色待更新</span>}
      {!team.archived && team.revision && inspect && <button type="button" className="sc-button"
        disabled={links.busy} onClick={() => inspect(team)} aria-label={"查看交付依赖 · " + name}>
        查看交付依赖<ArrowTopRightIcon aria-hidden="true" />
      </button>}
    </div>
    {!team.archived && team.blocked && <div className="mi-warning">{team.blocked}</div>}
    {team.lanes.map(lane => <div className="mi-role" key={JSON.stringify([lane.agent_id, lane.session_id])}>
      <div className="mi-line"><span>{lane.name || lane.agent_id}</span><b>{statuses[lane.status] ?? "待核对"}</b></div>
      {lane.files.map(file => <code key={file}>{file}</code>)}
      {lane.memories.map((memory, index) => {
        const relation = relations[memory.relation];
        const change = changes[memory.change];
        const note = links.notes.get(memory.id);
        const target = deliveryVersion(note, memory);
        return <div key={index} className="inbox-note">
          <span>{note?.title ?? "记忆资料缺失"}
            {!target && memory.version != null && " v" + memory.version} · {relation}
            {change && relation !== change && " · " + change}
          </span>
          {target && <button type="button" disabled={links.busy} onClick={() => links.history(memory.id, target)}
            aria-label={"查看 v" + target.version + " · " + target.note.title + " · " + relation}>查看 v{target.version}</button>}
          {note && !note.deleted && <MemoryResultSources sources={memory.via_results} />}
        </div>;
      })}
    </div>)}
    {memories.some(memory => memory.relation === "provided") &&
      <div className="mi-note">仅系统提供表示当时随任务发送，是否采用请核对原文。</div>}
    {[...new Set(memories.map(memory => memory.id))].filter(id => links.notes.has(id))
      .map(id => <NoteLinks key={id} id={id} links={links} />)}
    {kind === "update" && !links.busy && !choice?.selected && <>
      <div className="mi-note">估算覆盖全队待更新角色，含其他改动。</div>
      <RefreshEstimate token={token} workspace={workspace} target={{ id: team.team_id, revision: team.revision }}
        teams={[{ team_id: team.team_id, lanes: team.plan }]} />
    </>}
  </>;
}

export function MemoryInbox(props: Props) {
  return <InboxPanel key={JSON.stringify([props.token, props.workspace])} {...props} />;
}

function InboxPanel({ token, workspace, search, onSearch, onBack, onHistory, onEntry, onProposal, reopen }: Props) {
  const [report, setReport] = useState<Inbox>();
  const [pending, setPending] = useState("");
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const navigation = useContext(MemoryNavigation);
  const busy = !!pending || !!navigation?.busy;
  const data = useMemo(() => report && inboxItems(report), [report]);
  const tracked = useMemo(() => data?.items.flatMap(item =>
    item.kind === "proposals" ? item.reviews.map(r => r.row) : []) ?? [], [data]);
  const update = useInboxReviewUpdates(token, workspace, !!navigation?.standaloneChat, report, tracked, busy, setReport);
  const term = search.query.trim().toLocaleLowerCase();
  const { matches, reviews, visible, hasReviews } = useMemo(() => selectInbox(data?.items ?? [], search), [data, search]);

  async function run(label: string, read: (signal: AbortSignal) => Promise<void>) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setPending(label);
    setError("");
    try { await read(controller.signal); }
    catch (fault) { if (!controller.signal.aborted) setError(errorText(fault) || "读取失败，请刷新待审中心。"); }
    finally {
      if (request.current === controller) { request.current = null; setPending(""); }
    }
  }

  function load() {
    if (request.current) return;
    setReport(undefined);
    void run("正在核对本项目的方案、提醒和交付…", async signal => {
      const value = await readInbox(token, workspace, signal);
      if (!signal.aborted) setReport(value);
    });
  }
  useEffect(() => {
    load();
    return () => { request.current?.abort(); request.current = null; };
  }, []);

  function handle(note: Note, issue?: Issue) {
    void run("正在核对正式记忆…", async signal => {
      const result = await rpc<Snapshot>(token, "projectMemory/list", {}, signal);
      if (signal.aborted) return;
      const check = (id: string) => result.entries.some(entry => entry.id === id &&
        entry.updated_at === data?.notes.get(id)?.updated_at);
      if (result.workspace !== workspace || !check(note.id) || (issue && (
        !check(issue.entry_id) || (issue.related_id && !check(issue.related_id)) ||
        !result.review?.issues.some(item => item.id === issue.id && item.entry_id === issue.entry_id &&
          item.kind === issue.kind && item.related_id === issue.related_id))))
        throw new Error("记忆或整理提醒已变化，请刷新待审中心。");
      onEntry(result, note.id);
    });
  }
  const links = { notes: data?.notes ?? new Map<string, Note>(), busy, history: onHistory, handle };
  const incomplete = report?.incomplete || !!data?.warnings.length;
  return <section className="sc-section pm-section inbox-panel" aria-label="项目待审中心" aria-busy={busy}>
    <div className="pm-heading">
      <button className="sc-icon-button" type="button" aria-label="返回项目记忆" title="返回项目记忆" onClick={onBack}><ArrowLeftIcon /></button>
      <div><h3>项目待审中心</h3>
        {report && data && <span>共 {data.items.length} 项 · 涉及 {data.teamCount} 个团队 · {timestamp(report.generated_at)} 核对</span>}
      </div>
      <button type="button" className="sc-icon-button" aria-label="刷新待审中心" title="刷新待审中心"
        disabled={busy} onClick={load}><ReloadIcon /></button>
    </div>
    <div className="pm-toolbar">
      <label><MagnifyingGlassIcon />
        <input className="sc-input" type="search" aria-label="搜索待审事项" value={search.query}
          placeholder="搜索记忆、方案、作者、团队或文件" onChange={event => onSearch({ ...search, query: event.target.value })} />
      </label>
    </div>
    <ProjectQueue token={token} workspace={workspace} blocked={busy} titles={report?.notes}
      tags={data?.tags} onHistory={onHistory} onFinished={load} reopen={reopen}>
    {pending && <p role="status">{pending}</p>}
    {error && <div className="pm-error" role="alert">{error}</div>}
    {data && <>
      <div className="pm-filters" role="group" aria-label="筛选待审事项">
        {(Object.keys(filters) as (keyof typeof filters)[]).map(key =>
          (key !== "followups" || hasReviews || search.filter === key) && <button key={key} type="button"
          aria-pressed={key === search.filter} onClick={() => onSearch({ query: search.query, filter: key })}>
          {filters[key]} <span>{key === "all" ? matches.length : key === "followups" ? reviews.length :
            matches.filter(item => item.kind === key).length}</span>
        </button>)}
      </div>
      {search.filter === "followups" && <ReviewFilters rows={reviews} selected={search.review}
        onSelect={review => onSearch({ ...search, review })} />}
      {!busy && !error && update && <div className="ir-update" role="status">{update}
        {search.filter === "followups" && search.review && <button type="button"
          onClick={() => onSearch({ ...search, review: undefined })}>查看全部意见</button>}
      </div>}
      {incomplete && <div className="mi-warning" role="status">
        部分记录不完整，数量仅含已读取的事项。
        {data.warnings.map(line => <div key={line}>{line}</div>)}
      </div>}
      {!visible.length && <p className="pm-empty">{term || search.filter !== "all" ? "没有匹配的待审事项"
        : incomplete ? "已读取的记录中暂无待审事项。" : "本项目暂无待审事项。"}</p>}
      <InboxBatch token={token} workspace={workspace} search={search}
        teams={visible.flatMap(item => item.kind === "update" ? [item.team] : [])}>
      {visible.map(item => {
        if (item.kind === "proposals") {
          const proposal = item.proposal;
          const note = data.notes.get(proposal.entry_id);
          return <article key={item.key} className="inbox-item">
            <div className="mi-line"><span className="inbox-tag">备选方案</span><strong>{proposal.name}</strong>
              {!!proposal.conflicts.length && <span className="mi-warning">
                {proposal.conflicts.map(field => field === "title" ? "标题" : "内容").join("、")}冲突
              </span>}
              {note && !note.deleted && <button className="sc-button" type="button" disabled={busy}
                aria-label={"对照方案 · " + proposal.name} onClick={() => onProposal(note.id, {
                  id: proposal.id, version: proposal.version, updated_at: proposal.updated_at, base_version: proposal.base_version,
                  current_updated_at: note.updated_at, current_version: note.version,
                })}>对照方案</button>}
            </div>
            <div>第 {proposal.version} 稿 · 基于 v{proposal.base_version} · {timestamp(proposal.updated_at)}</div>
            <div>起草人 · {byline(proposal.creator)}</div>
            {proposal.version > 1 && <div>最后提交者 · {byline(proposal.author)}</div>}
            {note && item.reviews.map(link => <InboxAuthorReview
              key={JSON.stringify([link.key, link.row, proposal.version, proposal.updated_at, note.updated_at])}
              link={link} token={token} workspace={workspace} proposal={proposal} note={note}
              disabled={busy} refresh={load} />)}
            <NoteLinks id={proposal.entry_id} links={links} />
          </article>;
        }
        if (item.kind === "issues") {
          const issue = item.issue;
          return <article key={item.key} className="inbox-item">
            <div className="mi-line"><span className="inbox-tag">整理提醒</span><strong>{issueNames[issue.kind]}</strong></div>
            <p>{issue.reason}</p>
            <NoteLinks id={issue.entry_id} links={links} issue={issue} />
            {issue.related_id && issue.related_id !== issue.entry_id && <NoteLinks id={issue.related_id} links={links} issue={issue} />}
          </article>;
        }
        return <article key={item.key} className="inbox-item">
          <TeamReview team={item.team} kind={item.kind} links={links} token={token} workspace={workspace}
            inspect={navigation && (team => void run("正在核对交付依赖…", signal =>
              inspectMemoryDelivery(token, workspace, team, navigation, signal)))} />
        </article>;
      })}
      </InboxBatch>
    </>}
    </ProjectQueue>
  </section>;
}
