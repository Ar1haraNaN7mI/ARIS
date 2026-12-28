import { useContext, useId, useLayoutEffect, useRef, useState } from "react";
import { ArrowTopRightIcon, ChevronRightIcon, Pencil1Icon, ReaderIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { metadata, nonempty, record, type ResultMeta } from "./resultDocument";
import { openResultReader } from "./resultNavigation";
import { PublisherComparison } from "./ResultComparison";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import { useEditions } from "./EditionScope";
import { editionAuthor } from "./editionModel";
import { duplicateTags } from "./settings/teamLabels";
import type { Team, TeamAgent } from "./teamTypes";
import "./result-readers.css";

export type ResultPublisher = ResultMeta;
export type ResultReader = {
  kind: "chat" | "team"; id: string; title: string; agent_id?: string; agent_name?: string;
  session_id: string; turn_id: string; result_id: string; at: string; current: boolean; reads: number;
};
type Target = { workspace: string; team_id: string; agent_id: string; session_id: string; run_id: string };
type Report = { publisher: ResultPublisher; readers: ResultReader[]; incomplete: boolean };
type Props = { team: Team; agent: TeamAgent; token: string; workspace?: string; disabled?: boolean };
const date = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
const pageSize = 10;

function checkedReader(row: unknown, publisher: ResultPublisher): ResultReader | undefined {
  if (!record(row)) return;
  const { kind, id, title, agent_id, agent_name, session_id, turn_id, result_id, at, current, reads } = row;
  if ((kind !== "chat" && kind !== "team") || !nonempty(id) || typeof title !== "string" ||
      !nonempty(session_id) || !nonempty(turn_id) || !nonempty(result_id) || !nonempty(at) ||
      !Number.isFinite(Date.parse(at)) || typeof current !== "boolean" || typeof reads !== "number" ||
      !Number.isSafeInteger(reads) || reads < 1 || session_id === publisher.session_id ||
      (!current && result_id === publisher.result_id) || (agent_id != null && !nonempty(agent_id)) ||
      (agent_name != null && typeof agent_name !== "string") ||
      (kind === "chat" && (id !== session_id || agent_id != null || agent_name != null))) return;
  return { kind, id, title, session_id, turn_id, result_id, at, current, reads,
    ...(nonempty(agent_id) && { agent_id }), ...(nonempty(agent_name) && { agent_name }) };
}

function checkedReport(value: unknown, target: Target): Report {
  if (!record(value) || value.workspace !== target.workspace || value.run_id !== target.run_id ||
      typeof value.incomplete !== "boolean" || !Array.isArray(value.readers) || !metadata(value.publisher) ||
      value.publisher.team_id !== target.team_id || value.publisher.agent_id !== target.agent_id ||
      value.publisher.session_id !== target.session_id)
    throw new Error("交付与当前作者或项目不一致，请重新读取。");
  const publisher = value.publisher;
  // Reject both records of an ambiguous session. Team actors can have
  // identical display names, but a session must have exactly one owner.
  const sessions = new Map<string, ResultReader | undefined>();
  for (const raw of value.readers) {
    if (!record(raw) || !nonempty(raw.session_id)) continue;
    sessions.set(raw.session_id, sessions.has(raw.session_id) ? undefined : checkedReader(raw, publisher));
  }
  const readers = [...sessions.values()].filter((row): row is ResultReader => !!row);
  return { publisher, readers, incomplete: value.incomplete || readers.length !== value.readers.length };
}

function readerName(reader: ResultReader) {
  const role = reader.kind === "chat" ? "独立聊天" : reader.agent_id ? reader.agent_name || reader.agent_id : "ARIS 主会话";
  return (reader.title || "未命名会话") + " · " + role;
}

export function ResultReaders({ team, agent, token, workspace, disabled }: Props) {
  if (!token || !workspace || team.archived || team.status !== "completed" || agent.status !== "completed" || !team.id || !agent.id ||
      !agent.session_id || !agent.run_id || team.admin?.session_id === agent.session_id) return null;
  const authors = team.agents.filter(row => row.id === agent.id || row.session_id === agent.session_id);
  const owner = authors[0];
  if (authors.length !== 1 || owner.id !== agent.id || owner.session_id !== agent.session_id ||
      owner.run_id !== agent.run_id || owner.status !== "completed" || owner.delivery === "supporting" ||
      (!owner.delivery && team.agents.some(row => row.depends_on.includes(owner.id)))) return null;
  const target = { workspace, team_id: team.id, agent_id: agent.id, session_id: agent.session_id, run_id: agent.run_id };
  return <Panel key={JSON.stringify([token, target])} token={token} target={target} disabled={disabled} />;
}

function Panel({ token, target, disabled }: { token: string; target: Target; disabled?: boolean }) {
  const id = useId();
  const navigation = useContext(MemoryNavigation);
  const editions = useEditions();
  const [open, setOpen] = useState(false);
  const [report, setReport] = useState<Report>();
  const [oldOnly, setOldOnly] = useState(false);
  const [limit, setLimit] = useState(pageSize);
  const [error, setError] = useState("");
  const [pending, setPending] = useState("");
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => request.current?.abort(), []);
  const locked = disabled || navigation?.busy;
  const busy = locked || !!pending;
  const { workspace } = target;
  const readers = report?.readers ?? [];
  const tags = duplicateTags(readers.map(reader => ({ team_id: reader.session_id, name: readerName(reader) })));
  const older = readers.filter(row => !row.current).length;
  const visible = oldOnly ? readers.filter(row => !row.current) : readers;

  async function run(reader?: ResultReader, prepare = false) {
    if (request.current || locked) return;
    const controller = request.current = new AbortController();
    const { signal } = controller;
    setPending(reader ? "正在核对接收会话…" : "正在核对读取记录…");
    setError("");
    try {
      if (reader) {
        if (report && navigation && (!prepare || !reader.current))
          await openResultReader(token, workspace, reader, report.publisher, navigation, signal, prepare);
      } else {
        setReport(undefined);
        setOldOnly(false);
        setLimit(pageSize);
        const reply = await rpc<unknown>(token, "teams/resultReaders", target, signal);
        if (!signal.aborted) setReport(checkedReport(reply, target));
      }
    } catch (reason) {
      if (!signal.aborted) setError(errorText(reason) || "读取记录暂不可用，请刷新后重试。");
    } finally {
      if (request.current === controller) {
        request.current = null;
        setPending("");
      }
    }
  }
  function toggle() {
    if (!open) void run();
    else {
      request.current?.abort();
      request.current = null;
      setPending("");
      setReport(undefined);
    }
    setOpen(!open);
  }
  return <div className="result-readers" data-open={open}>
    <button type="button" className="rr-toggle" aria-expanded={open} aria-controls={open ? id : undefined}
      disabled={locked && !open} onClick={toggle}>
      <ReaderIcon aria-hidden="true" />谁读过<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <section className="rr-panel" aria-label="成果读取记录" id={id} aria-busy={!!pending}>
      <div className="rr-line">
        {report && <strong>{readers.length} 个接收会话{older > 0 && " · 最近读取旧稿的有 " + older + " 个"}</strong>}
        {editions && report && <>
          <button type="button" disabled={busy} onClick={() => editions({ ...editionAuthor(target), mode: "view",
            result_id: report.publisher.result_id, published_turn: report.publisher.turn_id })}>本稿协商</button>
          <button type="button" disabled={busy} onClick={() => editions(editionAuthor(target))}>作者稿次</button>
        </>}
        {older > 0 && older < readers.length && <label className="rr-filter">
          <input type="checkbox" checked={oldOnly} disabled={busy}
            onChange={event => { setOldOnly(event.target.checked); setLimit(pageSize); }} />
          只看旧稿读者
        </label>}
        {pending && <span role="status">{pending}</span>}
        <button type="button" disabled={busy} onClick={() => void run()}><ReloadIcon aria-hidden="true" />刷新读者列表</button>
      </div>
      {error && <p role="alert">{error}</p>}
      {report?.incomplete && <p role="status">部分记录无法核对，仅列出已确认的会话。</p>}
      {report && !readers.length && !report.incomplete && <p>尚未找到其他会话读取这份成果的回执。</p>}
      {report && !!readers.length && <>
        <p>按本机保留的工具读取回执统计。每个会话列出最近一次，是否采用请查看回复。{older > 0 && navigation && "起草后可编辑，消息由你发送。"}</p>
        <ol>{visible.slice(0, limit).map(reader => {
          const { session_id, turn_id, result_id } = reader;
          const tag = tags.get(session_id);
          const name = readerName(reader) + (tag ? " · " + tag : "");
          return <li key={session_id} aria-label={name}>
            <div className="rr-line"><strong title={session_id}>{name}</strong>
              <span className="rr-version">{reader.current ? "当前稿" : "旧稿"}</span>
              <time dateTime={reader.at} title={reader.at}>{date.format(new Date(reader.at))}</time>
              <span>共读取 {reader.reads} 轮</span>
            </div>
            <div className="rr-line">
              {navigation && <>
                <button type="button" disabled={busy} onClick={() => void run(reader)}>
                  <ArrowTopRightIcon aria-hidden="true" />查看读取回执
                </button>
                {!reader.current && <button type="button" disabled={busy} onClick={() => void run(reader, true)}>
                  <Pencil1Icon aria-hidden="true" />起草复核消息
                </button>}
              </>}
              <div className="project-result-receipt">
                <PublisherComparison token={token} workspace={workspace} anchor={{ session_id, turn_id, result_id }}
                  publisher={report.publisher} currentRead={reader.current} />
              </div>
            </div>
          </li>;
        })}</ol>
        {visible.length > limit && <div className="rr-line"><button type="button" onClick={() => setLimit(n => n + pageSize)}>
          显示更多读者 · 还有 {visible.length - limit} 个会话
        </button></div>}
      </>}
    </section>}
  </div>;
}
