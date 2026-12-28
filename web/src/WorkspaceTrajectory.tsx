import { useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import type { ModelProfile, Team } from "./teamTypes";
import type { SessionResult } from "./types";
import { readingText, roleMeter } from "./liveUsage";
import { statusLabels } from "./teamTypes";
import { AgentGlyph } from "./AgentGlyph";
import { CollaborationIcon } from "./CollaborationIcon";
import { ToolIcon } from "./ToolIcon";
import { ProjectResultReceipt } from "./ProjectResultReceipt";
import { ModelReceipts } from "./ModelReceipts";
import { RecoveryDetails } from "./RecoveryDetails";
import { RecoveryLinks } from "./RecoveryLinks";
import { RecoveryIcon } from "./RecoveryIcon";
import { recoveryAction, recoveryStatus } from "./recoveryTrace";
import { MemoryUpdate, UpdateIcon } from "./MemoryReferences";
import { receiptDuration } from "./receiptSummary";
import { toolState, toolStateLabels } from "./toolPresentation";
import { actionLabels, messageAction, type CollaborationAction } from "./collaborationActions";
import { newTraceNodes, projectWorkspaceTrace, traceLabels, type ReceiptState, type TraceHistory, type TraceKind, type TraceNode } from "./workspaceTrace";
import { createLightLayer, type LightLayer } from "./vendor/lancer-light-ui/src/index";
import "./vendor/lancer-light-ui/src/running-border.css";
import "./WorkspaceTrajectory.css";

const clock = (at?: string) => { const date = at ? new Date(at) : undefined; return date && Number.isFinite(date.getTime()) ? date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" }) : "—"; };

function eventTitle(node: TraceNode) {
  if (node.source === "peer" || node.reservation) return node.label;
  if (node.tool) {
    const name = node.action ? `${actionLabels[node.action]} (${node.tool.name})` : node.tool.title;
    const state = node.source === "team" && !node.toolReturned ? "已调用" : toolStateLabels[toolState(node.ok, !!node.toolReturned, !!node.running)];
    return `${name} · ${state}${node.kind === "artifact" ? ` · ${node.label}` : ""}`;
  }
  const label = node.action ? actionLabels[node.action] : traceLabels[node.kind];
  return node.label.startsWith(label) ? node.label : `${label} · ${node.label}`;
}

const receiptStates: Record<ReceiptState, string> = {
  mismatch: "模型名差异", failed: "有失败", truncated: "有截断", cancelled: "有取消", unknown: "未回传名称", success: "已返回",
};

const isBudgetRecord = (node: TraceNode) => node.kind === "budget_changed" || node.kind === "budget_reached";

function TraceGlyph({ kind, action, failed = false, receiptState, late }: {
  kind: TraceKind; action?: CollaborationAction; failed?: boolean; receiptState?: ReceiptState; late?: boolean;
}) {
  if (kind === "memory") return <UpdateIcon late={late} />;
  if (kind === "recovery") return <RecoveryIcon />;
  if (kind === "budget_changed" || kind === "budget_reached") return <svg className="wt-budget" data-budget-kind={kind}
    width="16" height="16" viewBox="0 0 20 20" stroke="currentColor" fill="none" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    {kind === "budget_changed"
      ? <><path d="M3 6h3m4 0h7M3 14h7m4 0h3" /><circle cx="8" cy="6" r="2" /><circle cx="12" cy="14" r="2" /></>
      : <path d="M7 2.5h6L17.5 7v6L13 17.5H7L2.5 13V7ZM10 6v5m0 2.5v.2" />}
  </svg>;
  if (kind === "receipt") return <svg className="wt-receipt" width="16" height="16" viewBox="0 0 20 20"
    stroke="currentColor" fill="none" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="M4 2.5h12v15l-3-2-3 2-3-2-3 2z" />
    <path d={receiptState === "failed" ? "M8 7l4 4m0-4-4 4" : receiptState === "mismatch" ? "M10 5.5V9m0 2.5v.2" : "M7.5 6h5m-5 3h5m-5 3h2.5"} />
  </svg>;
  if (failed || kind === "error") return <span className="wt-glyph wt-error">×</span>;
  if (action) return <CollaborationIcon action={action} />;
  if (kind === "complete") return <span className="wt-glyph wt-complete">✓</span>;
  if (kind === "model") return <span className="wt-glyph wt-model">◇</span>;
  if (kind === "cancelled") return <span className="wt-glyph wt-cancelled">−</span>;
  return <span className={`wt-glyph wt-${kind}`} />;
}

function anchor(key: string): Element | null {
  const element = document.querySelector(`[data-anchor-key="${CSS.escape(key)}"]`);
  if (!element) return null;
  const bounds = element.getBoundingClientRect();
  if (!bounds.width || !bounds.height || getComputedStyle(element).visibility === "hidden") return null;
  const x = bounds.left + bounds.width / 2, y = bounds.top + bounds.height / 2;
  if (x < 0 || x > innerWidth || y < 0 || y > innerHeight) return null;
  for (let parent = element.parentElement; parent; parent = parent.parentElement) {
    const style = getComputedStyle(parent), rect = parent.getBoundingClientRect();
    if (/(hidden|auto|scroll|clip)/.test(style.overflowX) && (x < rect.left || x > rect.right)) return null;
    if (/(hidden|auto|scroll|clip)/.test(style.overflowY) && (y < rect.top || y > rect.bottom)) return null;
  }
  return element;
}

export function WorkspaceTrajectory({ teams, activeTeamId, selectedAgentId, profiles = [], sessions = {}, token, workspace, onSelectAgent, onOpenTunnel }: {
  token?: string; workspace?: string;
  teams: Team[]; activeTeamId?: string; selectedAgentId?: string; profiles?: ModelProfile[];
  sessions?: Record<string, SessionResult>; onSelectAgent: (teamId: string, agentId?: string) => void;
  onOpenTunnel?: (teamId: string, tunnelId: string, messageId?: string) => void;
}) {
  const arrowId = useId();
  const [scope, setScope] = useState<"team" | "all">("team");
  const focused = scope === "team" && !!activeTeamId;
  const [showTeamEvents, setShowTeamEvents] = useState(false);
  const [detail, setDetail] = useState<string>();
  const [tip, setTip] = useState<{ id: string; x: number; y: number }>();
  const [width, setWidth] = useState(450);
  const scroll = useRef<HTMLDivElement>(null);
  const heads = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  const previousView = useRef("");
  const light = useRef<LightLayer | undefined>(undefined);
  const history = useRef(new Map<string, TraceHistory>());
  const flights = useRef(new Map<string, { teamId: string; cancel: () => void; cleanup: ReturnType<typeof setTimeout> }>());
  const { lanes, teamEvents } = useMemo(() => {
    const trace = projectWorkspaceTrace(teams, profiles, activeTeamId, sessions);
    // Show capacity decisions beside dispatch batches in the team log.
    // Their only animated marker belongs to the corresponding worker.
    const dirty = new Set<string>();
    for (const lane of trace.lanes) for (const node of lane.nodes) if (node.offer || node.reservation) {
      trace.teamEvents.get(node.teamId)?.push(node);
      dirty.add(node.teamId);
    }
    for (const teamId of dirty) trace.teamEvents.get(teamId)?.sort((a,b) => Date.parse(a.at) - Date.parse(b.at));
    return trace;
  }, [teams, profiles, activeTeamId, sessions]);
  const visible = useMemo(() => focused ? lanes.filter((lane) => lane.team.id === activeTeamId) : lanes, [lanes, focused, activeTeamId]);
  const minimumWidth = visible.reduce((total, lane) => total + lane.width, 0);
  const canvasWidth = Math.max(width, minimumWidth);
  const { columns, positions } = useMemo(() => {
    const extra = visible.length ? (canvasWidth - minimumWidth) / visible.length : 0;
    const positions = new Map<string, { node: TraceNode; laneId: string; x: number }>();
    let left = 0;
    const columns = visible.map((lane) => {
      const column = { lane, left, width: lane.width + extra, rail: left + 15 };
      for (const node of lane.nodes) positions.set(node.id, { node, laneId: lane.id, x: column.rail });
      left += column.width;
      return column;
    });
    return { columns, positions };
  }, [visible, minimumWidth, canvasWidth]);
  const height = visible.reduce((bottom, lane) => Math.max(bottom, lane.height), 280);
  // Resolve from the current frame so an open receipt list updates in place.
  // Changing role sessions must also discard a hovered, now stale tooltip.
  const record = detail ? positions.get(detail)?.node : undefined;
  const currentDetail = record && record.teamId === activeTeamId && record.agentId === selectedAgentId ? record : undefined;
  const recoveryOwner = currentDetail?.recovery && visible.find(lane => lane.id === currentDetail.laneId &&
    lane.team.id === currentDetail.teamId && lane.agent.session_id === currentDetail.recovery?.lane.session_id);
  const hovered = tip ? positions.get(tip.id)?.node : undefined;
  const visibleTeams = teams.filter((team) => !focused || team.id === activeTeamId);
  const activeTunnels = visibleTeams.flatMap((team) => (team.tunnels || []).flatMap((tunnel) => {
    if (tunnel.status !== "open") return [];
    const pair = columns.filter(({ lane }) => lane.team.id === team.id && tunnel.participants.includes(lane.agent.id));
    if (pair.length !== 2) return [];
    const [first, last] = pair.map((col) => col.left + col.width / 2);
    const latest = tunnel.messages.at(-1);
    const opinion = latest?.kind === "notice" && pair[0].lane.nodes.some(node => node.action === "review_draft"
      && node.tunnelId === tunnel.id && node.tunnelMessageId === latest.id) ? latest.id : undefined;
    return [{ team, tunnel, opinion, left: first, width: last - first, names: pair.map(({ lane }) => lane.agent.name).join(" ↔ ") }];
  }));
  const recordCount = visibleTeams.reduce((count, team) => count + (teamEvents.get(team.id)?.length || 0), 0);
  const budgetRecords = visibleTeams.flatMap((team) => teamEvents.get(team.id)?.filter(isBudgetRecord) ?? []);
  const lastBudget = visibleTeams.length === 1 ? budgetRecords.at(-1) : undefined;
  const waits = visible.filter(lane => lane.waitingReason).map(lane =>
    [visibleTeams.length > 1 && lane.team.name, lane.agent.name, lane.waitingReason].filter(Boolean).join(" · "));
  const lastTimestamp = visibleTeams.reduce((latest, team) => {
    const at = teamEvents.get(team.id)?.at(-1)?.at || "";
    return at > latest ? at : latest;
  }, visible.reduce((latest, lane) => {
    const at = lane.nodes.at(-1)?.at || ""; return at > latest ? at : latest;
  }, ""));
  const grid = { gridTemplateColumns: columns.map((column) => `${column.width}px`).join(" "), width: canvasWidth };
  const coordinating = visible.some((l) => l.team.id === activeTeamId && l.agent.id === selectedAgentId && l.kind === "admin" && l.team.status === "running");
  const followLanes = visible.filter((lane) => lane.team.id === activeTeamId && (coordinating || !selectedAgentId || lane.agent.id === selectedAgentId));
  const followY = followLanes.reduce<number | undefined>((bottom, lane) => {
    const y = lane.nodes.at(-1)?.y;
    return y === undefined ? bottom : Math.max(bottom ?? 0, y);
  }, undefined);
  const targetColumn = columns.find(({ lane }) => lane.team.id === activeTeamId && (!selectedAgentId || lane.agent.id === selectedAgentId));

  useLayoutEffect(() => {
    const element = scroll.current;
    if (!element) return;
    const measure = () => setWidth(element.clientWidth);
    measure();
    const observer = new ResizeObserver(measure); observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useLayoutEffect(() => {
    light.current = createLightLayer();
    return () => {
      for (const flight of flights.current.values()) { clearTimeout(flight.cleanup); flight.cancel(); }
      flights.current.clear(); light.current?.destroy(); light.current = undefined;
    };
  }, []);

  useLayoutEffect(() => {
    const area = scroll.current;
    if (!area) return;
    const view = JSON.stringify([activeTeamId, selectedAgentId, focused, targetColumn?.lane.id]);
    if (previousView.current !== view) {
      previousView.current = view;
      following.current = true;
      if (targetColumn && (targetColumn.left < area.scrollLeft || targetColumn.left + targetColumn.width > area.scrollLeft + area.clientWidth)) {
        area.scrollLeft = Math.max(0, targetColumn.left - (area.clientWidth - targetColumn.width) / 2);
      }
      if (heads.current) heads.current.scrollLeft = area.scrollLeft;
    }
    if (!currentDetail && following.current && followY !== undefined && (followY < area.scrollTop || followY > area.scrollTop + area.clientHeight - 55)) {
      area.scrollTop = Math.max(0, followY - area.clientHeight + 90);
    }
  }, [activeTeamId, selectedAgentId, focused, targetColumn, followY, currentDetail]);

  useLayoutEffect(() => {
    for (const [id, flight] of flights.current) {
      if (teams.some((team) => team.id === flight.teamId && ["failed", "cancelled"].includes(team.status))) {
        flight.cancel(); clearTimeout(flight.cleanup); flights.current.delete(id);
      }
    }
    const added = newTraceNodes(lanes, history.current);
    const layer = light.current;
    if (!layer || document.hidden) return;
    for (const node of added.slice(-20)) {
      // Reuse moves an existing delivery between lanes. The author did not run.
      if (node.kind === "delivery_reused" && !node.sentNodeId) continue;
      // Do not replay older records when a user opens a different task after
      // its sessions load. Fresh delayed polls still get their real emission.
      if (Date.now() - Date.parse(node.at) > 10_000) continue;
      const lane = visible.find((value) => value.id === node.laneId);
      if (!lane || ["failed", "cancelled"].includes(lane.team.status)) continue;
      const targetKey = `tree:${node.teamId}:${node.id}`;
      if (!anchor(targetKey)) continue;
      const sources: { key: string; kind: "model" | "message" }[] = node.sentNodeId
        ? [{ key: `tree:${node.teamId}:${node.sentNodeId}`, kind: "message" }]
        : [{ key: `chip:${node.teamId}:${node.agentId}`, kind: "model" }];
      const messageEventId = node.anchorEventId || node.eventId;
      if (messageEventId) sources.push({ key: `message:${node.teamId}:${node.agentId}:${messageEventId}`, kind: "message" });
      for (const source of sources) {
        if (!anchor(source.key) || layer.activeCount >= 120) continue;
        const id = `${node.teamId}:${node.revision}:${source.kind}`;
        if (flights.current.has(id)) continue;
        const flight = layer.emit({ id, source: () => anchor(source.key), target: () => anchor(targetKey), color: lane.color, sourceKind: source.kind });
        const cleanup = setTimeout(() => flights.current.delete(id), 2200);
        flights.current.set(id, { teamId: node.teamId, cancel: flight.cancel, cleanup });
      }
    }
  }, [lanes, teams, focused, canvasWidth]);

  const showTip = (node: TraceNode, element: HTMLElement) => {
    const bounds = element.getBoundingClientRect();
    const panel = scroll.current?.getBoundingClientRect();
    setTip({ id: node.id, x: Math.max(8, (panel?.left || bounds.left) - 248), y: Math.max(48, Math.min(innerHeight - 170, bounds.top - 12)) });
  };
  const choose = (node: TraceNode) => {
    setTip(undefined);
    setShowTeamEvents(false);
    if (node.tunnelId && onOpenTunnel) {
      setDetail(undefined);
      if (node.tunnelMessageId) onOpenTunnel(node.teamId, node.tunnelId, node.tunnelMessageId);
      else onOpenTunnel(node.teamId, node.tunnelId);
      return;
    }
    setDetail(node.id); if (node.agentId) onSelectAgent(node.teamId, node.agentId);
  };
  const offerLink = (node: TraceNode) => {
    const link = node.offer?.invitation;
    return link && onOpenTunnel && <button type="button" className="wt-open-session wt-invitation" onClick={() => {
      setDetail(undefined); setShowTeamEvents(false);
      onOpenTunnel(node.teamId, link.tunnel, link.message);
    }}>查看分担邀请 ↗</button>;
  };
  const legend: TraceKind[] = ["reply", "checkpoint", "start", "merge", "artifact", "tool", "model", "wait", "complete", "error", "cancelled", "message"];
  if (visible.some((lane) => lane.nodes.some((node) => node.kind === "receipt"))) legend.push("receipt");
  if (visible.some((lane) => lane.nodes.some((node) => node.kind === "memory"))) legend.push("memory");
  if (visible.some((lane) => lane.nodes.some((node) => node.recovery))) legend.push("recovery");
  for (const kind of ["budget_changed", "budget_reached"] as const) {
    if (budgetRecords.some((node) => node.kind === kind) || visible.some((lane) => lane.nodes.some((node) => node.kind === kind))) legend.push(kind);
  }
  const actionLegend = new Set<CollaborationAction>();
  for (const lane of visible) for (const node of lane.nodes) if (node.action) actionLegend.add(node.action);
  if (visibleTeams.some(team => teamEvents.get(team.id)?.some(node => node.kind === "dispatch_wave"))) actionLegend.add("dispatch");
  return <aside className="lp-trajectory wt-panel" aria-label="工作树与泳道">
    <header className="wt-heading"><strong>工作树 · 泳道</strong><span title={waits.join("\n") || undefined}>
      {visible.length} 个角色 · {visible.filter((lane) => lane.agent.status === "running").length} 运行中{waits.length > 0 && ` · ${waits.length} 排队`}
    </span></header>
    <div className="wt-heads-scroll" ref={heads} style={{ maxWidth: width || undefined }} onScroll={(event) => {
      if (scroll.current && scroll.current.scrollLeft !== event.currentTarget.scrollLeft) scroll.current.scrollLeft = event.currentTarget.scrollLeft;
    }}><div className="wt-lane-heads" style={grid}>
      {visible.map((lane) => {
        const selected = activeTeamId === lane.team.id && selectedAgentId === lane.agent.id;
        const usage = lane.team.id === activeTeamId ? roleMeter(sessions[lane.agent.id], lane.agent.session_id ?? undefined, workspace) : undefined;
        const name = lane.kind === "admin" ? `${lane.agent.name} · 管理员` : lane.agent.name;
        return <button type="button" key={lane.id} className="wt-lane-head" data-lane-id={lane.id} data-lane-team={lane.team.id} data-lane-agent={lane.agent.id} data-current={selected} data-status={lane.agent.status}
          data-subagent-id={lane.agent.subagent_id} aria-pressed={selected} title={[`${lane.team.name} · ${name} · ${lane.model}`, lane.waitingReason].filter(Boolean).join(" · ")} style={{ "--lc": lane.color } as CSSProperties} onClick={() => { setDetail(undefined); setShowTeamEvents(false); onSelectAgent(lane.team.id, lane.agent.id); }}>
          {!focused && visibleTeams.length > 1 && <small className="wt-team-name">{lane.team.name}</small>}
          <span className="wt-lane-name"><i /><span>{name}</span></span>
          <span className="wt-lane-model"><AgentGlyph profileId={lane.agent.profile_id} profiles={profiles} size={11} /><span>{lane.model}</span></span>
          <span className="wt-lane-state" data-queued={!!lane.waitingReason}>{lane.waitingReason || statusLabels[lane.agent.status]}</span>
          {usage && usage.attempts > 0 && <span className="wt-lane-usage"
            title={"已加载回执 · " + readingText(usage)}>{readingText(usage, true)}</span>}
        </button>;
      })}
    </div>
      {activeTunnels.length > 0 && <div className="wt-tunnels" style={{ width: canvasWidth }} aria-label="正在协商的角色">
        {activeTunnels.map(({ team, tunnel, opinion, left, width: span, names }) => <div key={tunnel.id}>
          <button type="button" className="wt-tunnel-rail" style={{ marginLeft: left, width: span }}
            title={`${names} · ${tunnel.topic}`} aria-label={`打开协商 · ${names} · ${tunnel.topic}`}
            onClick={() => opinion ? onOpenTunnel?.(team.id, tunnel.id, opinion) : onOpenTunnel?.(team.id, tunnel.id)}>
            <span><CollaborationIcon size={12} action={opinion ? "review_draft" : tunnel.messages.length ? messageAction(tunnel.messages[tunnel.messages.length - 1], tunnel) : "open"} />{tunnel.topic}</span></button>
        </div>)}
      </div>}
    </div>
    <div className="wt-filter">
      <button type="button" className={focused ? "selected" : ""} aria-pressed={focused} disabled={!activeTeamId} onClick={() => setScope("team")}>当前任务</button>
      <button type="button" className={!focused ? "selected" : ""} aria-pressed={!focused} onClick={() => setScope("all")}>全部泳道</button>
      <button type="button" className="wt-records-toggle" aria-expanded={showTeamEvents} disabled={!recordCount}
        title={lastBudget && `最近预算记录 · ${clock(lastBudget.at)} · ${lastBudget.detail}`}
        onClick={() => { setShowTeamEvents(!showTeamEvents); setDetail(undefined); }}>
        {lastBudget && <TraceGlyph kind={lastBudget.kind} />}团队记录
      </button>
      <time>{clock(lastTimestamp)}</time>
    </div>
    <div className="wt-scroll" ref={scroll} onScroll={(event) => {
      const area = event.currentTarget;
      if (heads.current && heads.current.scrollLeft !== area.scrollLeft) heads.current.scrollLeft = area.scrollLeft;
      following.current = (followY ?? area.scrollHeight) - area.clientHeight - area.scrollTop < 60;
      setTip(undefined);
    }}>
      {!visible.length ? <p className="wt-empty">创建角色后，会在这里显示各自的泳道。</p> : <div className="wt-tree-space" style={{ width: canvasWidth, height }}>
        <svg className="wt-rails" width={canvasWidth} height={height} aria-hidden="true">
          <defs><marker id={arrowId} viewBox="0 0 8 8" refX="4" refY="4" markerWidth="7" markerHeight="7" orient="auto">
            <path d="M1 1 L7 4 L1 7" fill="none" stroke="#087c93" strokeWidth="1.5" />
          </marker></defs>
          {columns.map(({ lane, left, width: columnWidth, rail }) => <g key={lane.id} stroke={lane.color} fill="none" strokeWidth="1.6">
            <path className="wt-lane-divider" d={`M${left + columnWidth} 0 V${height}`} />
            {lane.nodes.flatMap((node) => node.parentIds.map((parentId) => {
              const parent = positions.get(parentId);
              if (!parent) return null;
              const mid = (parent.node.y + node.y) / 2;
              const path = parent.x === rail
                ? `M${rail} ${parent.node.y} V${node.y}`
                : `M${parent.x} ${parent.node.y} C${parent.x} ${mid},${rail} ${mid},${rail} ${node.y}`;
              const kind = node.parentKinds[parentId];
              if (kind === "tunnel" || kind === "source" || kind === "reuse") {
                const midX = (parent.x + rail) / 2;
                return <path key={node.id} d={`M${parent.x} ${parent.node.y} Q${parent.x} ${mid},${midX} ${mid} T${rail} ${node.y}`}
                  className="wt-tunnel-edge" data-live={Date.now() - Date.parse(node.at) < 6500} markerMid={`url(#${arrowId})`}
                  data-edge-kind={kind} data-tunnel-id={node.tunnelId} data-edge-from-lane={parent.laneId} data-edge-to-lane={lane.id} />;
              }
              return <path key={JSON.stringify([parentId, node.id])} d={path} opacity={node.kind === "tool" ? .55 : .8}
                strokeDasharray={kind === "handoff" ? "5 3" : undefined} data-edge-kind={kind}
                data-trace-parent={parentId} data-trace-child={node.id} data-edge-from-lane={parent.laneId} data-edge-to-lane={lane.id} />;
            }))}
            <path d={`M${rail} ${(lane.nodes.at(-1)?.y ?? 0) + 9} V${height - 18}`} strokeDasharray="2 5" opacity=".25" />
          </g>)}
        </svg>
        {columns.flatMap(({ lane, left, width: columnWidth, rail }) => lane.nodes.map((node) =>
          <button type="button" key={node.id} className="wt-node" data-selected={currentDetail?.id === node.id}
            data-agent-current={activeTeamId === node.teamId && selectedAgentId === lane.agent.id} data-trace-kind={node.kind} data-receipt-state={node.receiptState} data-update-stage={node.update?.stage}
            data-recovery-state={node.recovery?.lane.status}
            style={{ left: rail - 9, top: node.y - 10, width: left + columnWidth - rail + 2, "--lc": lane.color } as CSSProperties}
            aria-label={`${lane.agent.name} · ${eventTitle(node)}`} aria-expanded={node.receipts || node.update || node.recovery || node.reservation ? currentDetail?.id === node.id : undefined} onClick={() => choose(node)} onMouseEnter={(event) => showTip(node, event.currentTarget)} onMouseLeave={() => setTip(undefined)} onFocus={(event) => showTip(node, event.currentTarget)} onBlur={() => setTip(undefined)}>
            <span className="wt-marker" data-anchor-key={`tree:${node.teamId}:${node.id}`} data-tree-anchor={node.id} data-event-lane={lane.id} data-event-type={node.kind}>{node.tool ? <ToolIcon kind={node.tool.kind} glyph={node.tool.glyph} action={node.action} state={toolState(node.ok, !!node.toolReturned, !!node.running)} /> : <TraceGlyph kind={node.kind} action={node.action} failed={node.ok === false} receiptState={node.receiptState} late={node.update?.stage === "late"} />}</span>
            <span className="wt-node-label">
              {node.recovery ? <>
                <span>续办 · {recoveryAction(node.recovery.lane)}</span>
                <small>{recoveryStatus(node.recovery.lane, node.recovery.run)} · {node.durationMs !== undefined ? receiptDuration(node.durationMs) : clock(node.at)}</small>
              </> : node.receipts && node.receiptState ? <>
                <span>模型回执 · {node.receipts.length} 次</span>
                <small>{receiptStates[node.receiptState]} · {receiptDuration(node.durationMs!)}</small>
              </> : <>
                <span>{node.tool && !node.action && node.kind === "tool" && node.source === "session" ? node.tool.label : node.label}</span>
                <small>{node.reusedLabel || node.identity?.modelId || node.identity?.profileId || lane.agent.name} · {clock(node.at)}</small>
              </>}
            </span>
          </button>))}
      </div>}
    </div>
    {showTeamEvents && <section className="wt-detail wt-records" aria-label="团队记录"><header><strong>团队记录</strong><button type="button" aria-label="关闭团队记录" onClick={() => setShowTeamEvents(false)}>×</button></header>
      {visibleTeams.map((team) => {
        const records = teamEvents.get(team.id);
        if (!records?.length) return null;
        return <div key={team.id}>{visibleTeams.length > 1 && <strong>{team.name}</strong>}
          {records.slice().reverse().map((node) => <details key={node.id} data-trace-kind={node.kind}>
            <summary>{(isBudgetRecord(node) || node.kind === "recovery" || node.kind === "dispatch_wave" || node.kind === "peer_source" ||
              node.kind === "capacity_offer" || node.kind === "capacity_reserved" || node.kind === "delivery_reused" || node.action === "admin_replanned") && <TraceGlyph kind={node.kind} action={node.action} />}{clock(node.at)} · {[node.offer?.sender ?? node.reservation?.sender, node.label].filter(Boolean).join(" · ")}</summary>
            <pre>{node.detail}</pre>
            {offerLink(node)}
            {node.kind === "budget_reached" && <p>可在团队顶部的「任务预算」核对用量、价格和上限。</p>}
          </details>)}
        </div>;
      })}
    </section>}
    {currentDetail && <section key={currentDetail.id} className="wt-detail" aria-label="节点详情" data-kind={currentDetail.kind}>
      <header><strong>{currentDetail.receipts || currentDetail.update ? `${targetColumn?.lane.agent.name} · ${clock(currentDetail.at)}` : eventTitle(currentDetail)}</strong>
        <button type="button" onClick={() => setDetail(undefined)} aria-label="关闭节点详情">×</button></header>
      <RecoveryLinks current={currentDetail} lanes={visible} jump={node => {
        const area = scroll.current;
        if (area) {
          area.scrollTop = Math.max(0, node.y - area.clientHeight / 2);
          const marker = Array.from(area.querySelectorAll<HTMLElement>("[data-tree-anchor]"))
            .find(item => item.dataset.treeAnchor === node.id);
          marker?.closest("button")?.focus({ preventScroll:true });
        }
        choose(node);
      }} />
      {currentDetail.recovery && recoveryOwner
        ? <RecoveryDetails key={workspace} team={recoveryOwner.team} run={currentDetail.recovery.run} lane={currentDetail.recovery.lane} token={token} workspace={workspace} />
        : currentDetail.update ? <MemoryUpdate event={currentDetail.update} workspace={workspace} token={token} />
        : currentDetail.receipts ? <ModelReceipts events={currentDetail.receipts} expanded
          sessionId={targetColumn?.lane.agent.session_id} token={token} workspace={workspace} /> : <>
        <p>{clock(currentDetail.at)}{currentDetail.durationMs !== undefined ? ` · ${(currentDetail.durationMs / 1000).toFixed(1)} 秒` : ""}{currentDetail.ok === false ? " · 工具返回失败" : ""}</p>
        {currentDetail.tool?.name === "project_results" && currentDetail.result !== undefined
          ? <ProjectResultReceipt args={currentDetail.arguments} ok={currentDetail.ok} content={currentDetail.result}
            token={token} workspace={workspace} turnId={currentDetail.toolTurnId} sessionId={targetColumn?.lane.agent.session_id} />
          : <pre>{currentDetail.detail}</pre>}
        {currentDetail.arguments !== undefined && <details><summary>输入参数</summary><pre>{JSON.stringify(currentDetail.arguments, null, 2)}</pre></details>}
        {currentDetail.result !== undefined && currentDetail.tool?.name !== "project_results" && <details><summary>实际返回</summary><pre>{currentDetail.result}</pre></details>}
      </>}
      {offerLink(currentDetail)}
      {currentDetail.reusedFrom
        ? <button type="button" className="wt-open-session" onClick={() => onSelectAgent(currentDetail.teamId, currentDetail.reusedFrom!)}>查看原作者会话 ↗</button>
        : currentDetail.agentId && <button type="button" className="wt-open-session" onClick={() => onSelectAgent(currentDetail.teamId, currentDetail.agentId!)}>打开这位智能体的会话 ↗</button>}
    </section>}
    <footer className="wt-legend"><strong>图例 · 真实事件</strong>
      {legend.map((kind) => <span key={kind}><span className="wt-legend-mark"><TraceGlyph kind={kind} /></span>{traceLabels[kind]}</span>)}
      {Array.from(actionLegend).map((action) => <span key={`action-${action}`}><span className="wt-legend-mark"><CollaborationIcon size={14} action={action} /></span>{actionLabels[action]}</span>)}
    </footer>
    {tip && hovered && <aside className="wt-tooltip" role="tooltip" style={{ left: tip.x, top: tip.y }}>
      <strong>{eventTitle(hovered)}</strong>
      <small>{clock(hovered.at)} · {hovered.source === "session" ? "会话记录" : hovered.source === "checkpoint" ? "保存的检查点" : "工作流记录"}</small>
      <p>{hovered.detail.slice(0, 260)}</p>
    </aside>}
  </aside>;
}
