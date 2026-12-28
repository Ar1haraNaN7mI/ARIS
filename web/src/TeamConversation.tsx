import { readDraft, saveDraft } from "./workspaceConversations";
import { WorkflowPreview } from "./WorkflowPreview";
import { MemoryRecallPreview, type RecallTarget } from "./MemoryRecallPreview";
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { ArrowRightIcon, ArrowUpIcon, ChatBubbleIcon, CheckIcon, CodeIcon, ReaderIcon } from "@radix-ui/react-icons";
import { type Team, type TeamAgent } from "./teamTypes";
import type { SessionEvent, SessionResult } from "./types";
import { conversationAgents } from "./teamConversationModel";
import { dispatchWave } from "./dispatchWave";
import { CollaborationIcon } from "./CollaborationIcon";
import { missingAuthor, reusedFiles, teamEventRows, type ReusedDelivery } from "./deliveryReuse";
import { actionLabels } from "./collaborationActions";
import { ReviewFixIssues } from "./ReviewFixCard";
import { fixLabel, reviewFixDispatches } from "./reviewFixDispatch";
import { peerActivities, peerToolLabel, peerTools } from "./peerTools";
import { isResultThreadAction } from "./resultThreadTools";
import { draftPresentation } from "./draftPresentation";
import { isSourceEvent, missingReview, missingSource, peerTitle, reviewSource, sourceText, type PeerActivity } from "./peerSources";
import { tunnelRequestState } from "./tunnelMessages";
import { answerReferences, appendReviewDraft, memoryUpdates } from "./memoryTrace";
import { MemoryReferences, MemoryUpdate, UpdateIcon } from "./MemoryReferences";
import { ModelReceipts } from "./ModelReceipts";
import { receiptGroups } from "./receiptSummary";
import { sessionTimeline } from "./AgentTranscript";
import { ToolIcon } from "./ToolIcon";
import { presentTool, toolState } from "./toolPresentation";
import { ProjectResultReceipt } from "./ProjectResultReceipt";
import { discussionOnly } from "./resultThreadModel";
import { RecoveryDetails } from "./RecoveryDetails";
import { RecoveryIcon } from "./RecoveryIcon";
import type { RecoveryBinding } from "./recoveryTrace";

export function MessageComposer({
  agent, agents, files = [], running, busy, onSend, onTargetChange, toolbar, preview, recall, onDraftChange,
  draftKey, newChat = false, initialText = "", recipientLabel = "整个团队", reviewDraft,
}: {
  agent?: TeamAgent; agents?: TeamAgent[]; files?: string[]; running: boolean; busy: boolean;
  onSend: (text: string) => Promise<unknown>; onTargetChange?: (id?: string) => void; toolbar?: ReactNode;
  preview?: { token: string; workspace: string; teamId?: string }; recall?: RecallTarget & { disabled?: boolean };
  draftKey?: string; onDraftChange?: (text: string) => void; newChat?: boolean; initialText?: string;
  recipientLabel?: string; reviewDraft?: { session: string | null; text: string };
}) {
  const [text, setText] = useState(() => readDraft(draftKey) || initialText);
  const [filesOpen, setFilesOpen] = useState(false);
  const [sending, setSending] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const changeText = (next: string) => { setText(next); saveDraft(draftKey, next); onDraftChange?.(next); };
  const discussion = agent && text.includes(discussionOnly) && text.trim().split(/\r?\n/).includes(discussionOnly);
  const preserve = discussion && text.trimStart().split(/\r?\n/, 1)[0] === discussionOnly;
  const applied = useRef<typeof reviewDraft>(undefined);
  useLayoutEffect(() => {
    if (!reviewDraft || applied.current === reviewDraft || busy || sending) return;
    // null targets the team composer. Keep an edit out of whichever worker
    // conversation was selected before opening the publication.
    if (reviewDraft.session === null ? !!agent || newChat : agent?.session_id !== reviewDraft.session) return;
    applied.current = reviewDraft;
    changeText(appendReviewDraft(text, reviewDraft.text));
    setFilesOpen(false);
    input.current?.focus();
  });
  const submit = async () => {
    if (!text.trim() || busy || sending) return;
    setFilesOpen(false);
    setSending(true);
    try { if (await onSend(text.trim())) changeText(""); } finally { setSending(false); }
  };
  const insertFile = (path: string) => {
    const start = input.current?.selectionStart ?? text.length;
    const end = input.current?.selectionEnd ?? start;
    const before = text.slice(0, start).replace(/@[^\s@]*$/, "");
    changeText(`${before}@${path} ${text.slice(end)}`); setFilesOpen(false); input.current?.focus();
  };
  return <form className="aw-compose" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
    {discussion && <div className="aw-compose-footer" role="status">
      <span>{preserve ? "本轮只协商。要改稿，请移除首行。" : "有其他草稿在前，合并发送会按普通任务处理。"}</span>
      <button type="button" className="lp-compose-action" disabled={busy || sending}
        onClick={() => {
          const body = text.split(/\r?\n/).filter(line => line.trim() !== discussionOnly).join("\n").trim();
          changeText(preserve ? body : discussionOnly + "\n" + body);
          input.current?.focus();
        }}>{preserve ? "移除首行" : "本轮只协商"}</button>
    </div>}
    <textarea ref={input} aria-label={newChat ? "新消息" : agent ? `发送给 ${agent.name}` : `发送给${recipientLabel}`} value={text} onChange={(event) => { changeText(event.target.value); setFilesOpen(/@[^\s@]*$/.test(event.target.value.slice(0, event.target.selectionStart))); }} onKeyDown={(event) => { if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); void submit(); } if (event.key === "Escape") setFilesOpen(false); }} placeholder={newChat ? "说说你想完成什么…" : agent ? `继续和 ${agent.name} 讨论…` : "继续讨论，或提出新的要求…"} rows={2} disabled={busy || sending} />
    {filesOpen && <div className="lp-file-picker" role="listbox" aria-label="引用共享文件">{files.length ? files.map((path) => <button type="button" role="option" aria-selected={false} key={path} onClick={() => insertFile(path)}>{path}</button>) : <span>当前会话暂无共享文件</span>}</div>}
    <div className="aw-compose-footer"><span className="lp-key-hint">↵ 发送</span><button type="button" className="lp-compose-action" onClick={() => setFilesOpen((value) => !value)}>@ 引用文件</button>{agents && onTargetChange && <select aria-label="消息接收者" value={agents.some((member) => member.id === agent?.id) ? agent!.id : ""} onChange={(event) => onTargetChange(event.target.value || undefined)}><option value="">{recipientLabel}</option>{agents.map((member) => <option key={member.id} value={member.id}>{member.name}</option>)}</select>}{toolbar}
      {preview && <WorkflowPreview {...preview} goal={text} disabled={busy || sending || !text.trim()} />}
      {recall && <MemoryRecallPreview {...recall} query={text} disabled={busy || sending || running || !!recall.disabled} />}
      {running && <span className="lp-queue-hint">发送后排队</span>}<button type="submit" className="lp-send" aria-label="发送并继续执行" disabled={busy || sending || !text.trim()}><ArrowUpIcon /></button></div>
  </form>;
}

function sourceDetail(activity: PeerActivity) {
  const { source, review } = activity;
  const text = sourceText(source);
  if (activity.action === "read_source") return text;
  if (!review) return [text, missingReview].join("\n");
  const { tunnel, message } = review;
  const answers = tunnel.messages.filter(row => row.reply_to === message.id &&
    reviewSource(tunnel, row)?.question.id === message.id);
  return [text, `${tunnelRequestState(tunnel, message)} · ${message.text}`,
    ...answers.map(row => `审阅答复 · ${row.text}`)].join("\n");
}

export function ReusedSources({ reuse, onSelectAgent }: { reuse: ReusedDelivery; onSelectAgent: (id: string) => void }) {
  return <ul className="lp-reused-sources">{reuse.sources.map(source =>
    <li key={source.id}>
      {source.author ? <button type="button" title={`上轮交付 · ${source.turn}`} onClick={() => onSelectAgent(source.author!.id)}>{source.author.name}</button>
        : <span>{missingAuthor}</span>}
      <span>→</span>
      <button type="button" title="接收交付的角色" onClick={() => onSelectAgent(reuse.recipient.id)}>{reuse.recipient.name}</button>
      <span>{reusedFiles(source)}</span>
    </li>)}</ul>;
}

function isCollaborationEvent(kind: string) {
  return kind === "delivery_reused" || kind === "admin_replanned" || kind === "capacity_offer" || kind === "capacity_reserved"
    || kind === "consultation_preserved";
}

function RecoveryEntry({ team, run, lane, token, workspace }: RecoveryBinding & { team: Team; token?: string; workspace?: string }) {
  const [open, setOpen] = useState(false);
  return <details onToggle={event => setOpen(event.currentTarget.open)}>
    <summary>查看续办详情</summary>
    {open && <RecoveryDetails team={team} run={run} lane={lane} token={token} workspace={workspace} />}
  </details>;
}

export function TeamTimeline({ team, sessions, onSelectAgent, onOpenTunnel, token, workspace }: { token?: string; workspace?: string; team: Team; sessions: Record<string, SessionResult>; onSelectAgent: (id: string) => void; onOpenTunnel?: (id: string, messageId: string) => void }) {
  const [filter, setFilter] = useState("all");
  const agents = conversationAgents(team);
  const sources = peerActivities(team);
  const drafts = draftPresentation(team);
  const fixes = reviewFixDispatches(team);
  let batch = 0;
  const entries = [
    ...teamEventRows(team, drafts).filter(({ event, index }) => !fixes.mirrors.has(index) &&
      (event.kind !== "review_followup" || fixes.plans.has(event.message)))
    .map(({ event, index: i, reuse, recovery, offer, reservation, draft, followup, branch }) => {
      const fix = event.kind === "review_followup" ? fixes.plans.get(event.message) : undefined;
      const wave = event.kind === "dispatch_wave" ? dispatchWave(team, event.message, ++batch) : undefined;
      const activity = sources.get(event);
      const key = recovery ? JSON.stringify(["recovery", workspace, team.id, recovery.run.id, recovery.lane.agent_id, recovery.lane.session_id]) : `team-${i}`;
      return { key, recovery, at: event.at, agentId: wave || reuse || (isSourceEvent(event) && !activity) ? undefined : event.agent_id, type: "flow",
        references: undefined, update: undefined, receipts: undefined, project: undefined,
        activity, reuse, offer, draft, fix, followup, action: fix ? "review_followup" as const : branch?.action ?? followup?.action ?? draft?.action ?? activity?.action,
        title: fix ? fixLabel(fix) : event.kind === "admin_replanned" ? `重新规划 · ${event.message}`
          : isSourceEvent(event) ? (activity ? peerTitle(activity, team) : missingSource) : wave?.label ?? event.message,
        body: activity ? sourceDetail(activity) : draft?.action === "review_draft" ? draft.row.review?.text :
          branch?.detail ?? followup?.detail ?? offer?.detail ?? reservation?.detail ?? wave?.detail ?? "", failed: followup?.failed ?? event.kind.includes("error"), kind: event.kind };
    }),
    ...agents.flatMap((agent) => {
      const session = sessions[agent.id]?.session;
      if (!session || session.id !== agent.session_id) return [];
      // Legacy timelines can lack a session ID. Keep the log, omit attribution.
      const references = agent.session_id ? answerReferences(session.events) : undefined;
      const updates = agent.session_id ? memoryUpdates(session.events) : undefined;
      const groups = agent.session_id ? receiptGroups(session.events) : undefined;
      const receipts = new Map<SessionEvent, SessionEvent[]>();
      const tools = peerTools(session.events, team.id, agent, sources, drafts);
      for (const group of groups?.values() ?? []) receipts.set(group.at(-1)!, group);
      const project = new Map<SessionEvent, { view: ReturnType<typeof presentTool>; args: unknown; result?: SessionEvent; turnId?: string }>();
      if (session.events.some(event => event.name === "project_results")) {
        for (const item of sessionTimeline(session.events)) {
          if (item.kind !== "tool" || item.event.name !== "project_results") continue;
          const args = item.event.arguments;
          const view = presentTool(item.event.name, args);
          project.set(item.event, { view, args });
          if (item.result) project.set(item.result, { view, args, result: item.result, turnId: item.turnId });
        }
      }
      return session.events.map((event, i) => ({ event, update: updates?.get(i), tool: tools.get(event) }))
        .filter(({ event }) => !drafts.authorBrief(event, agent))
        .filter(({ event, tool }) => !tool || (!tool.covered && tool.event === event))
        .filter(({ event, update }) => event.type === "assistant_message"
        ? event.text?.trim() || event.reasoning?.trim()
        : update || receipts.has(event) || ["user_message", "tool_call", "tool_result", "reasoning"].includes(event.type)).map(({ event, update, tool }) => ({
          key: JSON.stringify([agent.id, session.id, receipts.get(event)?.[0].id ?? event.id]), at: tool?.result?.at ?? event.at,
          agentId: agent.id, references: references?.get(event), update,
          receipts: receipts.get(event),
          project: project.get(event), activity: undefined, reuse: undefined, recovery: undefined, offer: undefined, draft: undefined, fix: undefined, followup: undefined, action: tool?.action,
          type: update ? "flow" : event.type === "model_receipt" ? "receipt" : event.type.startsWith("tool_") ? "tool" : "message",
          title: tool ? peerToolLabel(tool, true)
            : update ? "项目记忆" : event.type === "model_receipt" ? "本轮模型请求" : event.type === "tool_call" ? `调用 ${event.name}` : event.type === "tool_result" ? `工具返回${event.ok === false ? " · 失败" : ""}` : event.type === "user_message" ? "接收指令与上下文" : event.type === "reasoning" ? "推理记录" : "智能体回复",
          body: tool?.detail || event.text || event.content || event.reasoning || (event.arguments ? JSON.stringify(event.arguments, null, 2) : ""),
          failed: tool?.result?.ok === false || event.ok === false, kind: event.type,
        }));
    }),
  ].sort((a, b) => a.at.localeCompare(b.at));
  const visible = entries.filter((event) => filter === "all" || event.type === filter);
  const filters = [["all", "全部"], ["flow", "流程"], ["message", "消息"], ["tool", "工具"], ["receipt", "回执"]];
  return <section className="aw-timeline-view">
    <div className="aw-timeline-heading">
      <div><h2>完整执行记录</h2><p>按时间查看团队调度、智能体消息、工具结果和模型回执。</p></div>
      <span>{entries.length} 条记录</span>
    </div>
    <div className="aw-filter-tabs" role="tablist" aria-label="记录类型">{filters.map(([id, name]) =>
      <button key={id} role="tab" aria-selected={filter === id} onClick={() => setFilter(id)}>{name}</button>)}</div>
    <ol className="aw-timeline">{visible.map((entry) => <li key={entry.key} className={entry.failed ? "failed" : ""}>
      <span className="aw-timeline-icon">{entry.kind === "recovery_started" ? <RecoveryIcon /> : isCollaborationEvent(entry.kind) ? <CollaborationIcon action={entry.kind} />
        : entry.action ? <CollaborationIcon action={entry.action} /> : entry.kind === "dispatch_wave" ? <CollaborationIcon action="dispatch" /> : entry.update ? <UpdateIcon late={entry.update.stage === "late"} /> : entry.project ? <ToolIcon kind={entry.project.view.kind}
        state={entry.project.result && toolState(entry.project.result.ok, true, false)} /> : entry.receipts ? <ReaderIcon /> : entry.type === "tool" ? <CodeIcon /> :
        entry.type === "message" ? <ChatBubbleIcon /> : <CheckIcon />}</span>
      <div className="aw-timeline-item">
        <div><strong>{entry.project ? entry.project.view.label + (entry.project.result ? " · " + entry.title : "") : entry.title}</strong><time>{formatTime(entry.at)}</time></div>
        {entry.reuse && <ReusedSources reuse={entry.reuse} onSelectAgent={onSelectAgent} />}
        {entry.offer?.invitation && onOpenTunnel && <button type="button" className="aw-text-link"
          onClick={() => onOpenTunnel(entry.offer!.invitation!.tunnel, entry.offer!.invitation!.message)}>查看分担邀请<ArrowRightIcon /></button>}
        {entry.agentId && <button className="aw-text-link" onClick={() => onSelectAgent(entry.agentId!)}>
          {agents.find((agent) => agent.id === entry.agentId)?.name || entry.agentId}<ArrowRightIcon />
        </button>}
        {entry.draft?.action === "read_draft" && <button type="button" className="aw-text-link"
          onClick={() => onSelectAgent(entry.draft!.target.author_id)}>方案作者<ArrowRightIcon /></button>}
        {entry.draft?.action === "review_draft" && entry.draft.row.review && onOpenTunnel &&
          <button type="button" className="aw-text-link" onClick={() =>
            onOpenTunnel(entry.draft!.row.review!.tunnelId, entry.draft!.row.review!.messageId)}>查看审阅意见<ArrowRightIcon /></button>}
        {entry.followup && onOpenTunnel && <button type="button" className="aw-text-link" onClick={() =>
          onOpenTunnel(entry.followup!.review.tunnelId, entry.followup!.review.messageId)}>定位原意见<ArrowRightIcon /></button>}
        {entry.activity?.review && onOpenTunnel
          ? <button type="button" className="aw-text-link" onClick={() => onOpenTunnel(entry.activity!.review!.tunnel.id, entry.activity!.review!.message.id)}>查看审阅问答<ArrowRightIcon /></button>
          : entry.activity && <button type="button" className="aw-text-link" onClick={() => onSelectAgent(entry.activity!.source.owner_id)}>来源作者<ArrowRightIcon /></button>}
        {entry.fix ? <ReviewFixIssues plan={entry.fix} />
          : entry.recovery ? <RecoveryEntry {...entry.recovery} team={team} token={token} workspace={workspace} />
          : entry.update ? <MemoryUpdate event={entry.update} token={token} workspace={workspace} /> : entry.receipts ?
          <ModelReceipts events={entry.receipts} token={token} workspace={workspace}
            sessionId={entry.agentId ? sessions[entry.agentId]?.session.id : undefined} /> : entry.body && <details>
          <summary>查看{entry.followup ? "处理详情" : entry.draft ? "意见原文" : entry.action === "review_draft" || entry.action === "read_draft" ? "方案回执"
            : entry.offer ? "当时的分工" : entry.kind === "capacity_reserved" ? "预留原因"
            : isResultThreadAction(entry.action) ? "协商回执" : entry.action ? "来源详情"
            : entry.kind === "dispatch_wave" ? "派工详情" : entry.type === "tool" ? "参数与结果" : "消息内容"}</summary>
          {entry.project?.result ? <ProjectResultReceipt args={entry.project.args} content={entry.project.result.content}
            ok={entry.project.result.ok} token={token} workspace={workspace} turnId={entry.project.turnId}
            sessionId={entry.agentId ? sessions[entry.agentId]?.session.id : undefined} /> : <pre>{entry.body}</pre>}
          {entry.references && <MemoryReferences token={token} workspace={workspace} references={entry.references} />}
        </details>}
      </div>
    </li>)}</ol>
    {!visible.length && <p className="aw-empty">此类型尚无记录。</p>}
  </section>;
}
export function formatTime(at: string) { return new Date(at).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", second: "2-digit" }); }
export function flowEventLabel(event: Team["events"][number]) {
  if (event.kind === "branch_schedule") return "分支续办";
  if (event.kind === "branch_schedule_completed") return "续办完成";
  if (event.kind === "proposal_followup") return actionLabels.author_request;
  if (event.kind === "proposal_followup_retry") return actionLabels.author_retry;
  if (event.kind === "proposal_followup_turn") return "原作者开始处理";
  if (event.kind === "proposal_retention_started") return "保留原交付";
  if (event.kind === "proposal_retention_finished") return "原作者处理记录";
  if (event.kind === "proposal_read") return actionLabels.read_draft;
  if (event.kind === "proposal_review") return actionLabels.review_draft;
  if (event.kind === "recovery_started") return "泳道续办";
  if (isCollaborationEvent(event.kind)) return actionLabels[event.kind];
  if (isSourceEvent(event)) return event.kind === "peer_source_read" ? "查阅来源" : "交叉审阅";
  if (event.kind === "dispatch_wave") return "团队派工";
  if (event.kind === "created") return "建立共享工作区";
  if (event.kind === "started") return "开始一轮协作，按依赖调度子流程";
  if (event.kind === "admin_continued") return "原会话自动续办，继续当前分工";
  if (event.kind === "worker_continued") return "原泳道自动续办，接着上一步工作";
  if (event.kind === "agent_started") return "开始执行";
  if (event.kind === "agent_finished") return event.message.includes("completed") ? "执行完成，已交付结果" : event.message.includes("cancelled") ? "已停止执行" : "执行失败";
  if (event.kind === "finished") return event.message.includes("All agents completed") ? "所有子流程已完成" : "流程因错误停止";
  if (event.kind === "cancelling") return "正在停止，等待当前工具结束";
  if (event.kind === "cancelled") return "所有运行中的智能体已停止";
  if (event.kind === "checkpoint") return ({ "Before run": "保存执行前快照", "After run": "保存执行后快照", "Before restore (undo)": "保存恢复前备份" } as Record<string, string>)[event.message] || `保存快照 · ${event.message}`;
  return event.message;
}
