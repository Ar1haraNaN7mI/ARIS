import { lazy, Suspense, useEffect, useId, useState } from "react";
import { ChevronRightIcon, CounterClockwiseClockIcon, MixIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { compareRevision, revisionHistory, type Dispatch } from "./revisionHistoryModel";
import { confirmedRounds } from "./revisionRounds";
import type { RevisionItem } from "./revisionPlan";
import { ModelReceipts } from "./ModelReceipts";
import { receiptGroups } from "./receiptSummary";
import type { SessionResult } from "./types";
import type { ResultThread } from "./resultThreadModel";
import "./revision-history.css";

const ResultChanges = lazy(() => import("./ResultChanges").then(m => ({ default: m.ResultChanges })));
const RevisionInspection = lazy(() => import("./RevisionInspection").then(m => ({ default: m.RevisionInspection })));
const MemoryReferences = lazy(() => import("./MemoryReferences").then(m => ({ default: m.MemoryReferences })));
const date = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "medium" });
type Props = { token: string; workspace: string; threads: ResultThread[]; disabled: boolean; refresh?: string;
  onPrepare?: (items: RevisionItem[]) => void };
type Source = Omit<Props, "refresh">;

export function RevisionHistory(props: Props) {
  const threads = props.threads.filter(t => t.messages.at(-1)?.kind === "accept");
  if (!props.token || !props.workspace || !threads.length) return null;
  const scope = threads.map(({ id, binding: b, messages }) => [id, b.publisher.team_id, b.publisher.agent_id,
    b.publisher.session_id, b.result_id, b.published_turn, b.reader.session_id, b.reader_turn, messages.at(-1)!.id]);
  return <Panel key={JSON.stringify([props.token, props.workspace, scope])} {...props} threads={threads} />;
}

function Panel({ refresh, ...source }: Props) {
  const [open, setOpen] = useState(false);
  const [update, setUpdate] = useState(0);
  const id = useId();
  return <div className="rh-history">
    <div className="rh-tools">
      <button className="rh-toggle" type="button" aria-expanded={open} aria-controls={open ? id : undefined}
        disabled={source.disabled && !open} onClick={() => setOpen(!open)}>
        <CounterClockwiseClockIcon aria-hidden="true" />修订派工记录<ChevronRightIcon aria-hidden="true" />
      </button>
      {open && <button className="rh-toggle" type="button" disabled={source.disabled} onClick={() => setUpdate(n => n + 1)}>
        <ReloadIcon aria-hidden="true" />刷新派工记录
      </button>}
    </div>
    {open && <section aria-label="本稿修订派工记录" id={id}>
      <History key={JSON.stringify([refresh, update])} {...source} />
    </section>}
  </div>;
}

// The caller keys this component on the complete publication scope. Ignore
// results after closing, refreshing or leaving the project, even for a slow RPC.
function useRead<T>(source: Source, read: (token: string, workspace: string, threads: ResultThread[], signal: AbortSignal) => Promise<T>) {
  const [result, setResult] = useState<{ data: T } | { error: string }>();
  useEffect(() => {
    const request = new AbortController();
    const { signal } = request;
    let active = true;
    const timer = setTimeout(() => {
      request.abort();
      setResult({ error: "读取超时，请刷新派工记录。" });
    }, 30_000);
    queueMicrotask(async () => {
      if (!active) return;
      try {
        const data = await read(source.token, source.workspace, source.threads, signal);
        if (active && !signal.aborted) setResult({ data });
      } catch (reason) {
        if (active && !signal.aborted) setResult({ error: errorText(reason) || "暂时无法核对，请刷新派工记录。" });
      } finally { clearTimeout(timer); }
    });
    return () => { active = false; clearTimeout(timer); request.abort(); };
  }, []);
  return result;
}

function History(source: Source) {
  const result = useRead(source, revisionHistory);
  const [compare, setCompare] = useState(false);
  if (!result) return <p role="status">正在核对原作者和选中的采纳意见…</p>;
  if ("error" in result) return <p role="alert">{result.error}</p>;
  const { records, covered, total, incomplete } = result.data;
  const selected = new Set(records.flatMap(r => r.items.map(item => item.thread.id)));
  return <>
    <p>可核对 {records.length} 次派工，覆盖 {covered}/{total} 条已采纳意见。</p>
    {incomplete && <p role="status">部分记录无法核对，统计仅含可确认的完整清单。</p>}
    {!records.length ? <p>本稿暂无可核对的修订派工。</p> : <>
      <button className="rh-toggle" type="button" aria-expanded={compare}
        disabled={source.disabled && !compare} onClick={() => setCompare(!compare)}>
        <MixIcon aria-hidden="true" />协商原稿与当前交付对比<ChevronRightIcon aria-hidden="true" />
      </button>
      {compare && <Comparison {...source} threads={source.threads.filter(t => selected.has(t.id))}
        previous={records.some(r => r.currentTurn !== source.threads[0].binding.published_turn)} />}
      {records.map(record => <Receipt key={record.id} record={record} source={source} />)}
    </>}
  </>;
}

function Receipt({ record, source }: { record: Dispatch; source: Source }) {
  const { result_id, published_turn, publisher } = record.items[0].thread.binding;
  const [evidence, show] = useState(false);
  const [changes, compare] = useState(false);
  return <details className="rh-record">
    <summary>
      <time dateTime={record.at} title={record.at}>{date.format(new Date(record.at))}</time>
      <strong>{record.items.length} 条意见</strong>
      {record.currentTurn !== published_turn ? "旧稿意见用于新版" : "按当时原稿修订"}
    </summary>
    <div className="rh-tools">
      <button className="rh-toggle" type="button" aria-expanded={changes} disabled={source.disabled && !changes}
        onClick={() => compare(!changes)}><MixIcon aria-hidden="true" />按意见核对改动<ChevronRightIcon aria-hidden="true" /></button>
      <button className="rh-toggle" type="button" aria-expanded={evidence} disabled={source.disabled && !evidence}
        onClick={() => show(!evidence)}>作者查阅与模型回执<ChevronRightIcon aria-hidden="true" /></button>
    </div>
    {changes && <Suspense fallback={<p role="status">正在打开本轮对照…</p>}>
      <RevisionInspection token={source.token} workspace={source.workspace} disabled={source.disabled}
        dispatch={record} onPrepare={source.onPrepare}
        renderEvidence={turn => <Evidence key={turn} source={source} record={record} onlyTurn={turn} />} />
    </Suspense>}
    {evidence && <Evidence source={source} record={record} />}
    <div className="rh-ids">
      <div>派工编号 <code>{record.id}</code></div>
      <div>原作者 <bdi>{publisher.team_name || publisher.team_id} · {publisher.agent_name || publisher.agent_id}</bdi> · 会话 <code>{publisher.session_id}</code></div>
      <div>协商原稿 <code>{result_id}</code> · 发布轮次 <code>{published_turn}</code></div>
      <div>派工时的稿件 <code>{record.currentId}</code> · 发布轮次 <code>{record.currentTurn}</code></div>
    </div>
    <div className="rh-line"><strong>整稿要求</strong><p dir="auto">{record.instruction.trim() ? record.instruction : "未填写"}</p></div>
    <ol>{record.items.map(({ thread, note }) => {
      const { reader, reader_turn } = thread.binding;
      const [question, answer, acceptance] = thread.messages.slice(-3);
      return <li key={thread.id}>
        <strong><bdi>{reader.team_name || reader.team_id} · {reader.agent_name || reader.agent_id}</bdi></strong>
        <div className="rh-line"><span>{question.kind === "followup" ? "追问" : "提问"}</span><p dir="auto">{question.text}</p></div>
        <div className="rh-line"><span>作者答复</span><p dir="auto">{answer.text}</p></div>
        <div className="rh-line"><span>读者采纳</span><p dir="auto">{acceptance.text.trim() ? acceptance.text : "已采纳"}</p></div>
        {note.trim() && <div className="rh-line"><strong>补充要求</strong><p dir="auto">{note}</p></div>}
        <details className="rh-ids">
          <summary>核对来源编号</summary>
          <div>协商通道 <code>{thread.id}</code></div>
          <div>读者会话 <code>{reader.session_id}</code> · 读取轮次 <code>{reader_turn}</code></div>
          <div>提问 <code>{question.id}</code> → 答复 <code>{answer.id}</code> → 采纳 <code>{acceptance.id}</code></div>
        </details>
      </li>;
    })}</ol>
  </details>;
}

function Evidence({ record, source, onlyTurn }: { record: Dispatch; source: Source; onlyTurn?: string }) {
  const author = record.items[0].thread.binding.publisher;
  const result = useRead(source, async (token, workspace, _threads, signal) => {
    const { session } = await rpc<SessionResult>(token, "sessions/get", { id: author.session_id }, signal);
    signal.throwIfAborted();
    if (!session || session.id !== author.session_id || session.cwd !== workspace || session.archived ||
        !Array.isArray(session.events)) throw new Error("作者会话或项目已变化，请刷新派工记录。");
    const rounds = await confirmedRounds(token, workspace, record, session.events, signal);
    const receipts = receiptGroups(session.events);
    return rounds.filter(row => !onlyTurn || (row.ended && row.turn === onlyTurn))
      .map(row => ({ ...row, events: (receipts.get(row.turn) ?? []).filter(e => e.receipt.stage === "worker") }));
  });
  if (!result) return <p role="status">正在核对作者收到的清单…</p>;
  if ("error" in result) return <p role="alert">{result.error}</p>;
  const rounds = result.data;
  if (!rounds.length) return <p>尚未找到与本次派工一致的作者轮次。开工后可刷新，已精简的记录可能缺少派工原文。</p>;
  const seen = new Set(rounds.flatMap(row => row.read));
  return <div className="rh-evidence">
    <strong>有查阅回执的意见 {seen.size}/{record.items.length} 条</strong>
    <p>按下方清单序号列出已核对的读取操作。是否落实请对照稿件变化。</p>
    {rounds.map(({ turn, read, ended, events, answer }) => {
      const numbers = record.items.flatMap(({ thread }, i) => read.includes(thread.id) ? [i + 1] : []);
      return <div key={turn}>
        <p>轮次 <code>{turn}</code> · {ended ? "已结束" : "未见结束回执"} · {numbers.length ?
          "查阅第 " + numbers.join("、") + " 条" : "暂无可核对的读取记录"}</p>
        {answer && <details className="rh-answer">
          <summary>作者本轮答复{answer.references.length ? "与项目记忆" : ""}</summary>
          <div dir="auto">{answer.text}</div>
          {!!answer.references.length && <Suspense fallback={<span role="status">正在加载记忆入口…</span>}>
            <MemoryReferences references={answer.references} token={source.token} workspace={source.workspace} />
          </Suspense>}
        </details>}
        {events.length ? <ModelReceipts events={events} owner={author.agent_name || author.agent_id}
          token={source.token} workspace={source.workspace} sessionId={author.session_id} /> : <p>未记录本轮模型回执。</p>}
      </div>;
    })}
  </div>;
}

function Comparison({ previous, ...source }: Source & { previous: boolean }) {
  const result = useRead(source, compareRevision);
  if (!result) return <p role="status">正在核对协商原稿和作者当前交付…</p>;
  if ("error" in result) return <p role="alert">{result.error}</p>;
  const { before, current } = result.data;
  if (before.result.turn_id === current.result.turn_id) return <p>当前交付仍是协商时的发布轮次。</p>;
  return <section className="rh-changes" aria-label="协商稿件变化">
    <div>协商原稿 <code>{before.result.turn_id}</code> → 当前交付 <code>{current.result.turn_id}</code></div>
    <p>{previous && "有派工沿用了旧稿意见，对比也包含派工前的变动。"}这里显示两稿之间的全部变化，具体采纳情况请对照派工清单和正文。</p>
    <Suspense fallback={<span role="status">正在整理变更…</span>}>
      <ResultChanges before={before} current={current} />
    </Suspense>
  </section>;
}
