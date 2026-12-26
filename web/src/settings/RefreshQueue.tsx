import { ArrowTopRightIcon, ChevronRightIcon, ReloadIcon, StackIcon } from "@radix-ui/react-icons";
import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { errorText, rpc } from "../api";
import { MemoryNavigation } from "./MemoryNavigation";
import "./refresh-queue.css";

const phases = {
  running: "更新中", stopping: "等待已启动的团队结束", stopped: "已停止派发",
  completed: "全部完成", partial: "部分未完成", interrupted: "已中断",
};
const states = {
  pending: "待派发", running: "更新中", completed: "已完成", waiting_input: "待补充信息",
  failed: "更新失败", cancelled: "已取消", skipped: "已跳过", interrupted: "已中断",
};
type Revision = { team_id: string; revision: string };
type Start = {
  memory_id: string; latest_updated_at: string; revisions: Revision[];
  concurrency: number; budget_usd: number | null;
};
type Item = Revision & { name: string; roles: number; high_usd: number | null; status: keyof typeof states; message: string };
type Queue = Omit<Start, "revisions"> & {
  id: string; workspace: string; created_at: string; updated_at: string; status: keyof typeof phases;
  high_usd: number | null; items: Item[];
};
type Commands = { locked: boolean; active: boolean; start: (plan: Start) => Promise<boolean> };
export const QueueContext = createContext<Commands | null>(null);

// A sub-cent estimate can be very small. Round the displayed upper bound up,
// ignoring just the floating point noise in sums like 0.1 + 0.2.
const format = new Intl.NumberFormat("en-US", {
  style: "currency", currency: "USD", minimumFractionDigits: 2, maximumFractionDigits: 8,
});
export function upperPrice(n: number | null) {
  if (n == null) return "未完整计价";
  const scaled = n * 1e8;
  return format.format(Math.ceil(scaled - scaled * Number.EPSILON * 8) / 1e8);
}

function matchesStart(queue: Queue, plan: Start) {
  const versions = new Map(queue.items.map(item => [item.team_id, item.revision]));
  return queue.memory_id === plan.memory_id && queue.latest_updated_at === plan.latest_updated_at &&
    queue.items.length === plan.revisions.length && queue.items.length === versions.size &&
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
  const [error, setError] = useState("");
  const [jumpError, setJumpError] = useState("");
  const [pending, setPending] = useState<"read" | "start" | "stop">();
  const [jumping, setJumping] = useState(false);
  const call = useRef<AbortController | null>(null);
  const jump = useRef<AbortController | null>(null);
  const heading = useRef<HTMLButtonElement>(null);
  const active = queue?.status === "running" || queue?.status === "stopping";
  const writing = pending === "start" || pending === "stop";
  const locked = !!(pending || jumping || navigation?.busy || blocked);
  useLayoutEffect(() => () => { call.current?.abort(); jump.current?.abort(); }, []);
  useLayoutEffect(() => {
    if (blocked) { jump.current?.abort(); jump.current = null; setJumping(false); }
  }, [blocked]);

  async function update(action: "read" | "poll" | "start" | "stop", plan?: Start) {
    if (writing || (action === "poll" && call.current) || (action === "start" && (active || locked))) return false;
    call.current?.abort();
    const controller = new AbortController();
    const { signal } = controller;
    call.current = controller;
    setExpanded(true);
    setError("");
    if (action !== "poll") { setPending(action); setJumpError(""); }
    if (action === "start") {
      setQueue(null);
      heading.current?.focus();
    }
    try {
      const method = action === "start" ? "teams/startRefreshQueue"
        : action === "stop" ? "teams/stopRefreshQueue" : "teams/refreshQueue";
      const params = action === "stop" ? { id: queue?.id } : plan ?? {};
      const { queue: result } = await rpc<{ queue: Queue | null }>(token, method, params, signal);
      if (signal.aborted) return false;
      if ((result && result.workspace !== workspace) || (plan && (!result || !matchesStart(result, plan))) ||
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
  const finished = queue?.items.filter(item => item.status !== "pending" && item.status !== "running").length;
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
          pending === "stop" ? "正在停止后续派发…" : "正在读取队列…"}</div>}
        {error && <div role="alert" className="rq-warning">{error}</div>}
        {jumpError && <div role="alert" className="rq-warning">{jumpError}</div>}
        {!queue && !error && !pending && <div>本项目暂无更新队列。</div>}
        {queue && <div className="rq-body">
          <div className="rq-line" role="status">
            <strong>{phases[queue.status]} · 已处理 {finished}/{queue.items.length} 个团队</strong>
            <span>并发 {queue.concurrency} 个团队</span>
          </div>
          <div>{title && title + " · "}<time dateTime={queue.created_at}>{new Date(queue.created_at).toLocaleString("zh-CN")}</time></div>
          <div>启动时预估上界 {upperPrice(queue.high_usd)}
            {queue.budget_usd != null && " · 预估上限 " + format.format(queue.budget_usd)}</div>
          <div className="rq-list">
            {queue.items.map(item => <div className="rq-item" key={item.team_id}>
              <div className="rq-line">
                <strong>{item.name || item.team_id}</strong>
                <span data-state={item.status}>{states[item.status]}</span>
                {navigation && <button className="sc-button" type="button" disabled={locked}
                  aria-label={(item.status === "waiting_input" ? "去补充信息" : "查看团队") + " · " + (item.name || item.team_id)}
                  onClick={() => void inspect(item.team_id)}>
                  {item.status === "waiting_input" ? "去补充信息" : "查看团队"}<ArrowTopRightIcon />
                </button>}
              </div>
              <div>{item.roles} 个角色 · 预估上界 {upperPrice(item.high_usd)}</div>
              {item.message && <div>{item.message}</div>}
            </div>)}
          </div>
          {queue.status === "running" && queue.items.some(item => item.status === "pending") &&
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
