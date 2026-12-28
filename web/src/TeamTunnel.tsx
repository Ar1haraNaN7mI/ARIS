import { useLayoutEffect, useRef, useState } from "react";
import Markdown from "react-markdown";
import type { Team, TeamTunnel, TunnelMessage } from "./teamTypes";
import { tunnelMessageLabel, tunnelRequestState } from "./tunnelMessages";
import { CollaborationIcon } from "./CollaborationIcon";
import { actionLabels, messageAction } from "./collaborationActions";
import { draftPresentation, missingDraft, taggedOpinion, type DraftView } from "./draftPresentation";
import { CollaborationMemory } from "./CollaborationMemory";
import { CoworkDecision } from "./CoworkEvidence";
import { CoworkFeedback } from "./DeliveryFeedback";
import { missingReview, reviewSource, sourceTitle, taggedReview, type PeerActivity, type PeerMeta } from "./peerSources";

const tunnelStatus = { open: "通道开放", closed: "已结束", cancelled: "已取消", interrupted: "已中断" };

function PeerData({ value, exact }: { value: unknown; exact?: string }) {
  const [open, setOpen] = useState(false);
  return <details className="lp-peer-data" onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary>查看传递的数据</summary>
    {open && <pre>{exact ?? JSON.stringify(value, null, 2)}</pre>}
  </details>;
}

function SourceReference({ source, names }: { source: PeerMeta; names: Map<string, string> }) {
  return <details className="lp-source-ref">
    <summary>{sourceTitle(source)}</summary>
    <span>来自 {names.get(source.owner_id) || source.owner_id} · <time dateTime={source.observed_at}>{new Date(source.observed_at).toLocaleString()}</time></span>
    <code>来源编号 {source.source_id}</code>
  </details>;
}

export function PeerSourceCard({ activity, names, onSelectActor }: {
  activity: PeerActivity; names: Map<string, string>; onSelectActor: (id: string) => void;
}) {
  const { reader, source, action, event } = activity;
  return <article className="lp-source-card" data-peer-source={action}>
    <div className="lp-tunnel-byline">
      <CollaborationIcon action={action} />
      <button type="button" onClick={() => onSelectActor(reader)}>{names.get(reader) || reader}</button>
      {action === "read_source" ? "查阅了" : "向"}
      <button type="button" onClick={() => onSelectActor(source.owner_id)}>{names.get(source.owner_id) || source.owner_id}</button>
      {action === "read_source" ? "的来源" : "发起交叉审阅"}
      <time dateTime={event.at}>{new Date(event.at).toLocaleTimeString()}</time>
    </div>
    <SourceReference source={source} names={names} />
    {action === "review_source" && <small>{missingReview}</small>}
  </article>;
}

export function TunnelMessageCard({ tunnel, message, names, onSelectActor, onOpenTunnel, highlighted, fromDispatch, children, draft }: {
  tunnel: TeamTunnel; message: TunnelMessage; names: Map<string, string>;
  onSelectActor: (id: string) => void; onOpenTunnel?: (id: string, messageId?: string) => void;
  highlighted?: boolean; fromDispatch?: boolean; children?: React.ReactNode; draft?: DraftView;
}) {
  const state = tunnelRequestState(tunnel, message);
  const review = reviewSource(tunnel, message);
  const action = draft?.action ?? messageAction(message, tunnel);
  const targeted = !!review || action === "idle_invite" || action === "review_draft";
  const unverified = taggedOpinion(message) && !draft;
  const parentId = message.reply_to || message.proposal_id;
  const parent = parentId ? tunnel.messages.find((item) => item.id === parentId) : undefined;
  return <article className="lp-tunnel-message" data-message-id={message.id} data-highlighted={highlighted || undefined} data-side={message.from === tunnel.participants[0] ? "first" : "second"} data-tunnel-from={message.from} data-tunnel-to={message.to} data-peer-kind={message.kind}>
    <div className="lp-tunnel-byline"><strong><CollaborationIcon action={action} />{actionLabels[action]}</strong>
      <button onClick={() => onSelectActor(message.from)}>{names.get(message.from) || message.from}</button>
      <span aria-hidden="true">→</span><button onClick={() => onSelectActor(message.to)}>{names.get(message.to) || message.to}</button>
      {state && <span className="lp-peer-state">{state}</span>}
      {draft && <span className="lp-peer-state">{draft.label}</span>}
      {highlighted && <span className="lp-memory-marker">{fromDispatch ? "本轮协作请求" : targeted ? "已定位" : "记忆来源"}</span>}
      <time dateTime={message.at}>{new Date(message.at).toLocaleTimeString()}</time></div>
    {parent && <blockquote className="lp-peer-reference" title={parent.text}>{tunnelMessageLabel(parent, tunnel)} · {parent.text}</blockquote>}
    {review && <SourceReference source={review.source} names={names} />}
    {(message.cowork_choice || message.idle_only) && <CoworkDecision message={message} names={names} />}
    <div className="message-body"><Markdown components={{ a: (props) => <a {...props} target="_blank" rel="noreferrer noopener" /> }}>{message.text}</Markdown></div>
    {unverified ? <small>{missingDraft}</small> : draft ? <small>已通知作者，方案由用户决定是否合并。</small>
      : taggedReview(message) ? !review && <small>审阅来源记录不完整。</small>
      : message.data !== undefined && <PeerData value={message.data} exact={message.data_json} />}
    {children}
    {onOpenTunnel && !unverified && <button type="button" className="lp-peer-topic" onClick={() => targeted ? onOpenTunnel(tunnel.id, message.id) : onOpenTunnel(tunnel.id)}
      aria-label={`${draft ? "打开方案审阅" : review ? "打开审阅问答" : "打开协作记录"} · ${tunnel.topic}`}>{tunnel.topic} ↗</button>}
  </article>;
}

export function TeamTunnelThread({ team, tunnel, onSelectActor, onSelectTunnel, token, workspace, feedbackDisabled, focusMessageId, fromDispatch }: {
  team: Team; tunnel: TeamTunnel; onSelectActor: (id: string) => void; onSelectTunnel: (id: string) => void;
  token?: string; workspace?: string; feedbackDisabled?: boolean; focusMessageId?: string; fromDispatch?: boolean;
}) {
  const names = new Map(team.agents.map((agent) => [agent.id, agent.name]));
  const drafts = draftPresentation(team);
  const list = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const source = focusMessageId && tunnel.messages.some(m => m.id === focusMessageId) ? focusMessageId : undefined;
  useLayoutEffect(() => {
    const area = list.current;
    follow.current = !source;
    if (!area || !source) return;
    const target = area.querySelector<HTMLElement>('article[data-highlighted="true"]');
    if (!target) return;
    const rect = target.getBoundingClientRect();
    area.scrollTop += rect.top - area.getBoundingClientRect().top - Math.max(12, (area.clientHeight - rect.height) / 2);
  }, [tunnel.id, source]);
  useLayoutEffect(() => {
    if (list.current && follow.current) list.current.scrollTop = list.current.scrollHeight;
  }, [tunnel.id, tunnel.messages.length, tunnel.status, source]);
  const proposal = tunnel.decision && tunnel.messages.find(m => m.id === tunnel.decision?.proposal_id && m.kind === "proposal");
  const save = (message: TunnelMessage) => token && !team.archived &&
    <CollaborationMemory key={JSON.stringify([team.id, tunnel.id, message.id])}
      token={token} teamId={team.id} tunnel={tunnel} message={message} />;
  return <section className="lp-tunnel-thread" aria-label="协商全文" data-tunnel-id={tunnel.id}>
    <header><div><small>{tunnel.participants.map((id) => names.get(id) || id).join(" ⇄ ")}</small><h2>{tunnel.topic}</h2></div>
      {(team.tunnels?.length || 0) > 1 && <select aria-label="切换协商通道" value={tunnel.id} onChange={(e) => onSelectTunnel(e.target.value)}>
        {team.tunnels!.map((item) => <option key={item.id} value={item.id}>{item.topic}</option>)}
      </select>}
      <span className="lp-tunnel-status" data-open={tunnel.status === "open"}>{tunnelStatus[tunnel.status]}</span>
    </header>
    <div className="lp-tunnel-scroll" ref={list} onScroll={(e) => {
      const area = e.currentTarget; follow.current = area.scrollHeight - area.scrollTop - area.clientHeight < 80;
    }}>
      {tunnel.messages.map((message) => <TunnelMessageCard key={message.id} tunnel={tunnel} message={message} names={names} draft={drafts.opinion(tunnel.id, message)}
        onSelectActor={onSelectActor} highlighted={message.id === source} fromDispatch={fromDispatch}>
        {message.kind === "cowork_result" && message.reply_to && token && !team.archived && <div className="df-cowork-actions">
          {save(message)}
          <CoworkFeedback team={team} tunnel={tunnel} message={message} token={token}
            workspace={workspace} disabled={feedbackDisabled} />
        </div>}
      </TunnelMessageCard>)}
      {tunnel.decision && <section className="lp-tunnel-decision" aria-label="双方确认的结论">
        <strong><CollaborationIcon action="accept" />双方已确认</strong><p>{tunnel.decision.text}</p>
        {proposal && save(proposal)}
      </section>}
    </div>
  </section>;
}
