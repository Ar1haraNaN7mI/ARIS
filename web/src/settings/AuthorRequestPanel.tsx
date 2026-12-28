import { createContext, useContext, useLayoutEffect, useRef, useState } from "react";
import { ArrowRightIcon, EnvelopeClosedIcon, ReloadIcon, ResumeIcon } from "@radix-ui/react-icons";
import { errorText } from "../api";
import { recoveryId } from "../modelChoices";
import { GroupedTurnUsage } from "../GroupedTurnUsage";
import { AuthorAlreadySent, AuthorModelUnavailable, AuthorSendUncertain, prepareAuthorRequest, sendAuthorRequest,
  type AuthorModelChoice, type AuthorPreview } from "./authorDispatch";
import { AuthorModelPicker } from "./AuthorModelPicker";
import { readAuthorProgress, type AuthorAttempt, type AuthorProgress } from "./authorProgress";
import { authorMessage, type AuthorInput, type TeamMessage } from "./authorRequest";
import { MemoryReading } from "./MemoryNavigation";
import type { AuthorFlow } from "../authorFlow";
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
const clock = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "medium" });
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
    messages?.map(m => [m.id, m.at, m.queued])])} {...props} canSend={canSend} />;
}

// The card never carries the draft body. Only clicking the progress button
// may resolve it. The dispatch remains read-only until the snapshot matches.
export function AuthorCardProgress({ token, workspace, latest, initial, disabled, allowRetry = true }: {
  token: string; workspace: string; latest: NonNullable<AuthorFlow["latest"]>;
  initial?: AuthorProgress; disabled?: boolean; allowRetry?: boolean;
}) {
  const { message, notice } = latest;
  const reading = useContext(MemoryReading);
  const input: AuthorInput = { ...notice, workspace, draft: { id: notice.target.proposal_id, name: "" } };
  return <Request key={JSON.stringify([token, workspace, message.id, message.at, message.text, notice.read.review, reading])}
    token={token} input={input} fromChat published={false} messages={[message]} initial={initial}
    disabled={!!disabled} canSend={allowRetry && reading !== false} />;
}

function Request({ token, input: source, published, disabled, messages, canSend: permitted, fromChat = false, initial }:
    Props & { canSend: boolean; fromChat?: boolean; initial?: AuthorProgress }) {
  const [preview, setPreview] = useState<AuthorPreview>();
  const [picker, setPicker] = useState<{ original: string; vision: boolean; initial?: AuthorModelChoice }>();
  const [message, setMessage] = useState(messages?.at(-1));
  const [uncertain, setUncertain] = useState(false);
  const [progress, setProgress] = useState<AuthorProgress | undefined>(initial);
  const [error, setError] = useState("");
  const [action, setAction] = useState<Action>();
  const request = useRef<AbortController | null>(null);
  const input = progress?.resolved ?? source;
  const { target, read } = input;
  const head = input.draft.versions?.[0];
  const canSend = permitted && (!fromChat || (!!message && !!progress?.resolved && head?.version === target.version &&
    head.updated_at === target.updated_at && canInviteReviewer(input.draft.versions, head)));
  const submitted = !!message || uncertain;
  const busy = disabled || !!action;
  const revise = read.review.verdict === "revise";
  const retryOf = canSend && !uncertain && progress?.retryOf === message?.id ? progress?.retryOf : undefined;
  const previous = progress?.previous ?? [];

  useLayoutEffect(() => () => { request.current?.abort(); request.current = null; }, []);
  useLayoutEffect(() => {
    if (!disabled && canSend) return;
    setPicker(undefined);
    setPreview(undefined);
    if (!disabled) return;
    request.current?.abort();
  }, [disabled, canSend]);

  async function perform(kind: Action, choice?: AuthorModelChoice) {
    if (busy || request.current || (kind !== "read" && (!canSend || (submitted && !retryOf))) ||
        (kind === "send" && (!preview || preview.retryOf !== retryOf))) return;
    const controller = request.current = new AbortController();
    const { signal } = controller;
    const timer = setTimeout(() => controller.abort(), 30_000);
    setAction(kind);
    setError("");
    setPreview(undefined);
    // Once a retry may have reached the service, the previous receipt no
    // longer authorizes another attempt. Resolve it with a fresh ledger read.
    if (kind !== "prepare") { setPicker(undefined); setProgress(undefined); }
    try {
      if (kind === "prepare") {
        const value = await prepareAuthorRequest(token, input, signal, retryOf, choice);
        signal.throwIfAborted();
        setPicker(undefined);
        setPreview(value);
      } else if (kind === "send" && preview) {
        const value = await sendAuthorRequest(token, input, preview, signal);
        if (request.current === controller) setMessage(value);
      } else {
        const value = await readAuthorProgress(token, source, published, message, signal, fromChat);
        signal.throwIfAborted();
        setMessage(value.message); setUncertain(false); setProgress(value);
      }
    } catch (failure) {
      if (request.current !== controller) return;
      if (kind === "prepare" && !signal.aborted && failure instanceof AuthorModelUnavailable) {
        setPicker({ original: failure.original, vision: failure.vision });
        setError(failure.message);
        return;
      }
      setPicker(undefined);
      if (retryOf) setProgress(undefined);
      if (failure instanceof AuthorAlreadySent || failure instanceof AuthorSendUncertain) {
        setUncertain(true); setError(failure.message);
      } else if (!signal.aborted) setError(errorText(failure) || "暂时无法核对原作者记录。");
      else if (!disabled) setError("核对已中止，可稍后重试。");
    } finally {
      clearTimeout(timer);
      if (request.current === controller) { request.current = null; setAction(undefined); }
    }
  }

  return <div className="ar-request" aria-busy={!!action} data-inline={fromChat || undefined}>
    <div className="ar-actions">
      {picker ? null : submitted ? <>
        {message && !uncertain && (!fromChat || progress) && <span>{previous.length ? "第 " + (previous.length + 1) + " 次转交" : "已转交"} · <Time message={message} /></span>}
        <button type="button" className="mi-toggle" disabled={busy} onClick={() => void perform("read")}>
          <ReloadIcon aria-hidden="true" />{progress ? "刷新处理进度" : "查看处理进度"}</button>
        {fromChat && !initial && progress && <button type="button" className="mi-toggle" disabled={busy}
          onClick={() => { setPreview(undefined); setProgress(undefined); setError(""); }}>收起进度</button>}
      </> : !preview && <button type="button" className="mi-toggle" disabled={busy} onClick={() => void perform("prepare")}>
        <EnvelopeClosedIcon aria-hidden="true" />请原作者处理</button>}
      {action && <span role="status">{action === "prepare" ? "正在核对稿件和模型…" : action === "send"
        ? "正在核对并转交…" : "正在核对原作者回执…"}</span>}
    </div>
    {error && <div role="alert" className="mi-warning">{error}</div>}
    {progress && <>
      <Evidence token={token} input={input} attempt={progress} disabled={busy} />
      {previous.length > 0 && <AttemptUsage token={token} input={input} attempts={[...previous, progress]} disabled={busy} />}
      {progress.retryHint && <div>{progress.retryHint}</div>}
      {retryOf && !preview && !picker && <button type="button" className="mi-toggle" disabled={busy} onClick={() => void perform("prepare")}>
        <ResumeIcon aria-hidden="true" />预览续办</button>}
    </>}
    {picker && canSend && <AuthorModelPicker token={token} workspace={input.workspace} {...picker}
      disabled={busy} onSelect={choice => void perform("prepare", choice)}
      onCancel={() => { if (!busy) { setPicker(undefined); setError(""); } }} />}
    {preview && <div className="ar-summary">
      <strong>{preview.teamName} · {preview.author} · {preview.model}</strong>
      {preview.canChoose && <div className="ar-actions">
        <span>本次档案 [{preview.choice?.profileId ?? recoveryId(preview.profileId)}] · {preview.keySource}
          {preview.choice && preview.choice.profileId !== recoveryId(preview.profileId) && <> · 原作者仍绑定 [{preview.profileId}]</>}</span>
        <button type="button" className="mi-toggle" disabled={busy} onClick={() => {
          setPreview(undefined);
          setPicker({ original: preview.profileId, vision: preview.vision, initial: preview.choice });
        }}>仅本次换模型</button>
      </div>}
      {preview.backups && <div>备用顺序（按配置） · {preview.backups}</div>}
      {preview.retryOf && <div>从第 {previous.length + 1} 次转交续办，原作者会重新核对同一条意见。此前的处理记录和用量单独保留。</div>}
      <div>{revise ? "核实建议，按需续写第 " + target.version + " 稿。新稿仍由你确认合并。" :
        "请作者说明依据，保留第 " + target.version + " 稿。"}{!fromChat && " 当前编辑留在本页。"}</div>
      <div className="ar-cost">原作者会在原会话中单独处理这条意见，保留{preview.final ? "原最终交付" : "原交付"}。发送会调用模型并产生用量。</div>
      <details><summary>查看完整指派</summary><p dir="auto">{authorMessage(input)}</p></details>
      <div className="ar-actions">
        <button type="button" className="sc-button sc-primary" disabled={busy} onClick={() => void perform("send")}>
          {preview.retryOf ? <>确认续办<ResumeIcon aria-hidden="true" /></> :
            <>发送给原作者<ArrowRightIcon aria-hidden="true" /></>}</button>
        <button type="button" className="sc-button" disabled={busy} onClick={() => setPreview(undefined)}>取消</button>
      </div>
    </div>}
    {previous.length > 0 && <details className="ar-history">
      <summary>此前处理记录 · {previous.length} 次</summary>
      {previous.map((attempt, i) =>
        <Evidence key={attempt.message.id} token={token} input={input} attempt={attempt} disabled={busy} number={i + 1} />)}
    </details>}
  </div>;
}

function Time({ message }: { message: TeamMessage }) {
  return <time dateTime={message.at} title={message.at}>{clock.format(new Date(message.at))}</time>;
}

const outcomes = { pending: "处理中", completed: "已完成", failed: "失败", interrupted: "中断", cancelled: "已取消" };

function AttemptUsage({ token, input, attempts, disabled, number }: {
  token: string; input: AuthorInput; attempts: AuthorAttempt[]; disabled: boolean; number?: number;
}) {
  const { workspace, target } = input;
  const session = target.author_session_id;
  const all = attempts.length > 1;
  const turns = attempts.flatMap(({ author, round, usageTurn, outcome }, i) => {
    const turn = round?.turn ?? usageTurn;
    if (!turn) return [];
    const action = all ? "第 " + (i + 1) + " 次转交" + (outcome ? " · " + outcomes[outcome] : "")
      : "处理第 " + target.version + " 稿意见";
    return [{ key: JSON.stringify([session, turn]), who: author, session_id: session, turn_id: turn,
      actions: new Set([action]), messages: 1 }];
  });
  if (!turns.length) return null;
  const missing = attempts.length - turns.length;
  const open = attempts.some(a => (a.round || a.usageTurn) && !a.round?.ended);
  const description = all ? "仅统计这条审阅意见的 " + turns.length + " 轮处理，不含原交付。" +
    (missing ? "另有 " + missing + " 次转交未匹配到轮次，未计入合计。" : "") +
    (open ? "部分轮次缺少结束记录，用量可能继续更新。" : "") : "核对派工所在轮次的所有模型请求和 KEI 回执。";
  return <GroupedTurnUsage token={token} workspace={workspace} turns={turns} groupBySpeaker={all}
    incomplete={!!missing || open} disabled={disabled} description={description}
    label={all ? "历次处理用量" : number ? "第 " + number + " 次处理用量" : "原作者处理用量"} />;
}

function Evidence({ token, input, attempt, disabled, number }: {
  token: string; input: AuthorInput; attempt: AuthorAttempt; disabled: boolean; number?: number;
}) {
  const refresh = useContext(RefreshProposals);
  const { message, author, round, newer, unavailable, changed, outcome, evidenceProblem, error } = attempt;
  const { target, draft } = input;
  const before = draft.versions?.find(v => v.version === target.version);
  return <div className="ar-summary">
    {number && <div>第 {number} 次转交 · <Time message={message} /></div>}
    <div role={number ? undefined : "status"}><strong>{author}</strong> · {outcome ? outcomeLabels[outcome] : message.queued ? "等待开工" :
      !round ? "尚未匹配到处理轮次。开工后可刷新，精简记录可能缺少指派原文。" :
      round.ended ? "本轮已结束" : "已开工"}</div>
    {attempt.route && <div>本次选用 {attempt.route.model} · 档案 [{attempt.route.profileId}]
      {attempt.route.profileId !== recoveryId(attempt.route.originalProfileId) && <> · 原档案 [{attempt.route.originalProfileId}]</>}</div>}
    {error && <div className="mi-warning" dir="auto">{error}</div>}
    {evidenceProblem && <div role="alert" className="mi-warning">{evidenceProblem}</div>}
    {outcome === "completed" && !round && !evidenceProblem && <div>尚未匹配到本次转交的会话轮次。</div>}
    {round && <div>{round.read ? "已取回意见" : "尚无取回意见的完整回执"}
      {newer && " · 同轮提交第 " + newer.version + " 稿"}</div>}
    {round?.answer && <div><strong>同轮答复</strong><p dir="auto">{round.answer}</p></div>}
    {before && newer && <details open>
      <summary>对照修订前后</summary>
      <ProposalComparison before={before} after={newer} labels={["第 " + before.version + " 稿", "第 " + newer.version + " 稿"]} />
    </details>}
    {!number && unavailable && <div className="mi-warning">当前备选方案不可用。若已合并，可在版本历史里查看当时的稿次。</div>}
    {!number && changed && refresh && <div className="ar-actions"><span>正式版或方案已更新。</span>
      <button className="sc-button" type="button" disabled={disabled} onClick={refresh}>载入最新版本并保留编辑</button>
    </div>}
    {!number && changed && !refresh && !newer && <div>正式记忆或方案已更新，可在项目记忆中查看最新版本。</div>}
    <AttemptUsage token={token} input={input} attempts={[attempt]} number={number} disabled={disabled} />
  </div>;
}
