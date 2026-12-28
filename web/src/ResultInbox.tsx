import { createContext, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { BellIcon, ChevronRightIcon, ClockIcon, ExclamationTriangleIcon, ReloadIcon, StarFilledIcon, StarIcon } from "@radix-ui/react-icons";
import { CollaborationIcon } from "./CollaborationIcon";
import { useEditions } from "./EditionScope";
import { editionFor, editionGroups } from "./editionModel";
import { inboxTarget, type InboxItem, type OrganizeInbox, type ResultInboxSummary } from "./resultInboxModel";
import { reminderState, reminderTime, sortInbox, useInboxClock, type InboxAction } from "./inboxSchedule";
import "./result-inbox.css";

type Props = {
  summary: ResultInboxSummary; locked: boolean; loading: boolean;
  current?: InboxItem;
  organize?: OrganizeInbox;
  refresh: () => void; onOpen: (item: InboxItem) => void;
};
const filters = ["全部", "待答复", "待确认", "稍后"] as const;
function useInboxView() {
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState<typeof filters[number]>("全部");
  const [team, setTeam] = useState("");
  const [order, setOrder] = useState<"newest" | "oldest">("newest");
  const [grouped, setGrouped] = useState(false);
  return { open, setOpen, filter, setFilter, team, setTeam, order, setOrder, grouped, setGrouped };
}
const InboxView = createContext<ReturnType<typeof useInboxView> | undefined>(undefined);

// Switching from chat to a team remounts the sidebar. Keep only the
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

function teamNames(items: InboxItem[]) {
  const teams = new Map<string, string>();
  for (const item of items) {
    const { team_id, team_name } = inboxTarget(item);
    teams.set(team_id, team_name.trim() || team_id);
  }
  const byName = new Map<string, number>();
  for (const label of teams.values()) byName.set(label, (byName.get(label) ?? 0) + 1);
  return [...teams].map(([id, label]) => ({ id, label: byName.get(label)! > 1 ? label + " · " + id : label }))
    .sort((a, b) => a.label.localeCompare(b.label, "zh-CN"));
}

const presets = [["15m", "15 分钟后"], ["1h", "1 小时后"], ["tomorrow", "明早 9 点"]] as const;
function ReminderPicker({ id, busy, choose, close }: {
  id: string; busy: boolean; choose: (value: string) => void; close: () => void;
}) {
  const [value, setValue] = useState("");
  const [error, setError] = useState("");
  const first = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => { first.current?.focus(); }, []);
  function select(raw: string) {
    setError("");
    try { choose(reminderTime(raw, Date.now())); }
    catch (reason) { setError(reason instanceof Error ? reason.message : "请选择未来的提醒时间。"); }
  }
  return <div role="group" aria-label="选择提醒时间" id={id} className="pr-inbox-picker"
    onKeyDown={event => {
      if (event.key === "Escape") { event.stopPropagation(); close(); }
    }}>
    {presets.map(([key, label], index) => <button type="button" key={key} ref={index === 0 ? first : undefined}
      disabled={busy} onClick={() => select(key)}>{label}</button>)}
    <label>自选时间（本地）
      <input type="datetime-local" value={value} disabled={busy} aria-invalid={!!error}
        onChange={event => { setValue(event.target.value); setError(""); }}
        onKeyDown={event => { if (event.key === "Enter") { event.preventDefault(); select(value); } }} />
    </label>
    {error && <p role="alert">{error}</p>}
    <button type="button" disabled={!value || busy} onClick={() => select(value)}>设置提醒</button>
    <button type="button" onClick={close}>取消</button>
    <p>在项目内提醒，不会自动派工。</p>
  </div>;
}

export function ResultInbox(props: Props) {
  return props.summary.enabled ? <Inbox key={props.summary.workspace} {...props} /> : null;
}

// Only the collapsed project uses this clock. Expand the list without
// changing conversations or opening a draft.
export function ResultInboxShortcut({ items, expand, locked }: {
  items: InboxItem[]; expand: () => void; locked: boolean;
}) {
  const view = useContext(InboxView);
  const now = useInboxClock(items);
  const count = items.filter(item => {
    const state = reminderState(item, now);
    return state === "due" || (state === "normal" && item.priority);
  }).length;
  if (!count || !view) return null;
  const label = "查看 " + count + " 条优先或到期的协商";
  return <button type="button" className="pr-inbox-shortcut" disabled={locked}
    aria-label={label} title={label} onClick={() => {
      view.setTeam("");
      view.setFilter("全部");
      view.setOpen(true);
      expand();
    }}>
    <BellIcon aria-hidden="true" /><span aria-live="polite">{count}</span>
  </button>;
}

function Inbox({ summary, locked, loading, refresh, onOpen, current, organize }: Props) {
  const id = useId();
  const fallback = useInboxView();
  const { open, setOpen, filter, setFilter, team, setTeam, order, setOrder, grouped, setGrouped } = useContext(InboxView) ?? fallback;
  const editions = useEditions();
  const byEdition = !!editions && grouped;
  const { items, incomplete } = summary;
  const now = useInboxClock(items);
  const [picker, setPicker] = useState("");
  const opener = useRef<HTMLButtonElement | null>(null);
  const [saving, setSaving] = useState(false);
  const sending = useRef(false);
  const [notice, setNotice] = useState<{ message: string; text: string; error?: boolean }>();
  const teams = useMemo(() => teamNames(items), [items]);
  const activeTeam = teams.some(t => t.id === team) ? team : "";
  const busy = locked || loading || saving;
  function reset() { setPicker(""); setNotice(undefined); }
  function closePicker() { setPicker(""); opener.current?.focus(); }
  useEffect(() => {
    if (!notice || notice.error) return;
    const timeout = window.setTimeout(() => setNotice(undefined), 4_000);
    return () => window.clearTimeout(timeout);
  }, [notice]);
  async function save(item: InboxItem, action: InboxAction, when?: string) {
    if (!organize || busy || sending.current) return;
    sending.current = true;
    setSaving(true);
    setNotice(undefined);
    try {
      if (when) await organize(item, action, when);
      else await organize(item, action);
      setPicker("");
      const text = when ? date.format(new Date(when)) + " 在项目内提醒。" :
        action === "resume" ? (reminderState(item, Date.now()) === "due" ? "已清除提醒。" : "已恢复到待办列表。") :
          action === "prioritize" ? "已标为优先处理。" : "已取消优先。";
      setNotice({ message: item.message_id, text });
    } catch (reason) {
      setNotice({ message: item.message_id, error: true,
        text: reason instanceof Error && reason.message || "未能保存，请刷新协商收件箱后重试。" });
    } finally { sending.current = false; setSaving(false); }
  }
  const list = useRef<HTMLUListElement>(null);
  const selected = useRef<HTMLLIElement>(null);
  useLayoutEffect(() => {
    const area = list.current, row = selected.current;
    if (!area || !row) return;
    const bounds = area.getBoundingClientRect(), item = row.getBoundingClientRect();
    if (item.bottom > bounds.bottom) area.scrollTop += item.bottom - bounds.bottom;
    else if (item.top < bounds.top) area.scrollTop -= bounds.top - item.top;
  }, [current, open, filter, activeTeam, order, byEdition]);
  useLayoutEffect(() => {
    if (team && !activeTeam && !incomplete) setTeam("");
  }, [team, activeTeam, incomplete, setTeam]);
  if (!open && !items.length && !incomplete) return null;
  const laterOnly = filter === "稍后";
  const eligible: InboxItem[] = [];
  let answer = 0, confirm = 0, postponed = 0, dueCount = 0, pending = 0, returned = false;
  // The collapsed counts cover all teams. The open list and reminder links
  // honor the selected recipient, even when several teams share a name.
  for (const item of items) {
    const state = reminderState(item, now);
    const later = state === "later";
    if (later) postponed++;
    else if (item.kind === "reply") confirm++;
    else answer++;
    if (state === "due") dueCount++;
    if (!open || (activeTeam && inboxTarget(item).team_id !== activeTeam)) continue;
    if (later) pending++;
    if (laterOnly && state === "due") returned = true;
    if (laterOnly === later && (laterOnly || filter === "全部" || status(item) === filter)) eligible.push(item);
  }
  const shown = sortInbox(eligible, now, order);
  return <div className="pr-inbox">
    <button className="pr-inbox-toggle" type="button" aria-expanded={open} aria-controls={open ? id : undefined}
      onClick={() => { reset(); setOpen(!open); }}>
      <span><CollaborationIcon action="result_threads" size={14} />协商收件箱</span>
      <span>
        {incomplete && <ExclamationTriangleIcon aria-label="记录不全" />}
        <span>待答复 {answer}</span> <span>待确认 {confirm}</span>
        {!!postponed && <span>稍后 {postponed}</span>}
        {!!dueCount && <span className="pr-inbox-due" aria-live="polite"><BellIcon aria-hidden="true" />到期 {dueCount}</span>}
        <ChevronRightIcon className="pr-inbox-arrow" aria-hidden="true" />
      </span>
    </button>
    {open && <section id={id} aria-label="待处理的成果协商" aria-busy={loading || saving}>
      <div className="pr-inbox-tools" role="group" aria-label="筛选协商">
        {filters.map(value => value === "稍后" && !postponed && !laterOnly ? null :
          <button type="button" key={value} aria-pressed={value === filter}
            onClick={() => { reset(); setFilter(value); }}>{value}</button>)}
        <button type="button" disabled={busy} onClick={() => { reset(); refresh(); }} aria-label="刷新协商收件箱" title="刷新协商收件箱">
          <ReloadIcon aria-hidden="true" />
        </button>
      </div>
      {(teams.length > 1 || !!activeTeam || (!laterOnly && items.length > 1) || (editions && !!items.length)) &&
        <div className="pr-inbox-order">
        {(teams.length > 1 || !!activeTeam) && <select aria-label="按负责团队筛选" value={activeTeam}
          onChange={event => { reset(); setTeam(event.target.value); }}>
          <option value="">全部团队</option>
          {teams.map(t => <option key={t.id} value={t.id}>{t.label}</option>)}
        </select>}
        {!laterOnly && items.length > 1 && <select aria-label="协商时间排序" title="优先和到期的待办排在前面" value={order}
          onChange={event => { reset(); setOrder(event.target.value === "oldest" ? "oldest" : "newest"); }}>
          <option value="newest">最新在前</option><option value="oldest">等待最久</option>
        </select>}
        {editions && !!items.length && <button type="button" aria-pressed={byEdition}
          title="按原稿和发布轮次合并显示待办" onClick={() => { reset(); setGrouped(!grouped); }}>按稿件</button>}
      </div>}
      {incomplete && <p role="status">部分协商无法核对，请刷新。</p>}
      {loading && <p role="status">正在核对协商…</p>}
      {saving && <p role="status">正在保存…</p>}
      {notice && items.some(item => item.message_id === notice.message) &&
        <p role={notice.error ? "alert" : "status"}>{notice.text}</p>}
      {returned && <button type="button" className="pr-inbox-link" onClick={() => { reset(); setFilter("全部"); }}>
        <BellIcon aria-hidden="true" />已有提醒到期，查看待办
      </button>}
      {!loading && !incomplete && !shown.length && !returned && <p role="status">
        {laterOnly ? "暂无稍后提醒。" : items.length && filter !== "全部" ? "暂无" + filter + "的协商。" : "当前没有待处理的协商。"}
      </p>}
      {!!shown.length && byEdition && <>
        <p>按当前筛选分组，点开查看本稿的全部协商。</p>
        <ul ref={list}>{editionGroups(shown).map(group => {
          const first = group[0];
          const author = name(first.publisher);
          const edition = first.result_id.split(".").at(-1)!.slice(-10);
          const active = current && group.some(item => current.tunnel_id === item.tunnel_id && current.message_id === item.message_id);
          const confirmations = group.filter(item => item.kind === "reply").length;
          const teams = new Set(group.map(item => item.reader.team_id)).size;
          const due = group.some(item => reminderState(item, now) === "due");
          const priority = group.some(item => item.priority);
          const status = "待答复 " + (group.length - confirmations) + " · 待确认 " + confirmations;
          return <li key={first.tunnel_id} ref={active ? selected : undefined}>
            <button className="pr-inbox-item pr-inbox-edition" type="button" disabled={busy}
              aria-current={active ? "location" : undefined}
              aria-label={"查看" + author + "稿次 " + edition + " 的全部协商，" + status +
                (due ? "，已到期" : "") + (priority ? "，优先" : "")}
              onClick={() => editions(editionFor(summary.workspace, first))}>
              <CollaborationIcon action="result_threads" size={15} />
              <span>
                <strong>{priority && <StarFilledIcon aria-hidden="true" />}<bdi title={author}>{author}</bdi>
                  {due && <span>已到期</span>}</strong>
                <span>{status}</span>
                <small><bdi title={first.result_id}>稿次 {edition}</bdi>{teams} 个读者团队</small>
              </span>
            </button>
          </li>;
        })}</ul>
      </>}
      {!!shown.length && !byEdition && <ul ref={list}>{shown.map(item => {
        const active = current?.tunnel_id === item.tunnel_id && current.message_id === item.message_id;
        const target = name(inboxTarget(item));
        const from = name(item.kind === "reply" ? item.publisher : item.reader);
        const edition = item.result_id.split(".").at(-1)!.slice(-10);
        const at = new Date(item.at);
        const key = JSON.stringify([item.tunnel_id, item.message_id, item.reminder_revision]);
        const priority = item.priority ? "取消优先" : "优先处理";
        const prompt = item.remind_at ? "调整提醒" : "稍后提醒";
        const suffix = " " + target + "，稿次 " + edition;
        const resume = laterOnly ? "提前恢复" : "清除提醒";
        return <li key={item.tunnel_id + "/" + item.message_id} ref={active ? selected : undefined}>
          <button className="pr-inbox-item" type="button" disabled={busy} onClick={() => onOpen(item)}
            aria-current={active ? "location" : undefined}
            aria-label={"打开" + target + "的" + status(item) + "协商，来自" + from + "的" + verb[item.kind] +
              "，稿次 " + edition + "，" + date.format(at) + (item.priority ? "，优先" : "")}>
            <CollaborationIcon action={action[item.kind]} size={15} />
            <span>
              <strong>{item.priority && !organize && <StarFilledIcon aria-label="优先" />}
                <bdi title={target}>{target}</bdi><span>{status(item)}</span></strong>
              <span><span>{verb[item.kind]}来自</span><bdi title={from}>{from}</bdi></span>
              <small><bdi title={item.result_id}>稿次 {edition}</bdi>
                <time dateTime={item.at} title={at.toLocaleString("zh-CN")}>{date.format(at)}</time></small>
            </span>
          </button>
          {organize && <div className="pr-inbox-actions">
            <button type="button" disabled={busy} title={priority} aria-label={priority + suffix}
              aria-pressed={!!item.priority} onClick={() => void save(item, item.priority ? "unprioritize" : "prioritize")}>
              {item.priority ? <StarFilledIcon aria-hidden="true" /> : <StarIcon aria-hidden="true" />}
            </button>
            <button type="button" disabled={busy} title={prompt} aria-label={prompt + suffix}
              aria-expanded={picker === key} aria-controls={picker === key ? id + "-picker" : undefined}
              onClick={event => {
                setNotice(undefined);
                opener.current = event.currentTarget;
                setPicker(picker === key ? "" : key);
              }}><ClockIcon aria-hidden="true" /></button>
          </div>}
          {item.remind_at && reminderState(item, now) !== "normal" && <div className="pr-inbox-reminder">
            <time dateTime={item.remind_at} title={new Date(item.remind_at).toLocaleString("zh-CN")}>
              {laterOnly ? "提醒 " : "已到期 "}{date.format(new Date(item.remind_at))}
            </time>
            {organize && <button type="button" disabled={busy} aria-label={resume + suffix}
              onClick={() => void save(item, "resume")}>{resume}</button>}
          </div>}
          {organize && picker === key && <ReminderPicker key={key} id={id + "-picker"} busy={busy}
            choose={when => void save(item, "snooze", when)} close={closePicker} />}
        </li>;
      })}</ul>}
      {filter === "全部" && !!pending && <button className="pr-inbox-link" type="button"
        onClick={() => { reset(); setFilter("稍后"); }}><ClockIcon aria-hidden="true" />查看稍后 {pending}</button>}
    </section>}
  </div>;
}
