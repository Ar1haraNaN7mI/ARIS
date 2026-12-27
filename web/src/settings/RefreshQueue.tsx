import { ArrowTopRightIcon, ChevronRightIcon, ReloadIcon, StackIcon } from "@radix-ui/react-icons";
import { useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { errorText, rpc } from "../api";
import { MemoryNavigation } from "./MemoryNavigation";
import { QueueSelection } from "./QueueSelection";
import { canResume, format, QueueContext, remainingRoles, upperPrice, type ResumePlan, type Start } from "./queuePlan";
import "./refresh-queue.css";

export { QueueContext, upperPrice } from "./queuePlan";

const phases = {
  running: "更新中", stopping: "等待已启动的团队结束", stopped: "已停止派发",
  completed: "全部完成", partial: "部分未完成", interrupted: "已中断",
};
const states = {
  pending: "待派发", running: "更新中", completed: "已完成", waiting_input: "待补充信息",
  failed: "更新失败", cancelled: "已取消", skipped: "已跳过", interrupted: "已中断",
};
const modes = {
  retry: "可重试", pending: "待派发", completed: "已完成", waiting_input: "待补充信息", blocked: "需先处理",
};
type Item = Start["revisions"][number] & {
  name: string; roles: number; high_usd: number | null; status: keyof typeof states; message: string; selected?: boolean;
};
type Queue = Omit<Start, "revisions" | "resume_id"> & {
  id: string; workspace: string; created_at: string; updated_at: string; status: keyof typeof phases;
  high_usd: number | null; items: Item[]; resumed_from?: string | null;
};

function sameRoster(source: Queue, result: Queue | ResumePlan) {
  const ids = new Set(result.items.map(item => item.team_id));
  return result.workspace === source.workspace && result.memory_id === source.memory_id &&
    result.latest_updated_at === source.latest_updated_at && result.items.length === ids.size &&
    source.items.length === ids.size && source.items.every(item => ids.has(item.team_id));
}

function matchesStart(queue: Queue, plan: Start, source: Queue | null) {
  const current = queue.items.filter(item => item.selected !== false);
  const versions = new Map(current.map(item => [item.team_id, item.revision]));
  if (plan.resume_id) {
    if (!source || source.id !== plan.resume_id || queue.resumed_from !== source.id ||
      queue.id === source.id || !sameRoster(source, queue)) return false;
  } else if (queue.resumed_from || current.length !== queue.items.length) return false;
  return queue.memory_id === plan.memory_id && queue.latest_updated_at === plan.latest_updated_at &&
    current.length === plan.revisions.length && current.length === versions.size &&
    plan.revisions.every(item => versions.get(item.team_id) === item.revision);
}

type Props = {
  token: string; workspace: string; children: ReactNode; blocked?: boolean;
  titles?: { id: string; title: string }[];
};
export function ProjectQueue(props: Props) {
  return <QueueScope key={JSON.stringify([props.token, props.workspace])} {...props} />;
}

// Every estimate in this project shares one queue and a single, opt-in poll.
function QueueScope({ token, workspace, children, blocked, titles }: Props) {
  const navigation = useContext(MemoryNavigation);
  const [expanded, setExpanded] = useState(false);
  const [queue, setQueue] = useState<Queue | null>(null);
  const [resume, setResume] = useState<ResumePlan>();
  const [error, setError] = useState("");
  const [jumpError, setJumpError] = useState("");
  const [pending, setPending] = useState<"read" | "start" | "stop" | "preview">();
  const [jumping, setJumping] = useState(false);
  const call = useRef<AbortController | null>(null);
  const jump = useRef<AbortController | null>(null);
  const heading = useRef<HTMLButtonElement>(null);
  const active = queue?.status === "running" || queue?.status === "stopping";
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
    if (writing || (action === "poll" && call.current) || (action === "start" && (active || locked))) return false;
    if (action === "preview" && (!queue || active || locked)) return false;
    if (plan?.resume_id && (!resume || plan.resume_id !== resume.id ||
      !plan.revisions.every(revision => resume.items.some(item => canResume(item) &&
        revision.team_id === item.team_id && revision.revision === item.revision)))) return false;
    call.current?.abort();
    const controller = new AbortController();
    const { signal } = controller;
    call.current = controller;
    setExpanded(true);
    setError("");
    setResume(undefined);
    if (action !== "poll") { setPending(action); setJumpError(""); }
    if (action === "start") {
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
      const method = plan?.resume_id ? "teams/resumeRefreshQueue" : action === "start" ? "teams/startRefreshQueue"
        : action === "stop" ? "teams/stopRefreshQueue" : "teams/refreshQueue";
      const params = plan?.resume_id ? {
        id: plan.resume_id, revisions: plan.revisions, concurrency: plan.concurrency, budget_usd: plan.budget_usd,
      } : action === "stop" ? { id: queue?.id } : plan ?? {};
      const { queue: result } = await rpc<{ queue: Queue | null }>(token, method, params, signal);
      if (signal.aborted) return false;
      if ((result && result.workspace !== workspace) || (plan && (!result || !matchesStart(result, plan, queue))) ||
        (action === "stop" && result?.id !== queue?.id))
        throw new Error("队列与本次更新不一致，请刷新队列。");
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

  const title = titles?.find(entry => entry.id === queue?.memory_id)?.title;
  const current = queue?.items.filter(item => item.selected !== false) ?? [];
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
  return <QueueContext.Provider value={{ locked, active, start: plan => update("start", plan) }}>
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
        {queue && <div className="rq-body">
          <div className="rq-line" role="status">
            <strong>{queue.resumed_from && "本次续办 · "}{phases[queue.status]} · 已处理 {finished}/{current.length} 个团队</strong>
            <span>并发 {queue.concurrency} 个团队</span>
          </div>
          <div>{title && title + " · "}<time dateTime={queue.created_at}>{new Date(queue.created_at).toLocaleString("zh-CN")}</time></div>
          <div>{resume ? "上次" : queue.resumed_from && "本次"}启动时预估上界 {upperPrice(queue.high_usd)}
            {queue.budget_usd != null && " · 预估上限 " + format.format(queue.budget_usd)}</div>
          {resume ? <QueueSelection memory_id={resume.memory_id} latest_updated_at={resume.latest_updated_at}
            resume={resume} teams={resume.items} pending={!!pending}>
            {item => <div className="rq-item">
              <div className="rq-line">
                <strong>{item.name || item.team_id}</strong>
                <span data-state={item.mode}>{modes[item.mode]}</span>
                {teamLink(item, item.mode === "waiting_input")}
              </div>
              {!!item.retained.length && <div>保留交付 · {item.retained.join("、")}</div>}
              {!!item.remaining.length && <div title={item.models?.length ? "模型变更按上次成功交付的指派 → 本次指派显示" : undefined}>
                待办角色 · {remainingRoles(item)}
              </div>}
              {canResume(item) && <div>剩余工作预估上界 {upperPrice(item.high_usd)}</div>}
              {item.message && <div>{item.message}</div>}
            </div>}
          </QueueSelection> : <div className="rq-list">
            {queue.items.map(item => <div className="rq-item" key={item.team_id}>
              <div className="rq-line">
                <strong>{item.name || item.team_id}</strong>
                <span data-state={item.status}>{item.selected === false && "上次状态 · "}{states[item.status]}</span>
                {teamLink(item, item.status === "waiting_input")}
              </div>
              <div>{item.roles} 个角色 · {item.selected === false && "上次"}预估上界 {upperPrice(item.high_usd)}</div>
              {item.message && <div>{item.message}</div>}
            </div>)}
          </div>}
          {resumable && <div className="rq-line">
            <button type="button" className="sc-button" disabled={locked}
              onClick={() => void update("preview")}>{resume ? "重新检查未完成任务" : "检查未完成任务"}</button>
            {resume ? <button type="button" className="sc-button" disabled={locked}
              onClick={() => setResume(undefined)}>返回队列</button> : <span>核对交付与公开价，不启动任务。</span>}
          </div>}
          {queue.status === "running" && current.some(item => item.status === "pending") &&
            <div className="rq-line">
              <button type="button" className="sc-button" disabled={!!pending}
                onClick={() => void update("stop")}>停止后续派发</button>
              <span>已启动的团队会继续执行。</span>
            </div>}
        </div>}
      </>}
    </div>
    {children}
  </QueueContext.Provider>;
}
