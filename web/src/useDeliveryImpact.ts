import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { errorText, rpc } from "./api";
import { teamIsActive, workerAgents } from "./teamConversationModel";
import type { Team, TeamAgent } from "./teamTypes";
import type { Bootstrap, ResultSource } from "./types";
import type { useTeams } from "./useTeams";

export type ImpactReason = {
  kind: "source_updated" | "file_changed" | "file_missing" | "file_unavailable" | "upstream_affected"
    | "discussion_changed" | "unverified" | "source_unavailable" | "graph_changed" | "unpublished" | "new_version"
    | "memory_updated" | "memory_merged" | "memory_provided" | "memory_deleted"
    | "memory_unavailable" | "memory_conflict" | "memory_expired";
  source_id?: string | null; path?: string | null; before?: string | null; after?: string | null;
  memory_id?: string; relation?: "cited" | "searched" | "provided" | "result";
  via_results?: ResultSource[];
  version?: number; current_version?: number;
};
export type ImpactLane = {
  agent_id: string; session_id: string; run_id?: string | null;
  status: "current" | "affected" | "unverified" | "unpublished" | "active";
  depends_on: string[]; files: string[]; reasons: ImpactReason[];
};
export type DeliveryImpact = {
  workspace: string; team_id: string; revision: string; blocked?: string | null;
  waves: string[][]; lanes: ImpactLane[];
};
type Preview = {
  key: string; report?: DeliveryImpact; error?: string; phase?: "sending" | "accepted" | "invalid";
};

// The same role id may later belong to a different session or run.
function matches(report: DeliveryImpact, workspace: string, teamId: string, workers: TeamAgent[]) {
  if (report.workspace !== workspace || report.team_id !== teamId || !report.revision
    || report.lanes.length !== workers.length) return false;
  const lanes = new Map(report.lanes.map(lane => [lane.agent_id, lane]));
  const planned = report.waves.flat();
  return workers.every(agent => {
    const lane = lanes.get(agent.id);
    return lane && !!lane.session_id && lane.session_id === agent.session_id
      && (lane.run_id ?? null) === (agent.run_id ?? null);
  }) && planned.every(id => lanes.get(id)?.status === "affected") && new Set(planned).size === planned.length;
}

/** Both views share one read. Polling teams/list must never poll workspace files. */
export function useDeliveryImpact(
  team: Team | undefined, data: Pick<Bootstrap, "workspace" | "token"> | undefined,
  state: Pick<ReturnType<typeof useTeams>, "busy" | "refreshAffected" | "config">,
  openAgent: (id: string) => void, navigating = false,
) {
  const { token, workspace } = data ?? {};
  const id = team?.id;
  const workers = team ? workerAgents(team) : [];
  const active = teamIsActive(team) || !!team?.agents.some(a => a.status === "running");
  const queued = !!team?.messages?.some(m => m.queued);
  const [attempt, setAttempt] = useState(0);
  const [preview, setPreview] = useState<Preview>();
  const available = useRef<Preview | undefined>(undefined);
  const key = !!id && token && workspace && workers.length && !active ? JSON.stringify([
    token, workspace, id, attempt, state.config?.revision, team.status, team.archived, queued, team.checkpoints.at(-1)?.id,
    workers.map(a => [a.id, a.session_id, a.run_id, a.profile_id, a.status, a.delivery, a.depends_on, a.files]),
    team.tunnels?.map(t => [t.id, t.updated_at]),
  ]) : undefined;

  useEffect(() => {
    setPreview(undefined);
    if (!key || !token || !id || !workspace) return;
    const abort = new AbortController();
    void rpc<{ impact: DeliveryImpact }>(token, "teams/impact", { id }, abort.signal).then(({ impact }) => {
      if (abort.signal.aborted) return;
      if (!impact || !matches(impact, workspace, id, workers))
        throw new Error("交付依赖和当前会话不一致，请重新核对。");
      setPreview({ key, report: impact });
    }).catch(error => {
      if (!abort.signal.aborted) setPreview({ key, error: errorText(error) });
    });
    return () => abort.abort();
  }, [key, token, id, workspace]);

  const snapshot = preview?.key === key ? preview : undefined;
  const busy = state.busy || navigating || active;
  // Revoke submit callbacks synchronously when a tab changes or unmounts.
  useLayoutEffect(() => {
    available.current = busy ? undefined : snapshot;
    return () => { available.current = undefined; };
  }, [snapshot, busy]);
  if (!team || !token || !workspace || !workers.length) return;
  const report = snapshot?.report;
  const planned = report?.waves.flat() ?? [];
  const waiting = team.status === "waiting_input" || workers.some(a => a.status === "waiting_input");
  const unavailable = workers.some(a => planned.includes(a.id) && state.config?.profile_status
    && state.config.profile_status[a.profile_id]?.state !== "ready");
  const blocked = report?.blocked || (team.archived ? "请先恢复已归档的会话。"
    : waiting ? "请先补充角色正在等待的信息。" : queued ? "请等待团队处理已发送的消息。"
    : unavailable ? "请先在 KEI API 中核对待更新角色的模型配置。" : "");
  const canRefresh = !!report && !blocked && !snapshot?.phase && planned.length > 0
    && report.lanes.every(lane => lane.status !== "active");
  async function submit() {
    if (!id || !canRefresh || busy || !report || !snapshot || available.current !== snapshot) return;
    available.current = undefined;
    const sending: Preview = { key: snapshot.key, report, phase: "sending" };
    setPreview(sending);
    try {
      const accepted = await state.refreshAffected(id, report.revision);
      if (!accepted) throw new Error("会话已变化，请重新核对。");
      setPreview(current => current === sending ? { ...sending, phase: "accepted" } : current);
    } catch (error) {
      // A conflict consumes this preview. The user must review a fresh plan.
      setPreview(current => current === sending ? { ...sending, phase: "invalid", error: errorText(error) } : current);
    }
  }
  return {
    key, token, workspace, report, workers, config: state.config, busy, active, blocked, planned, canRefresh,
    phase: snapshot?.phase, error: snapshot?.error, openAgent, submit,
    reload: () => setAttempt(n => n + 1),
  };
}

export type ImpactControls = NonNullable<ReturnType<typeof useDeliveryImpact>>;
