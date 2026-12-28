import { useDeferredValue, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ChatBubbleIcon, CheckIcon, ChevronRightIcon, ReloadIcon } from "@radix-ui/react-icons";
import { GroupedTurnUsage } from "../GroupedTurnUsage";
import { verdictLabels } from "../proposalReviews";
import { AuthorRequest } from "./AuthorRequestPanel";
import { authorInput } from "./authorRequest";
import { readMergeReviews, type DraftInput, type ReviewBatch, type ReviewRow } from "./mergeReviewModel";
import { draftKey, mergeReviewUsage } from "./mergeReviewUsage";
import { ProposalComparison, type TextFields } from "./ProposalComparison";
import "./merge-review.css";

type Props = {
  token: string; workspace: string; memoryId: string; stamp: string;
  drafts: DraftInput[]; text: TextFields; disabled: boolean; published?: number;
};
const clock = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
type Read = ReviewRow["reads"][number];
const needsAttention = ({ review }: Read) => review?.verdict === "revise" || review?.verdict === "question";

function opinionId(draft: DraftInput, read: Read) {
  const r = read.review;
  return JSON.stringify([draftKey(draft), read.actorId, read.sessionId, read.turnId, r?.tunnelId,
    r?.messageId, r?.at, r?.verdict, r?.text]);
}

export function MergeReview(props: Props) {
  const { token, workspace, memoryId, stamp, drafts, published } = props;
  if (!token || !workspace || !memoryId || !drafts.some(d => {
    const actor = d.versions?.[0]?.actor;
    return actor?.kind === "agent" && actor.via === "team";
  })) return null;
  // Edits to the local merge are intentionally excluded. They only change
  // the comparison, never the original submission or its review receipts.
  return <Panel key={JSON.stringify([token, workspace, memoryId, stamp, published, drafts.map(draftKey)])} {...props} />;
}

function Panel(props: Props) {
  const { token, workspace, memoryId, drafts, disabled } = props;
  const [open, setOpen] = useState(false);
  const [batch, setBatch] = useState<ReviewBatch>();
  const [error, setError] = useState("");
  const [seen, setSeen] = useState<Set<string>>(() => new Set());
  const request = useRef<AbortController | null>(null);

  function stop() {
    request.current?.abort();
    request.current = null;
  }
  useLayoutEffect(() => stop, []);
  useLayoutEffect(() => {
    if (disabled && request.current) { stop(); setOpen(false); }
  }, [disabled]);
  async function refresh() {
    if (request.current || disabled) return;
    const controller = request.current = new AbortController();
    setBatch(undefined); setOpen(true); setError("");
    const timer = setTimeout(() => {
      if (request.current !== controller) return;
      stop();
      setError("读取审阅意见超时，可刷新重试。");
    }, 30_000);
    controller.signal.onabort = () => clearTimeout(timer);
    try {
      const result = await readMergeReviews(token, workspace, memoryId, drafts, controller.signal);
      if (request.current !== controller) return;
      setBatch(result);
      // Fingerprint the actual notice so even a replaced message is unchecked.
      setSeen(previous => new Set(result.rows.flatMap(({ draft, reads }) =>
        reads.filter(needsAttention).map(read => opinionId(draft, read)).filter(id => previous.has(id)))));
    } catch {
      if (request.current === controller) setError("暂时无法读取审阅意见，请重试。");
    } finally {
      clearTimeout(timer);
      if (request.current === controller) request.current = null;
    }
  }
  function mark(key: string) {
    setSeen(previous => {
      const next = new Set(previous);
      if (next.has(key)) next.delete(key); else next.add(key);
      return next;
    });
  }
  return <div className="merge-review">
    <div className="mr-toolbar">
      <button type="button" className="mi-toggle" aria-expanded={open} disabled={disabled && !open}
        onClick={() => {
          if (open) { stop(); setOpen(false); setBatch(undefined); }
          else void refresh();
        }}><ChatBubbleIcon aria-hidden="true" />核对审阅意见<ChevronRightIcon aria-hidden="true" /></button>
      {open && (batch || error) && <button className="mi-toggle" type="button" disabled={disabled}
        onClick={() => void refresh()}><ReloadIcon aria-hidden="true" />刷新审阅</button>}
    </div>
    {open && <section className="mr-panel" aria-label="合并审阅明细">
      {error ? <div role="alert" className="mi-warning">{error}</div>
        : batch ? <Report {...props} batch={batch} seen={seen} mark={mark} />
        : <span role="status">正在核对所选稿次的审阅记录…</span>}
    </section>}
  </div>;
}

function Report({ token, workspace, memoryId, stamp, batch, text, disabled, published, seen, mark }: Props & {
  batch: ReviewBatch; seen: Set<string>; mark: (key: string) => void;
}) {
  const [focus, setFocus] = useState(false);
  const [compare, setCompare] = useState<string>();
  const mergedTitle = useDeferredValue(text.title.trim());
  const mergedContent = useDeferredValue(text.content);
  const usage = useMemo(() => mergeReviewUsage(batch), [batch]);
  const { reviews, readers, issues } = useMemo(() => {
    const all = batch.rows.flatMap(r => r.reads);
    return { reviews: all.filter(r => r.review).length, readers: new Set(all.map(r => r.sessionId)).size,
      issues: all.filter(needsAttention).length };
  }, [batch]);
  const remaining = issues - seen.size;
  const label = published ? "正式合并版 v" + published : "合并稿";

  return <>
    <div className="mr-toolbar">
      <strong>{batch.rows.length} 份方案 · {readers} 个会话查阅 · {reviews} 条意见</strong>
      {issues > 0 && <button className="mr-filter" type="button" aria-pressed={focus}
        onClick={() => setFocus(!focus)}>{focus ? "查看全部意见" : "仅看待核对"} · {remaining}</button>}
    </div>
    {issues > 0 && <small>待核对包括修改建议和疑问。勾选只标记本次阅读进度。</small>}
    {focus && !remaining && <p role="status">修改建议和疑问已全部核对。</p>}
    {batch.rows.map(({ draft, problem, reads }, index) => {
      const latest = draft.versions?.[0];
      const visible = focus ? reads.filter(r => needsAttention(r) && !seen.has(opinionId(draft, r))) : reads;
      if (focus && !visible.length) return null;
      const selected = compare === draft.id;
      return <article className="mr-draft" key={JSON.stringify([draft.id, index])}>
        <div className="mr-toolbar">
          <strong>{draft.name}{latest && " · 第 " + latest.version + " 稿"}</strong>
          {latest && !problem && <button type="button" className="mi-toggle" aria-expanded={selected}
            onClick={() => setCompare(selected ? undefined : draft.id)}>{selected ? "收起对照" : "对照" + label}
            <ChevronRightIcon aria-hidden="true" /></button>}
        </div>
        {latest && <small>{[latest.actor.team_name || latest.actor.team_id,
          latest.actor.agent_name || latest.actor.agent_id].filter(Boolean).join(" · ")}</small>}
        {latest && selected && <ProposalComparison before={latest} after={{ title: mergedTitle, content: mergedContent }}
          labels={[draft.name, label]} />}
        {problem ? <div className="mr-note">{problem}</div> :
          !reads.length && <div className="mr-note">本稿暂无队友查阅记录。</div>}
        {visible.map(read => {
          const { name, review } = read;
          const input = authorInput(workspace, stamp, memoryId, draft, read);
          const when = review?.at ?? read.at;
          const key = opinionId(draft, read);
          const checked = seen.has(key);
          return <div key={key} className="mr-opinion" data-verdict={review?.verdict}>
            <div className="mr-line">
              <strong title={read.sessionId}>{name}</strong>
              <span>{review ? verdictLabels[review.verdict] : "仅查阅"}</span>
              <time dateTime={when} title={when}>{clock.format(new Date(when))}</time>
              {needsAttention(read) && <button className="mr-filter" type="button" aria-pressed={checked}
                onClick={() => mark(key)}>{checked && <CheckIcon aria-hidden="true" />}{checked ? "已核对" : "标为已核对"}</button>}
            </div>
            {review && <p>{review.text}</p>}
            {input && <AuthorRequest token={token} input={input} disabled={disabled} published={published !== undefined}
              messages={read.sent} />}
          </div>;
        })}
      </article>;
    })}
    {usage.incomplete && <div className="mi-warning">部分稿件或轮次无法核对，用量仅包含已确认的记录。</div>}
    <GroupedTurnUsage token={token} workspace={workspace} {...usage} disabled={disabled} groupBySpeaker
      label="投稿与审阅用量"
      description="统计所选稿次的智能体提交、查阅与审阅所在轮次的全部请求。同一会话同一轮只算一次，筛选意见不改变统计范围。" />
  </>;
}
