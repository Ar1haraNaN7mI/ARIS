import { useLayoutEffect, useRef, useState } from "react";
import { CheckCircledIcon, ChevronRightIcon, ListBulletIcon, PaperPlaneIcon } from "@radix-ui/react-icons";
import { errorText } from "./api";
import { RevisionHistory } from "./RevisionHistory";
import { RevisionPicker } from "./RevisionPicker";
import { dispatchRevision, previewRevision, type RevisionItem, type RevisionPreview, type Selection } from "./revisionPlan";
import { openRevision, revisionKey, saveRevision } from "./revisionScratch";
import type { ResultThread } from "./resultThreadModel";
import "./revision-desk.css";

type Props = { token: string; workspace: string; threads: ResultThread[]; disabled: boolean;
  onOpen: (thread: ResultThread) => void; onSubmitting: (active: boolean) => void };

export function RevisionDesk(props: Props) {
  const accepted = props.threads.filter(t => t.side === "publisher" &&
    t.messages.at(-1)?.kind === "accept" && t.messages.at(-2)?.kind === "reply");
  if (!accepted.length) return null;
  const storage = revisionKey(props.workspace, accepted[0]);
  const key = JSON.stringify([storage, props.token, accepted.map(t => [t.id, t.messages.at(-1)!.id])]);
  return <Desk key={key} {...props} storage={storage} accepted={accepted} />;
}

function Desk({ token, workspace, threads, disabled, accepted, onOpen, onSubmitting, storage }: Props & {
  storage: string; accepted: ResultThread[];
}) {
  const [open, setOpen] = useState(false);
  const [{ choice, status }, edit] = useState(() => openRevision(storage, accepted));
  const [preview, setPreview] = useState<RevisionPreview>();
  const [pending, setPending] = useState<"prepare" | "send">();
  const [error, setError] = useState("");
  const [receipt, setReceipt] = useState<string>();
  const [lastSent, rememberSent] = useState<string>();
  const [prepared, announce] = useState("");
  const draft = useRef<HTMLElement>(null);
  const controller = useRef<AbortController | null>(null);
  const busy = disabled || !!pending;
  const { items, instruction } = choice;
  const author = accepted[0].binding.publisher;
  const label = (author.team_name || author.team_id) + " · " + (author.agent_name || author.agent_id);
  useLayoutEffect(() => () => {
    controller.current?.abort();
    controller.current = null;
  }, []);

  function change(next: Selection) {
    if (busy) return;
    announce("");
    setError("");
    setPreview(undefined);
    edit({ choice: next, status: saveRevision(storage, next) ? "草稿已保存在本窗口。" : "当前窗口无法暂存草稿。" });
  }

  // A fresh picker starts with every opinion checked. For a new review
  // select just the requested sources. Merge into existing drafts by ID
  // without replacing any notes or pre-authorising another dispatch.
  function prepare(rows: RevisionItem[]) {
    if (busy || controller.current || !rows.length) return;
    const editing = !receipt && !!status;
    const current = editing ? items.slice() : [];
    for (const row of rows) {
      const acceptedId = row.thread.messages.at(-1)?.id;
      const thread = accepted.find(t => t.id === row.thread.id && t.messages.at(-1)?.id === acceptedId);
      if (!thread) return;
      const i = current.findIndex(item => item.thread.id === thread.id);
      if (i < 0) current.push({ thread, note: row.note });
    }
    change({ items: current, instruction: editing ? instruction : "" });
    announce(editing ? "已合入当前草稿，保留了原有选择和要求。请核对后再发送。" :
      "已从派工记录带入所选意见和逐条要求。请核对后再发送。");
    setReceipt(undefined);
    setOpen(true);
    requestAnimationFrame(() => draft.current?.focus());
  }

  async function run(send: boolean) {
    if (controller.current || disabled || receipt || !items.length || (send && (!preview || preview.problem))) return;
    const request = controller.current = new AbortController();
    const { signal } = request;
    const timer = setTimeout(() => request.abort(), send ? 60_000 : 30_000);
    if (send) onSubmitting(true);
    setPending(send ? "send" : "prepare");
    setError("");
    try {
      if (send && preview) {
        const id = await dispatchRevision(token, preview, signal);
        signal.throwIfAborted();
        saveRevision(storage);
        setReceipt(id);
        rememberSent(id);
      } else {
        setPreview(undefined);
        const report = await previewRevision(token, workspace, choice, signal);
        signal.throwIfAborted();
        setPreview(report);
      }
    } catch (reason) {
      if (controller.current === request) {
        setPreview(undefined);
        const retry = send ? "派工结果尚未确认，请先查看「修订派工记录」。" : "预览超时，请重新核对。";
        setError(signal.aborted ? retry : errorText(reason) || retry);
      }
    } finally {
      clearTimeout(timer);
      if (controller.current === request) {
        controller.current = null;
        setPending(undefined);
        if (send) onSubmitting(false);
      }
    }
  }

  return <div className="rd-desk">
    <div className="rd-tools">
      <button className="er-button rd-toggle" type="button" disabled={busy} aria-expanded={open}
        onClick={() => { setOpen(!open); if (open && !receipt) setPreview(undefined); }}>
        <ListBulletIcon aria-hidden="true" />{receipt ? "本次修订" : "整理修订清单"} · 已采纳 {accepted.length}
        <ChevronRightIcon aria-hidden="true" />
      </button>
    </div>
    {open && <section className="rd-plan" aria-busy={!!pending} aria-label="整理本稿修订意见" ref={draft} tabIndex={-1}>
      {receipt ? <>
        <div role="status" className="rd-sent"><CheckCircledIcon aria-hidden="true" />
          已向 {label} 发送 {items.length} 条意见</div>
        <p>可在作者会话查看进度，交付后在修订派工记录里对照原稿。</p>
        <button className="er-button" type="button" disabled={busy}
          onClick={() => onOpen(items[0].thread)}>查看作者会话</button>
      </> : <>
        {prepared && <p role="status">{prepared}</p>}
        <p>从整份稿件的已采纳意见中选择，按下方顺序交给原作者。留空时，作者按原问答和采纳记录核对。</p>
        <RevisionPicker threads={accepted} items={items} onChange={items => change({ items, instruction })} disabled={busy} />
        <label className="rd-note">整稿要求（可选）
          <textarea value={instruction} disabled={busy} rows={2} placeholder="例如保留现有目录，表格统一按月末统计"
            onChange={event => change({ items, instruction: event.target.value })} />
        </label>
        {status && <p>{status}</p>}
        {pending && <p role="status">{pending === "send" ? "正在核对版本并派给原作者…" : "正在核对已采纳意见、当前稿和作者模型…"}</p>}
        {error && <p role="alert">{error}</p>}
        {preview && <div className="rd-preview" aria-label="修订预览">
          <strong>交给 <bdi>{label}</bdi> · {items.length} 条</strong>
          <p title={preview.currentId}>{preview.previous ? "意见来自旧稿，先核对当前稿已有的修改。" : "意见针对当前稿。"}
            当前稿 {preview.currentId.slice(-12)}</p>
          <p>模型档案 <bdi>{preview.profile}</bdi>{preview.model && " · " + preview.model}{preview.protocol && " · " + preview.protocol}</p>
          {preview.problem ? <p role="alert">{preview.problem}，请先在作者会话检查模型或 KEI 连接。</p> :
            <p>发送后仅启动原作者，更新该角色的交付。原有聊天草稿保持不变。</p>}
          <details><summary>查看实际发送内容</summary><pre>{preview.message}</pre></details>
        </div>}
        <div className="rd-actions">
          {preview?.problem && <button type="button" className="er-button" disabled={busy}
            onClick={() => onOpen(items[0].thread)}>前往作者会话</button>}
          <button type="button" className="er-button" disabled={busy || !items.length} onClick={() => void run(false)}>
            {preview ? "重新核对" : "预览修订清单"}
          </button>
          {preview && !preview.problem && <button type="button" className="er-button rd-submit" disabled={busy}
            onClick={() => void run(true)}><PaperPlaneIcon aria-hidden="true" />发送给原作者</button>}
        </div>
      </>}
    </section>}
    <RevisionHistory token={token} workspace={workspace} threads={threads} disabled={busy} refresh={lastSent} onPrepare={prepare} />
  </div>;
}
