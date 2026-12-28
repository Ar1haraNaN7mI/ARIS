import { lazy, Suspense, useId, useLayoutEffect, useRef, useState } from "react";
import { ChevronRightIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { CollaborationIcon } from "./CollaborationIcon";
import { TurnUsage } from "./TurnUsage";
import {
  actionsFor, actionTools, checkedThreads, sameThread, threadDraft, threadTarget,
  type ResultThread, type ThreadAction, type ThreadReport, type ThreadTarget,
} from "./resultThreadModel";
import type { Team, TeamAgent } from "./teamTypes";
import "./result-readers.css";
import "./result-threads.css";

type Props = {
  token: string; workspace: string; team: Team; agent: TeamAgent; disabled?: boolean;
  onPrepare?: (text: string) => void;
};
type PanelProps = Pick<Props, "token" | "disabled" | "onPrepare"> & { target: ThreadTarget };
type Draft = { thread: ResultThread; action: ThreadAction; note: string };
const date = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
const verbs = { question: "提问", reply: "答复", followup: "追问", accept: "采纳", close: "结束协商" };
const icons = { ...actionTools, question: "ask_author", followup: "followup_thread" } as const;
const Source = lazy(() => import("./ResultThreadSource").then(m => ({ default: m.ResultThreadSource })));

export function ResultThreads({ token, workspace, team, agent, disabled, onPrepare }: Props) {
  const target = threadTarget(workspace, team, agent);
  if (!token || !target) return null;
  return <Panel key={JSON.stringify([token, target])} token={token} target={target} disabled={disabled} onPrepare={onPrepare} />;
}

function Panel({ token, target, disabled, onPrepare }: PanelProps) {
  const section = useId();
  const [open, setOpen] = useState(false);
  const [report, setReport] = useState<ThreadReport>();
  const [status, setStatus] = useState("");
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);
  const request = useRef<{ controller: AbortController; drafting: boolean } | null>(null);
  const ready = !disabled && !!onPrepare;
  const busy = !!disabled || pending;

  useLayoutEffect(() => () => request.current?.controller.abort(), []);
  useLayoutEffect(() => {
    if (!ready && request.current?.drafting) {
      request.current.controller.abort();
      request.current = null;
      setPending(false);
      setStatus("当前角色状态已变化，请稍后重新起草。");
    }
  }, [ready]);

  async function load(draft?: Draft) {
    if (request.current || disabled || (draft && !onPrepare)) return;
    const controller = new AbortController();
    request.current = { controller, drafting: !!draft };
    const { signal } = controller;
    setPending(true);
    setError("");
    setStatus(draft ? "正在核对末条消息…" : "正在读取协商记录…");
    try {
      const raw = await rpc<unknown>(token, "teams/resultThreads", target, signal);
      if (signal.aborted) return;
      const next = checkedThreads(raw, target);
      setReport(next);
      setStatus("");
      if (draft && onPrepare) {
        const current = next.threads.find(row => row.id === draft.thread.id);
        if (!current || !sameThread(draft.thread, current)) {
          setError("协商已变化，请核对最新记录后再起草。");
          return;
        }
        onPrepare(threadDraft(current, draft.action, draft.note));
        setStatus("已放入当前角色草稿，确认发送后才执行。");
      }
    } catch (reason) {
      if (!signal.aborted) {
        setReport(undefined);
        setStatus("");
        setError(errorText(reason) || "协商记录暂不可用，请刷新后重试。");
      }
    } finally {
      if (request.current?.controller === controller) {
        request.current = null;
        setPending(false);
      }
    }
  }

  function toggle() {
    if (!open) void load();
    else {
      request.current?.controller.abort();
      request.current = null;
      setPending(false);
      setReport(undefined);
    }
    setOpen(!open);
  }

  return <div className="result-readers result-threads" data-open={open}>
    <button type="button" className="rr-toggle" aria-expanded={open} aria-controls={open ? section : undefined}
      disabled={disabled && !open} onClick={toggle}>
      <CollaborationIcon action="result_threads" />成果协商<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <section className="rr-panel" aria-label="跨团队成果协商" id={section} aria-busy={pending}>
      <div className="rr-line">
        <strong>{report ? report.threads.length + " 条协商" : "协商记录"}</strong>
        {status && <span role="status">{status}</span>}
        <button type="button" disabled={busy} onClick={() => void load()}><ReloadIcon aria-hidden="true" />刷新协商</button>
      </div>
      {error && <p role="alert">{error}</p>}
      {report?.incomplete && <p role="status">部分记录无法核对，仅展示已确认的协商。</p>}
      {report && !report.incomplete && !report.threads.length && <p>当前角色还没有跨团队的成果协商。</p>}
      {report?.threads.map(thread => <Thread key={JSON.stringify([thread.id, thread.binding, thread.messages.at(-1)!.id])}
        thread={thread} token={token} workspace={target.workspace} single={report.threads.length === 1}
        busy={busy} prepare={ready ? load : undefined} />)}
    </section>}
  </div>;
}

function Thread({ thread, token, workspace, single, busy, prepare }: {
  thread: ResultThread; token: string; workspace: string; single: boolean; busy: boolean; prepare?: (draft: Draft) => void;
}) {
  const [expanded, setExpanded] = useState(single);
  const [usage, setUsage] = useState("");
  const [source, setSource] = useState(false);
  const [note, setNote] = useState("");
  const { messages, side, binding } = thread;
  const other = binding[side === "reader" ? "publisher" : "reader"];
  const last = messages.at(-1)!;
  const actions = actionsFor(last.kind, messages.length, side);
  const state = last.kind === "accept" ? "已采纳" : last.kind === "close" ? "已结束"
    : last.kind === "reply" ? (side === "reader" ? "待本角色确认" : "等待读者确认")
    : side === "publisher" ? "待本角色答复" : "等待作者答复";
  return <div className="rt-thread">
    <button className="rt-summary" type="button" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
      <ChevronRightIcon aria-hidden="true" />
      <strong title={other.session_id}>{side === "reader" ? "作者" : "读者"} · {other.team_name || other.team_id} · {other.agent_name || other.agent_id}</strong>
      <span title={binding.result_id}>稿次 {binding.result_id.slice(-12)} · {messages.length} 条消息</span>
      <span>{state}</span>
    </button>
    {expanded && <>
      <div className="rr-line">
        <button type="button" aria-expanded={source} onClick={() => setSource(!source)}>
          <CollaborationIcon action="read_thread" />提问时的稿件与记忆
        </button>
      </div>
      {source && <Suspense fallback={<span role="status">正在打开提问依据…</span>}>
        <Source binding={binding} token={token} workspace={workspace} />
      </Suspense>}
      <ol className="rt-transcript">{messages.map(message => {
        const { id, from, at, kind, turn_id, scientific_workflow } = message;
        const speaker = binding[from];
        const label = (from === "reader" ? "读者" : "作者") + " · " + (speaker.agent_name || speaker.agent_id);
        return <li key={id} data-self={from === side}>
          <div className="rr-line">
            <strong title={speaker.session_id}><CollaborationIcon action={icons[kind]} />
              {label} · {verbs[kind]}</strong>
            {scientific_workflow && <span className="rr-version">科研工作流</span>}
            <time dateTime={at} title={at}>{date.format(new Date(at))}</time>
            <button type="button" aria-expanded={usage === id} onClick={() => setUsage(usage === id ? "" : id)}>
              本轮用量
            </button>
          </div>
          <p>{message.text.trim() ? message.text : kind === "accept" ? "已采纳。" : "协商已结束。"}</p>
          {usage === id && <TurnUsage key={JSON.stringify([speaker.session_id, turn_id])} token={token}
            workspace={workspace} label={label + "的本轮用量"}
            items={[{ label: label + " · " + verbs[kind], session_id: speaker.session_id, turn_id }]} />}
        </li>;
      })}</ol>
      {!!actions.length && <div className="rt-actions">
        {messages.length >= 14 && <p>已到追问上限，读者可采纳，双方均可结束协商。</p>}
        {prepare ? <>
          <textarea rows={1} aria-label="给当前角色的补充意见" placeholder="补充意见（可选）" value={note}
            disabled={busy} onChange={event => setNote(event.target.value)} />
          <div className="rr-line">{actions.map(action => <button key={action} type="button" disabled={busy}
            onClick={() => prepare({ thread, action, note })}>
            <CollaborationIcon action={icons[action]} />请本角色{verbs[action]}
          </button>)}</div>
          <p>仅起草，发送前可编辑。采纳和结束会同步给双方，无需对方开工。</p>
        </> : <p>当前任务空闲后可起草下一步。</p>}
      </div>}
    </>}
  </div>;
}
