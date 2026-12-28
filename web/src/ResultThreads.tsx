import { lazy, Suspense, useId, useLayoutEffect, useRef, useState } from "react";
import { ChevronRightIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { CollaborationIcon } from "./CollaborationIcon";
import { TurnUsage } from "./TurnUsage";
import { invalidateAttention } from "./projectAttention";
import { inboxTarget, resolvedThread, type ThreadLocator } from "./resultInboxModel";
import { editionAuthor, editionFor, readEditions, sameLocator, threadLocator } from "./editionModel";
import { useEditions } from "./EditionScope";
import {
  actionsFor, actionTools, checkedThreads, sameThread, threadDraft, threadTarget,
  type ResultThread, type ThreadAction, type ThreadReport, type ThreadTarget,
} from "./resultThreadModel";
import type { Team, TeamAgent } from "./teamTypes";
import "./result-readers.css";
import "./result-threads.css";

type Props = {
  token: string; workspace: string; team: Team; agent: TeamAgent; disabled?: boolean;
  focus?: ThreadLocator;
  onPrepare?: (text: string) => void;
};
type PanelProps = Pick<Props, "token" | "disabled" | "onPrepare" | "focus"> & { target: ThreadTarget };
type Draft = { thread: ResultThread; action: ThreadAction; note: string };
type ThreadDetail = "source" | { id: string; mode: "turn" | "pair" };
const date = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
const verbs = { question: "提问", reply: "答复", followup: "追问", accept: "采纳", close: "结束协商" };
const icons = { ...actionTools, question: "ask_author", followup: "followup_thread" } as const;
const Source = lazy(() => import("./ResultThreadSource").then(m => ({ default: m.ResultThreadSource })));

function sameRole(left: Omit<ThreadTarget, "workspace">, right: Omit<ThreadTarget, "workspace">) {
  return left.team_id === right.team_id && left.agent_id === right.agent_id && left.session_id === right.session_id;
}

function matchesInbox(report: ThreadReport, focus: ThreadLocator) {
  if (report.incomplete || report.threads.length !== 1) return false;
  const thread = report.threads[0];
  return !resolvedThread(focus) && thread.messages.at(-1)!.from !== thread.side &&
    sameLocator(threadLocator(thread), focus);
}

export function ResultThreads({ token, workspace, team, agent, disabled, onPrepare, focus }: Props) {
  const target = threadTarget(workspace, team, agent);
  if (!token || !target) return null;
  return <Panel key={JSON.stringify([token, target, focus])} token={token} target={target} disabled={disabled}
    focus={focus} onPrepare={onPrepare} />;
}

function Panel({ token, target, disabled, onPrepare, focus: initialFocus }: PanelProps) {
  const editions = useEditions();
  const section = useId();
  const [open, setOpen] = useState(!!initialFocus);
  const [focus, setFocus] = useState(initialFocus);
  const autoOpen = useRef(!!initialFocus);
  const [report, setReport] = useState<ThreadReport>();
  const [status, setStatus] = useState("");
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);
  const request = useRef<{ controller: AbortController; drafting: boolean } | null>(null);
  const ready = !disabled && !!onPrepare;
  const busy = !!disabled || pending;

  useLayoutEffect(() => () => {
    request.current?.controller.abort();
    request.current = null;
  }, []);
  // Wait for the navigation lock to clear and skip the StrictMode preflight.
  // Manual close and a busy -> idle transition must not repeat a read.
  useLayoutEffect(() => {
    if (!autoOpen.current || disabled || !open) return;
    let active = true;
    queueMicrotask(() => { if (active && autoOpen.current) void load(); });
    return () => { active = false; };
  }, [disabled, open, focus]);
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
    autoOpen.current = false;
    const controller = new AbortController();
    request.current = { controller, drafting: !!draft };
    const { signal } = controller;
    setPending(true);
    setError("");
    setStatus(draft ? "正在核对末条消息…" : "正在读取协商记录…");
    try {
      const stale = focus && resolvedThread(focus) ? "无法核对原协商，请重新打开本稿协商。" :
        "这条协商待办已变化或已处理，请刷新协商收件箱。";
      if (focus && (!sameRole(inboxTarget(focus), target) || !focus.tunnel_id || !focus.message_id))
        throw new Error(stale);
      if (focus && resolvedThread(focus)) {
        if (draft) throw new Error(stale);
        const view = await readEditions(token, editionFor(target.workspace, focus), signal);
        if (signal.aborted) return;
        const exact = view.mode === "view" && view.threads.find(t => sameLocator(threadLocator(t), focus));
        if (!exact) throw new Error(stale);
        setReport({ threads: [exact], incomplete: view.incomplete });
        setStatus("");
        return;
      }
      const params = focus ? { ...target, tunnel_id: focus.tunnel_id, message_id: focus.message_id } : target;
      const raw = await rpc<unknown>(token, "teams/resultThreads", params, signal);
      if (signal.aborted) return;
      const next = checkedThreads(raw, target);
      const current = draft && next.threads.find(row => sameThread(draft.thread, row));
      if (focus && (!matchesInbox(next, focus) || (draft && !current))) throw new Error(stale);
      setReport(next);
      setStatus("");
      if (draft && onPrepare) {
        if (!current) {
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
        if (focus) invalidateAttention(target.workspace, "settings");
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
      autoOpen.current = false;
      request.current?.controller.abort();
      request.current = null;
      setPending(false);
      setReport(undefined);
    }
    setOpen(!open);
  }

  function showAll() {
    if (busy) return;
    autoOpen.current = true;
    setReport(undefined);
    setError("");
    setStatus("");
    setFocus(undefined);
  }

  return <div className="result-readers result-threads" data-open={open}>
    <button type="button" className="rr-toggle" aria-expanded={open} aria-controls={open ? section : undefined}
      disabled={disabled && !open} onClick={toggle}>
      <CollaborationIcon action="result_threads" />成果协商<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <section className="rr-panel" aria-label="跨团队成果协商" id={section} aria-busy={pending}>
      <div className="rr-line">
        <strong>{focus ? (resolvedThread(focus) ? "原协商记录" : "收件箱待办") :
          report ? report.threads.length + " 条协商" : "协商记录"}</strong>
        {editions && !focus && report?.threads.some(t => t.side === "publisher") &&
          <button type="button" disabled={busy} onClick={() => editions(editionAuthor(target))}>作者稿次</button>}
        {focus && <button type="button" disabled={busy} onClick={showAll}>查看全部协商</button>}
        {disabled && !status && !report && !error && <span role="status">空闲后自动读取协商…</span>}
        {status && <span role="status">{status}</span>}
        <button type="button" disabled={busy} onClick={() => void load()}><ReloadIcon aria-hidden="true" />刷新协商</button>
      </div>
      {error && <p role="alert">{error}</p>}
      {report?.incomplete && <p role="status">部分记录无法核对，仅展示已确认的协商。</p>}
      {report && !report.incomplete && !report.threads.length && <p>当前角色还没有跨团队的成果协商。</p>}
      {report?.threads.map(thread => <Thread key={JSON.stringify([thread.id, thread.binding, thread.messages.at(-1)!.id])}
        thread={thread} token={token} workspace={target.workspace} single={report.threads.length === 1}
        focused={!!focus && !resolvedThread(focus)} busy={busy} prepare={ready ? load : undefined} />)}
    </section>}
  </div>;
}

function Thread({ thread, token, workspace, single, focused, busy, prepare }: {
  thread: ResultThread; token: string; workspace: string; single: boolean; focused: boolean;
  busy: boolean; prepare?: (draft: Draft) => void;
}) {
  const [expanded, setExpanded] = useState(single);
  const editions = useEditions();
  const [history, setHistory] = useState(false);
  const [detail, setDetail] = useState<ThreadDetail>();
  const source = detail === "source";
  const usage = detail === "source" ? undefined : detail;
  const [note, setNote] = useState("");
  const { messages, side, binding } = thread;
  const other = binding[side === "reader" ? "publisher" : "reader"];
  const last = messages.at(-1)!;
  const actions = actionsFor(last.kind, messages.length, side);
  const state = last.kind === "accept" ? "已采纳" : last.kind === "close" ? "已结束"
    : last.kind === "reply" ? (side === "reader" ? "待本角色确认" : "等待读者确认")
    : side === "publisher" ? "待本角色答复" : "等待作者答复";

  function speakerLabel(from: "reader" | "publisher") {
    const speaker = binding[from];
    return (from === "reader" ? "读者" : "作者") + " · " + (speaker.agent_name || speaker.agent_id);
  }

  function turnOf({ from, kind, turn_id }: ResultThread["messages"][number]) {
    return { session_id: binding[from].session_id, turn_id, label: speakerLabel(from) + " · " + verbs[kind] };
  }

  return <div className="rt-thread">
    <button className="rt-summary" type="button" aria-expanded={expanded} onClick={() => {
      if (expanded) setDetail(undefined);
      setExpanded(!expanded);
    }}>
      <ChevronRightIcon aria-hidden="true" />
      <strong title={other.session_id}>{side === "reader" ? "作者" : "读者"} · {other.team_name || other.team_id} · {other.agent_name || other.agent_id}</strong>
      <span title={binding.result_id}>稿次 {binding.result_id.slice(-12)} · {messages.length} 条消息</span>
      <span>{state}</span>
    </button>
    {expanded && <>
      <div className="rr-line">
        {focused && messages.length > 1 && <button type="button" aria-expanded={history} onClick={() => {
          if (history && usage && usage.id !== last.id) setDetail(undefined);
          setHistory(!history);
        }}>
          {history ? "收起前文" : "查看前 " + (messages.length - 1) + " 条消息"}
        </button>}
        <button type="button" aria-expanded={source} onClick={() => setDetail(source ? undefined : "source")}>
          <CollaborationIcon action="read_thread" />提问时的稿件与记忆
        </button>
        {editions && <button type="button" disabled={busy}
          onClick={() => editions(editionFor(workspace, threadLocator(thread)))}>本稿协商</button>}
      </div>
      {source && <Suspense fallback={<span role="status">正在打开提问依据…</span>}>
        <Source binding={binding} token={token} workspace={workspace} />
      </Suspense>}
      <ol className="rt-transcript">{messages.map((message, index) => {
        if (focused && !history && message !== last) return null;
        const { id, from, at, kind, scientific_workflow } = message;
        const turn = turnOf(message);
        // Use the full verified chain, even when the inbox hides earlier messages.
        const previous = messages[index - 1];
        const paired = kind === "reply" && from === "publisher" && previous?.from === "reader"
          && previous.id === message.reply_to && (previous.kind === "question" || previous.kind === "followup");
        const mode = usage?.id === id ? usage.mode : undefined;
        const items = mode === "pair" && paired ? [turnOf(previous), turn] : mode === "turn" ? [turn] : [];
        return <li key={id} data-self={from === side} aria-current={focused && message === last ? "true" : undefined}>
          <div className="rr-line">
            <strong title={turn.session_id}><CollaborationIcon action={icons[kind]} />{turn.label}</strong>
            {scientific_workflow && <span className="rr-version">科研工作流</span>}
            <time dateTime={at} title={at}>{date.format(new Date(at))}</time>
            <button type="button" aria-expanded={mode === "turn"}
              onClick={() => setDetail(mode === "turn" ? undefined : { id, mode: "turn" })}>
              本轮用量
            </button>
            {paired && <button type="button" aria-expanded={mode === "pair"}
              onClick={() => setDetail(mode === "pair" ? undefined : { id, mode: "pair" })}>
              对照问答用量
            </button>}
          </div>
          <p>{message.text.trim() ? message.text : kind === "accept" ? "已采纳。" : "协商已结束。"}</p>
          {items.length > 0 && <TurnUsage key={JSON.stringify(items)} token={token} workspace={workspace}
            label={mode === "pair" ? "问答用量对照" : speakerLabel(from) + "的本轮用量"} items={items} />}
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
