import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  ChevronRightIcon, MagnifyingGlassIcon, Pencil1Icon, PlusIcon, ReloadIcon, TrashIcon,
} from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import "./project-memory.css";

type Entry = {
  id: string;
  title: string;
  content: string;
  source: string;
  updated_at: string;
};
type Snapshot = { entries: Entry[]; workspace: string; inject: boolean; generate: boolean };
type Draft = Pick<Entry, "title" | "content"> & Partial<Pick<Entry, "id" | "updated_at">>;
type Props = { token: string; workspace: string; inject?: boolean; generate?: boolean };
const sourceLabels = new Map([["agent", "智能体"], ["admin", "管理员"], ["user", "用户"]]);
const dateFormat = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
function formatTime(value: string) {
  const date = new Date(value);
  return Number.isFinite(date.getTime()) ? dateFormat.format(date) : value;
}

export function ProjectMemory(props: Props) {
  // Changing projects must discard previous drafts as well as in-flight responses.
  return <MemoryEditor key={JSON.stringify([props.token, props.workspace])} {...props} />;
}

function MemoryEditor({ token, workspace, inject, generate }: Props) {
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [query, setQuery] = useState("");
  const [draft, setDraft] = useState<Draft>();
  const [remove, setRemove] = useState<Entry>();
  const [pending, setPending] = useState<"read" | "save" | "delete">();
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [expanded, setExpanded] = useState("");
  const request = useRef<AbortController | null>(null);
  const scope = workspace.split(/[\\/]/).filter(Boolean).at(-1) || workspace;

  const visible = useMemo(() => {
    const text = query.trim().toLocaleLowerCase();
    return (snapshot?.entries ?? [])
      .filter(entry => !text || [entry.title, entry.content].some(field => field.toLocaleLowerCase().includes(text)))
      .sort((left, right) => Date.parse(right.updated_at) - Date.parse(left.updated_at));
  }, [snapshot, query]);

  function clearStatus() {
    setError("");
    setNotice("");
  }
  async function run(operation: "read" | "save" | "delete", action: (signal: AbortSignal) => Promise<void>) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    clearStatus();
    setPending(operation);
    try {
      await action(controller.signal);
    } catch (failure) {
      if (!controller.signal.aborted) setError(errorText(failure));
    } finally {
      if (request.current === controller) {
        request.current = null;
        setPending(undefined);
      }
    }
  }

  function refresh() {
    setRemove(undefined);
    void run("read", async signal => {
      const result = await rpc<Snapshot>(token, "projectMemory/list", {}, signal);
      if (signal.aborted) return;
      if (result.workspace !== workspace) throw new Error("项目目录已变化，请重新打开项目记忆。");
      setSnapshot(result);
    });
  }
  useEffect(() => {
    refresh();
    return () => {
      request.current?.abort();
      request.current = null;
    };
  }, []);

  const latest = draft?.id ? snapshot?.entries.find(row => row.id === draft.id) : undefined;
  const changed = !!draft?.id && latest?.updated_at !== draft.updated_at;
  const valid = draft && draft.title.trim() && draft.content.trim() && !changed && !pending;

  function save(event: FormEvent) {
    event.preventDefault();
    if (!draft || !valid || !snapshot) return;
    void run("save", async signal => {
      const result = await rpc<{ entry: Entry }>(token, "projectMemory/save", {
        ...draft, title: draft.title.trim(),
      }, signal);
      if (signal.aborted) return;
      setSnapshot({ ...snapshot, entries: [result.entry, ...snapshot.entries.filter(row => row.id !== result.entry.id)] });
      setExpanded(result.entry.id);
      setQuery("");
      setDraft(undefined);
      setNotice("已保存到当前项目");
    });
  }

  function deleteEntry() {
    if (!remove || !snapshot) return;
    const { id, updated_at } = remove;
    void run("delete", async signal => {
      const result = await rpc<{ ok: boolean }>(token, "projectMemory/delete", { id, updated_at }, signal);
      if (signal.aborted) return;
      if (!result.ok) throw new Error("删除未完成，请刷新项目记忆。");
      setSnapshot({ ...snapshot, entries: snapshot.entries.filter(row => row.id !== id) });
      setRemove(undefined);
      setExpanded("");
      setNotice("已删除这条项目记忆");
    });
  }

  return (
    <section className="sc-section pm-section" aria-label="长期记忆" aria-busy={!!pending}>
      <div className="pm-heading">
        <div>
          <h3>{scope}</h3>
          <span className="pm-path" title={workspace}>{workspace}</span>
        </div>
        <button type="button" className="sc-icon-button" aria-label="刷新项目记忆" title="刷新项目记忆"
          disabled={!!pending} onClick={refresh}><ReloadIcon /></button>
      </div>
      <p className="sc-description">
        这些记忆由本项目的会话和智能体共享。
        {snapshot && <>
          {(inject ?? snapshot.inject) ? "任务可读取记忆" : "任务读取已关闭"}
          {" · "}{(generate ?? snapshot.generate) ? "自动保存已开启" : "自动保存已关闭"}
        </>}
      </p>
      {error && <div className="pm-error" role="alert">
        <span>{error}</span>
        <button type="button" className="sc-button" onClick={refresh}>刷新列表</button>
      </div>}
      {notice && <p className="pm-notice" role="status">{notice}</p>}
      {pending === "read" && !snapshot && <p className="sc-description" role="status">正在读取项目记忆…</p>}
      {draft ? (
        <form className="pm-editor" onSubmit={save}>
          <label>记忆标题
            <input className="sc-input" autoFocus required disabled={!!pending} value={draft.title}
              placeholder="例如，市场报告的数据口径"
              onChange={event => setDraft({ ...draft, title: event.target.value })} />
          </label>
          <label>内容
            <textarea className="sc-textarea" required disabled={!!pending} rows={6}
              placeholder="写下长期有效的约定、已确认的事实或决定。"
              value={draft.content} onChange={event => setDraft({ ...draft, content: event.target.value })} />
          </label>
          {changed && <div className="pm-conflict" role="alert">
            {latest ? <>
              <strong>这条记忆已更新，请对照最新内容修改草稿。</strong>
              <p>{latest.title}</p><p>{latest.content}</p>
              <button className="sc-button" type="button" disabled={!!pending}
                onClick={() => setDraft({ ...draft, updated_at: latest.updated_at })}>已核对，继续编辑草稿</button>
            </> : <>
              <p>原记忆已删除，你还可以保留这份草稿。</p>
              <button className="sc-button" type="button" disabled={!!pending}
                onClick={() => setDraft({ title: draft.title, content: draft.content })}>改为新增记忆</button>
            </>}
          </div>}
          <div className="pm-actions">
            <button type="button" className="sc-button" disabled={!!pending}
              onClick={() => { setDraft(undefined); clearStatus(); }}>取消</button>
            <button type="submit" className="sc-button sc-primary" disabled={!valid}>
              {pending === "save" ? "保存中…" : "保存记忆"}
            </button>
          </div>
        </form>
      ) : snapshot && <>
        <div className="pm-toolbar">
          <label>
            <MagnifyingGlassIcon />
            <input type="search" className="sc-input" aria-label="搜索项目记忆" placeholder="搜索标题或内容"
              value={query} onChange={event => { setQuery(event.target.value); setRemove(undefined); clearStatus(); }} />
          </label>
          <button type="button" className="sc-button sc-primary" disabled={!!pending}
            onClick={() => { clearStatus(); setRemove(undefined); setDraft({ title: "", content: "" }); }}>
            <PlusIcon />添加记忆
          </button>
        </div>
        <div className="pm-list" aria-label="已保存的项目记忆">
          {!visible.length && <p className="pm-empty">
            {snapshot.entries.length ? "没有匹配的记忆" : (generate ?? snapshot.generate)
              ? <>还没有项目记忆。可手动添加，或在聊天中发送 <code>记住：品牌主色 | 天青色</code></>
              : "还没有项目记忆。可以先添加一条约定，留给下次对话和其他智能体使用。"}
          </p>}
          {visible.map(row => {
            const open = expanded === row.id;
            return <article key={row.id} className="pm-item">
              <button className="pm-summary" type="button" aria-expanded={open} disabled={!!pending}
                onClick={() => { setExpanded(open ? "" : row.id); setRemove(undefined); clearStatus(); }}>
                <ChevronRightIcon />
                <span>{row.title}
                  <small>{sourceLabels.get(row.source) ?? row.source} · <time dateTime={row.updated_at}>{formatTime(row.updated_at)}</time></small>
                </span>
              </button>
              {open && <div className="pm-detail">
                <p>{row.content}</p>
                {remove?.id === row.id ? (
                  <div className="pm-actions">
                    <span>从本项目删除这条记忆？</span>
                    <button className="sc-button" type="button" disabled={!!pending}
                      onClick={() => { setRemove(undefined); clearStatus(); }}>取消</button>
                    <button className="sc-button sc-danger" type="button" disabled={!!pending} onClick={deleteEntry}>
                      {pending === "delete" ? "删除中…" : "确认删除"}
                    </button>
                  </div>
                ) : (
                  <div className="pm-actions">
                    <button className="sc-button" type="button" disabled={!!pending} onClick={() => {
                      clearStatus();
                      const { id, title, content, updated_at } = row;
                      setDraft({ id, title, content, updated_at });
                    }}><Pencil1Icon />编辑</button>
                    <button className="sc-button sc-danger" type="button" disabled={!!pending}
                      onClick={() => { clearStatus(); setRemove(row); }}><TrashIcon />删除</button>
                  </div>
                )}
              </div>}
            </article>;
          })}
        </div>
      </>}
    </section>
  );
}
