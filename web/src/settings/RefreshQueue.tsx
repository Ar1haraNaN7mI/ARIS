import { ArrowTopRightIcon, ChevronRightIcon, ReloadIcon, StackIcon } from "@radix-ui/react-icons";
import { useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { errorText, rpc } from "../api";
import { invalidateAttention, type AttentionConversation } from "../projectAttention";
import { MemoryNavigation } from "./MemoryNavigation";
import { QueueSelection } from "./QueueSelection";
import { QueueUsage } from "./QueueUsage";
import { labelTeams } from "./teamLabels";
import { acceptedForTeams, canResume, changedAcceptance, format, phases, QueueContext, remainingRoles, sameMemories, sourceTeams, states, teamNames, upperPrice, validInboxTargets,
  type MemoryStamp, type QueueReturn, type ResumePlan, type SourceOrder, type Start } from "./queuePlan";
import "./refresh-queue.css";

export { QueueContext, upperPrice } from "./queuePlan";

const modes = {
  retry: "可重试", pending: "待派发", completed: "已完成", waiting_input: "待补充信息", blocked: "需先处理",
};
type Item = Start["revisions"][number] & SourceOrder & {
  name: string; roles: number; high_usd: number | null; status: keyof typeof states; message: string; selected?: boolean;
};
type Queue = Omit<Start, "revisions" | "resume_id" | "accepted"> & {
  id: string; workspace: string; created_at: string; updated_at: string; status: keyof typeof phases;
  high_usd: number | null; items: Item[]; resumed_from?: string | null;
};
const running = (queue?: Queue | null) => queue?.status === "running" || queue?.status === "stopping";

function sourceProgress(item: Item, roster: Map<string, Item>, phase: Queue["status"]) {
  const sources = sourceTeams(item, roster);
  if (!sources.length) return null;
  if (item.selected === false) return "上次来源团队 · " + teamNames(sources);
  const unfinished = sources.filter(s => s.status !== "completed");
  if (!unfinished.length) return "来源团队已完成 · " + teamNames(sources);
  if (phase === "running" && item.status === "pending" &&
      unfinished.every(s => s.selected !== false && (s.status === "pending" || s.status === "running")))
    return "等待来源团队 · " + teamNames(unfinished);
  return "来源团队未完成 · " + teamNames(unfinished);
}

function validScope(value: Queue | ResumePlan) {
  if (!value.id || !value.items.length || new Set(value.items.map(item => item.team_id)).size !== value.items.length) return false;
  return value.inbox === true ? value.memory_id === "" && value.latest_updated_at === "" &&
    value.items.every(item => !!item.team_id) && validInboxTargets(value.items)
    : !!value.memory_id && !!value.latest_updated_at;
}

function sameRoster(source: Queue, result: Queue | ResumePlan) {
  const rows = new Map(result.items.map(item => [item.team_id, item]));
  return validScope(result) && !!result.inbox === !!source.inbox &&
    result.workspace === source.workspace && result.memory_id === source.memory_id &&
    result.latest_updated_at === source.latest_updated_at && source.items.length === rows.size &&
    source.items.every(item => rows.has(item.team_id) &&
      (!source.inbox || sameMemories(item.memories, rows.get(item.team_id)?.memories)));
}

function matchesStart(queue: Queue, plan: Start, source: Queue | null) {
  const current = queue.items.filter(item => item.selected !== false);
  const versions = new Map(current.map(item => [item.team_id, item]));
  if (plan.resume_id) {
    if (!source || source.id !== plan.resume_id || queue.resumed_from !== source.id ||
      queue.id === source.id || !sameRoster(source, queue)) return false;
  } else if (queue.resumed_from || current.length !== queue.items.length) return false;
  return !!queue.inbox === !!plan.inbox && queue.memory_id === plan.memory_id && queue.latest_updated_at === plan.latest_updated_at &&
    current.length === plan.revisions.length && current.length === versions.size &&
    plan.revisions.every(item => versions.get(item.team_id)?.revision === item.revision &&
      (!plan.inbox || sameMemories(item.memories, versions.get(item.team_id)?.memories)));
}

type Props = {
  token: string; workspace: string; children: ReactNode; blocked?: boolean;
  titles?: { id: string; title: string; updated_at?: string; deleted?: boolean }[];
  onHistory?: (id: string, target: { dispatch: MemoryStamp; wasActive: boolean }) => void;
  reopen?: QueueReturn;
  conversation?: AttentionConversation;
  restore?: { notes: MemoryStamp[]; teams: { team_id: string; revision: string }[] };
  tags?: Map<string, string>;
  onFinished?: () => void;
};
export function ProjectQueue(props: Props) {
  return <QueueScope key={JSON.stringify([props.token, props.workspace])} {...props} />;
}

// Every estimate in this project shares one queue and a single, opt-in poll.
function QueueScope({ token, workspace, children, blocked, titles, tags, onHistory, onFinished, reopen, conversation, restore }: Props) {
  const navigation = useContext(MemoryNavigation);
  const [expanded, setExpanded] = useState(false);
  const [epoch, setEpoch] = useState(0);
  const [queue, setQueue] = useState<Queue | null>(null);
  const [resume, setResume] = useState<ResumePlan>();
  const [error, setError] = useState("");
  const [jumpError, setJumpError] = useState("");
  const [pending, setPending] = useState<"read" | "start" | "stop" | "preview">();
  const [jumping, setJumping] = useState(false);
  const call = useRef<AbortController | null>(null);
  const jump = useRef<AbortController | null>(null);
  const heading = useRef<HTMLButtonElement>(null);
  const active = running(queue);
  const scope = restore && new Map(restore.notes.map(row => [row.id, row.updated_at]));
  const touchesRestore = (item: { memories?: MemoryStamp[] }) => !!scope &&
    !!item.memories?.some(note => scope.has(note.id)) &&
    item.memories.every(note => !scope.has(note.id) || scope.get(note.id) === note.updated_at);
  const outsideScope = queue && ((conversation &&
    (conversation.kind !== "team" || queue.items.some(item => item.team_id !== conversation.id))) ||
    (restore && (!queue.inbox || !queue.items.every(touchesRestore))));
  const refreshDue = useRef(false);
  const returningActive = useRef(reopen === "active");
  const writing = pending === "start" || pending === "stop";
  const locked = !!(pending || jumping || navigation?.busy || blocked);
  useLayoutEffect(() => () => { call.current?.abort(); jump.current?.abort(); }, []);
  useLayoutEffect(() => {
    if (!blocked) return;
    jump.current?.abort();
    jump.current = null;
    setJumping(false);
    setResume(undefined);
    if (pending === "preview") { call.current?.abort(); call.current = null; setPending(undefined); }
  }, [blocked, pending]);

  async function update(action: "read" | "poll" | "start" | "stop" | "preview", plan?: Start) {
    // The estimate describes a whole team. Each selected revision must
    // still belong to a visible team and include a restored note stamp.
    if (restore && plan && (!plan.inbox || plan.resume_id || !plan.revisions.every(row =>
        touchesRestore(row) && restore.teams.some(t => t.team_id === row.team_id && t.revision === row.revision)))) {
      setExpanded(true);
      setError("估算依据与本次恢复的版本不符，请刷新更新中心后重新估算。");
      return false;
    }
    if (restore && (action === "preview" || (outsideScope && action === "stop"))) return false;
    if (conversation && plan && (conversation.kind !== "team" || plan.revisions.length !== 1 ||
        plan.revisions[0].team_id !== conversation.id)) return false;
    if (writing || (action === "poll" && call.current) || (action === "start" && (active || locked || call.current))) return false;
    if (action === "preview" && (!queue || active || locked)) return false;
    if (plan?.inbox && !validInboxTargets(plan.revisions)) return false;
    const accepted = plan?.accepted === undefined ? undefined : acceptedForTeams(plan.revisions, plan.accepted);
    if (plan?.accepted !== undefined && (!plan.inbox || plan.resume_id || !accepted)) {
      setExpanded(true);
      setError(changedAcceptance);
      return false;
    }
    if (plan?.resume_id && (!resume || plan.resume_id !== resume.id || !!resume.inbox !== !!plan.inbox ||
      !plan.revisions.every(revision => resume.items.some(item => canResume(item) &&
        revision.team_id === item.team_id && revision.revision === item.revision &&
        (!plan.inbox || sameMemories(revision.memories, item.memories)))))) return false;
    call.current?.abort();
    const controller = new AbortController();
    const { signal } = controller;
    call.current = controller;
    setExpanded(true);
    setError("");
    setResume(undefined);
    if (action !== "poll") { setPending(action); setJumpError(""); }
    if (action === "start") {
      setEpoch(n => n + 1);
      if (!plan?.resume_id) setQueue(null);
      heading.current?.focus();
    }
    try {
      if (action === "preview" && queue) {
        const preview = await rpc<ResumePlan>(token, "teams/previewRefreshResume", { id: queue.id }, signal);
        if (signal.aborted) return false;
        if (preview.id !== queue.id || !sameRoster(queue, preview))
          throw new Error("队列或记忆版本已变化，请刷新队列。");
        setResume(preview);
        return true;
      }
      const method = plan?.resume_id ? "teams/resumeRefreshQueue" : plan?.inbox ? "teams/startInboxQueue" : action === "start" ? "teams/startRefreshQueue"
        : action === "stop" ? "teams/stopRefreshQueue" : "teams/refreshQueue";
      // Memory stamps are local consistency guards. The server re-resolves
      // them from the signed-off revisions rather than trusting client IDs.
      const params = plan ? {
        ...(plan.resume_id ? { id: plan.resume_id } : plan.inbox ? {}
          : { memory_id: plan.memory_id, latest_updated_at: plan.latest_updated_at }),
        revisions: plan.revisions.map(({ team_id, revision }) => ({ team_id, revision })),
        ...(accepted && { accepted: accepted.flatMap(team => team.requests) }),
        concurrency: plan.concurrency, budget_usd: plan.budget_usd,
      } : action === "stop" ? { id: queue?.id } : {};
      const { queue: result } = await rpc<{ queue: Queue | null }>(token, method, params, signal);
      if (signal.aborted) return false;
      if ((result && (result.workspace !== workspace || !validScope(result))) ||
        (plan && (!result || !matchesStart(result, plan, queue))) ||
        ((action === "stop" || action === "poll") && (!result || !queue || result.id !== queue.id || !sameRoster(queue, result))))
        throw new Error("队列与本次更新不一致，请刷新队列。");
      if (action === "read" && result?.id !== queue?.id) setEpoch(n => n + 1);
      if (result && !running(result) && (active || action === "start" || returningActive.current)) refreshDue.current = true;
      returningActive.current = false;
      setQueue(result && { ...result });
      return true;
    } catch (reason) {
      if (!signal.aborted) setError(errorText(reason));
      return false;
    } finally {
      if (call.current === controller) { call.current = null; setPending(undefined); }
    }
  }

  useEffect(() => {
    if (reopen) void update("read");
  }, [reopen]);

  useEffect(() => {
    // A queue can finish on dispatch or while collapsed. Coalesce terminal
    // observations until any other local request has released the panel.
    if (!refreshDue.current || locked || active) return;
    refreshDue.current = false;
    invalidateAttention(workspace);
    onFinished?.();
  }, [queue, locked, active, onFinished, workspace]);

  useEffect(() => {
    if (!expanded || !active || pending || error) return;
    const timer = setTimeout(() => void update("poll"), 2500);
    return () => clearTimeout(timer);
  }, [expanded, active, pending, error, queue]);

  function toggle() {
    if (!expanded) return void update("read");
    call.current?.abort();
    call.current = null;
    setExpanded(false);
    setPending(undefined);
    setResume(undefined);
  }

  async function inspect(id: string) {
    if (!navigation || locked || jump.current) return;
    const controller = new AbortController();
    jump.current = controller;
    const { signal } = controller;
    setJumping(true);
    setJumpError("");
    try {
      const { conversations } = await rpc<{ conversations: { kind: string; id: string; archived?: boolean }[] }>(
        token, "projects/history", { path: workspace, all: true }, signal);
      if (signal.aborted) return;
      if (!conversations.some(row => row.kind === "team" && row.id === id && !row.archived))
        throw new Error("团队已移除或归档，请先在项目侧栏核对。");
      // A queue entry links to the current team, without pinning an old role.
      // Mark the origin so the destination verifies the workspace on arrival.
      await navigation.open(token, workspace, { kind: "team", id, origin: {} }, undefined, signal);
    } catch (reason) {
      if (!signal.aborted) setJumpError(errorText(reason));
    } finally {
      if (jump.current === controller) { jump.current = null; setJumping(false); }
    }
  }

  function memoryLink(stamp: MemoryStamp, index = 0) {
    const current = titles?.find(entry => entry.id === stamp.id);
    if (current?.deleted) return <span key={stamp.id}>记忆已删除</span>;
    // Inbox only lists notes that still have open review items. A successful
    // dispatch may remove the last item. Resolve that stamp on click.
    const changed = current?.updated_at && current.updated_at !== stamp.updated_at;
    const title = changed ? "现名「" + current.title + "」· 版本已变更" : current?.title || "派工依据 " + (index + 1);
    if (!onHistory) return <span key={stamp.id}>{title}</span>;
    return <button key={stamp.id} type="button" className="rq-history" disabled={locked}
      title={"查看派工时的版本 · " + stamp.updated_at} aria-label={"查看派工依据 · " + (current?.title || (index + 1))}
      onClick={() => onHistory(stamp.id, { dispatch: stamp, wasActive: active })}>{title}</button>;
  }
  function memoryLabels(item: { memories?: MemoryStamp[] }) {
    if (!queue?.inbox || !item.memories?.length) return null;
    return <div className="rq-memories"><span>关联 {item.memories.length} 条记忆</span>
      {titles && item.memories.map(memoryLink)}</div>;
  }
  const current = queue?.items.filter(item => item.selected !== false) ?? [];
  const roster = new Map(labelTeams(queue?.items ?? [], tags).map(team => [team.team_id, team]));
  const finished = current.filter(item => item.status !== "pending" && item.status !== "running").length;
  const resumable = queue && !active && (queue.status !== "completed" ||
    queue.items.some(item => item.selected === false && item.status !== "completed"));
  function teamLink(item: { team_id: string; name: string }, waiting: boolean) {
    const label = waiting ? "去补充信息" : "查看团队";
    return navigation && <button className="sc-button" type="button" disabled={locked}
      aria-label={label + " · " + (item.name || item.team_id)} onClick={() => void inspect(item.team_id)}>
      {label}<ArrowTopRightIcon />
    </button>;
  }
  return <QueueContext.Provider value={{ locked, active, epoch, tags, start: plan => update("start", plan) }}>
    <div className="rq-status">
      <div className="rq-line">
        <button type="button" className="rq-toggle" ref={heading} aria-expanded={expanded}
          disabled={writing || jumping} onClick={toggle}>
          <StackIcon />最近更新队列<ChevronRightIcon />
        </button>
        {expanded && <button className="sc-icon-button" type="button" aria-label="刷新更新队列"
          disabled={!!pending} onClick={() => void update("read")}><ReloadIcon /></button>}
      </div>
      {expanded && <>
        {pending && <div role="status">{pending === "start" ? "正在核对计划和费用…" :
          pending === "stop" ? "正在停止后续派发…" : pending === "preview" ? "正在检查未完成任务…" : "正在读取队列…"}</div>}
        {error && <div role="alert" className="rq-warning">{error}</div>}
        {jumpError && <div role="alert" className="rq-warning">{jumpError}</div>}
        {!queue && !error && !pending && <div>本项目暂无更新队列。</div>}
        {outsideScope && <div>{restore ? "最近队列涉及其他更新，点「查看整个项目」可查看完整队列。" :
          "最近队列包含其他会话，切换到「查看全部会话」后可查看完整队列。"}</div>}
        {queue && !outsideScope && <div className="rq-body">
          <div className="rq-line" role="status">
            <strong>{queue.resumed_from && "本次续办 · "}{phases[queue.status]} · 已处理 {finished}/{current.length} 个团队</strong>
            <span>并发 {queue.concurrency} 个团队</span>
          </div>
          <div className="rq-memories">
            {queue.inbox ? "待审中心批量更新" : titles && memoryLink({ id: queue.memory_id, updated_at: queue.latest_updated_at })}
            <time dateTime={queue.created_at}>{new Date(queue.created_at).toLocaleString("zh-CN")}</time>
          </div>
          <div>{resume ? "上次" : queue.resumed_from && "本次"}启动时预估上界 {upperPrice(queue.high_usd)}
            {queue.budget_usd != null && " · 预估上限 " + format.format(queue.budget_usd)}</div>
          {resume ? <QueueSelection memory_id={resume.memory_id} latest_updated_at={resume.latest_updated_at} inbox={resume.inbox}
            resume={resume} teams={resume.items} previous={roster} pending={!!pending}>
            {item => <div className="rq-item">
              <div className="rq-line">
                <strong title={item.team_id}>{item.name || item.team_id}</strong>
                <span data-state={item.mode}>{modes[item.mode]}</span>
                {teamLink(item, item.mode === "waiting_input")}
              </div>
              {memoryLabels(item)}
              {!!item.retained.length && <div>保留交付 · {item.retained.join("、")}</div>}
              {!!item.remaining.length && <div title={item.models?.length ? "模型变更按上次成功交付的指派 → 本次指派显示" : undefined}>
                待办角色 · {remainingRoles(item)}
              </div>}
              {canResume(item) && <div>剩余工作预估上界 {upperPrice(item.high_usd)}</div>}
              {item.message && <div>{item.message}</div>}
            </div>}
          </QueueSelection> : <div className="rq-list">
            {[...roster.values()].map(item => <div className="rq-item" key={item.team_id}>
              <div className="rq-line">
                <strong title={item.team_id}>{item.name || item.team_id}</strong>
                <span data-state={item.status}>{item.selected === false ? "上次状态 · " :
                  item.status === "waiting_input" ? "本次结束时 · " : ""}{states[item.status]}</span>
                {teamLink(item, false)}
              </div>
              {memoryLabels(item)}
              {!!item.after_teams?.length && <div className="rq-source">{sourceProgress(item, roster, queue.status)}</div>}
              <div>{item.roles} 个角色 · {item.selected === false && "上次"}预估上界 {upperPrice(item.high_usd)}</div>
              {item.message && <div>{item.message}</div>}
            </div>)}
          </div>}
          {resumable && restore && <div>需要续办时，点「查看整个项目」核对完整的剩余计划。</div>}
          {resumable && !restore && <div className="rq-line">
            <button type="button" className="sc-button" disabled={locked}
              onClick={() => void update("preview")}>{resume ? "重新检查未完成任务" : "检查未完成任务"}</button>
            {resume ? <button type="button" className="sc-button" disabled={locked}
              onClick={() => setResume(undefined)}>返回队列</button> :
              <span>{queue.items.some(item => item.status === "waiting_input")
                ? "已在原会话补充信息？检查后可查看最新进度和剩余费用。"
                : "核对交付与公开价，不启动任务。"}</span>}
          </div>}
          {queue.status === "running" && current.some(item => item.status === "pending") &&
            <div className="rq-line">
              <button type="button" className="sc-button" disabled={!!pending}
                onClick={() => void update("stop")}>停止后续派发</button>
              <span>已启动的团队会继续执行。</span>
            </div>}
        </div>}
        {!outsideScope && !resume && !pending && !error && <QueueUsage token={token} workspace={workspace}
          latest={queue} tags={tags} disabled={locked} />}
      </>}
    </div>
    {children}
  </QueueContext.Provider>;
}
