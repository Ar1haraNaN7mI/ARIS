import { lazy, Suspense, useEffect, useState } from "react";
import { ChevronRightIcon, MixIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { comparable, metadata, nonempty, record, sameDocument, samePublication, type Reader, type ResultMeta } from "./resultDocument";
import type { ResultDocument } from "./ResultChanges";
import "./result-comparison.css";

const ResultChanges = lazy(() => import("./ResultChanges").then(m => ({ default: m.ResultChanges })));
const ResultReplies = lazy(() => import("./ResultReplies").then(m => ({ default: m.ResultReplies })));
const ResultUsage = lazy(() => import("./ResultUsage"));
const ResultContact = lazy(() => import("./ResultContact").then(m => ({ default: m.ResultContact })));
type Turn = { session_id: string; turn_id: string };
type Anchor = Turn & { result_id: string };
type Scope = { token: string; workspace: string; anchor: Anchor };
type PublisherProps = Scope & { publisher: ResultMeta; currentRead: boolean; original?: never };
type Props = PublisherProps | (Scope & { original: ResultDocument; publisher?: never });
type State = {
  original: ResultDocument;
  status: "changed" | "same" | "unavailable";
  missing: boolean;
  current?: ResultDocument;
  native: boolean;
  reread?: { turn_id: string; at: string; result?: ResultMeta };
};
const date = (at: string) => new Date(at).toLocaleString("zh-CN");

function check(value: unknown, props: Props): State | undefined {
  const { anchor, original } = props;
  if (!record(value) || value.session_id !== anchor.session_id || value.turn_id !== anchor.turn_id ||
      value.result_id !== anchor.result_id) return;
  const before = comparable(value.before);
  if (!before || before.result.result_id !== anchor.result_id || (original && !sameDocument(original, before))) return;
  const { status } = value;
  if (status !== "same" && status !== "changed" && status !== "unavailable") return;
  const next: State = { original: before, status, native: value.native_read === true,
    missing: status === "unavailable" && value.reason === "missing_snapshot" };
  if (status === "changed") {
    const current = comparable(value.current);
    if (!current || current.result.result_id === before.result.result_id ||
        current.result.team_id !== before.result.team_id || current.result.agent_id !== before.result.agent_id ||
        current.result.session_id !== before.result.session_id ||
        (current.result.turn_id === before.result.turn_id &&
          (current.result.saved_at !== before.result.saved_at ||
           !sameDocument({ ...before, result: current.result }, current)))) return;
    next.current = current;
  } else if (value.current !== null) return;
  // The author's list contains metadata only. Verify the live publication
  // before showing either body. A rename can change its ID within one turn.
  if (props.publisher) {
    const { publisher, currentRead } = props;
    if (status === "unavailable" || !samePublication(next.current?.result ?? before.result, publisher) ||
        currentRead !== (before.result.turn_id === publisher.turn_id)) return;
  }
  const read = value.reread;
  if (read !== null) {
    if (status === "unavailable" || !record(read) || !nonempty(read.turn_id) || read.turn_id === anchor.turn_id ||
        !nonempty(read.at) || !Number.isFinite(Date.parse(read.at))) return;
    next.reread = { turn_id: read.turn_id, at: read.at };
    if (read.result !== undefined) {
      // Only display labels and their catalog ID may have changed since
      // this re-read. Match the same author, turn, timestamp and files.
      const alias = read.result;
      const lastRead = next.current ?? before;
      const latest = lastRead.result;
      if (!metadata(alias) || !samePublication({ ...alias, result_id: latest.result_id,
        team_name: latest.team_name, agent_name: latest.agent_name }, latest) ||
        (alias.reference_count !== undefined && alias.reference_count !== lastRead.references.length)) return;
      next.reread.result = alias;
    }
  }
  return next;
}

export function ResultComparison({ reader, payload }: { reader: Reader; payload: unknown }) {
  const { token, workspace, sessionId, turnId } = reader;
  if (!token || !workspace || !sessionId || !turnId) return null;
  const original = comparable(payload);
  if (!original) return null;
  const anchor = { session_id: sessionId, turn_id: turnId, result_id: original.result.result_id };
  return <Compare key={JSON.stringify([token, workspace, anchor])}
    anchor={anchor} original={original} token={token} workspace={workspace} />;
}

export function PublisherComparison(props: PublisherProps) {
  return <Compare key={JSON.stringify([props.token, props.workspace, props.anchor, props.publisher.result_id])} {...props} />;
}

function Compare(props: Props) {
  const [open, setOpen] = useState(false);
  const [refresh, setRefresh] = useState(0);
  return <div className="prc">
    <div className="prc-actions">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
        <MixIcon aria-hidden="true" />{props.publisher && props.currentRead ? "读取明细与用量" : "与当前稿对比"}<ChevronRightIcon aria-hidden="true" />
      </button>
      {open && <button type="button" onClick={() => setRefresh(n => n + 1)}>
        <ReloadIcon aria-hidden="true" />重新核对
      </button>}
    </div>
    {open && <Comparison key={refresh} {...props} />}
  </div>;
}

function Comparison(props: Props) {
  const { anchor, token, workspace } = props;
  const [data, setData] = useState<State>();
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    async function load() {
      try {
        const value = await rpc<unknown>(token, "teams/compareResult", anchor, signal);
        if (signal.aborted) return;
        const checked = check(value, props);
        if (!checked) throw new Error(props.publisher ? "交付或读取记录已变化，请刷新读者列表。" : "结果与原稿或接收会话不一致，请重新核对。");
        setData(checked);
      } catch (reason) {
        if (!signal.aborted) setError(errorText(reason) || "读取交付记录失败，请重新核对。");
      }
    }
    void load();
    return () => controller.abort();
  }, []); // Remount on workspace, session, turn, publication or manual refresh.

  if (error) return <div role="alert">{error}</div>;
  if (!data) return <div role="status">正在核对原稿和当前交付…</div>;
  if (data.status === "unavailable") return <div role="status">{data.missing
    ? "原稿的交付快照已缺失，仍可查看上面的读取记录。"
    : "原团队暂无可核对的当前稿。请确认团队已完成、未归档，交付文件和依据仍有效。"}</div>;
  const { original, current, reread } = data;
  const changed = current && current.result.turn_id !== original.result.turn_id;
  const prior = original.result;
  const target = { token, workspace, original, current, reader: anchor, reread };
  return <section aria-label="项目成果对比" className="prc-details">
    {changed ? <>
      <div className="prc-author"><strong>{current.result.team_name} · {current.result.agent_name}</strong>
        <span>当时稿 {date(prior.saved_at)} → 当前稿 {date(current.result.saved_at)}</span></div>
      <Suspense fallback={<small role="status">正在整理变更…</small>}>
        <ResultChanges before={original} current={current} />
      </Suspense>
    </> : <strong>当时读取的就是当前交付。</strong>}
    {reread ? <div className="prc-reread">接收会话后来已读取当前稿 · <time dateTime={reread.at}>{date(reread.at)}</time></div>
      : changed && <div>未查到接收会话后续读取当前稿的回执。</div>}
    {reread && <Suspense fallback={null}><ResultReplies target={target} /></Suspense>}
    <details>
      <summary>核对轮次与成果编号</summary>
      <div>原稿 · {prior.turn_id} · {prior.result_id}</div>
      {current && <div>当前稿 · {current.result.turn_id} · {current.result.result_id}</div>}
      <div>接收会话 · {anchor.session_id}</div>
      <div>当时读取 · {anchor.turn_id}</div>
      {reread && <div>后续读取 · {reread.turn_id}{reread.result && " · " + reread.result.result_id}</div>}
    </details>
    <Suspense fallback={null}><ResultUsage {...target} /></Suspense>
    {!props.publisher && data.native && <Suspense fallback={null}><ResultContact token={token} workspace={workspace}
      publisher={current?.result ?? prior} before={prior} reader={{ session_id: anchor.session_id, turn_id: anchor.turn_id }} /></Suspense>}
  </section>;
}
