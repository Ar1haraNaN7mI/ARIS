import { createContext, useContext, useLayoutEffect, useRef, useState } from "react";
import { ArrowRightIcon, EnvelopeClosedIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText } from "../api";
import { GroupedTurnUsage } from "../GroupedTurnUsage";
import { AuthorAlreadySent, AuthorSendUncertain, prepareAuthorRequest, sendAuthorRequest, type AuthorPreview } from "./authorDispatch";
import { readAuthorProgress, type AuthorProgress } from "./authorProgress";
import { authorMessage, type AuthorInput, type TeamMessage } from "./authorRequest";
import { MemoryReading } from "./MemoryNavigation";
import { canInviteReviewer } from "./memoryOrigins";
import { ProposalComparison } from "./ProposalComparison";
import "./author-request.css";

// The proposal panel owns the editor and its existing stale-version guards.
// A progress read never replaces the form's text, selection or merge preview.
export const RefreshProposals = createContext<(() => void) | undefined>(undefined);

type Props = {
  token: string; input: AuthorInput; disabled: boolean; published: boolean;
  messages?: TeamMessage[];
};

type Action = "prepare" | "send" | "read";
const clock = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
const outcomeLabels = {
  pending: "等待本次处理结果",
  completed: "本次处理已完成 · 原交付已保留",
  failed: "本次处理失败 · 原交付已保留",
  cancelled: "本次处理已取消 · 原交付已保留",
  interrupted: "本次处理中断 · 原交付已保留",
};

export function AuthorRequest(props: Props) {
  const { input, published, messages, token } = props;
  const { target, draft, read } = input;
  const latest = draft.versions?.[0];
  const reading = useContext(MemoryReading);
  const canSend = !published && reading !== false && !!input.stamp && latest?.version === target.version &&
    latest.updated_at === target.updated_at && canInviteReviewer(draft.versions, latest);
  if (!canSend && !messages?.length) return null;
  return <Request key={JSON.stringify([token, input.workspace, input.stamp, target, read.review, canSend,
    messages?.map(m => [m.id, m.at, m.queued])])} {...props} />;
}

function Request({ token, input, published, disabled, messages }: Props) {
  const [preview, setPreview] = useState<AuthorPreview>();
  const [message, setMessage] = useState(messages?.[0]);
  const [uncertain, setUncertain] = useState(false);
  const [progress, setProgress] = useState<AuthorProgress>();
  const [error, setError] = useState("");
  const [action, setAction] = useState<Action>();
  const request = useRef<AbortController | null>(null);
  const { target, read } = input;
  const submitted = !!message || uncertain;
  const busy = disabled || !!action;
  const revise = read.review.verdict === "revise";

  useLayoutEffect(() => () => { request.current?.abort(); request.current = null; }, []);
  useLayoutEffect(() => {
    if (!disabled) return;
    setPreview(undefined);
    request.current?.abort();
  }, [disabled]);

  async function perform(kind: Action) {
    if (busy || request.current || (kind !== "read" && submitted) || (kind === "send" && !preview)) return;
    const controller = request.current = new AbortController();
    const { signal } = controller;
    const timer = setTimeout(() => controller.abort(), 30_000);
    setAction(kind);
    setError("");
    setPreview(undefined);
    if (kind === "read") setProgress(undefined);
    try {
      if (kind === "prepare") {
        const value = await prepareAuthorRequest(token, input, signal);
        signal.throwIfAborted();
        setPreview(value);
      } else if (kind === "send" && preview) {
        const value = await sendAuthorRequest(token, input, preview, signal);
        if (request.current === controller) setMessage(value);
      } else {
        const value = await readAuthorProgress(token, input, published, message, signal);
        signal.throwIfAborted();
        setMessage(value.message); setUncertain(false); setProgress(value);
      }
    } catch (failure) {
      if (request.current !== controller) return;
      if (failure instanceof AuthorAlreadySent || failure instanceof AuthorSendUncertain) {
        setUncertain(true); setError(failure.message);
      } else if (!signal.aborted) setError(errorText(failure) || "暂时无法核对原作者记录。");
      else if (!disabled) setError("核对已中止，可稍后重试。");
    } finally {
      clearTimeout(timer);
      if (request.current === controller) { request.current = null; setAction(undefined); }
    }
  }

  return <div className="ar-request" aria-busy={!!action}>
    <div className="ar-actions">
      {submitted ? <>
        {message && <span>已转交 · <time dateTime={message.at} title={message.at}>{clock.format(new Date(message.at))}</time></span>}
        <button type="button" className="mi-toggle" disabled={busy} onClick={() => void perform("read")}>
          <ReloadIcon aria-hidden="true" />{progress ? "刷新处理进度" : "查看处理进度"}</button>
      </> : !preview && <button type="button" className="mi-toggle" disabled={busy} onClick={() => void perform("prepare")}>
        <EnvelopeClosedIcon aria-hidden="true" />请原作者处理</button>}
      {action && <span role="status">{action === "prepare" ? "正在核对稿件和模型…" : action === "send"
        ? "正在核对并转交…" : "正在核对原作者回执…"}</span>}
    </div>
    {error && <div role="alert" className="mi-warning">{error}</div>}
    {preview && <div className="ar-summary">
      <strong>{preview.teamName} · {preview.author} · {preview.model}</strong>
      <div>{revise ? "核实建议，按需续写第 " + target.version + " 稿。新稿仍由你确认合并。" :
        "请作者说明依据，保留第 " + target.version + " 稿。"} 当前编辑留在本页。</div>
      <div className="ar-cost">原作者会在原会话中单独处理这条意见，保留{preview.final ? "原最终交付" : "原交付"}。发送会调用模型并产生用量。</div>
      <details><summary>查看完整指派</summary><p dir="auto">{authorMessage(input)}</p></details>
      <div className="ar-actions">
        <button type="button" className="sc-button sc-primary" disabled={busy} onClick={() => void perform("send")}>
          发送给原作者<ArrowRightIcon aria-hidden="true" /></button>
        <button type="button" className="sc-button" disabled={busy} onClick={() => setPreview(undefined)}>取消</button>
      </div>
    </div>}
    {progress && <Evidence token={token} input={input} progress={progress} disabled={busy} />}
  </div>;
}

function Evidence({ token, input, progress, disabled }: {
  token: string; input: AuthorInput; progress: AuthorProgress; disabled: boolean;
}) {
  const refresh = useContext(RefreshProposals);
  const { message, author, round, newer, unavailable, changed, outcome, evidenceProblem } = progress;
  const { workspace, target, draft } = input;
  const before = draft.versions?.find(v => v.version === target.version);
  const session = target.author_session_id;
  return <div className="ar-summary">
    <div role="status"><strong>{author}</strong> · {outcome ? outcomeLabels[outcome] : message.queued ? "等待开工" :
      !round ? "尚未匹配到处理轮次。开工后可刷新，精简记录可能缺少指派原文。" :
      round.ended ? "本轮已结束" : "已开工"}</div>
    {evidenceProblem && <div role="alert" className="mi-warning">{evidenceProblem}</div>}
    {outcome === "completed" && !round && !evidenceProblem && <div>尚未匹配到本次转交的会话轮次。</div>}
    {round && <div>{round.read ? "已取回意见" : "尚无取回意见的完整回执"}
      {newer && " · 同轮提交第 " + newer.version + " 稿"}</div>}
    {round?.answer && <div><strong>同轮答复</strong><p dir="auto">{round.answer}</p></div>}
    {before && newer && <details open>
      <summary>对照修订前后</summary>
      <ProposalComparison before={before} after={newer} labels={["第 " + before.version + " 稿", "第 " + newer.version + " 稿"]} />
    </details>}
    {unavailable && <div className="mi-warning">当前备选方案不可用。若已合并，可在版本历史里查看当时的稿次。</div>}
    {changed && refresh && <div className="ar-actions"><span>正式版或方案已更新。</span>
      <button className="sc-button" type="button" disabled={disabled} onClick={refresh}>载入最新版本并保留编辑</button>
    </div>}
    {round && <GroupedTurnUsage token={token} workspace={workspace} turns={[{
      key: JSON.stringify([session, round.turn]), who: author, session_id: session, turn_id: round.turn,
      actions: new Set(["处理第 " + target.version + " 稿意见"]), messages: 1,
    }]} incomplete={!round.ended} disabled={disabled} label="原作者处理用量"
      description="核对派工所在轮次的所有模型请求和 KEI 回执。" />}
  </div>;
}
