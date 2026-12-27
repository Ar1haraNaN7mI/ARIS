import { lazy, Suspense, useEffect, useState } from "react";
import { ChevronRightIcon, MixIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { comparable, nonempty, record, sameDocument, type Reader } from "./resultDocument";
import type { ResultDocument } from "./ResultChanges";
import "./result-comparison.css";

const ResultChanges = lazy(() => import("./ResultChanges").then(m => ({ default: m.ResultChanges })));
const ResultReplies = lazy(() => import("./ResultReplies").then(m => ({ default: m.ResultReplies })));
const ResultUsage = lazy(() => import("./ResultUsage"));
type Turn = { session_id: string; turn_id: string };
type Anchor = Turn & { result_id: string };
type Props = { token: string; workspace: string; anchor: Anchor; original: ResultDocument };
type State = {
  status: "changed" | "same" | "unavailable";
  missing: boolean;
  current?: ResultDocument;
  reread?: { turn_id: string; at: string };
};
const date = (at: string) => new Date(at).toLocaleString("zh-CN");

function check(value: unknown, { anchor, original }: Props): State | undefined {
  if (!record(value) || value.session_id !== anchor.session_id || value.turn_id !== anchor.turn_id ||
      value.result_id !== anchor.result_id) return;
  const before = comparable(value.before);
  if (!before || !sameDocument(original, before)) return;
  const { status } = value;
  if (status !== "same" && status !== "changed" && status !== "unavailable") return;
  const next: State = { status, missing: status === "unavailable" && value.reason === "missing_snapshot" };
  if (status === "changed") {
    const current = comparable(value.current);
    if (!current || current.result.result_id === before.result.result_id ||
        current.result.team_id !== before.result.team_id || current.result.agent_id !== before.result.agent_id ||
        current.result.session_id !== before.result.session_id) return;
    next.current = current;
  } else if (value.current !== null) return;
  const read = value.reread;
  if (read !== null) {
    if (status === "unavailable" || !record(read) || !nonempty(read.turn_id) || read.turn_id === anchor.turn_id ||
        !nonempty(read.at) || !Number.isFinite(Date.parse(read.at))) return;
    next.reread = { turn_id: read.turn_id, at: read.at };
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

function Compare(props: Props) {
  const [open, setOpen] = useState(false);
  const [refresh, setRefresh] = useState(0);
  return <div className="prc">
    <div className="prc-actions">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
        <MixIcon aria-hidden="true" />与当前稿对比<ChevronRightIcon aria-hidden="true" />
      </button>
      {open && <button type="button" onClick={() => setRefresh(n => n + 1)}>
        <ReloadIcon aria-hidden="true" />重新核对
      </button>}
    </div>
    {open && <Comparison key={refresh} {...props} />}
  </div>;
}

function Comparison(props: Props) {
  const { anchor, token, workspace, original } = props;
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
        if (!checked) throw new Error("结果与原稿或接收会话不一致，请重新核对。");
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
  const { current, reread } = data;
  const prior = original.result;
  const target = { token, workspace, original, current, reader: anchor, reread };
  return <section aria-label="项目成果对比" className="prc-details">
    {current ? <>
      <div className="prc-author"><strong>{current.result.team_name} · {current.result.agent_name}</strong>
        <span>当时稿 {date(prior.saved_at)} → 当前稿 {date(current.result.saved_at)}</span></div>
      <Suspense fallback={<small role="status">正在整理变更…</small>}>
        <ResultChanges before={original} current={current} />
      </Suspense>
    </> : <strong>当时读取的就是当前交付。</strong>}
    {reread ? <div className="prc-reread">接收会话后来已读取当前稿 · <time dateTime={reread.at}>{date(reread.at)}</time></div>
      : current && <div>未查到接收会话后续读取当前稿的回执。</div>}
    {reread && <Suspense fallback={null}><ResultReplies target={target} /></Suspense>}
    <details>
      <summary>核对轮次与成果编号</summary>
      <div>原稿 · {prior.turn_id} · {prior.result_id}</div>
      {current && <div>当前稿 · {current.result.turn_id} · {current.result.result_id}</div>}
      <div>接收会话 · {anchor.session_id}</div>
      <div>当时读取 · {anchor.turn_id}</div>
      {reread && <div>后续读取 · {reread.turn_id}</div>}
    </details>
    <Suspense fallback={null}><ResultUsage {...target} /></Suspense>
  </section>;
}
