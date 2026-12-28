import { memo, useMemo, type CSSProperties } from "react";
import { useTranscriptScroll, type AnswerJump } from "./useTranscriptScroll";
import Markdown from "react-markdown";
import { FileTextIcon, PersonIcon } from "@radix-ui/react-icons";
import { sessionTimeline } from "./AgentTranscript";
import { ToolIcon } from "./ToolIcon";
import { ProjectResultReceipt } from "./ProjectResultReceipt";
import { ResultQuestion } from "./ResultQuestion";
import { threadTarget } from "./resultThreadModel";
import { RevisionDispatch } from "./RevisionDispatch";
import { BranchDispatchCard } from "./BranchDispatchCard";
import { branchDispatches, type BranchDispatch } from "./branchDispatches";
import { revisionDispatches, type RevisionDispatchData } from "./revisionDispatchModel";
import { ReviewFixCard } from "./ReviewFixCard";
import { AuthorCardProgress } from "./settings/AuthorRequestPanel";
import { reviewFixDispatches, type FixDispatch } from "./reviewFixDispatch";
import { presentTool } from "./toolPresentation";
import { modelColors } from "./ProcessRelay";
import { AgentGlyph } from "./AgentGlyph";
import { sessionModelIdentities, type SessionModelIdentity } from "./sessionModelIdentity";
import { formatTime, ReusedSources } from "./TeamConversation";
import { teamEventRows, type ReusedDelivery } from "./deliveryReuse";
import type { CapacityOffer } from "./capacityOffer";
import { RunningBorder } from "./RunningBorder";
import type { ModelProfile, Team, TeamAgent, TeamTunnel, TunnelMessage } from "./teamTypes";
import { PeerSourceCard, TunnelMessageCard } from "./TeamTunnel";
import { peerActivities, peerTools, toolOutcome, type PeerTool } from "./peerTools";
import { draftPresentation, type DraftView } from "./draftPresentation";
import type { AuthorFlow } from "./authorFlow";
import { isDraftEvent } from "./proposalReviews";
import type { PeerActivity } from "./peerSources";
import { mirrorsReceivedTunnelMessage } from "./tunnelMessages";
import { CollaborationIcon } from "./CollaborationIcon";
import { actionLabels, toolAction, type CollaborationAction } from "./collaborationActions";
import type { MemoryReference, SessionEvent, SessionResult } from "./types";
import { MemoryReferences, MemoryUpdate } from "./MemoryReferences";
import type { MemoryUpdateEvent } from "./memoryTrace";
import { pendingMcpInput } from "./types";
import { ModelReceipts } from "./ModelReceipts";
import { adminAgent, conversationAgents, messageSource, teamIsActive } from "./teamConversationModel";

type Entry = { id: string; at: string; user?: string; source?: "user" | "admin" | "unknown"; recipient?: string; queued?: boolean; agent?: TeamAgent; identity?: SessionModelIdentity; event?: SessionEvent; references?: MemoryReference[]; update?: MemoryUpdateEvent; receipts?: SessionEvent[]; tool?: Extract<ReturnType<typeof sessionTimeline>[number], { kind: "tool" }>; peer?: { tunnel: TeamTunnel; message: TunnelMessage }; note?: string; noteLabel?: string; action?: CollaborationAction; partial?: boolean;
  branch?: BranchDispatch; revision?: RevisionDispatchData; fix?: FixDispatch; offer?: CapacityOffer; activity?: PeerActivity; peerTool?: PeerTool; draft?: DraftView; followup?: AuthorFlow; continuation?: { action: "delivery_reused" | "admin_replanned"; reuse?: ReusedDelivery; message: string } };
export function conversationEntries(team: Team, sessions: Record<string, SessionResult>, agentId?: string, profiles: ModelProfile[] = []): Entry[] {
  const entries: Entry[] = [{ id: "goal", at: team.created_at, user: team.goal }];
  const sources = peerActivities(team);
  const drafts = draftPresentation(team);
  const branchLog = branchDispatches(team);
  const requests = new Map<string, AuthorFlow>();
  const finished = new Set<string>();
  for (const { index, event, reuse, offer, reservation, draft, followup } of teamEventRows(team, drafts, branchLog)) {
    if (followup) {
      const { messageId, author, action } = followup;
      const result = action === "author_stopped" || action === "author_done";
      if (result) finished.add(messageId);
      else requests.set(messageId, followup);
      if (!agentId || agentId === author.id) entries.push({
        id: result ? messageId + "/result" : messageId, at: event.at, agent: author, action, followup,
      });
      continue;
    }
    if (isDraftEvent(event)) {
      // The validated notice already displays the written opinion to both roles.
      if (draft?.action === "read_draft" && (!agentId || draft.row.actorId === agentId || draft.target.author_id === agentId)) {
        entries.push({ id: `proposal:${team.id}:${index}`, at: event.at, draft });
      }
      continue;
    }
    if (event.kind === "capacity_offer" || event.kind === "capacity_reserved") {
      const capacity = offer ?? reservation;
      if (capacity?.actor && (!agentId || agentId === capacity.actor)) {
        entries.push({ id: `${offer ? "offer" : "reservation"}:${team.id}:${index}`, at: event.at, offer,
          agent: team.agents.find(a => a.id === capacity.actor), action: event.kind, note: capacity.detail,
          noteLabel: event.message });
      }
      continue;
    }
    if (event.kind === "delivery_reused" || event.kind === "admin_replanned") {
      const relevant = event.kind === "admin_replanned" ? adminAgent(team)?.id === agentId
        : reuse?.recipient.id === agentId || reuse?.sources.some(source => source.author?.id === agentId);
      if (!agentId || relevant) {
        const scoped = reuse && agentId && agentId !== reuse.recipient.id
          ? { ...reuse, sources: reuse.sources.filter(source => source.author?.id === agentId) } : reuse;
        entries.push({ id: `continuation:${team.id}:${index}`, at: event.at,
          continuation: { action: event.kind, reuse: scoped, message: event.message } });
      }
      continue;
    }
    const activity = sources.get(event);
    if (activity && !activity.review && (!agentId || activity.reader === agentId || activity.source.owner_id === agentId)) {
      entries.push({ id: `peer-source:${team.id}:${index}`, at: event.at, activity });
    }
    if (event.kind !== "cowork_turn_started" && event.kind !== "cowork_turn_finished" && event.kind !== "consultation_preserved"
      && event.kind !== "final_review" && event.kind !== "dependency_refresh") continue;
    if (agentId && agentId !== event.agent_id) continue;
    const agent = team.agents.find((member) => member.id === event.agent_id);
    const note = event.kind === "final_review" ? "交付依据已更新，主笔开始核对最新完成的材料。" : event.message;
    if (agent) entries.push({ id: `team:${agent.id}:${event.kind}:${event.at}`, at: event.at, agent, action: event.kind, noteLabel: actionLabels[event.kind], note });
  }
  const { plans } = revisionDispatches(team);
  const fixes = reviewFixDispatches(team);
  for (const message of team.messages || []) {
    if (agentId && message.agent_id && message.agent_id !== agentId) continue;
    if (requests.has(message.id)) continue;
    const revision = plans.get(message.id);
    const fix = fixes.plans.get(message.id);
    entries.push({ id: message.id, at: message.at, user: message.text, source: messageSource(team, message),
      recipient: team.agents.find((agent) => agent.id === message.agent_id)?.name, queued: message.queued,
      revision, fix, branch: branchLog.get(message.id), agent: revision?.author ?? fix?.author });
  }
  for (const tunnel of team.tunnels || []) {
    if (agentId && !tunnel.participants.includes(agentId)) continue;
    for (const message of tunnel.messages) {
      entries.push({ id: `peer:${tunnel.id}:${message.id}`, at: message.at, peer: { tunnel, message }, draft: drafts.opinion(tunnel.id, message) });
    }
  }
  for (const agent of conversationAgents(team).filter((item) => !agentId || item.id === agentId)) {
    const snapshot = sessions[agent.id];
    const events = agent.session_id && snapshot?.session.id === agent.session_id ? snapshot.session.events : [];
    const sourceTools = peerTools(events, team.id, agent, sources, drafts);
    const identities = sessionModelIdentities(events, profiles);
    const isAdmin = !!team.admin && agent.session_id === team.admin.session_id;
    let firstAdminUser = true;
    const mirroredMessages = new Set<string>();
    for (const item of sessionTimeline(events)) {
      if (item.kind === "memory") entries.push({
        id: JSON.stringify([team.id, agent.id, agent.session_id, item.event.id]), at: item.event.at,
        agent, event: item.event, update: item.event,
      });
      if (item.kind === "receipts") entries.push({
        id: JSON.stringify([team.id, agent.id, agent.session_id, item.event.id]), at: item.at,
        agent, event: item.event, receipts: item.receipts,
      });
      if (item.kind === "message" && item.event.type === "user_message" && item.event.text) {
        if (isAdmin) {
          const originalGoal = firstAdminUser && item.event.text.trim() === team.goal.trim() && Math.abs(Date.parse(item.event.at) - Date.parse(team.created_at)) < 5000;
          firstAdminUser = false;
          const mirrored = (team.messages || []).find((message) => !mirroredMessages.has(message.id) && messageSource(team, message) === "user" &&
            (!message.agent_id || message.agent_id === agent.id) && message.text === item.event.text && Math.abs(Date.parse(message.at) - Date.parse(item.event.at)) < 1000);
          if (mirrored) mirroredMessages.add(mirrored.id);
          if (!originalGoal && !mirrored) entries.push({ id: `${agent.id}:user:${item.event.id}`, at: item.event.at, user: item.event.text, source: "user", agent, event: item.event });
        } else if (agentId && !drafts.authorBrief(item.event, agent)) {
          entries.push({ id: `${agent.id}:context:${item.event.id}`, at: item.event.at, agent, event: item.event, note: item.event.text, noteLabel: "执行上下文" });
        }
      }
      if (item.kind === "message" && item.event.type === "assistant_message") entries.push({ id: `${agent.id}:${item.event.id}`, at: item.event.at, agent, identity: identities.get(item.event.id), event: item.event, references: item.references });
      if (item.kind === "tool") {
        const peerTool = sourceTools.get(item.event);
        if (!peerTool?.covered) entries.push({ id: `${agent.id}:${item.event.id}`, at: item.event.at, agent,
          identity: identities.get(item.event.id), event: item.event, tool: item, peerTool });
      }
      if (item.kind === "note" && !mirrorsReceivedTunnelMessage(team, agent.id, item.event.id)) entries.push({ id: `${agent.id}:${item.event.id}`, at: item.event.at, agent, identity: identities.get(item.event.id), note: item.event.text, event: item.event });
    }
    const latestStart = team.events.filter((event) => event.agent_id === agent.id && event.kind === "agent_started").at(-1)?.at;
    const latestFinish = team.events.filter((event) => event.agent_id === agent.id && event.kind === "agent_finished").at(-1)?.at;
    const hasAssistant = events.some((event) => event.type === "assistant_message" && event.text?.trim());
    const lastAssistant = events.filter((event) => event.type === "assistant_message").at(-1);
    // The lane keeps the delivered report while its author answers in chat.
    // During this side task it is never a stream of the author's new answer.
    const last = team.messages?.at(-1);
    const consulting = last && requests.get(last.id)?.author.id === agent.id && !finished.has(last.id);
    let partial = agent.status === "running" && consulting ? "" : agent.output || "";
    if (agent.status === "running" && latestStart) {
      for (const saved of events.filter((event) => event.type === "assistant_message" && event.at >= latestStart && event.text?.trim())) {
        if (partial.trimStart().startsWith(saved.text!.trim())) partial = partial.trimStart().slice(saved.text!.trim().length).trimStart();
      }
    }
    const partialAt = events.at(-1)?.at && events.at(-1)!.at > (latestStart || "") ? events.at(-1)!.at : latestStart || team.created_at;
    const currentTurn = events.filter((event) => event.type === "turn_start" && (!latestStart || event.at >= latestStart)).at(-1);
    const liveIdentity = agent.status === "running" && currentTurn ? identities.get(currentTurn.id) : undefined;
    if (partial.trim() && (agent.status === "running" ? partial !== lastAssistant?.text : !hasAssistant)) entries.push({ id: `${agent.id}:output`, at: agent.status === "running" ? partialAt : latestFinish || team.created_at, agent, identity: liveIdentity, event: { id: "output", type: "assistant_message", text: partial, at: partialAt }, partial: agent.status === "running" });
    if (agent.error) entries.push({ id: `${agent.id}:error`, at: latestFinish || latestStart || team.created_at, agent, note: agent.error });
  }
  return entries.sort((a, b) => a.at.localeCompare(b.at));
}
const Body = memo(function Body({ text }: { text: string }) { return <div className="message-body"><Markdown components={{ a: (props) => <a {...props} target="_blank" rel="noreferrer noopener" /> }}>{text}</Markdown></div>; });
function pretty(value: unknown) { if (typeof value !== "string") return JSON.stringify(value, null, 2) || ""; try { return JSON.stringify(JSON.parse(value), null, 2); } catch { return value; } }
function writtenFile(event?: SessionEvent) {
  if (!event || !/(write|save|edit|patch)/i.test(event.name || "")) return;
  let args = event.arguments;
  if (typeof args === "string") { try { args = JSON.parse(args); } catch { return; } }
  if (!args || typeof args !== "object") return;
  const record = args as Record<string, unknown>;
  return typeof record.path === "string" ? record.path : typeof record.file_path === "string" ? record.file_path : undefined;
}
const adminTools = new Map([["create_sub_agents", "创建子智能体"], ["dispatch_sub_agents", "分派给子智能体"]]);
function recipientsFromReceipt(team: Team, result?: SessionEvent): TeamAgent[] {
  if (!result?.ok || !result.content) return [];
  try {
    const receipt = JSON.parse(result.content);
    if (receipt?.team_id !== team.id || !Array.isArray(receipt.agents)) return [];
    const recipients = new Map<string, string>();
    for (const actor of receipt.agents) {
      if (typeof actor?.agent_id === "string" && typeof actor?.session_id === "string") recipients.set(actor.agent_id, actor.session_id);
    }
    return team.agents.filter((actor) => actor.session_id && actor.session_id !== team.admin?.session_id && recipients.get(actor.id) === actor.session_id);
  } catch { return []; }
}
export function ProcessChat({ team, sessions, profiles, agentId, onSelectAgent, onOpenTunnel, token, workspace, jump, onPrepareReview }: {
  token?: string; workspace?: string; team: Team; sessions: Record<string, SessionResult>; profiles: ModelProfile[];
  onPrepareReview?: (actor: TeamAgent, text: string) => void;
  agentId?: string; onSelectAgent: (id: string) => void; onOpenTunnel?: (id: string, messageId?: string) => void; jump?: AnswerJump;
}) {
  const entries = useMemo(() => conversationEntries(team, sessions, agentId, profiles), [team, sessions, agentId, profiles]);
  const actorNames = useMemo(() => new Map(team.agents.map((agent) => [agent.id, agent.name])), [team.agents]);
  const members = conversationAgents(team);
  const activeAgents = members.filter((agent) => agent.status === "running" && (!agentId || agent.id === agentId));
  const recipient = members.find(agent => agent.id === agentId);
  const session = recipient?.session_id;
  const snapshot = agentId ? sessions[agentId] : undefined;
  const target = threadTarget(workspace, team, recipient);
  const prepare = recipient && onPrepareReview && !teamIsActive(team) && team.status !== "waiting_input"
    && recipient.status !== "running" && recipient.status !== "waiting_input" && !pendingMcpInput(snapshot)
    ? (text: string) => onPrepareReview(recipient, text) : undefined;
  const question = target && snapshot?.session.id === target.session_id && !snapshot.session.archived
    ? { target, prepare } : undefined;
  const version = entries.map((entry) => `${entry.id}:${entry.event?.text?.length}:${entry.references?.length}:${entry.receipts?.length}:${entry.tool?.result?.id}:${entry.queued}:${entry.revision?.items.length ?? entry.fix?.items.length}`).join("|");
  const { scrollProps, selected, marker, notice } = useTranscriptScroll(
    JSON.stringify([team.id, agentId]), session, snapshot, jump, version, undefined, {
      token, workspace, teamId: team.id, actorId: recipient?.id, archived: team.archived,
      onPrepareReview: prepare,
    });
  return <div className="lp-chat-scroll" {...scrollProps}><div className="lp-chat-content">{entries.map((entry) => {
    const agent = entry.agent;
    const color = entry.identity?.family ? modelColors[entry.identity.family] : "#8ba1ad";
    const attrs = agent ? { "data-anchor-key": `message:${team.id}:${agent.id}:${entry.event?.id || entry.id}`, "data-process-team": team.id, "data-process-agent": agent.id, "data-process-event": entry.event?.id } : {};
    if (entry.peer) return <TunnelMessageCard key={entry.id} {...entry.peer} draft={entry.draft} names={actorNames} onSelectActor={onSelectAgent} onOpenTunnel={onOpenTunnel} />;
    if (entry.followup) {
      const { title, detail, author, action, review, failed } = entry.followup;
      const request = action === "author_request" || action === "author_retry";
      return <article key={entry.id} {...attrs} className="lp-source-card" aria-label={title}
        data-author-action={action} data-stopped={failed || undefined}>
        <div className="lp-tunnel-byline">
          <strong><CollaborationIcon action={action} />{author.name || author.id} · {title}</strong>
          {agentId !== author.id && <button type="button" aria-label={`打开${author.name || author.id}的会话`}
            onClick={() => onSelectAgent(author.id)}>打开会话 ↗</button>}
          <time dateTime={entry.at}>{formatTime(entry.at)}</time>
        </div>
        {request ? <details className="lp-source-ref"><summary>查看转交内容</summary>
          <div dir="auto" style={{ whiteSpace: "pre-wrap" }}>{detail}</div>
        </details> : <div className="lp-source-ref" dir="auto" style={{ whiteSpace: "pre-wrap" }}>{detail}</div>}
        {onOpenTunnel && <button type="button" className="lp-peer-topic"
          onClick={() => onOpenTunnel(review.tunnelId, review.messageId)}>查看原始审阅意见 ↗</button>}
        {entry.followup.latest && token && workspace && !team.archived &&
          <AuthorCardProgress token={token} workspace={workspace} latest={entry.followup.latest} />}
      </article>;
    }
    if (entry.draft) {
      const { row, target, action, label } = entry.draft;
      return <article key={entry.id} className="lp-source-card" data-draft-action={action}>
        <div className="lp-tunnel-byline">
          <CollaborationIcon action={action} />
          <button type="button" onClick={() => onSelectAgent(row.actorId)}>{actorNames.get(row.actorId)}</button>查阅了
          <button type="button" onClick={() => onSelectAgent(target.author_id)}>{actorNames.get(target.author_id)}</button>
          的记忆方案 · {label}<time dateTime={entry.at}>{formatTime(entry.at)}</time>
        </div>
      </article>;
    }
    if (entry.activity) return <PeerSourceCard key={entry.id} activity={entry.activity} names={actorNames} onSelectActor={onSelectAgent} />;
    if (entry.continuation) {
      const { action, reuse, message } = entry.continuation;
      return <article key={entry.id} className="lp-source-card" data-continuation={action}>
        <div className="lp-tunnel-byline">
          <strong><CollaborationIcon action={action} />{actionLabels[action]}</strong>
          {reuse ? "来自上轮" : message}
          <time dateTime={entry.at}>{formatTime(entry.at)}</time>
        </div>
        {reuse && <ReusedSources reuse={reuse} onSelectAgent={onSelectAgent} />}
      </article>;
    }
    if (entry.update) return <div key={entry.id} {...attrs}>
      <MemoryUpdate event={entry.update} owner={agent?.name} token={token} workspace={workspace}
        onPrepareReview={onPrepareReview && agent?.session_id && sessions[agent.id]?.session.id === agent.session_id
          && agent.status !== "waiting_input" && !pendingMcpInput(sessions[agent.id])
          ? text => onPrepareReview(agent, text) : undefined} />
    </div>;
    if (entry.receipts) return <div key={entry.id} {...attrs}>
      <ModelReceipts events={entry.receipts} owner={agent?.name} sessionId={agent?.session_id}
        token={token} workspace={workspace} marker={entry.event === selected ? marker : undefined} />
    </div>;
    const branchRecord = entry.source === "admin" && entry.branch;
    if (entry.user && branchRecord) return <BranchDispatchCard key={entry.id} record={branchRecord} raw={entry.user} teamId={team.id}
      agentNames={actorNames} onAgent={onSelectAgent} onTunnel={onOpenTunnel} />;
    if (entry.user && entry.source && entry.source !== "user") return <details className="lp-note lp-dispatch-note" key={entry.id}><summary><span>{entry.source === "admin" ? "ARIS · 分工安排" : "任务指令"}{entry.recipient && ` · ${entry.recipient}`}</span><time>{formatTime(entry.at)}</time></summary><pre>{entry.user}</pre></details>;
    if (entry.user) return <article className="lp-user-message" key={entry.id} {...attrs}>
      <div className="lp-message-who"><PersonIcon /><span>你</span><time>{formatTime(entry.at)}</time>{entry.queued && <small>等待下一轮</small>}</div>
      {entry.revision ? <RevisionDispatch plan={entry.revision} raw={entry.user} team={team} workspace={workspace} />
        : entry.fix ? <ReviewFixCard plan={entry.fix} />
        : <div className="lp-user-bubble">{entry.user}</div>}
    </article>;
    if (entry.tool) {
      const { event, result } = entry.tool;
      const live = !result && !entry.tool.turnEnded && agent?.status === "running";
      const duration = result ? Date.parse(result.at) - Date.parse(event.at) : NaN;
      const file = result?.ok === true ? writtenFile(event) : undefined;
      const toolName = event.name || result?.name || "";
      const action = entry.peerTool?.action ?? toolAction(toolName, event.arguments);
      const tool = presentTool(toolName, event.arguments);
      const { state, label: outcome } = toolOutcome({ ok: result?.ok, toolReturned: !!result,
        running: live, unverified: entry.peerTool?.unverified });
      const adminTool = team.admin && agent?.session_id === team.admin.session_id ? adminTools.get(toolName) : undefined;
      const recipients = adminTool ? recipientsFromReceipt(team, result) : [];
      const writing = !!result && result === selected;
      return <div key={entry.id} {...attrs} className="lp-process-row" data-memory-answer={writing || undefined}
        tabIndex={writing ? -1 : undefined} style={{ "--model-color": color, "--light-color": color } as CSSProperties}>
        {writing && marker}
        <details open={(writing && toolName === "project_results") || undefined}
          className={`lp-tool-step ${live ? "running" : ""} ${result?.ok === false ? "failed" : ""}`}>
          <summary>{live && <RunningBorder />}<ToolIcon kind={tool.kind} glyph={tool.glyph} action={action} state={state} />
            <strong title={tool.title}>{adminTool || (action && actionLabels[action]) || tool.label}</strong><span className="lp-tool-owner">{agent?.name}</span>
            <small>{outcome}{Number.isFinite(duration) && duration >= 0 && ` · ${duration < 1000 ? `${duration} ms` : `${(duration / 1000).toFixed(1)} s`}`}</small>
          </summary>
          <div className="lp-tool-body">
            {toolName === "project_results" && result &&
              <ResultQuestion.Provider value={agent?.id === agentId ? question : undefined}>
                <ProjectResultReceipt args={event.arguments} ok={result.ok} content={result.content}
                  token={token} workspace={workspace} sessionId={agent?.session_id} turnId={entry.tool.turnId} />
              </ResultQuestion.Provider>}
            {entry.peerTool ? <pre>{entry.peerTool.detail}</pre> : <>
              {event.type === "tool_call" && <details open={!result || toolName !== "project_results"}><summary>输入参数</summary><pre>{pretty(event.arguments)}</pre></details>}
              {result && toolName !== "project_results" && <details open><summary>工具返回</summary><pre>{pretty(result.content)}</pre></details>}
            </>}
          </div>
        </details>
        {recipients.length > 0 && <div className="lp-agent-receipts">{recipients.map((actor) =>
          <button type="button" key={actor.id} aria-label={`打开${actor.name}的会话`} onClick={() => onSelectAgent(actor.id)}>{actor.name} ↗</button>
        )}</div>}
        {file && <div className="lp-delivery"><FileTextIcon /><span>产物 · <code>{file}</code></span></div>}
      </div>;
    }
    if (entry.note) return <details className={`lp-note ${agent?.error === entry.note ? "failed" : ""}`} key={entry.id} {...attrs}>
      <summary>{entry.action && <CollaborationIcon action={entry.action} />}{agent?.name} · {entry.noteLabel || (agent?.error === entry.note ? "执行失败" : "运行记录")}<time>{formatTime(entry.at)}</time></summary>
      <pre>{entry.note}</pre>
      {entry.offer?.invitation && onOpenTunnel && <button type="button" className="lp-peer-topic"
        onClick={() => onOpenTunnel(entry.offer!.invitation!.tunnel, entry.offer!.invitation!.message)}>查看分担邀请 ↗</button>}
    </details>;
    const focused = !!selected && entry.event === selected;
    return <article className={`lp-assistant-message ${entry.partial ? "running" : ""}`} key={entry.id} {...attrs}
      data-memory-answer={focused || undefined} tabIndex={focused ? -1 : undefined}
      style={{ "--model-color": color, "--light-color": color } as CSSProperties}>
      {focused && marker}
      {entry.partial && <RunningBorder />}<div className="lp-message-who"><AgentGlyph family={entry.identity?.family || "unknown"} /><button title={entry.identity?.modelId || "历史模型未记录"} onClick={() => agent && onSelectAgent(agent.id)}>{agent?.name}</button>{entry.identity?.modelId && <small className="lp-message-model">{entry.identity.modelId}</small>}<time>{formatTime(entry.at)}</time>{entry.partial && <span className="lp-writing">正在回复</span>}</div>{entry.event?.reasoning && <details className="lp-reasoning"><summary>思考过程</summary><pre>{entry.event.reasoning}</pre></details>}
      {entry.event?.text && <Body text={entry.event.text} />}
      {entry.references && <MemoryReferences token={token} workspace={workspace} references={entry.references} />}
    </article>;
  })}{notice}{activeAgents.length > 0 && <div className="lp-active-line"><span />{activeAgents.map((agent) => agent.name).join("、")} {team.status === "planning" ? "正在处理" : "正在执行"}</div>}</div></div>;
}
