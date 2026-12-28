import { useEffect, useRef, useState } from "react";
import { ArrowRightIcon, ChevronRightIcon, ReaderIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { AssistReview, assistSnapshot } from "./AssistReview";
import { DeliveryAudit, deliveryAudit, type AuditRevision } from "./DeliveryAudit";
import { nonempty, record } from "./resultDocument";
import { openAttention } from "./projectAttention";
import type { Suggestion } from "./settings/MilestoneSuggestions";
import { ReviewFixes } from "./ReviewFixes";
import { capturedRechecks, type FollowupPlan } from "./ReviewFollowups";
import "./workflow-review.css";

type ReviewChange = {
  target: string;
  description: string;
  status: "applied" | "retained" | "proposed" | "retired";
  baseline?: string | null;
  candidate?: string | null;
  version?: number | null;
};

type Review = {
  id: string;
  subject_kind?: string;
  subject_id?: string;
  session_id?: string;
  status: "queued" | "running" | "completed" | "failed";
  completed_at?: string;
  model?: string | null;
  summary?: string | null;
  evidence?: Record<string, unknown>;
  assist_advice?: unknown;
  delivery_audit?: unknown;
  fix_rechecks?: unknown;
  milestone_suggestion?: Suggestion | null;
  findings: { evidence: string; lesson: string }[];
  changes: ReviewChange[];
  error?: string | null;
};

type Reviews = { review: Review | null; history?: Review[] };
type ReviewProps = {
  token: string; subject: "team_id" | "session_id" | "task_id"; id: string; startedAt?: string;
  workspace?: string;
  fixReview?: string;
  disableFixes?: boolean;
  onFixReceipt?: (agent: string, session: string, turn: string) => void;
  onFollowups?: (plan: FollowupPlan) => void;
  onOpenTunnel?: (tunnelId: string, messageId: string) => void;
  onRevision?: (ref: AuditRevision) => void;
  onReceipt?: (ref: AuditRevision) => void;
};

const reviewStates: Record<Review["status"], string> = {
  queued: "等待复盘", running: "正在复盘", completed: "已完成", failed: "复盘未完成",
};
const changeStates: Record<ReviewChange["status"], string> = {
  applied: "后续适用任务采用", retained: "沿用现行策略", proposed: "待验证", retired: "已停用",
};
const changeTargets: Record<string, string> = {
  scheduler: "泳道调度", harness: "内核建议", "edit_file.missing_anchor.read_file": "文件编辑恢复 · 找不到原文", "edit_file.ambiguous_anchor.read_file": "文件编辑恢复 · 匹配到多处原文",
};

function FindingEvidence({ name, records }: { name: string; records?: Record<string, unknown> }) {
  const [open, setOpen] = useState(false);
  if (!records || !Object.hasOwn(records, name)) return <p>{name}</p>;
  return <details className="wr-evidence" onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary>查看执行证据 · {name}</summary>
    {open && <pre>{JSON.stringify(records[name], null, 2)}</pre>}
  </details>;
}

function ReviewSnapshot({ review, subject, id, workspace }: Pick<ReviewProps, "subject" | "id" | "workspace"> & {
  review: Review;
}) {
  const [error, setError] = useState("");
  const row = review.milestone_suggestion;
  // Match reviewer/get exactly. Task reviews can belong to a chat via session_id.
  const matches = subject === "session_id" ? review.session_id === id
    : review.subject_kind === (subject === "team_id" ? "team" : "task") && review.subject_id === id;
  if (!matches || !nonempty(workspace) || !nonempty(id))
    return <p className="wr-read-error" role="status">无法核对建议所属的项目或会话，请回到原会话查看。</p>;
  if (review.status !== "completed" || !row || !nonempty(row.id) || !nonempty(row.review_id) ||
      row.review_id !== review.id || !nonempty(row.name) || !nonempty(row.reason) || !nonempty(row.kind) ||
      !Number.isSafeInteger(row.count) || row.count < 1 || !nonempty(row.created_at) || !Number.isFinite(Date.parse(row.created_at)))
    return <p className="wr-read-error" role="status">本次复盘的快照建议记录不完整，请到项目快照中查看现有建议。</p>;
  return <section aria-label="快照建议">
    <h3>快照建议 · {row.count} 条记忆</h3>
    <strong>{row.name}</strong>
    <p>{row.reason}</p>
    <button type="button" className="wr-memory" onClick={() => {
      setError("");
      openAttention({ workspace, page: "milestones", suggestion: { id: row.id, review_id: review.id } },
        () => setError("项目快照暂时无法打开，请确认当前项目并关闭已打开的设置。"));
    }}>查看快照建议 <ArrowRightIcon aria-hidden="true" /></button>
    {error && <p className="wr-read-error" role="status">{error}</p>}
  </section>;
}

export function WorkflowReview(props: ReviewProps) {
  // A session can be switched before an outstanding read returns.
  return <ReviewForSubject key={JSON.stringify([props.workspace, props.subject, props.id, props.startedAt, props.token])} {...props} />;
}

function ReviewForSubject({ token, subject, id, startedAt, workspace, fixReview, disableFixes, onFixReceipt, onFollowups, onOpenTunnel, onRevision, onReceipt }: ReviewProps) {
  const [result, setResult] = useState<Reviews>();
  const [error, setError] = useState("");
  const [selected, setSelected] = useState("");
  const assistPanel = useRef<HTMLDetailsElement>(null);
  useEffect(() => {
    const abort = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    let pending = false;
    let nullPolls = 0;
    async function load() {
      if (pending || abort.signal.aborted) return;
      pending = true;
      clearTimeout(timer);
      try {
        const next = await rpc<Reviews>(token, "reviewer/get", { [subject]: id }, abort.signal);
        if (abort.signal.aborted) return;
        // A terminal task event can reach the browser just before its review is enqueued.
        const previousRun = startedAt && next.review?.completed_at && Date.parse(next.review.completed_at) < Date.parse(startedAt);
        const awaitingEnqueue = !next.review || !!previousRun;
        if (awaitingEnqueue) nullPolls++;
        setResult(previousRun && nullPolls < 4 ? undefined : next); setError("");
        const working = next.review?.status === "running" || next.review?.status === "queued";
        if ((working || awaitingEnqueue) && !document.hidden) {
          // Large workflows can still be collecting execution evidence when the
          // answer appears. Older sessions without a review taper to one read per minute.
          const delay = working ? 1500 : Math.min(60_000, 2000 * Math.max(1, nullPolls - 2) ** 2);
          timer = setTimeout(() => void load(), delay);
        }
      } catch (failure) {
        if (!abort.signal.aborted) {
          setError(errorText(failure));
          timer = setTimeout(() => void load(), document.hidden ? 15_000 : 5000);
        }
      } finally { pending = false; }
    }
    void load();
    const onVisible = () => { if (!document.hidden) void load(); };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      abort.abort(); clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [token, subject, id, startedAt]);

  const latest = result?.review;
  if (!latest) return error ? <p className="wr-read-error" role="status">复盘记录读取失败 · {error}</p> : null;
  const history = result.history?.length ? result.history : [latest];
  const review = history.find((item) => item.id === selected) || latest;
  const showingPriorRun = review.id === latest.id && startedAt && review.completed_at && Date.parse(review.completed_at) < Date.parse(startedAt);
  const memory = review.changes?.filter(change => change.target === "project_memory") ?? [];
  const snapshot = !!review.milestone_suggestion || review.changes?.some(change => change.target === "project_memory_snapshot");
  const changes = review.changes?.filter(change =>
    change.target !== "project_memory" && change.target !== "project_memory_snapshot") ?? [];
  const adopted = changes.filter(change => change.status === "applied").length;
  const assists = subject === "team_id" ? assistSnapshot(review.evidence?.work_sharing) : undefined;
  const audit = subject === "team_id" && review.status === "completed" ? deliveryAudit(review.delivery_audit) : undefined;
  const rechecks = subject === "team_id" && review.status === "completed"
    ? capturedRechecks(review.fix_rechecks, new Set(history.slice(history.indexOf(review) + 1).map(item => item.id)))
    : undefined;
  const originalReviews = rechecks?.sources ?? (fixReview && review.id === latest.id && fixReview !== review.id ? [fixReview] : []);
  const roster = review.evidence?.roster;
  const names = Object.fromEntries(Array.isArray(roster) ? roster.flatMap(row =>
    record(row) && nonempty(row.id) && nonempty(row.name) ? [[row.id, row.name]] : []) : []);
  function openAssists() {
    if (assistPanel.current) {
      assistPanel.current.open = true;
      assistPanel.current.querySelector("summary")?.focus();
    }
  }
  return <details className="wr-panel">
    <summary>
      <ReaderIcon aria-hidden="true" /><strong>工作流复盘</strong>
      <span className={`wr-status wr-${review.status}`} aria-live="polite">
        {showingPriorRun && "上次复盘 · "}{reviewStates[review.status]}{adopted > 0 && ` · ${adopted} 项改进已生效`}
        {!!audit?.count && ` · ${audit.count} 项交付待核对`}
        {snapshot && " · 快照建议"}
        {rechecks && ` · 修订复查通过 ${rechecks.resolved}/${rechecks.resolved + rechecks.partial + rechecks.pending}`}
      </span>
      <ChevronRightIcon className="wr-chevron" aria-hidden="true" />
    </summary>
    <div className="wr-body">
      {history.length > 1 && <label className="wr-history">复盘记录
        <select value={review.id} onChange={(event) => setSelected(event.target.value)}>
          {history.map((item, index) => <option key={item.id} value={item.id}>
            第 {history.length - index} 次{item.id === latest.id && " · 最新"} · {reviewStates[item.status]}
          </option>)}
        </select>
      </label>}
      {review.model && <p className="wr-model">复盘模型 <code>{review.model}</code></p>}
      {review.summary && <p className="wr-summary">{review.summary}</p>}
      {review.status === "queued" && <p className="wr-hint">等待审阅本次执行记录。</p>}
      {review.status === "running" && <p className="wr-hint">正在核对执行记录和改进方案。</p>}
      {review.error && <p className="wr-read-error">{review.error}</p>}
      {rechecks && <p className="wr-hint">本轮交回时，已解决 {rechecks.resolved} 项，部分解决 {rechecks.partial} 项，仍待处理 {rechecks.pending} 项。</p>}
      {subject === "team_id" && workspace && originalReviews.map(origin =>
        <ReviewFixes key={origin} label={origin === fixReview && review.id === latest.id ? "最近一批修订进度" :
          `查看第 ${history.length - history.findIndex(r => r.id === origin)} 次复盘的修订清单`}
          token={token} workspace={workspace} teamId={id} reviewId={origin}
          refreshKey={latest.id + latest.status} onFollowups={onFollowups}
          disabled={!!disableFixes} onReceipt={onFixReceipt} />)}
      {audit && <DeliveryAudit key={review.id} audit={audit} names={names}
        onOpenTunnel={onOpenTunnel} onRevision={onRevision} onReceipt={onReceipt}>
        {workspace && audit.count > 0 && <ReviewFixes token={token} workspace={workspace} teamId={id} reviewId={review.id}
          refreshKey={latest.id + latest.status} onFollowups={onFollowups}
          disabled={!!disableFixes} onReceipt={onFixReceipt} />}
      </DeliveryAudit>}
      {assists && <AssistReview key={review.id} data={assists} advice={review.assist_advice} panel={assistPanel} />}
      {!!review.findings?.length && <section aria-label="复盘发现">
        <h3>复盘发现</h3>
        <ul>{review.findings.map((item, index) => <li key={index}>
          <strong>{item.lesson}</strong>
          {item.evidence === "work_sharing"
            ? assists && <div><button type="button" className="wr-memory" onClick={openAssists}>
              查看分担复盘 <ArrowRightIcon aria-hidden="true" />
            </button></div>
            : <FindingEvidence name={item.evidence} records={review.evidence} />}
        </li>)}</ul>
      </section>}
      {memory.length > 0 && <section aria-label="项目记忆整理">
        <h3>项目记忆整理</h3>
        {memory.map((change, index) => <p key={index}>{change.description}</p>)}
        <button type="button" className="wr-memory" onClick={() => window.dispatchEvent(new Event("aris-open-project-memory"))}>
          查看项目记忆 <ArrowRightIcon aria-hidden="true" />
        </button>
      </section>}
      {snapshot && <ReviewSnapshot key={review.id} review={review} subject={subject} id={id} workspace={workspace} />}
      {changes.length > 0 && <section aria-label="优化评测">
        <h3>优化评测</h3>
        <ul>{changes.map((change, index) => <li key={index}>
          <div className="wr-change"><strong title={change.target}>{changeTargets[change.target] || change.target}</strong><span className={`wr-decision wr-${change.status}`}>
            {changeStates[change.status]}{change.version != null && ` · v${change.version}`}
          </span></div>
          <p>{change.description}</p>
          {(change.baseline || change.candidate) && <dl className="wr-comparison" aria-label={change.target === "scheduler" ? "工作流回放" : "执行记录对比"}>
            {change.baseline && <><dt>{change.target === "scheduler" ? "基线回放" : "基线记录"}</dt><dd>{change.baseline}</dd></>}
            {change.candidate && <><dt>{change.target === "scheduler" ? "候选回放" : "验证记录"}</dt><dd>{change.candidate}</dd></>}
          </dl>}
        </li>)}</ul>
      </section>}
      {error && <p className="wr-read-error" role="status">复盘更新暂时中断 · {error}</p>}
    </div>
  </details>;
}
