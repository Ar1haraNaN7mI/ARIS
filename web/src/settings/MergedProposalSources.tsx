import { ChatBubbleIcon } from "@radix-ui/react-icons";
import { CollaborationIcon } from "../CollaborationIcon";
import type { Destination } from "../ProjectSidebar";
import { MemoryTurnReceipts } from "./MemoryTurnReceipts";
import { ProposalHistory } from "./ProposalComparison";
import { ProposalReviews } from "./ProposalReviews";
import { sameSubmitter } from "./mergeReviewUsage";
import { authorTurn, byline, sourceTarget, writingTurn, type MergedProposal, type Revision } from "./memoryOrigins";

const time = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "medium" });
export function Timestamp({ value }: { value: string }) {
  const date = new Date(value);
  return <time dateTime={value} title={value}>{Number.isFinite(date.getTime()) ? time.format(date) : value}</time>;
}

export type SourceProps = {
  onSource?: (target: Destination) => void;
  receipts?: { token: string; workspace: string };
  busy: boolean;
};

export function ConfirmationSource({ confirmation, busy, onSource }: SourceProps & { confirmation: Revision }) {
  const { actor, version } = confirmation;
  const target = sourceTarget(actor);
  return <div className="mt-confirmation">
    <span>v{version} 确认 · {byline(actor)}</span>
    {target && onSource && <button className="sc-button" type="button" disabled={busy}
      onClick={() => onSource(target)}><ChatBubbleIcon aria-hidden="true" />
      {actor.evidence ? "查看确认原文" : "打开确认会话"}</button>}
  </div>;
}

export function OriginDetails({ source, proposal, receipts, busy, onSource }: SourceProps & {
  source: Revision; proposal?: MergedProposal;
}) {
  const actor = proposal?.author ?? source.actor;
  const { evidence } = actor;
  const target = sourceTarget(actor, source, proposal);
  const turn = receipts && (proposal ? authorTurn(actor, true) : writingTurn(source));
  return <>
    {evidence && <div className="mt-evidence">
      <strong><CollaborationIcon action={evidence.kind === "decision" ? "accept" : "cowork_result"} />
        {evidence.topic}</strong>
      <span>{evidence.from_name} {evidence.kind === "decision" ? "⇄" : "→"} {evidence.to_name}</span>
      <small>{evidence.kind === "decision" ? "双方确认" : "交付成果"} · <Timestamp value={evidence.at} /></small>
    </div>}
    {(actor.team_id || actor.session_id || actor.agent_id) && <dl className="mt-source">
      {actor.team_id && <><dt>协作会话</dt><dd>{actor.team_name} <code>{actor.team_id}</code></dd></>}
      {actor.session_id && <><dt>会话</dt><dd>{actor.session_name} <code>{actor.session_id}</code></dd></>}
      {actor.agent_id && <><dt>智能体</dt><dd>{actor.agent_name} <code>{actor.agent_id}</code></dd></>}
    </dl>}
    {receipts && turn && <MemoryTurnReceipts {...receipts} {...turn} memoryId={source.entry.id}
      updatedAt={source.entry.updated_at} proposalRef={proposal && { id: proposal.id, version: proposal.version }} disabled={busy} onSource={onSource} />}
    {target && onSource && <button type="button" className="sc-button mt-open-source"
      disabled={busy} onClick={() => onSource(target)}><ChatBubbleIcon aria-hidden="true" />
      {proposal ? "打开方案提交会话" : evidence ? "查看协作原文" : "打开来源会话"}</button>}
  </>;
}

export function ProposalSource({ source, proposal, ...props }: SourceProps & {
  source: Revision; proposal: MergedProposal;
}) {
  const { receipts, busy, onSource } = props;
  const latest = proposal.versions?.[0];
  const scope = receipts && { ...receipts, memoryId: source.entry.id, proposalId: proposal.id, disabled: busy, onSource,
    draft: proposal };
  return <div className="mt-evidence mt-contribution" role="group" aria-label={"合并来源 · " + proposal.name}>
    <strong>「{proposal.name}」 · 基于正式版 v{proposal.base_version} · 第 {proposal.version} 稿</strong>
    {proposal.branch && <span>{proposal.branch_batch ? "合并分支" : "方案所属分支"} · {proposal.branch}</span>}
    <span>起草人 · {byline(proposal.creator)}</span>
    <span>最后提交者 · {byline(proposal.author)}</span>
    <span>{proposal.adjusted ? "合并时有调整" : "合并时沿用原稿"}</span>
    {scope && latest && latest.version === proposal.version && sameSubmitter(latest.actor, proposal.author) &&
      <ProposalReviews version={latest} scope={scope} />}
    {scope && !!proposal.versions?.length && <ProposalHistory versions={proposal.versions} scope={scope}
      baseline={source.entry} label={"正式合并版 v" + source.version} />}
    <OriginDetails {...props} source={source} proposal={proposal} />
  </div>;
}
