import { createContext, useContext, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { ChevronRightIcon, ExclamationTriangleIcon, ReloadIcon } from "@radix-ui/react-icons";
import { CollaborationIcon } from "./CollaborationIcon";
import { inboxTarget, type InboxItem, type ResultInboxSummary } from "./resultInboxModel";
import "./result-inbox.css";

type Props = {
  summary: ResultInboxSummary; locked: boolean; loading: boolean;
  current?: InboxItem;
  refresh: () => void; onOpen: (item: InboxItem) => void;
};
const filters = ["全部", "待答复", "待确认"] as const;
function useInboxView() {
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState<typeof filters[number]>("全部");
  return { open, setOpen, filter, setFilter };
}
const InboxView = createContext<ReturnType<typeof useInboxView> | undefined>(undefined);

// Switching from chat to a team remounts the sidebar. Keep only the two
// display preferences for this project, never a copy of its messages.
export function ResultInboxScope({ children }: { children: ReactNode }) {
  const view = useInboxView();
  return <InboxView.Provider value={view}>{children}</InboxView.Provider>;
}
const action = { question: "ask_author", followup: "followup_thread", reply: "reply_thread" } as const;
const verb = { question: "提问", followup: "追问", reply: "答复" };
const date = new Intl.DateTimeFormat("zh-CN", { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit" });
function status(item: InboxItem) { return item.kind === "reply" ? "待确认" : "待答复"; }
function name(who: InboxItem["reader"]) {
  return (who.team_name.trim() || who.team_id) + " · " + (who.agent_name.trim() || who.agent_id);
}

export function ResultInbox(props: Props) {
  return props.summary.enabled ? <Inbox key={props.summary.workspace} {...props} /> : null;
}

function Inbox({ summary, locked, loading, refresh, onOpen, current }: Props) {
  const id = useId();
  const fallback = useInboxView();
  const { open, setOpen, filter, setFilter } = useContext(InboxView) ?? fallback;
  const list = useRef<HTMLUListElement>(null);
  const selected = useRef<HTMLLIElement>(null);
  useLayoutEffect(() => {
    const area = list.current, row = selected.current;
    if (!area || !row) return;
    const bounds = area.getBoundingClientRect(), item = row.getBoundingClientRect();
    if (item.bottom > bounds.bottom) area.scrollTop += item.bottom - bounds.bottom;
    else if (item.top < bounds.top) area.scrollTop -= bounds.top - item.top;
  }, [current, open, filter]);
  const { items, incomplete } = summary;
  if (!open && !items.length && !incomplete) return null;
  const confirm = items.filter(item => item.kind === "reply").length;
  const answer = items.length - confirm;
  const shown = filter === "全部" ? items : items.filter(item => status(item) === filter);
  const busy = locked || loading;
  return <div className="pr-inbox">
    <button className="pr-inbox-toggle" type="button" aria-expanded={open} aria-controls={open ? id : undefined}
      onClick={() => setOpen(!open)}>
      <span><CollaborationIcon action="result_threads" size={14} />协商收件箱</span>
      <span>
        {incomplete && <ExclamationTriangleIcon aria-label="记录不全" />}
        <span>待答复 {answer}</span> <span>待确认 {confirm}</span>
        <ChevronRightIcon className="pr-inbox-arrow" aria-hidden="true" />
      </span>
    </button>
    {open && <section id={id} aria-label="待处理的成果协商" aria-busy={loading}>
      <div className="pr-inbox-tools" role="group" aria-label="筛选协商">
        {filters.map(value => <button type="button" key={value} aria-pressed={value === filter}
          onClick={() => setFilter(value)}>{value}</button>)}
        <button type="button" disabled={busy} onClick={() => refresh()} aria-label="刷新协商收件箱" title="刷新协商收件箱">
          <ReloadIcon aria-hidden="true" />
        </button>
      </div>
      {incomplete && <p role="status">部分协商无法核对，请刷新。</p>}
      {loading && <p role="status">正在核对协商…</p>}
      {!loading && !incomplete && !shown.length && <p role="status">
        {items.length ? "暂无" + filter + "的协商。" : "当前没有待处理的协商。"}
      </p>}
      {!!shown.length && <ul ref={list}>{shown.map(item => {
        const active = current?.tunnel_id === item.tunnel_id && current.message_id === item.message_id;
        const target = name(inboxTarget(item));
        const from = name(item.kind === "reply" ? item.publisher : item.reader);
        const edition = item.result_id.split(".").at(-1)!.slice(-10);
        const at = new Date(item.at);
        return <li key={item.tunnel_id + "/" + item.message_id} ref={active ? selected : undefined}>
          <button className="pr-inbox-item" type="button" disabled={busy} onClick={() => onOpen(item)}
            aria-current={active ? "location" : undefined}
            aria-label={"打开" + target + "的" + status(item) + "协商，来自" + from + "的" + verb[item.kind] +
              "，稿次 " + edition + "，" + date.format(at)}>
            <CollaborationIcon action={action[item.kind]} size={15} />
            <span>
              <strong><bdi title={target}>{target}</bdi><span>{status(item)}</span></strong>
              <span><span>{verb[item.kind]}来自</span><bdi title={from}>{from}</bdi></span>
              <small><bdi title={item.result_id}>稿次 {edition}</bdi>
                <time dateTime={item.at} title={at.toLocaleString("zh-CN")}>{date.format(at)}</time></small>
            </span>
          </button>
        </li>;
      })}</ul>}
    </section>}
  </div>;
}
