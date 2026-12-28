import { useLayoutEffect, useRef, useState } from "react";
import { ArrowRightIcon, ChevronRightIcon, PaperPlaneIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText } from "./api";
import { CollaborationIcon } from "./CollaborationIcon";
import { ReviewFollowups, type FollowupPlan } from "./ReviewFollowups";
import { kinds, loadFixes, recheckLabels, sendFixes, statuses, type FixPreview, type FixRecheck, type ReviewFix } from "./reviewFixModel";
import "./review-fixes.css";

type Props = {
  token: string; workspace: string; teamId: string; reviewId: string; disabled: boolean;
  label?: string; refreshKey?: string;
  onReceipt?: (agent: string, session: string, turn: string) => void;
  onFollowups?: (plan: FollowupPlan) => void;
};

export function ReviewFixes(props: Props) {
  const { token, workspace, teamId, reviewId } = props;
  if (!token || !workspace || !teamId || !reviewId) return null;
  return <Panel key={JSON.stringify([token, workspace, teamId, reviewId])} {...props} />;
}

function authorKey(item: ReviewFix) {
  return JSON.stringify([item.agent_id, item.profile_id, item.model]);
}

function byAuthor(items: ReviewFix[]) {
  const groups = new Map<string, ReviewFix[]>();
  for (const item of items) {
    const key = authorKey(item);
    const group = groups.get(key);
    if (group) group.push(item);
    else groups.set(key, [item]);
  }
  return Array.from(groups.values());
}

function keepSelection(selected: Set<string>, previous: FixPreview | undefined, next: FixPreview) {
  const keep = new Set<string>();
  if (!previous || !selected.size) return keep;
  const prior = new Map(previous.items.map(item => [item.id, item]));
  for (const item of next.items) {
    const old = prior.get(item.id);
    if (selected.has(item.id) && old?.status === "open" && item.status === "open" &&
        old.session_id === item.session_id && authorKey(old) === authorKey(item) &&
        old.agent_name === item.agent_name && old.kind === item.kind && old.title === item.title && old.detail === item.detail)
      keep.add(item.id);
  }
  return keep;
}

function RecheckSummary({ delivered }: { delivered: ReviewFix[] }) {
  const counts = { resolved: 0, partial: 0, pending: 0 };
  for (const row of delivered) if (row.recheck) counts[row.recheck.state]++;
  const total = counts.resolved + counts.partial + counts.pending;
  if (!total) return null;
  return <section className="wr-rechecks" aria-label="交回复查" aria-live="polite">
    <div className="wr-fixes-bar">
      <strong>已复查 {total}/{delivered.length} 项</strong>
      <span>已解决 {counts.resolved} 项</span>
      <span>部分解决 {counts.partial} 项</span>
      <span>仍待处理 {counts.pending} 项</span>
    </div>
    <p className="wr-model">“已解决”表示这一项通过了复查。事实准确性请结合原始来源判断。</p>
  </section>;
}

function Recheck({ check }: { check: FixRecheck }) {
  const side = check.side === "before" ? "原稿" : check.side === "after" ? "交付稿" : "";
  const location = check.path || check.line || check.quote
    ? [side, check.path ?? "正文", check.line && `第 ${check.line} 行`].filter(Boolean).join(" · ") : "";
  return <div className="wr-fix-check" data-state={check.state}>
    <div className="wr-fixes-bar">
      <strong>{recheckLabels[check.state]}</strong>
      {location && <span className="wr-model">{location}</span>}
    </div>
    <p>{check.reason}</p>
    {check.quote && <blockquote>{check.quote}</blockquote>}
  </div>;
}

function Panel({ token, workspace, teamId, reviewId, disabled, label = "请原作者跟进", refreshKey, onReceipt, onFollowups }: Props) {
  const scope = { workspace, team_id: teamId, review_id: reviewId };
  const [preview, setPreview] = useState<FixPreview>();
  const [selected, select] = useState(new Set<string>());
  const [pending, setPending] = useState<"read" | "send">();
  const [error, setError] = useState("");
  const [receipt, setReceipt] = useState("");
  const active = useRef<AbortController | null>(null);
  const panel = useRef<HTMLDetailsElement>(null);
  const seenRefresh = useRef(refreshKey);
  const groups = byAuthor(preview?.items ?? []);
  const available = preview?.items.filter(item => item.status === "open") ?? [];
  const delivered = preview?.items.filter(item => item.status === "delivered") ?? [];
  const recipients = new Set(available.filter(item => selected.has(item.id)).map(item => item.agent_id)).size;
  const canSend = !!preview?.preview_id && !preview.blocked && !disabled && !pending;

  function cancel() {
    const previous = active.current;
    active.current = null;
    previous?.abort();
  }
  useLayoutEffect(() => cancel, []);
  // Coalesce review updates during a write. A newer read supersedes an old
  // read, but never aborts or replays a dispatch.
  useLayoutEffect(() => {
    if (seenRefresh.current === refreshKey || pending === "send") return;
    seenRefresh.current = refreshKey;
    if (!panel.current?.open) return;
    if (pending === "read") cancel();
    void run("read");
  }, [refreshKey, pending]);

  function toggleItem(id: string) {
    if (!canSend || active.current) return;
    const next = new Set(selected);
    if (!next.delete(id)) next.add(id);
    select(next);
  }

  async function run(mode: "read" | "send") {
    const send = mode === "send";
    if (active.current || (send && (!canSend || !selected.size))) return;
    const controller = active.current = new AbortController();
    const { signal } = controller;
    setPending(mode);
    setError("");
    function finish(failure?: string) {
      if (active.current !== controller) return;
      active.current = null;
      setPending(undefined);
      if (failure) {
        if (send) {
          setPreview(undefined);
          select(new Set());
          setError(failure + " 请先刷新进度核对派发结果。");
        } else {
          if (preview) setPreview({ ...preview, preview_id: null, followups: undefined });
          setError(failure + (preview ? " 当前显示上次读取的清单。" : ""));
        }
      }
    }
    // An aborted POST may already have reached the scheduler. Discard the
    // preview and require a fresh read and another explicit selection.
    const timer = setTimeout(() => controller.abort(), send ? 60_000 : 30_000);
    signal.onabort = () => {
      clearTimeout(timer);
      finish(send ? "派发回执超时。" : "读取跟进清单超时，请刷新进度。");
    };
    try {
      if (send && preview) {
        const batch = await sendFixes(token, scope, preview, selected, signal);
        if (active.current !== controller) return;
        setPreview({ ...preview, preview_id: null, followups: undefined, items: preview.items.map(item => selected.has(item.id)
          ? { ...item, status: "sent", batch_id: batch } : item) });
        setReceipt(`已向 ${recipients} 位原作者派发 ${selected.size} 项。刷新进度可查看交回情况。`);
        select(new Set());
      } else {
        const next = await loadFixes(token, scope, signal);
        if (active.current !== controller) return;
        select(keepSelection(selected, preview, next));
        setPreview(next);
        setReceipt("");
      }
    } catch (reason) {
      finish(errorText(reason) || (send ? "派发结果未知。" : "读取跟进清单失败。"));
    } finally {
      clearTimeout(timer);
      finish();
    }
  }

  return <details className="wr-fixes" ref={panel} onToggle={event => {
    if (event.target !== event.currentTarget) return;
    if (event.currentTarget.open) void run("read");
    else if (pending === "read") { cancel(); setPending(undefined); }
  }}>
    <summary>
      <CollaborationIcon action="dispatch" /><strong>{label}</strong>
      <ChevronRightIcon className="wr-chevron" aria-hidden="true" />
    </summary>
    <div className="wr-fixes-bar">
      <button type="button" className="wr-memory" disabled={!!pending} onClick={() => void run("read")}>
        <ReloadIcon aria-hidden="true" />刷新进度
      </button>
      {canSend && available.length > 1 && <button type="button" className="wr-memory" onClick={() =>
        select(selected.size === available.length ? new Set() : new Set(available.map(item => item.id)))}>
        {selected.size === available.length ? "清空选择" : "全选可派项"}
      </button>}
      {pending && <span role="status">{pending === "read" ? "正在读取跟进清单…" : "正在派发，请稍候…"}</span>}
    </div>
    {error && <p role="alert">{error}</p>}
    {receipt && <p role="status">{receipt}</p>}
    {preview && <>
      <RecheckSummary delivered={delivered} />
      {!!preview.skippedFigures && <p className="wr-hint">有 {preview.skippedFigures} 项旧数字差异缺少可核对的作者记录，已保留在原复盘中。</p>}
      {preview.blocked ? <p className="wr-hint">{preview.blocked}</p>
        : !groups.length && !preview.skippedFigures ? <p className="wr-hint">本次复盘没有需要原作者跟进的事项。</p>
        : !receipt && available.length > 0 && (disabled || !preview.preview_id) &&
          <p className="wr-hint">当前仅可查看进度。</p>}
      {groups.map(rows => {
        const author = rows[0];
        const name = author.agent_name || author.agent_id;
        const lastByRequest = new Map(rows.map(item => [item.request_id, item.id]));
        const duplicate = groups.some(([other]) => other.agent_id !== author.agent_id && other.agent_name === name);
        return <section className="wr-fixes-author" key={authorKey(author)} aria-label={name}>
          <div className="wr-fixes-bar">
            <strong><bdi title={author.agent_id}>{name}{duplicate && `（${author.agent_id}）`}</bdi></strong>
            <span className="wr-model">固定模型 <bdi>{author.model ?? "暂无记录"}</bdi></span>
            {author.profile_id && <span className="wr-model">档案 <bdi>{author.profile_id}</bdi></span>}
          </div>
          {rows.map(item => <div className="wr-fix" key={item.id}>
            <div className="wr-fixes-bar">
              <label>
                {item.status === "open" && !receipt && <input type="checkbox" disabled={!canSend}
                  checked={selected.has(item.id)} onChange={() => toggleItem(item.id)} />}
                <span>{item.title}</span>
              </label>
              <span className="wr-model">{kinds[item.kind]} · {item.status === "open" && receipt ? "本次未选" : statuses[item.status]}</span>
              {onReceipt && item.status === "delivered" && item.turn_id && item.request_id && item.batch_id &&
                lastByRequest.get(item.request_id) === item.id &&
                <button type="button" className="wr-memory"
                  onClick={() => onReceipt(item.agent_id, item.session_id, item.turn_id!)}>
                  查看回执<ArrowRightIcon aria-hidden="true" />
                </button>}
            </div>
            <p className="wr-fix-detail">{item.detail}</p>
            {item.reason && item.reason !== item.detail && item.reason !== preview.blocked && <p className="wr-hint">{item.reason}</p>}
            {item.recheck && <Recheck check={item.recheck} />}
          </div>)}
        </section>;
      })}
      {available.length > 0 && !receipt && !preview.blocked && preview.preview_id && !disabled &&
        <div className="wr-fixes-bar wr-fixes-confirm">
          <div>{selected.size
            ? `将调用 ${recipients} 位原作者的模型，处理选中的 ${selected.size} 项。`
            : "勾选要跟进的事项，确认后将调用原作者的模型。"}
            <p className="wr-hint">仅派给勾选的角色。其他角色若引用了这份稿件，交回后请检查汇总是否需要更新。</p>
          </div>
          <button className="wr-fixes-send" type="button" disabled={!canSend || !selected.size}
            onClick={() => void run("send")}><PaperPlaneIcon aria-hidden="true" />确认派发</button>
        </div>}
      {preview.followups && delivered.length > 0 && <ReviewFollowups plan={preview.followups} onOpen={onFollowups} />}
    </>}
  </details>;
}
