import { useId, useLayoutEffect, useRef, useState } from "react";
import { ArchiveIcon, ChevronRightIcon, FileTextIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText } from "../api";
import { Timestamp } from "./MergedProposalSources";
import { ReviewBatchUsage } from "./ReviewBatchUsage";
import { ReviewDeliveryDiff } from "./ReviewDeliveryDiff";
import { phases, states } from "./queuePlan";
import type { DecisionLog } from "./reviewDecision";
import { activeBatch, readReviewBatches, readReviewDelivery, syncRunningBatch, type Dispatch, type ReviewBatch } from "./reviewReceiptApi";
import "./review-receipts.css";

type Props = { token: string; workspace: string; log: DecisionLog; disabled?: boolean };

// Keep receipt reads independent of the decision editor. Collapsing a
// disclosure retires both its pending read and previously loaded text.
function useDisclosure<T>(read: (signal: AbortSignal) => Promise<T>) {
  const [value, setValue] = useState<T>();
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);
  const request = useRef<AbortController | null>(null);
  const id = useId();
  const open = !!value || !!error || loading;
  useLayoutEffect(() => () => request.current?.abort(), []);
  function close() {
    request.current?.abort();
    request.current = null;
    setValue(undefined);
    setLoading(false);
    setError("");
  }
  async function load(prepare?: (signal: AbortSignal) => Promise<void>) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setValue(undefined);
    setLoading(true);
    setError("");
    try {
      if (prepare) await prepare(controller.signal);
      const result = await read(controller.signal);
      if (!controller.signal.aborted) setValue(result);
    } catch (cause) {
      if (!controller.signal.aborted) setError(errorText(cause) || "无法读取本地回执，请刷新后重试。");
    } finally {
      if (request.current === controller) { setLoading(false); request.current = null; }
    }
  }
  return { id, open, value, error, loading, load, toggle: () => open ? close() : void load() };
}

export function ReviewDraft({ token, workspace, log, disabled, batch }: Props & { batch: ReviewBatch | Dispatch }) {
  const draft = useDisclosure(signal => readReviewDelivery(token, workspace, log, batch, signal));
  const label = "published" in batch ? "对比改稿 · " + log.check.role + " · " + log.check.id :
    batch.after_available ? "对比原稿与更新稿" : "查看留存原稿";
  return <>
    <button className="sc-button" type="button" aria-expanded={draft.open} aria-controls={draft.id} disabled={disabled}
      onClick={draft.toggle}><FileTextIcon aria-hidden="true" />{label}<ChevronRightIcon aria-hidden="true" /></button>
    <div id={draft.id} hidden={!draft.open}>
      {draft.loading && <p role="status">正在读取交付快照…</p>}
      {draft.error && <p className="pm-error" role="alert">{draft.error}</p>}
      {draft.value && <ReviewDeliveryDiff before={draft.value.before} after={draft.value.after} />}
    </div>
  </>;
}

function Batch({ token, workspace, log, disabled, batch }: Props & { batch: ReviewBatch }) {
  const active = activeBatch(batch);
  return <section className="rr-batch" aria-label={"批次 · " + batch.id}>
    <div className="rr-line">
      <strong>{batch.team_name || batch.team_id} · {batch.role}</strong>
      <span>{states[batch.team_status]} · 计划 {batch.roles} 个角色</span>
    </div>
    <div className="rr-meta">
      <Timestamp value={batch.created_at} /> · 第 {batch.sequence} 次处理时采纳 · 整批{phases[batch.status]}
      <div>批次 <code>{batch.id}</code></div>
      {batch.resumed_from && <div>续办自 <code>{batch.resumed_from}</code></div>}
    </div>
    {active ? <p>刷新派工记录可查看进度，批次结束后可核对稿件和用量。</p> : <>
      <ReviewDraft token={token} workspace={workspace} log={log} disabled={disabled} batch={batch} />
      {!batch.after_available && <p>本批没有可核对的更新稿。</p>}
      <ReviewBatchUsage token={token} workspace={workspace} batchId={batch.id} teamId={batch.team_id}
        status={batch.team_status} disabled={!!disabled} />
    </>}
  </section>;
}

export function ReviewReceipts(props: Props) {
  const { token, workspace, log } = props;
  if (!token || !workspace || log.check.kind !== "delivery" || !log.events.some(e => e.status === "accepted")) return null;
  return <Panel key={JSON.stringify([workspace, token, log.id, log.version, log.updated_at, log.reviewed_at,
    log.check.id, log.events.length])} {...props} />;
}

function Panel(props: Props) {
  const { token, workspace, log, disabled } = props;
  const list = useDisclosure(signal => readReviewBatches(token, workspace, log, signal));
  return <div className="rr-receipts">
    <div className="rr-line">
      <button type="button" className="sc-button" aria-controls={list.id} aria-expanded={list.open}
        aria-label={"查看派工记录 · " + log.check.id} disabled={disabled} onClick={list.toggle}>
        <ArchiveIcon aria-hidden="true" />派工记录{list.value && " · " + list.value.batches.length + " 批"}
        <ChevronRightIcon aria-hidden="true" />
      </button>
      {list.open && <button className="sc-button" type="button" disabled={disabled || list.loading}
        onClick={() => void list.load(list.value?.batches.some(activeBatch)
          ? signal => syncRunningBatch(token, workspace, signal) : undefined)}>
        <ReloadIcon aria-hidden="true" />刷新派工记录
      </button>}
    </div>
    <div id={list.id} hidden={!list.open}>
      {list.loading && <p role="status">正在核对派工记录…</p>}
      {list.error && <p className="pm-error" role="alert">{list.error}</p>}
      {list.value?.incomplete && <p role="status">部分批次无法核对，仅列出有完整关联的记录。</p>}
      {list.value?.batches.length === 0 && <p>未查到关联批次。这里收录从「已采纳」启动并留有记录的更新。</p>}
      {list.value?.batches.map(batch => <Batch key={batch.id} batch={batch} {...props} />)}
    </div>
  </div>;
}
