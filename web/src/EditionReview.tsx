import { lazy, Suspense, useId, useMemo, useState } from "react";
import { ArrowRightIcon, ChevronDownIcon, MagnifyingGlassIcon } from "@radix-ui/react-icons";
import { CollaborationIcon } from "./CollaborationIcon";
import { EditionUsage } from "./EditionUsage";
import { RevisionDesk } from "./RevisionDesk";
import type { ResultThread } from "./resultThreadModel";
import "./edition-review.css";

type Props = {
  token: string; workspace: string; threads: ResultThread[]; incomplete: boolean; disabled: boolean;
  onOpen: (thread: ResultThread) => void;
  onSubmitting?: (active: boolean) => void;
};
type Message = ResultThread["messages"][number];
const Source = lazy(() => import("./ResultThreadSource").then(module => ({ default: module.ResultThreadSource })));
const format = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
const filters = ["全部", "待答复", "待确认", "已采纳", "已结束"] as const;
type Filter = typeof filters[number];
const kinds = {
  question: { label: "提问", icon: "ask_author", state: "待答复" },
  followup: { label: "追问", icon: "followup_thread", state: "待答复" },
  reply: { label: "答复", icon: "reply_thread", state: "待确认" },
  accept: { label: "采纳意见", icon: "accept_thread", state: "已采纳" },
  close: { label: "结束协商", icon: "close_thread", state: "已结束" },
} as const;
const byline = (who: ResultThread["binding"]["reader"]) =>
  (who.team_name.trim() || who.team_id) + " · " + (who.agent_name.trim() || who.agent_id);
const normalize = (value: string) => value.normalize("NFKC").toLowerCase();

// Start with the latest question and show only its direct answer and disposition.
// In particular an unanswered follow-up must not inherit the previous answer.
function describe(thread: ResultThread) {
  const { binding: { reader }, messages } = thread;
  const last = messages.at(-1)!;
  let start = messages.length - 1;
  while (start > 0 && messages[start].kind !== "question" && messages[start].kind !== "followup") start--;
  const label = byline(reader);
  return {
    thread, label, start, state: kinds[last.kind].state,
    reader: normalize([label, reader.team_id, reader.agent_id, reader.session_id, thread.binding.reader_turn].join(" ")),
    contents: messages.map(message => normalize(message.text)),
  };
}

export function EditionReview(props: Props) {
  const binding = props.threads[0]?.binding;
  if (!binding) return <p role="status">{props.incomplete ? "本稿暂无可核对的协商。" : "这份稿件还没有协商。"}</p>;
  const { publisher, published_turn, result_id } = binding;
  return <Review key={JSON.stringify([props.token, props.workspace, publisher.team_id,
    publisher.agent_id, publisher.session_id, result_id, published_turn])} {...props} />;
}

function Review({ token, workspace, threads, incomplete, disabled, onOpen, onSubmitting }: Props) {
  const [filter, setFilter] = useState<Filter>("全部");
  const [search, setSearch] = useState("");
  const query = normalize(search.trim());
  const { publisher, published_turn, result_id } = threads[0].binding;
  const { rows, teams, messages, counts, labels, sessions } = useMemo(() => {
    const rows = threads.map(describe);
    const teams = new Set<string>();
    const labels = new Map<string, number>();
    const sessions = new Map<string, number>();
    const counts = new Map<Filter, number>([["全部", rows.length]]);
    let messages = 0;
    for (const { thread, label, state } of rows) {
      const { team_id, session_id } = thread.binding.reader;
      teams.add(team_id);
      sessions.set(session_id, (sessions.get(session_id) ?? 0) + 1);
      messages += thread.messages.length;
      counts.set(state, (counts.get(state) ?? 0) + 1);
      labels.set(label, (labels.get(label) ?? 0) + 1);
    }
    return { rows, teams: teams.size, messages, counts, labels, sessions };
  }, [threads]);
  const visible = rows.filter(row => (filter === "全部" || filter === row.state) &&
    (!query || row.reader.includes(query) || row.contents.some(text => text.includes(query))));
  return <div className="er-review">
    <div className="er-byline">
      <strong title={publisher.session_id}>作者 · <bdi>{byline(publisher)}</bdi></strong>
      <details>
        <summary>稿次 {result_id.split(".").at(-1)!.slice(-12)}</summary>
        <div>稿件编号 <code>{result_id}</code></div>
        <div>发布轮次 <code>{published_turn}</code></div>
      </details>
    </div>
    <div className="er-totals">{teams} 个读者团队 · {threads.length} 条协商 · {messages} 条消息</div>
    {incomplete && <p className="er-incomplete" role="status">部分协商无法核对，以下统计只含可核对的记录。</p>}
    {onSubmitting && <RevisionDesk token={token} workspace={workspace} threads={threads} disabled={disabled}
      onSubmitting={onSubmitting} onOpen={onOpen} />}
    <EditionUsage token={token} workspace={workspace} threads={threads} incomplete={incomplete} disabled={disabled} />
    <div className="er-tools">
      <div role="group" aria-label="按协商状态筛选" className="er-filters">
        {filters.map(name => <button type="button" key={name} className="er-button" aria-pressed={name === filter}
          onClick={() => setFilter(name)}>{name} {counts.get(name) ?? 0}</button>)}
      </div>
      <label className="er-search">
        <MagnifyingGlassIcon aria-hidden="true" />
        <input type="search" aria-label="搜索读者或协商内容" placeholder="搜索团队、角色或原文"
          value={search} onChange={event => setSearch(event.target.value)} />
      </label>
    </div>
    {(filter !== "全部" || query) && <div className="er-match">
      <span role="status">{visible.length ? "找到 " + visible.length + " 条协商" : "没有匹配的协商。"}</span>
      <button type="button" className="er-button" onClick={() => { setFilter("全部"); setSearch(""); }}>清除筛选</button>
    </div>}
    {visible.map(row => {
      const { thread } = row;
      const { reader, reader_turn } = thread.binding;
      const identity = sessions.get(reader.session_id)! > 1 ? "turn" : labels.get(row.label)! > 1 ? "session" : undefined;
      return <ReviewThread key={JSON.stringify([thread.id, reader.team_id, reader.agent_id, reader.session_id,
        reader_turn, thread.messages.at(-1)!.id])} row={row} query={query}
        identity={identity} token={token} workspace={workspace}
        disabled={disabled} onOpen={onOpen} />;
    })}
  </div>;
}

function ReviewThread({ row, query, identity, token, workspace, disabled, onOpen }:
  Pick<Props, "token" | "workspace" | "disabled" | "onOpen"> & {
    row: ReturnType<typeof describe>; query: string; identity?: "turn" | "session";
  }) {
  const [history, setHistory] = useState<{ query: string; open: boolean }>();
  const [source, setSource] = useState(false);
  const heading = useId(), log = useId(), evidence = useId();
  const { thread, label, start, state } = row;
  const { messages, binding } = thread;
  const expanded = history?.query === query ? history.open :
    !!query && row.contents.some((text, index) => index < start && text.includes(query));
  const action = state === "待答复" ? "去答复" : state === "待确认" ? "去确认" : "查看原协商";
  return <article aria-labelledby={heading} className="er-thread">
    <header>
      <strong id={heading} title={binding.reader.session_id}><bdi>{label}</bdi>
        {identity === "session" && <small> · 会话 <bdi>{binding.reader.session_id}</bdi></small>}
        {identity === "turn" && <small> · 读取轮次 <bdi>{binding.reader_turn}</bdi></small>}
      </strong>
      <span className="er-state" data-pending={state === "待答复" || state === "待确认"}>{state}</span>
      <button type="button" className="er-button er-action" disabled={disabled} onClick={() => onOpen(thread)}>
        {action}<ArrowRightIcon aria-hidden="true" />
      </button>
    </header>
    <ol className="er-log" id={log}>
      {(expanded ? messages : messages.slice(start)).map(message => <Entry key={message.id} message={message} />)}
    </ol>
    <div className="er-links">
      {start > 0 && <button className="er-button er-history" type="button" aria-expanded={expanded}
        aria-controls={log} onClick={() => setHistory({ query, open: !expanded })}>
        <ChevronDownIcon aria-hidden="true" />{expanded ? "收起前文" : "查看前 " + start + " 条消息"}
      </button>}
      <button className="er-button" type="button" aria-expanded={source} aria-controls={source ? evidence : undefined}
        disabled={disabled && !source} onClick={() => setSource(!source)}>
        <CollaborationIcon action="read_thread" size={14} />提问时的稿件与记忆
      </button>
    </div>
    {source && <div id={evidence}><Suspense fallback={<span role="status">正在打开提问依据…</span>}>
      <Source token={token} workspace={workspace} binding={binding} />
    </Suspense></div>}
  </article>;
}

function Entry({ message }: { message: Message }) {
  const { kind, from, at, scientific_workflow, text } = message;
  const { label, icon } = kinds[kind];
  return <li data-side={from}>
    <div className="er-speaker">
      <CollaborationIcon action={icon} size={15} />
      <span>{from === "reader" ? "读者" : "作者"} · {label}</span>
      {scientific_workflow && <small>科研工作流</small>}
      <time dateTime={at} title={at}>{format.format(new Date(at))}</time>
    </div>
    <p dir="auto">{text.trim() ? text : kind === "accept" ? "已采纳。" : "协商已结束。"}</p>
  </li>;
}
