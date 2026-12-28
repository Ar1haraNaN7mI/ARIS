import { useDeferredValue, useEffect, useMemo, useRef, useState, type CSSProperties, type Dispatch, type SetStateAction } from "react";
import { ArchiveIcon, BarChartIcon, ChatBubbleIcon, ChevronLeftIcon, ChevronRightIcon, DotsHorizontalIcon, DrawingPinFilledIcon, MagnifyingGlassIcon, Pencil2Icon, PlusIcon, ReloadIcon, ResetIcon, StackIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { isRunningState } from "./events";
import type { Bootstrap, SessionSummary, ConversationChange } from "./types";
import type { Team, ModelProfile } from "./teamTypes";
import type { WriteFocus } from "./memoryWriteFocus";
import type { PeerMeta } from "./peerSources";
import type { ProposalReviewTarget } from "./proposalReviews";
import type { ReviewPointer } from "./settings/reviewCheck";
import type { ResultAuthorTarget, ResultReadTarget } from "./resultNavigation";
import { conversationAgents, isAdminOnly, progressAgents } from "./teamConversationModel";
import { ModelGlyph } from "./ProcessRelay";
import { ProjectActions } from "./ProjectActions";
import { ConversationMenu } from "./ConversationMenu";
import { invalidateAttention, useProjectAttention, type AttentionState } from "./projectAttention";
import { ConversationAttention, ProjectAttentionPanel } from "./ProjectAttentionPanel";
import { ResultInbox, ResultInboxShortcut } from "./ResultInbox";
import { inboxTarget, type InboxItem, type ThreadLocator } from "./resultInboxModel";
import "./ProjectSidebar.css";

type Kind = "team" | "chat";
export type Destination = {
  kind: Kind; id?: string | null;
  origin?: {
    session?: string; agent?: string; assistant?: string;
    memoryCheck?: {
      id: string; version: number; updated_at: string; turn_id: string; seenVersion: number;
      review?: ReviewPointer;
    };
    write?: WriteFocus;
    resultAuthor?: ResultAuthorTarget;
    resultRead?: ResultReadTarget;
    resultInbox?: { workspace: string; item: ThreadLocator };
    dependencies?: { workspace: string; revision?: string; roles: { agent_id: string; session_id: string }[] };
    tunnel?: string; message?: string; related?: string; evidence?: "decision" | "cowork_result";
    review?: { turn: string; source: PeerMeta };
    proposalReview?: { turn: string; target: ProposalReviewTarget };
    draftInvitation?: { target: ProposalReviewTarget; profile: string; workspace: string; focus: string };
    branchDraft?: { workspace: string; text: string };
    dispatch?: { id: string; turn: string };
  };
};
export type ProjectNavigation = {
  busy: boolean;
  expanded: Record<string, boolean>;
  setExpanded: Dispatch<SetStateAction<Record<string, boolean>>>;
  open: (token: string, path: string, target?: Destination, name?: string, signal?: AbortSignal) => Promise<void>;
};
type Project = { path: string; name: string; parent: string; available: boolean };
type Entry = {
  id: string; kind: Kind; name: string; at: string | null; status?: string | null;
  pinned?: boolean; archived?: boolean; team?: Team;
};
type Props = {
  data?: Bootstrap;
  navigation?: ProjectNavigation;
  mode: Kind;
  busy: boolean;
  loading?: boolean;
  teams?: Team[];
  profiles?: ModelProfile[];
  sessions?: SessionSummary[];
  selected?: string;
  agent?: string;
  currentInboxItem?: InboxItem;
  onNew: () => void;
  onSelect: (id: string, agent?: string) => void;
  onChange?: (kind: Kind, id: string, change: ConversationChange) => void;
};

function sortEntries(a: Entry, b: Entry) {
  return Number(!!b.pinned) - Number(!!a.pinned)
    || (Date.parse(b.at ?? "") || 0) - (Date.parse(a.at ?? "") || 0);
}

const isBusy = (row: Entry) => isRunningState(row.status) || ["planning", "cancelling"].includes(row.status || "");

function timeLabel(at: string | null) {
  if (!at) return "";
  const date = new Date(at);
  if (Number.isNaN(date.getTime())) return "";
  if (date.toDateString() === new Date().toDateString())
    return date.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
  return date.toLocaleDateString("zh-CN", { month: "numeric", day: "numeric" });
}

function currentEntries({ teams, sessions, mode }: Pick<Props, "teams" | "sessions" | "mode">, history: Entry[]) {
  const rows: Entry[] = mode === "chat" ? history.filter(row => row.kind === "team" && !row.archived) : [];
  for (const team of teams ?? []) {
    if (team.archived) continue;
    rows.push({ kind: "team", id: team.id, name: team.name, status: team.status, team,
      pinned: team.pinned,
      at: [team.events.at(-1)?.at, team.messages?.at(-1)?.at, team.created_at].filter(Boolean).sort().at(-1) ?? null });
  }
  for (const session of sessions ?? []) {
    if (!session.archived) rows.push({ kind: "chat", id: session.id, name: session.name || "新会话",
      at: session.updated_at, status: session.state, pinned: session.pinned });
  }
  return rows.sort(sortEntries);
}

function FolderGroup({ project, query, duplicate, go, archive, showArchive, attention, ...props }: Props & {
  project: Project; query: string; duplicate: boolean; go: (path: string, target: Destination) => void;
  archive: boolean; showArchive: (path?: string) => void;
  attention?: AttentionState;
}) {
  const { data, mode, navigation, selected, agent, onSelect, profiles = [], teams, sessions } = props;
  const { path, name, available, parent } = project;
  const active = path === data?.workspace;
  const [history, setHistory] = useState<Entry[]>();
  const [error, setError] = useState("");
  const [menu, setMenu] = useState<{ entry: Entry; anchor: HTMLButtonElement }>();
  const [restoring, setRestoring] = useState(false);
  const [restoreError, setRestoreError] = useState("");
  const [revision, retry] = useState(0);
  const [localExpanded, setLocalExpanded] = useState(active);
  const expanded = navigation ? (navigation.expanded[path] ?? active) : localExpanded;
  const open = expanded || !!query;
  const locked = props.busy || !!navigation?.busy || restoring;
  const read = !!navigation && open && available && (archive || !active || mode === "chat");
  const token = data?.token;
  const currentRow = useRef<HTMLButtonElement>(null);
  const folder = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (active && !query) (currentRow.current ?? folder.current)?.scrollIntoView?.({ block: "nearest" });
  }, [active, selected, agent, expanded]);
  useEffect(() => {
    if (!read || !token) return;
    const abort = new AbortController();
    setError("");
    void rpc<{ conversations: Entry[] }>(token, "projects/history", archive ? { path, all: true } : { path }, abort.signal)
      .then(result => { if (!abort.signal.aborted) setHistory(result.conversations ?? []); })
      .catch(reason => { if (!abort.signal.aborted) setError(errorText(reason)); });
    return () => abort.abort();
  }, [read, token, path, revision, archive]);

  const rows = useMemo(() => active && !archive
    ? currentEntries({ teams, sessions, mode }, history ?? [])
    : (history ?? []).filter(item => !!item.archived === archive).sort(sortEntries),
    [active, mode, teams, sessions, history, archive]);
  const affected = attention?.summary?.conversations;
  const inbox = active && navigation && available && !archive && !query &&
    attention?.summary?.result_inbox?.workspace === path && attention.summary.result_inbox.enabled
    ? attention.summary.result_inbox : undefined;
  const markers = useMemo(() => affected && new Map(affected.map(row => [row.kind + ":" + row.id, row])), [affected]);
  const matchProject = name.toLowerCase().includes(query);
  const visible = matchProject ? rows : rows.filter(row =>
    [row.name, row.team?.goal, ...row.team?.agents.map(member => member.name) ?? []]
      .some(text => text?.toLowerCase().includes(query)));
  if (query && !matchProject && !visible.length && !archive && (active || history || !available || error)) return null;

  function toggle() {
    if (query) return;
    if (expanded && archive) showArchive(undefined);
    if (!navigation) setLocalExpanded(!expanded);
    else navigation.setExpanded(old => ({ ...old, [path]: !expanded }));
  }
  function toggleArchive() {
    if (!open) toggle();
    setRestoreError("");
    setError("");
    if (!archive) setHistory(undefined);
    showArchive(archive ? undefined : path);
  }
  async function update(row: Entry, change: ConversationChange) {
    if (!token) throw new Error("项目连接已断开");
    const { id, kind } = row;
    const result = await rpc<{ ok: boolean }>(token, "projects/updateConversation", { path, kind, id, ...change });
    if (!result.ok) throw new Error("会话状态未保存，请重试。");
    setHistory(previous => previous?.map(item => item.kind === kind && item.id === id ? { ...item, ...change } : item));
    if (active) {
      if ("archived" in change) invalidateAttention(path);
      props.onChange?.(kind, id, change);
      if (kind === mode && selected === id && "archived" in change && change.archived) props.onNew();
    }
  }
  async function restore(row: Entry) {
    setRestoring(true);
    setRestoreError("");
    try {
      await update(row, { archived: false });
      showArchive(undefined);
    } catch (reason) {
      setRestoreError(errorText(reason));
    } finally {
      setRestoring(false);
    }
  }
  return <section className={'pr-group' + (active ? " current" : "")} aria-label={path}>
    <div className="pr-header">
      <button ref={folder} className="pr-folder" onClick={toggle} title={path} aria-expanded={open}
        disabled={!available} aria-disabled={!!query || !available}>
        <ChevronRightIcon className="pr-arrow" />
        <svg className="pr-folder-icon" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor"
          strokeWidth="1.25" strokeLinejoin="round" aria-hidden>
          <path d="M1.75 4a1.25 1.25 0 0 1 1.25-1.25h3.2l1.65 1.9H13A1.25 1.25 0 0 1 14.25 6v6A1.25 1.25 0 0 1 13 13.25H3A1.25 1.25 0 0 1 1.75 12Z"/>
        </svg>
        <span>{name}{duplicate && <small>{parent}</small>}</span>
      </button>
      {!open && inbox && <ResultInboxShortcut items={inbox.items} locked={locked} expand={toggle} />}
      {active && <button className="pr-compose" title="项目用量" aria-label="项目用量" disabled={locked}
        onClick={() => window.dispatchEvent(new Event("aris-open-project-usage"))}><BarChartIcon /></button>}
      {active && <button className="pr-compose" title="项目记忆" aria-label="项目记忆"
        disabled={locked} onClick={() => window.dispatchEvent(new Event("aris-open-project-memory"))}>
        <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.25" strokeLinejoin="round" aria-hidden>
          <path d="M8 4Q5 2 1.5 3v9.25Q5 11 8 13q3-2 6.5-.75V3Q11 2 8 4Zm0 0v9" />
        </svg>
      </button>}
      {available && navigation && <button className="pr-compose" title="已归档会话" aria-label={'查看 ' + name + ' 的归档'}
        aria-pressed={archive} disabled={locked} onClick={toggleArchive}><ArchiveIcon /></button>}
      {available ? <button className="pr-compose" title="新建会话" aria-label={'在 ' + name + ' 新建会话'}
        disabled={locked} onClick={() => go(path, { kind: mode, id: null })}><Pencil2Icon /></button>
        : <small>未找到</small>}
    </div>
    {available && open && <div className="pr-rows">
      {attention && !archive && !query && <ProjectAttentionPanel workspace={path} state={attention} locked={locked} />}
      {attention && inbox &&
        <ResultInbox summary={inbox} locked={locked} loading={!!attention.inboxLoading}
          current={props.currentInboxItem} refresh={attention.refreshInbox ?? attention.refresh} organize={attention.organizeInbox}
          onOpen={item => {
            const owner = inboxTarget(item);
            go(path, { kind: "team", id: owner.team_id, origin: { session: owner.session_id, agent: owner.agent_id,
              resultInbox: { workspace: path, item } } });
          }} />}
      {archive && <div className="pr-archive-head">
        <button className="pr-retry" onClick={toggleArchive} disabled={locked}><ChevronLeftIcon />返回会话</button>
        <span>已归档</span>
      </div>}
      {restoreError && archive && <div className="pr-error" role="alert">{restoreError}</div>}
      {visible.map((row, index) => {
        if (archive) return <div className="pr-archived" key={row.kind + row.id}>
          {row.kind === "team" ? <StackIcon aria-label="协作会话" /> : <ChatBubbleIcon aria-label="独立聊天" />}
          <span title={row.name}>{row.name}</span>
          <button disabled={locked} aria-label={'恢复 ' + row.name} onClick={() => void restore(row)}>
            <ResetIcon />恢复
          </button>
        </div>;
        const item = row.team;
        const marker = markers?.get(row.kind + ":" + row.id);
        const current = active && row.kind === mode && selected === row.id;
        const members = item && !isAdminOnly(item) ? (item.admin ? conversationAgents(item) : item.agents) : [];
        const progress = members.length && item ? progressAgents(item) : [];
        const running = isBusy(row);
        const showAgents = current || !!query || (rows.length === 1 && !selected);
        const selectedMember = current && members.some(member => agent === member.id);
        return <div className="lp-session-group" key={row.kind + row.id}>
          <div className="pr-entry-wrap">
            <button className={'lp-group-heading pr-entry' + (current && !selectedMember ? " selected" : "")}
              ref={current && !selectedMember ? currentRow : undefined}
              aria-current={current ? "page" : undefined} title={row.name} disabled={locked}
              onContextMenu={event => {
                if (!navigation || locked) return;
                event.preventDefault();
                setMenu({ entry: row, anchor: event.currentTarget });
              }}
              onClick={() => go(path, { kind: row.kind, id: row.id })}>
              {row.kind === "team" ? <StackIcon aria-label="协作会话" /> : <ChatBubbleIcon aria-label="独立聊天" />}
              <span>{row.name}</span>
              {row.pinned && <DrawingPinFilledIcon className="pr-pinned" aria-label="已置顶" />}
              {running && <i className="pr-running" aria-label="执行中" />}
              <small>{progress.length ? progress.filter(member => member.status === "completed").length + "/" + progress.length : timeLabel(row.at)}</small>
            </button>
            {navigation && <button className="pr-more" title="会话操作" disabled={locked}
              aria-label={'管理会话 ' + row.name} aria-haspopup="dialog"
              onClick={event => setMenu({ entry: row, anchor: event.currentTarget })}><DotsHorizontalIcon /></button>}
            {marker && <ConversationAttention workspace={path} name={row.name} item={marker} locked={locked} />}
          </div>
          {showAgents && item && members.map(member => {
            const model = profiles.find(candidate => candidate.id === member.profile_id);
            return <button className={'lp-session-row' + (current && agent === member.id ? " selected" : "")} key={member.id}
              ref={current && agent === member.id ? currentRow : undefined}
              disabled={locked} title={member.name + " · " + (model?.model || member.profile_id)}
              onClick={() => onSelect(item.id, member.id)}>
              <ModelGlyph family={model?.family} />
              <span><strong>{member.session_id === item.admin?.session_id ? "ARIS · 主会话" : (model?.name || member.profile_id) + " · " + member.name}</strong>
                <small>{member.files[0] || "会话/" + member.id}</small></span>
              <i className={"aw-status-dot " + member.status} style={{ "--lane-color": ["#4c92d1", "#8976c4", "#38a38f", "#c29142"][index % 4] } as CSSProperties} />
            </button>;
          })}
        </div>;
      })}
      {error && <button className="pr-hint pr-retry" title={error} onClick={() => retry(n => n + 1)}>读取失败，重试 <ReloadIcon /></button>}
      {!error && !visible.length && ((active && props.loading) || (read && !history)
        ? <p className="pr-hint">正在读取…</p>
        : archive ? <p className="pr-hint">{query ? "没有匹配的归档会话" : "暂无归档会话"}</p>
        : <button className="pr-hint pr-retry" disabled={locked} onClick={() => go(path, { kind: mode, id: null })}>
          <PlusIcon />开始第一段对话
        </button>)}
    </div>}
    {menu && <ConversationMenu name={menu.entry.name} pinned={menu.entry.pinned} running={isBusy(menu.entry)}
      anchor={menu.anchor} save={change => update(menu.entry, change)} close={() => setMenu(undefined)} />}
  </section>;
}

export function ProjectSidebar(props: Props) {
  const { data, mode, navigation, onNew, onSelect } = props;
  const [projects, setProjects] = useState<Project[]>([]);
  const [search, setSearch] = useState("");
  const [archivePath, showArchive] = useState<string>();
  const query = useDeferredValue(search.trim().toLowerCase());
  const input = useRef<HTMLInputElement>(null);
  const [error, setError] = useState("");
  const [revision, refresh] = useState(0);
  const token = data?.token;
  const path = data?.workspace;
  const attention = useProjectAttention(path);
  const duplicateNames = useMemo(() => {
    const seen = new Set<string>();
    const duplicate = new Set<string>();
    for (const { name } of projects) {
      if (seen.has(name)) duplicate.add(name);
      seen.add(name);
    }
    return duplicate;
  }, [projects]);
  useEffect(() => {
    function focusSearch(event: KeyboardEvent) {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k" &&
          !event.isComposing && !document.querySelector('[role="dialog"]') && input.current?.getClientRects().length) {
        event.preventDefault();
        input.current.select();
      }
    }
    window.addEventListener("keydown", focusSearch);
    return () => window.removeEventListener("keydown", focusSearch);
  }, []);
  useEffect(() => {
    if (!token || !navigation) return;
    const abort = new AbortController();
    void rpc<{ projects: Project[] }>(token, "projects/list", {}, abort.signal)
      .then(result => { if (!abort.signal.aborted) setProjects(result.projects ?? []); })
      .catch(reason => { if (!abort.signal.aborted) setError(errorText(reason)); });
    return () => abort.abort();
  }, [token, !!navigation, revision]);
  if (!path || !token) return <div className="pr-hint">正在读取项目…</div>;
  const active = projects.find(p => p.path === path) ?? {
    path, name: path.split(/[\\/]/).filter(Boolean).at(-1) || path, parent: path, available: true,
  };
  const folders = projects.some(p => p.path === path) ? projects : [active, ...projects];
  const locked = props.busy || !!navigation?.busy;
  function go(folder: string, target: Destination) {
    showArchive(undefined);
    setError("");
    setSearch("");
    if (folder === path && target.kind === mode && !target.origin) {
      navigation?.setExpanded(old => ({ ...old, [folder]: true }));
      if (target.id) onSelect(target.id);
      else onNew();
    } else {
      void navigation?.open(token!, folder, target).catch(reason => setError(errorText(reason)));
    }
  }
  return <div className="project-sidebar">
    <div className="aw-sidebar-top">
      <label className="aw-search"><MagnifyingGlassIcon />
        <input ref={input} aria-label="搜索项目和会话" title="搜索项目和会话 (Ctrl+K)" placeholder="搜索项目和会话" type="search" value={search}
          onKeyDown={event => { if (event.key === "Escape") setSearch(""); }}
          onChange={event => setSearch(event.target.value)} /></label>
      <button className="aw-icon lp-new-chat" aria-label="新建会话" title="新建会话" disabled={locked}
        onClick={() => go(path, { kind: mode, id: null })}><PlusIcon /></button>
    </div>
    {navigation && <ProjectActions token={token} parent={active.parent} busy={locked}
      onOpen={(folder, name) => navigation.open(token, folder, name ? { kind: mode, id: null } : { kind: mode }, name)} />}
    {error && <div className="pr-error" role="alert">{error}
      <button title="刷新项目" onClick={() => { setError(""); refresh(n => n + 1); }}><ReloadIcon /></button></div>}
    {navigation?.busy && <div className="pr-hint" role="status">正在打开项目…</div>}
    <nav className="aw-sidebar-scroll pr-tree" aria-label="项目和会话">
      {folders.map(project => <FolderGroup key={project.path} {...props} project={project} go={go}
        attention={project.path === path && (!attention?.summary || attention.summary.workspace === path) ? attention : undefined}
        archive={archivePath === project.path} showArchive={showArchive}
        duplicate={duplicateNames.has(project.name)}
        query={query} />)}
      <div className="pr-no-results pr-hint">没有匹配的项目或会话</div>
    </nav>
  </div>;
}
