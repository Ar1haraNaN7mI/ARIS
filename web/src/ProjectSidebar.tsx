import { useDeferredValue, useEffect, useMemo, useRef, useState, type CSSProperties, type Dispatch, type SetStateAction } from "react";
import { ChatBubbleIcon, ChevronRightIcon, MagnifyingGlassIcon, Pencil2Icon, PlusIcon, ReloadIcon, StackIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import type { Bootstrap, SessionSummary } from "./types";
import type { Team, ModelProfile } from "./teamTypes";
import { conversationAgents, isAdminOnly, progressAgents } from "./teamConversationModel";
import { ModelGlyph } from "./ProcessRelay";
import { ProjectActions } from "./ProjectActions";
import "./ProjectSidebar.css";

type Kind = "team" | "chat";
export type Destination = { kind: Kind; id?: string | null };
export type ProjectNavigation = {
  busy: boolean;
  expanded: Record<string, boolean>;
  setExpanded: Dispatch<SetStateAction<Record<string, boolean>>>;
  open: (token: string, path: string, target?: Destination, name?: string) => Promise<void>;
};
type Project = { path: string; name: string; parent: string; available: boolean };
type Entry = { id: string; kind: Kind; name: string; at: string | null; status?: string | null; team?: Team };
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
  onNew: () => void;
  onSelect: (id: string, agent?: string) => void;
};

function timeLabel(at: string | null) {
  if (!at) return "";
  const date = new Date(at);
  if (Number.isNaN(date.getTime())) return "";
  if (date.toDateString() === new Date().toDateString())
    return date.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
  return date.toLocaleDateString("zh-CN", { month: "numeric", day: "numeric" });
}

function currentEntries({ teams, sessions, mode }: Pick<Props, "teams" | "sessions" | "mode">, history: Entry[]) {
  const rows: Entry[] = mode === "chat" ? history.filter(row => row.kind === "team") : [];
  for (const team of teams ?? []) {
    rows.push({ kind: "team", id: team.id, name: team.name, status: team.status, team,
      at: [team.events.at(-1)?.at, team.messages?.at(-1)?.at, team.created_at].filter(Boolean).sort().at(-1) ?? null });
  }
  for (const session of sessions ?? []) {
    if (!session.archived) rows.push({ kind: "chat", id: session.id, name: session.name || "新会话",
      at: session.updated_at, status: session.state });
  }
  return rows.sort((a, b) => (Date.parse(b.at ?? "") || 0) - (Date.parse(a.at ?? "") || 0));
}

function FolderGroup({ project, query, duplicate, go, ...props }: Props & {
  project: Project; query: string; duplicate: boolean; go: (path: string, target: Destination) => void;
}) {
  const { data, mode, navigation, selected, agent, onSelect, profiles = [], teams, sessions } = props;
  const { path, name, available, parent } = project;
  const active = path === data?.workspace;
  const [history, setHistory] = useState<Entry[]>();
  const [error, setError] = useState("");
  const [revision, retry] = useState(0);
  const [localExpanded, setLocalExpanded] = useState(active);
  const expanded = navigation ? (navigation.expanded[path] ?? active) : localExpanded;
  const open = expanded || !!query;
  const locked = props.busy || !!navigation?.busy;
  const read = !!navigation && open && available && (!active || mode === "chat");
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
    void rpc<{ conversations: Entry[] }>(token, "projects/history", { path }, abort.signal)
      .then(result => { if (!abort.signal.aborted) setHistory(result.conversations ?? []); })
      .catch(reason => { if (!abort.signal.aborted) setError(errorText(reason)); });
    return () => abort.abort();
  }, [read, token, path, revision]);

  const rows = useMemo(() => active ? currentEntries({ teams, sessions, mode }, history ?? []) : history ?? [],
    [active, mode, teams, sessions, history]);
  const matchProject = name.toLowerCase().includes(query);
  const visible = matchProject ? rows : rows.filter(row =>
    [row.name, row.team?.goal, ...row.team?.agents.map(member => member.name) ?? []]
      .some(text => text?.toLowerCase().includes(query)));
  if (query && !matchProject && !visible.length && (active || history || !available || error)) return null;

  function toggle() {
    if (query) return;
    if (!navigation) setLocalExpanded(!expanded);
    else navigation.setExpanded(old => ({ ...old, [path]: !expanded }));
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
      {available ? <button className="pr-compose" title="新建会话" aria-label={'在 ' + name + ' 新建会话'}
        disabled={locked} onClick={() => go(path, { kind: mode, id: null })}><Pencil2Icon /></button>
        : <small>未找到</small>}
    </div>
    {available && open && <div className="pr-rows">
      {visible.map((row, index) => {
        const item = row.team;
        const current = active && row.kind === mode && selected === row.id;
        const members = item && !isAdminOnly(item) ? (item.admin ? conversationAgents(item) : item.agents) : [];
        const progress = members.length && item ? progressAgents(item) : [];
        const running = ["running", "planning", "cancelling", "queued"].includes(row.status ?? "");
        const showAgents = current || !!query || (rows.length === 1 && !selected);
        const selectedMember = current && members.some(member => agent === member.id);
        return <div className="lp-session-group" key={row.kind + row.id}>
          <button className={'lp-group-heading pr-entry' + (current && !selectedMember ? " selected" : "")}
            ref={current && !selectedMember ? currentRow : undefined}
            aria-current={current ? "page" : undefined} title={row.name} disabled={locked}
            onClick={() => go(path, { kind: row.kind, id: row.id })}>
            {row.kind === "team" ? <StackIcon aria-label="协作会话" /> : <ChatBubbleIcon aria-label="独立聊天" />}
            <span>{row.name}</span>
            {running && <i className="pr-running" aria-label="执行中" />}
            <small>{progress.length ? progress.filter(member => member.status === "completed").length + "/" + progress.length : timeLabel(row.at)}</small>
          </button>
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
        : <button className="pr-hint pr-retry" disabled={locked} onClick={() => go(path, { kind: mode, id: null })}>
          <PlusIcon />开始第一段对话
        </button>)}
    </div>}
  </section>;
}

export function ProjectSidebar(props: Props) {
  const { data, mode, navigation, onNew, onSelect } = props;
  const [projects, setProjects] = useState<Project[]>([]);
  const [search, setSearch] = useState("");
  const query = useDeferredValue(search.trim().toLowerCase());
  const input = useRef<HTMLInputElement>(null);
  const [error, setError] = useState("");
  const [revision, refresh] = useState(0);
  const token = data?.token;
  const path = data?.workspace;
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
    setError("");
    setSearch("");
    if (folder === path && target.kind === mode) {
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
        duplicate={duplicateNames.has(project.name)}
        query={query} />)}
      <div className="pr-no-results pr-hint">没有匹配的项目或会话</div>
    </nav>
  </div>;
}
