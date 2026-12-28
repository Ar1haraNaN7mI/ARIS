import { useContext, useLayoutEffect, useRef, useState } from "react";
import { ArrowTopRightIcon, ChevronDownIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText } from "../api";
import { CollaborationIcon } from "../CollaborationIcon";
import { proposalReviewDestination } from "../proposalReviews";
import { AuthorCardProgress } from "./AuthorRequestPanel";
import { inspectedAuthorProgress } from "./authorProgress";
import { resolveInboxReview } from "./inboxReviewLookup";
import { reviewResults, reviewStates, type ReviewLink, type ReviewState } from "./inboxReviewIndex";
import type { Candidate, Note } from "./inboxItems";
import { MemoryNavigation } from "./MemoryNavigation";

type Props = {
  token: string; workspace: string; disabled: boolean; proposal: Candidate; note: Note;
  refresh: () => void;
};

export function ReviewFilters({ rows, selected, onSelect }: {
  rows: ReviewLink[]; selected?: ReviewState; onSelect: (state?: ReviewState) => void;
}) {
  const counts = new Map<ReviewState, number>();
  for (const { state } of rows) counts.set(state, (counts.get(state) ?? 0) + 1);
  return <div className="ir-filters" role="group" aria-label="按审阅进度筛选">
    <button type="button" aria-pressed={!selected} onClick={() => onSelect()}>全部意见 {rows.length}</button>
    {(Object.keys(reviewStates) as ReviewState[]).map(key =>
      (counts.has(key) || key === selected) && <button key={key} type="button" aria-pressed={selected === key}
        onClick={() => onSelect(key)}>{reviewStates[key]} {counts.get(key) ?? 0}</button>)}
  </div>;
}

async function resolveDetails({ token, workspace, note, proposal }: Props, { row }: ReviewLink, signal: AbortSignal) {
  const { dispatch, inspection, ...notice } = await resolveInboxReview(token, workspace, note, proposal, row, signal);
  const input = { ...notice, workspace, draft: { id: proposal.id, name: proposal.name } };
  const progress = await inspectedAuthorProgress(token, input, false, dispatch, signal, true, inspection);
  signal.throwIfAborted();
  return { latest: { message: dispatch, notice }, progress };
}

const when = new Intl.DateTimeFormat("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });

export function InboxAuthorReview(props: Props & { link: ReviewLink }) {
  const { link, note, proposal, workspace, token, disabled, refresh } = props;
  const { row, state } = link;
  const [details, setDetails] = useState<Awaited<ReturnType<typeof resolveDetails>>>();
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const navigation = useContext(MemoryNavigation);
  const opinion = row.verdict === "revise" ? "修改建议" : "疑问";
  const author = row.author_name || row.author_id, reviewer = row.reviewer_name || row.reviewer_id;
  const action = row.status === "completed" ? "author_done" : row.status !== "pending" ? "author_stopped"
    : row.attempts > 1 ? "author_retry" : "author_request";

  useLayoutEffect(() => () => { request.current?.abort(); request.current = null; }, []);

  async function show(openTunnel = false) {
    if (request.current || disabled || row.archived) return;
    if (details && !openTunnel) { setDetails(undefined); setError(""); return; }
    const controller = request.current = new AbortController();
    const { signal } = controller;
    const timeout = setTimeout(() => controller.abort(), 30_000);
    setError(""); setLoading(true);
    try {
      if (openTunnel && navigation) {
        const { inspection, target, read } = await resolveInboxReview(token, workspace, note, proposal, row, signal);
        signal.throwIfAborted();
        const destination = proposalReviewDestination(inspection.team, target, read);
        if (!destination) throw new Error("原审阅通道已变化，请刷新待审中心。");
        await navigation.open(token, workspace, destination, undefined, signal);
      } else {
        const value = await resolveDetails(props, link, signal);
        if (request.current === controller) setDetails(value);
      }
    } catch (failure) {
      if (request.current !== controller) return;
      setDetails(undefined);
      setError(signal.aborted ? "读取超时，请刷新待审中心。" : errorText(failure) || "读取失败，请刷新待审中心。");
    } finally {
      clearTimeout(timeout);
      if (request.current === controller) { request.current = null; setLoading(false); }
    }
  }

  return <section className="ir-item" aria-label={reviewer + "给" + author + "的" + opinion} data-state={state} aria-busy={loading}>
    <div className="ir-head">
      <span><CollaborationIcon action={action} />{reviewResults[row.status]}</span>
      <strong>{reviewer} → {author}</strong>
      <time dateTime={row.at} title={row.at}>{when.format(new Date(row.at))}</time>
    </div>
    <div className="ir-head">
      <span title={row.team_id}>{row.team_name || row.team_id} · 第 {row.version} 稿{opinion} · 第 {row.attempts} 次转交</span>
      {row.version < proposal.version && <b>已有第 {proposal.version} 稿</b>}
      {row.official_updated_at !== note.updated_at && <b>正式版已更新</b>}
      {row.archived ? <span>团队已归档，请先在项目栏恢复会话。</span> :
        <button type="button" disabled={disabled || loading} onClick={() => void show()} aria-expanded={!!details}>
          {details ? "收起意见与进度" : "查看意见与进度"}<ChevronDownIcon aria-hidden="true" />
        </button>}
    </div>
    {loading && <span role="status">正在核对原审阅记录…</span>}
    {error && <div className="mi-warning ir-head" role="alert">{error}
      <button type="button" disabled={disabled} onClick={refresh}><ReloadIcon aria-hidden="true" />刷新列表</button>
    </div>}
    {details && <>
      <div className="ir-opinion">
        <div className="ir-head">{reviewer} · 原始意见
          {navigation && <button type="button" onClick={() => void show(true)} disabled={disabled || loading}>
            打开审阅通道<ArrowTopRightIcon aria-hidden="true" />
          </button>}
        </div>
        <p dir="auto">{details.latest.notice.read.review.text}</p>
      </div>
      <AuthorCardProgress token={token} workspace={workspace} latest={details.latest}
        initial={details.progress} disabled={disabled || loading} allowRetry={state === "stopped" || state === "pending"} />
    </>}
  </section>;
}
