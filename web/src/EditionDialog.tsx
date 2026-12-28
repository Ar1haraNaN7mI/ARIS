import { useContext, useEffect, useRef, useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import { ChevronLeftIcon, ChevronRightIcon, Cross1Icon, LayersIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText } from "./api";
import { EditionReview } from "./EditionReview";
import { editionAuthor, readEditions, threadLocator, type EditionEntry, type EditionQuery, type Editions } from "./editionModel";
import { inboxTarget } from "./resultInboxModel";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import { invalidateAttention } from "./projectAttention";
import type { ResultThread } from "./resultThreadModel";
import "./edition-dialog.css";

type Props = { token: string; initial: EditionQuery; trigger: Element | null; close: () => void };
const time = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
const noDiscussions = "未找到该原稿编号和发布轮次的协商记录。";

export function EditionDialog({ token, initial, trigger, close }: Props) {
  const navigation = useContext(MemoryNavigation);
  const [query, select] = useState(initial);
  const [version, reload] = useState(0);
  const [report, setReport] = useState<Editions>();
  const [problem, setProblem] = useState("");
  const [linkError, setLinkError] = useState("");
  const [moving, setMoving] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const destination = useRef<AbortController | null>(null);
  const refreshing = !report && !problem;
  const busy = submitting || moving || !!navigation?.busy;
  const list = query.mode === "list";
  useEffect(() => () => destination.current?.abort(), []);
  useEffect(() => {
    const request = new AbortController();
    const { signal } = request;
    const timer = setTimeout(() => request.abort(), 30_000);
    let alive = true;
    queueMicrotask(async () => {
      if (!alive) return;
      try {
        const result = await readEditions(token, query, signal);
        if (alive) setReport(result);
      } catch (reason) {
        if (!alive) return;
        setProblem(signal.aborted ? "读取协商超时，请刷新后重试。" : errorText(reason) || "暂时无法核对协商。");
        if (query.mode === "view" && query.anchor) invalidateAttention(query.workspace, "settings");
      } finally { clearTimeout(timer); }
    });
    return () => { alive = false; clearTimeout(timer); request.abort(); };
  }, [token, query, version]);

  function change(next: EditionQuery) {
    if (busy) return;
    setReport(undefined);
    setProblem("");
    setLinkError("");
    select(next);
    reload(n => n + 1);
  }

  async function open(thread: ResultThread) {
    if (!navigation || busy || destination.current || report?.mode !== "view" || !report.threads.includes(thread)) return;
    const controller = destination.current = new AbortController();
    const { workspace } = query;
    const item = threadLocator(thread);
    const owner = inboxTarget(item);
    setMoving(true);
    setLinkError("");
    try {
      await navigation.open(token, workspace, { kind: "team", id: owner.team_id, origin: {
        agent: owner.agent_id, session: owner.session_id, resultInbox: { workspace, item },
      } }, undefined, controller.signal);
      if (!controller.signal.aborted) close();
    } catch (reason) {
      if (!controller.signal.aborted) setLinkError(errorText(reason) || "会话已变化，请刷新后重试。");
    } finally {
      destination.current = null;
      if (!controller.signal.aborted) setMoving(false);
    }
  }

  return <Dialog.Root open onOpenChange={value => { if (!value && !submitting) close(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="edition-shade" />
      <Dialog.Content className="edition-dialog" onCloseAutoFocus={event => {
        if (trigger instanceof HTMLElement && trigger.isConnected) {
          event.preventDefault();
          trigger.focus({ preventScroll: true });
        }
      }}>
        <div className="ed-header">
          <Dialog.Title><LayersIcon aria-hidden="true" />{list ? "作者稿次" : "本稿协商"}</Dialog.Title>
          {!list && <button type="button" disabled={busy} onClick={() => change(editionAuthor(query))}>
            <ChevronLeftIcon aria-hidden="true" />全部稿次</button>}
          <button type="button" disabled={busy || refreshing} onClick={() => change(query)} aria-label="刷新稿件协商">
            <ReloadIcon aria-hidden="true" />刷新</button>
          <Dialog.Close disabled={submitting} aria-label="关闭稿件协商"><Cross1Icon aria-hidden="true" /></Dialog.Close>
        </div>
        <Dialog.Description>{list ? "按最近协商时间排列，仅显示这位作者有协商记录的稿次。" :
          "在此查阅同一份原稿的各团队意见。打开原协商后，可在对应角色会话中继续处理。"}</Dialog.Description>
        <div key={version} className="ed-scroll" aria-busy={refreshing}>
          {refreshing && <p role="status">正在核对作者、稿次和协商记录…</p>}
          {problem && <p role={problem === noDiscussions ? "status" : "alert"}>{problem}</p>}
          {problem && query.mode === "view" && query.anchor && <button className="ed-retry" type="button"
            disabled={busy} onClick={() => change({ ...query, anchor: undefined })}>按原稿编号重新查看</button>}
          {linkError && <p role="alert">{linkError}</p>}
          {report?.mode === "list" && <>
            {report.incomplete && <p role="status">部分记录无法核对，仅列出已确认的稿次。</p>}
            {!report.incomplete && !report.editions.length && <p role="status">该作者暂无协商记录。</p>}
            <ol className="ed-editions">{report.editions.map(row => <EditionRow key={row.result_id}
              item={row} disabled={busy} onOpen={() => change({ ...editionAuthor(query), mode: "view",
                result_id: row.result_id, published_turn: row.published_turn })} />)}</ol>
          </>}
          {report?.mode === "view" && <EditionReview workspace={query.workspace} token={token}
            threads={report.threads} incomplete={report.incomplete} disabled={busy || !navigation}
            onSubmitting={setSubmitting} onOpen={thread => void open(thread)} />}
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

function EditionRow({ item, disabled, onOpen }: { item: EditionEntry; disabled: boolean; onOpen: () => void }) {
  const c = item.counts;
  return <li>
    <button disabled={disabled} type="button" onClick={onOpen}>
      <span className="ed-version"><strong title={item.result_id}>稿次 {item.result_id.slice(-12)}</strong>
        <time dateTime={item.last_at}>{time.format(new Date(item.last_at))}</time></span>
      <span>{c.teams} 个读者团队 · {c.threads} 条协商 · {c.messages} 条消息</span>
      <span className="ed-counts"><b>待答复 {c.pending_replies}</b><b>待确认 {c.pending_confirmations}</b>
        已采纳 {c.accepted}　已结束 {c.closed}</span>
      <span className="ed-turn" title={item.published_turn}>发布轮次 {item.published_turn}</span>
      <ChevronRightIcon aria-hidden="true" />
    </button>
  </li>;
}
