import { useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowTopRightIcon, ChevronRightIcon, ReloadIcon, Share1Icon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { RefreshEstimate } from "../RefreshEstimate";
import { MemoryResultSources } from "../MemoryResultSources";
import type { ResultSource } from "../types";
import { relations as evidence } from "./inboxItems";
import { inspectMemoryDelivery, MemoryNavigation } from "./MemoryNavigation";
import type { Entry } from "./ProjectMemory";
import "./memory-impact.css";

const status = { affected: "待更新", review: "建议核对", unverified: "依据待核实", active: "执行中", unpublished: "未交付" };
type Lane = {
  agent_id: string; session_id: string; name: string; files: string[];
  relation: keyof typeof evidence; version?: number | null; status: keyof typeof status;
  via_results?: ResultSource[];
};
type Group = { team_id: string; name: string; archived: boolean; blocked?: string | null; lanes: Lane[] };
type Report = {
  workspace: string; id: string; latest_version: number; latest_updated_at: string;
  deleted: boolean; incomplete: boolean; teams: Group[];
};
type Props = {
  token: string; workspace: string; current: Pick<Entry, "id" | "updated_at">;
  busy: boolean; dirty?: boolean; auto?: boolean; onRefresh: () => void;
};

export function MemoryDeliveries(props: Props) {
  const { token, workspace, current } = props;
  return <Scan {...props} key={JSON.stringify([token, workspace, current.id, current.updated_at])} />;
}

// A missing list is an unreadable response, not a confirmed empty impact.
function validTeams(teams: Group[]) {
  const text = (s: unknown) => typeof s === "string";
  const files = (xs: string[]) => Array.isArray(xs) && xs.every(text);
  return Array.isArray(teams) && teams.every(group =>
    !!group && text(group.team_id) && !!group.team_id && text(group.name) &&
    typeof group.archived === "boolean" && (group.blocked == null || text(group.blocked)) &&
    Array.isArray(group.lanes) && group.lanes.every(lane =>
      !!lane && text(lane.agent_id) && !!lane.agent_id && text(lane.session_id) && text(lane.name) &&
      Object.hasOwn(status, lane.status) && Object.hasOwn(evidence, lane.relation) &&
      (lane.version == null || Number.isSafeInteger(lane.version)) && files(lane.files) &&
      (lane.via_results == null || (Array.isArray(lane.via_results) && lane.via_results.every(source =>
        !!source && files(source.files) && [source.agent_id, source.agent_name, source.team_id, source.team_name,
          source.session_id, source.turn_id, source.result_id, source.saved_at].every(text))))));
}

function Scan({ token, workspace, current, busy, dirty, auto, onRefresh }: Props) {
  const navigation = useContext(MemoryNavigation);
  const [open, setOpen] = useState(!!auto);
  const [attempt, setAttempt] = useState(0);
  const [report, setReport] = useState<Report>();
  const [stale, setStale] = useState(false);
  const [error, setError] = useState("");
  const [jumping, setJumping] = useState(false);
  const jump = useRef<AbortController | null>(null);
  const locked = busy || jumping || navigation?.busy;
  const plans = report?.teams.flatMap(group => {
    if (group.archived || group.blocked || group.lanes.some(lane => lane.status === "active")) return [];
    const lanes = group.lanes.filter(lane => lane.status === "affected").map(({ agent_id, session_id }) => ({ agent_id, session_id }));
    return lanes.length ? [{ team_id: group.team_id, lanes }] : [];
  });

  // This reads only current publications for one memory, independently of
  // historical chat filters. Never poll all teams or queue work on save.
  useEffect(() => {
    if (!open) return;
    const request = new AbortController();
    const signal = request.signal;
    setReport(undefined);
    setError("");
    setStale(false);
    void rpc<Report>(token, "projectMemory/deliveries", { id: current.id }, signal).then(value => {
      if (signal.aborted) return;
      if (value.workspace !== workspace || value.id !== current.id)
        throw new Error("项目或记忆已变化，请重新打开项目记忆。");
      if (value.latest_updated_at !== current.updated_at) setStale(true);
      else if (!validTeams(value.teams)) throw new Error("交付记录不完整，请重新核对。");
      else setReport(value);
    }).catch(reason => { if (!signal.aborted) setError(errorText(reason)); });
    return () => request.abort();
  }, [open, attempt, token, workspace, current.id, current.updated_at]);

  useLayoutEffect(() => {
    if (busy || dirty) setJumping(false);
    return () => { jump.current?.abort(); jump.current = null; };
  }, [busy, dirty]);

  async function inspect(group: Group) {
    if (!navigation || locked || dirty || group.archived || jump.current) return;
    const controller = new AbortController();
    const { signal } = controller;
    jump.current = controller;
    setJumping(true);
    setError("");
    try {
      await inspectMemoryDelivery(token, workspace, group, navigation, signal);
    } catch (reason) {
      if (!signal.aborted) setError(errorText(reason));
    } finally {
      if (jump.current === controller) { jump.current = null; setJumping(false); }
    }
  }

  return <div className="mi mi-deliveries">
    <div className="mi-line">
      <button type="button" className="mi-toggle" disabled={locked} aria-expanded={open}
        aria-label="受影响的交付" onClick={() => { setReport(undefined); setOpen(value => !value); }}>
        <Share1Icon />受影响的交付<ChevronRightIcon />
        {report && <span>{report.teams.length} 个团队</span>}
      </button>
      {open && <button type="button" className="sc-icon-button" aria-label="重新核对受影响的交付"
        title="重新核对受影响的交付" disabled={locked || !(report || error || stale)}
        onClick={() => setAttempt(n => n + 1)}><ReloadIcon /></button>}
    </div>
    {open && <div className="mi-detail">
      {error && <div className="pm-error" role="alert">{error}</div>}
      {stale && <div className="pm-error" role="alert">记忆已更新，请先核对当前版本。
        <button className="sc-button" type="button" disabled={locked} onClick={onRefresh}>刷新记忆</button>
      </div>}
      {!error && !stale && !report && <span role="status">正在核对当前交付…</span>}
      {report && <>
        {report.incomplete && <div className="mi-warning" role="status">部分交付记录无法读取，以下仅列出已核实的结果。</div>}
        {!report.teams.length && <span role="status">{report.incomplete ? "已查记录中暂无差异。" : "当前交付中未发现需要核对的差异。"}</span>}
        {!!report.teams.length && <div className="mi-note">
          {report.deleted ? "这条记忆已删除" : "与当前记忆 v" + report.latest_version + " 对照"} · 按团队核对最新交付
        </div>}
        {dirty && !!report.teams.length && <div className="mi-warning">保存或取消草稿后可打开交付依赖。</div>}
        {!locked && !dirty && !!plans?.length && <RefreshEstimate token={token} workspace={workspace}
          target={{ memory_id: report.id, latest_updated_at: report.latest_updated_at }} teams={plans} />}
        {report.teams.map(group => <div key={group.team_id} className="mi-group">
          <div className="mi-line">
            <strong>{group.name || group.team_id}</strong>
            {group.archived ? <span>已归档 · 只读</span> : navigation &&
              <button type="button" className="sc-button" disabled={locked || dirty} onClick={() => void inspect(group)}
                aria-label={"查看交付依赖 · " + (group.name || group.team_id)}>
                查看交付依赖<ArrowTopRightIcon />
              </button>}
          </div>
          {group.blocked && !group.archived && <div className="mi-warning">{group.blocked}</div>}
          {group.lanes.map(lane => <div key={lane.agent_id} className="mi-role">
            <div className="mi-line">
              <span>{lane.name || lane.agent_id}</span>
              <span>{evidence[lane.relation]}{lane.version != null && " · v" + lane.version}</span>
              <b>{status[lane.status]}</b>
            </div>
            {lane.files.map(file => <code key={file}>{file}</code>)}
            {!report.deleted && <MemoryResultSources sources={lane.via_results} />}
          </div>)}
        </div>)}
        {report.teams.some(group => group.lanes.some(lane => lane.relation === "provided")) &&
          <div className="mi-note">仅系统提供表示该版本曾随任务发送，是否采用请对照原文。</div>}
      </>}
    </div>}
  </div>;
}
