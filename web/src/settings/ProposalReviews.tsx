import { useContext, useEffect, useRef, useState } from "react";
import { ArrowTopRightIcon, ChatBubbleIcon, ChevronRightIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { hasText } from "../peerSources";
import type { Destination } from "../ProjectSidebar";
import {
  exactWorker, proposalReviewDestination, proposalReviews, verdictLabels, type ProposalRead, type ProposalReviewTarget,
} from "../proposalReviews";
import type { Team } from "../teamTypes";
import { DraftInvitation } from "./DraftInvitation";
import { AuthorRequest } from "./AuthorRequestPanel";
import { authorDispatches, authorInput } from "./authorRequest";
import type { DraftInput } from "./mergeReviewModel";
import { MemoryNavigation, resolveMemoryTunnel } from "./MemoryNavigation";
import { canInviteReviewer, checkMemorySource, type ProposalVersion } from "./memoryOrigins";

export type DraftScope = {
  token: string; workspace: string; memoryId: string; proposalId: string; disabled: boolean;
  onSource?: (target: Destination) => void;
  pendingVersions?: ProposalVersion[];
  draft?: DraftInput; stamp?: string;
};

const clock = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "medium" });
function Time({ at }: { at: string }) {
  const date = new Date(at);
  return Number.isFinite(date.getTime()) ? <time dateTime={at} title={at}>{clock.format(date)}</time> : null;
}

// Show the previous draft's requests separately from reviews of this one.
// Only a verified response can establish which request produced a new draft.
function PreviousRequests({ scope, team, target, disabled }: {
  scope: DraftScope; team: Team; target: ProposalReviewTarget; disabled: boolean;
}) {
  const { draft, workspace, memoryId, stamp, token } = scope;
  const rows = draft?.versions?.filter(v => v.version === target.version - 1);
  const previous = rows?.[0];
  if (!draft || !previous || rows?.length !== 1 || previous.actor?.team_id !== team.id ||
      previous.actor.agent_id !== target.author_id || previous.actor.session_id !== target.author_session_id ||
      !team.messages?.length) return null;
  const former = { ...target, version: previous.version, updated_at: previous.updated_at };
  const requests = proposalReviews(team, former).flatMap(row => {
    const input = authorInput(workspace, stamp ?? "", memoryId, draft, row, previous);
    if (!input) return [];
    const messages = authorDispatches(input, team);
    return messages.length ? [{ input, messages }] : [];
  });
  if (!requests.length) return null;
  return <details className="ar-previous">
    <summary>上一稿的转交记录 · {requests.length}</summary>
    {requests.map(({ input, messages }) => {
      const { actorId, sessionId, review } = input.read;
      const reader = exactWorker(team, actorId, sessionId);
      return <div key={JSON.stringify([review.tunnelId, review.messageId])} className="mp-review-entry">
        <div className="mp-review-line">
          <strong>第 {previous.version} 稿 · {reader?.name || actorId}</strong>
          <b data-verdict={review.verdict}>{verdictLabels[review.verdict]}</b><Time at={review.at} />
        </div>
        <p>{review.text}</p>
        <AuthorRequest token={token} input={input} disabled={disabled} published={!scope.pendingVersions} messages={messages} />
      </div>;
    })}
  </details>;
}

export function ProposalReviews({ scope, version }: { scope: DraftScope; version: ProposalVersion }) {
  const { actor, updated_at } = version;
  const { team_id, agent_id, session_id } = actor;
  if (actor.kind !== "agent" || actor.via !== "team" || !hasText(team_id) || !hasText(agent_id) ||
    !hasText(session_id) || !hasText(scope.memoryId) || !hasText(scope.proposalId) ||
    !Number.isSafeInteger(version.version) || version.version < 1 || !hasText(updated_at) || !Number.isFinite(Date.parse(updated_at))) return null;
  const target: ProposalReviewTarget = { id: scope.memoryId, proposal_id: scope.proposalId, version: version.version,
    updated_at, author_id: agent_id, author_session_id: session_id };
  return <Reviews key={JSON.stringify([scope.token, scope.workspace, team_id, target])}
    scope={scope} teamId={team_id} target={target} invite={canInviteReviewer(scope.pendingVersions, version)} />;
}

function Reviews({ scope, teamId, target, invite }: {
  scope: DraftScope; teamId: string; target: ProposalReviewTarget; invite: boolean;
}) {
  const { token, workspace, onSource } = scope;
  const navigation = useContext(MemoryNavigation);
  const request = useRef<AbortController | null>(null);
  const [open, setOpen] = useState(false);
  const [result, setResult] = useState<{ team: Team; rows: ProposalRead[] }>();
  const [error, setError] = useState("");
  const [pending, setPending] = useState<"read" | "jump">();
  const disabled = scope.disabled || !!navigation?.busy || !!pending;
  const label = `第 ${target.version} 稿审阅`;
  useEffect(() => () => { request.current?.abort(); request.current = null; }, []);

  function close() {
    request.current?.abort();
    request.current = null;
    setOpen(false);
    setPending(undefined);
    setResult(undefined);
    setError("");
  }

  async function inspect(destination?: Destination) {
    if (disabled || request.current) return;
    if (destination && onSource) { onSource(destination); return; }
    const controller = new AbortController();
    const { signal } = controller;
    request.current = controller;
    setOpen(true);
    setError("");
    setPending(destination ? "jump" : "read");
    if (!destination) setResult(undefined);
    try {
      // Pending proposals have no timeline to perform the navigation checks.
      if (destination) {
        await checkMemorySource(token, workspace, destination, signal);
        if (signal.aborted) return;
      }
      const { team } = await rpc<{ team: Team }>(token, "teams/inspect", { id: teamId, workspace }, signal);
      if (signal.aborted) return;
      if (team?.id !== teamId || !Array.isArray(team.agents) || !Array.isArray(team.events))
        throw new Error("无法核对这份方案的原团队，请刷新后重试。");
      if (team.archived) throw new Error("来源会话已归档，请先在项目侧栏恢复会话。");
      if (destination) {
        if (!navigation || !resolveMemoryTunnel(team, destination)) throw new Error("原审阅通道或角色会话已变化，请刷新审阅记录。");
        await navigation.open(token, workspace, destination, undefined, signal);
      } else {
        setResult({ team, rows: proposalReviews(team, target) });
      }
    } catch (failure) {
      if (!signal.aborted) {
        setResult(undefined);
        setError(errorText(failure) || "读取审阅记录失败，请刷新后重试。");
      }
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }

  const team = result?.team;
  const rows = result?.rows ?? [];
  const author = team && exactWorker(team, target.author_id, target.author_session_id);
  return <div className="mp-reviews">
    <button type="button" className="mi-toggle" aria-expanded={open} disabled={scope.disabled || !!navigation?.busy}
      onClick={() => open ? close() : void inspect()}>
      <ChatBubbleIcon aria-hidden="true" />{label}<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <div className="mp-review-log" role="region" aria-label={label + "记录"}>
      <div className="mp-review-line">
        <span role="status">{pending === "read" ? "正在核对审阅记录…" : pending === "jump" ? "正在核对原会话…"
          : !result ? "审阅记录不可用" : !author ? "原作者会话已变化，无法核对本稿的审阅记录。"
          : !rows.length ? "本稿暂无可核对的查阅记录。"
          : `${new Set(rows.map(row => row.sessionId)).size} 位队友查阅 · ${rows.filter(row => row.review).length} 条意见`}</span>
        <button type="button" className="sc-icon-button" disabled={disabled} aria-label={"刷新" + label}
          title="刷新审阅记录" onClick={() => void inspect()}><ReloadIcon /></button>
      </div>
      {error && <div role="alert" className="pm-error">{error}</div>}
      {team && author && target.version > 1 && <PreviousRequests team={team} scope={scope} target={target} disabled={disabled} />}
      {team && rows.map((row, index) => {
        const { actorId, sessionId, review } = row;
        const reader = exactWorker(team, actorId, sessionId);
        if (!reader) return null;
        const version = scope.draft?.versions?.find(v => v.version === target.version && v.updated_at === target.updated_at);
        const input = scope.draft && version && authorInput(workspace, scope.stamp ?? "", scope.memoryId, scope.draft, row, version);
        const name = reader.name && team.agents.some(other => other.id !== actorId && other.name === reader.name)
          ? `${reader.name}（${actorId}）` : reader.name || actorId;
        return <div key={index} className="mp-review-entry">
          <div className="mp-review-line"><strong>{name}</strong>
            <span>查阅于 <Time at={row.at} /></span></div>
          {review ? <>
            <div className="mp-review-line"><b data-verdict={review.verdict}>{verdictLabels[review.verdict]}</b>
              <Time at={review.at} />
              {(onSource || navigation) && <button className="sc-button" type="button" disabled={disabled}
                onClick={() => {
                  const destination = proposalReviewDestination(team, target, row);
                  if (destination) void inspect(destination);
                }}>查看审阅通道<ArrowTopRightIcon /></button>}
            </div>
            <p>{review.text}</p>
            {input && <AuthorRequest token={token} input={input} disabled={disabled} published={!scope.pendingVersions}
              messages={authorDispatches(input, team)} />}
          </> : <small>暂无审阅意见</small>}
        </div>;
      })}
      {team && author && invite && <DraftInvitation token={token} workspace={workspace} team={team} target={target} disabled={disabled} />}
    </div>}
  </div>;
}
