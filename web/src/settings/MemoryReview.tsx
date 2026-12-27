import { useContext, useLayoutEffect, useRef, useState } from "react";
import { ArrowTopRightIcon, ChatBubbleIcon, FileTextIcon } from "@radix-ui/react-icons";
import { errorText } from "../api";
import type { Destination } from "../ProjectSidebar";
import { upperPrice } from "../publicPrice";
import { relations, type ReviewedVersion } from "./inboxItems";
import { inspectMemoryDelivery, MemoryNavigation } from "./MemoryNavigation";
import { checkMemorySource } from "./memoryOrigins";
import { resolveReviewCheck, type ReviewCheck } from "./reviewCheck";

export type Review = {
  version: number; at: string; report?: string | null; model: string; returned_model?: string | null;
  input_tokens?: number | null; output_tokens?: number | null; estimated_usd: number; reserved: boolean;
  summary?: string | null; checks?: ReviewCheck[];
};
export type ReviewControls = {
  token: string; workspace: string; disabled: boolean; dirty: boolean; setChecking: (busy: boolean) => void;
  onHistory: (id: string, target: ReviewedVersion) => void;
  returning?: ReviewedVersion;
};
type Note = { id: string; version: number; updated_at: string; enabled: boolean; status: string };
type Props = { note: Note; result: Review; controls: ReviewControls };
const stale = "复核记录已变化，请刷新复核状态。";
const labels: Record<string, string> = { ...relations, direct: "直接影响" };

// The short labels (A1, D1, …) are scoped to one review. Compare the
// rendered recommendation and only navigate via freshly resolved identities.
function matches(a: ReviewCheck, b: ReviewCheck) {
  return a.id === b.id && a.kind === b.kind && a.agent_id === b.agent_id && a.relation === b.relation &&
    a.conversation === b.conversation && a.role === b.role && a.reason === b.reason && a.action === b.action &&
    JSON.stringify(a.versions) === JSON.stringify(b.versions) && JSON.stringify(a.files) === JSON.stringify(b.files);
}

export function MemoryReview({ note, result, controls }: Props) {
  const { token, workspace, disabled, dirty, setChecking } = controls;
  const navigation = useContext(MemoryNavigation);
  const request = useRef<AbortController | null>(null);
  const details = useRef<HTMLDetailsElement>(null);
  const anchor = useRef<HTMLButtonElement>(null);
  const [pending, setPending] = useState("");
  const [error, setError] = useState<{ id: string; message: string }>();
  const checks = result.checks ?? [];
  const current = note.enabled && note.status === "complete" && note.version === result.version;
  const back = controls.returning;
  const comparison = current && back?.review.id === note.id && back.review.version === note.version &&
    back.review.updated_at === note.updated_at && back.comparison?.reviewed_at === result.at
    ? back.comparison : undefined;
  useLayoutEffect(() => {
    if (!comparison || !anchor.current || !details.current) return;
    details.current.open = true;
    anchor.current.focus({ preventScroll: true });
    anchor.current.scrollIntoView?.({ block: "nearest" });
  }, [comparison]);
  const locked = disabled || !!pending || dirty || navigation?.busy || !current;
  function cancel() {
    if (!request.current) return;
    request.current.abort();
    request.current = null;
    setChecking(false);
  }
  useLayoutEffect(() => cancel, [setChecking]);

  async function inspect(item: ReviewCheck) {
    if (!navigation || locked || request.current) return;
    const controller = new AbortController();
    const { signal } = controller;
    request.current = controller;
    setChecking(true);
    setPending(item.id);
    setError(undefined);
    try {
      const stamp = { id: note.id, version: note.version, updated_at: note.updated_at };
      const review = { reviewed_at: result.at, check_id: item.id };
      const { check, answer, delivery } = await resolveReviewCheck(token, workspace, stamp, review, signal);
      if (signal.aborted) return;
      if (!matches(item, check)) throw new Error(stale);
      if (check.kind === "answer") {
        if (!answer) throw new Error(stale);
        const target: Destination = { kind: answer.kind, id: answer.id, origin: {
          session: answer.session_id, agent: answer.agent_id, assistant: answer.assistant_id,
          memoryCheck: { ...stamp, turn_id: answer.turn_id, seenVersion: answer.version, review },
        } };
        await checkMemorySource(token, workspace, target, signal);
        if (!signal.aborted) await navigation.open(token, workspace, target, undefined, signal);
      } else {
        const focus = delivery?.lanes.find(lane => lane.agent_id === check.agent_id);
        if (!delivery || !focus) throw new Error(stale);
        await inspectMemoryDelivery(token, workspace, { ...delivery, lanes: [focus], focus }, navigation, signal);
      }
    } catch (failure) {
      if (!signal.aborted) setError({ id: item.id, message: errorText(failure) || stale });
    } finally {
      if (request.current === controller) {
        request.current = null;
        setChecking(false);
        setPending("");
      }
    }
  }

  return <details ref={details} className="msync-review" onToggle={e => {
    if (!e.currentTarget.open) { cancel(); setPending(""); }
  }}>
    <summary>最近复核 · v{result.version}{!!checks.length && " · " + checks.length + " 条建议"} · {new Date(result.at).toLocaleString("zh-CN")} · {result.reserved ? "预留" : "预估"}
      {upperPrice(result.estimated_usd)}</summary>
    <div>指派 {result.model}{result.returned_model && " · 回执 " + result.returned_model}
      {result.input_tokens != null && " · 输入 " + result.input_tokens + " tokens"}
      {result.output_tokens != null && " · 输出 " + result.output_tokens + " tokens"}</div>
    {result.reserved && <div className="msync-warn">用量未确认，按预留金额计入预算。</div>}
    {checks.length ? <>
      {result.summary && <p>{result.summary}</p>}
      {!current && <div className="msync-warn">{stale}</div>}
      {dirty && <div>请先保存或放弃设置更改，再打开复核来源。</div>}
      {checks.map(item => {
        const isAnswer = item.kind === "answer";
        const Icon = isAnswer ? ChatBubbleIcon : FileTextIcon;
        const label = isAnswer ? "回到原回答准备复核" : "查看交付依赖";
        const source = item.conversation + " · " + item.role;
        return <article key={item.id} className="msync-check" aria-label={item.id + " · " + source}
          aria-busy={pending === item.id}>
          <div className="msync-line">
            <strong><Icon aria-hidden="true" />{isAnswer ? "回答" : "交付"} {item.id} · {source}</strong>
            <span>{labels[item.relation]} · {item.versions.map(v => "v" + v).join("、")} → v{result.version}</span>
          </div>
          {item.files.map((path, index) => <code key={index}>{path}</code>)}
          <p><span>影响</span>{item.reason}</p>
          <p><span>建议</span>{item.action}</p>
          <div className="msync-links">
            {item.versions.map(from => <button type="button" className="mu-link" key={from} disabled={locked}
              ref={comparison?.check_id === item.id && comparison.from === from ? anchor : undefined}
              aria-label={"对比 v" + from + " 与 v" + result.version + " · " + item.id}
              onClick={() => controls.onHistory(note.id, {
                review: { id: note.id, updated_at: note.updated_at, version: result.version },
                comparison: { from, check_id: item.id, reviewed_at: result.at },
              })}>对比 v{from}</button>)}
            {navigation && <button type="button" className="mu-link" disabled={locked}
              aria-label={label + " · " + item.id + " · " + source} onClick={() => void inspect(item)}>
              {pending === item.id ? "正在核对来源…" : label}<ArrowTopRightIcon aria-hidden="true" />
            </button>}
          </div>
          {error?.id === item.id && <div role="alert" className="pm-error">{error.message}</div>}
        </article>;
      })}
    </> : <p>{result.summary || result.report || "本次没有返回复核建议。"}</p>}
  </details>;
}
