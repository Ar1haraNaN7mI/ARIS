import { useLayoutEffect, useRef, useState } from "react";
import Markdown from "react-markdown";
import type { Team, TeamTunnel, TunnelMessage } from "./teamTypes";
import { tunnelMessageLabel, tunnelRequestState } from "./tunnelMessages";
import { CollaborationIcon } from "./CollaborationIcon";
import { messageAction } from "./collaborationActions";
import { CollaborationMemory } from "./CollaborationMemory";

const tunnelStatus = { open: "通道开放", closed: "已结束", cancelled: "已取消", interrupted: "已中断" };

function PeerData({ value, exact }: { value: unknown; exact?: string }) {
  const [open, setOpen] = useState(false);
  return <details className="lp-peer-data" onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary>查看传递的数据</summary>
    {open && <pre>{exact ?? JSON.stringify(value, null, 2)}</pre>}
  </details>;
}

export function TunnelMessageCard({ tunnel, message, names, onSelectActor, onOpenTunnel, highlighted, children }: {
  tunnel: TeamTunnel; message: TunnelMessage; names: Map<string, string>;
  onSelectActor: (id: string) => void; onOpenTunnel?: (id: string) => void;
  highlighted?: boolean; children?: React.ReactNode;
}) {
  const state = tunnelRequestState(tunnel, message);
  const parentId = message.reply_to || message.proposal_id;
  const parent = parentId ? tunnel.messages.find((item) => item.id === parentId) : undefined;
  return <article className="lp-tunnel-message" data-message-id={message.id} data-highlighted={highlighted || undefined} data-side={message.from === tunnel.participants[0] ? "first" : "second"} data-tunnel-from={message.from} data-tunnel-to={message.to} data-peer-kind={message.kind}>
    <div className="lp-tunnel-byline"><strong><CollaborationIcon action={messageAction(message)} />{tunnelMessageLabel(message)}</strong>
      <button onClick={() => onSelectActor(message.from)}>{names.get(message.from) || message.from}</button>
      <span aria-hidden="true">→</span><button onClick={() => onSelectActor(message.to)}>{names.get(message.to) || message.to}</button>
      {state && <span className="lp-peer-state">{state}</span>}
      {highlighted && <span className="lp-memory-marker">记忆来源</span>}
      <time dateTime={message.at}>{new Date(message.at).toLocaleTimeString()}</time></div>
    {parent && <blockquote className="lp-peer-reference" title={parent.text}>{tunnelMessageLabel(parent)} · {parent.text}</blockquote>}
    <div className="message-body"><Markdown components={{ a: (props) => <a {...props} target="_blank" rel="noreferrer noopener" /> }}>{message.text}</Markdown></div>
    {message.data !== undefined && <PeerData value={message.data} exact={message.data_json} />}
    {children}
    {onOpenTunnel && <button type="button" className="lp-peer-topic" onClick={() => onOpenTunnel(tunnel.id)} aria-label={`打开协作记录 · ${tunnel.topic}`}>{tunnel.topic} ↗</button>}
  </article>;
}

export function TeamTunnelThread({ team, tunnel, onSelectActor, onSelectTunnel, token, focusMessageId }: {
  team: Team; tunnel: TeamTunnel; onSelectActor: (id: string) => void; onSelectTunnel: (id: string) => void;
  token?: string; focusMessageId?: string;
}) {
  const names = new Map(team.agents.map((agent) => [agent.id, agent.name]));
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
      {tunnel.messages.map((message) => <TunnelMessageCard key={message.id} tunnel={tunnel} message={message} names={names}
        onSelectActor={onSelectActor} highlighted={message.id === source}>
        {message.kind === "cowork_result" && message.reply_to && save(message)}
      </TunnelMessageCard>)}
      {tunnel.decision && <section className="lp-tunnel-decision" aria-label="双方确认的结论">
        <strong><CollaborationIcon action="accept" />双方已确认</strong><p>{tunnel.decision.text}</p>
        {proposal && save(proposal)}
      </section>}
    </div>
  </section>;
}
