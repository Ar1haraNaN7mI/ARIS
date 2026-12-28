import { useCallback, useEffect, useRef, useState } from "react";
import { errorText, isAbort, rpc } from "./api";
import { readKei, watchKei } from "./keiSync";
import { notifyAuthorResults, watchTeamChange } from "./teamChange";
import type { BudgetLimits, KeiConfig, Team, TeamDraft } from "./teamTypes";
import { teamIsActive } from "./teamConversationModel";
import { sameLimits } from "./budgetLimits";
import type { ConversationChange } from "./types";
import type { RecoveryRequest } from "./laneRecovery";
import type { BranchSelection } from "./BranchSchedule";

export function stableTeams(previous: Team[], incoming: Team[]): Team[] {
  const byId = new Map(previous.map((team) => [team.id, team]));
  const next = incoming.map((team) => { const old = byId.get(team.id); return old && JSON.stringify(old) === JSON.stringify(team) ? old : team; });
  return previous.length === next.length && previous.every((team, index) => team === next[index]) ? previous : next;
}

export function useTeams(token?: string) {
  const [teams, setTeams] = useState<Team[]>([]);
  const [selectedId, select] = useState<string>();
  const [gateway, setGateway] = useState<{ token: string; config: KeiConfig }>();
  const config = gateway && gateway.token === token ? gateway.config : undefined;
  const [error, setError] = useState("");
  const [pollError, setPollError] = useState("");
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(true);
  const [revision, setRevision] = useState(0);
  const alive = useRef(true);
  const operation = useRef(false);
  const generation = useRef(0);
  const reconcile = useCallback((team: Team) => {
    setTeams((items) => stableTeams(items, items.some((item) => item.id === team.id) ? items.map((item) => item.id === team.id ? team : item) : [team, ...items]));
  }, []);
  useEffect(() => { alive.current = true; return () => { alive.current = false; generation.current++; }; }, [token]);
  useEffect(() => {
    if (token) return watchTeamChange(token, () => setRevision(value => value + 1));
  }, [token]);
  useEffect(() => {
    if (!token) return;
    const abort = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    let polling = false;
    let active = false;
    async function poll() {
      if (polling || abort.signal.aborted) return;
      polling = true;
      const version = generation.current;
      try {
        const result = await rpc<{ teams: Team[] }>(token!, "teams/list", {}, abort.signal);
        if (!abort.signal.aborted && version === generation.current) {
          setTeams((previous) => stableTeams(previous, result.teams));
          notifyAuthorResults(token!, result.teams);
          active = result.teams.some(teamIsActive);
          setPollError("");
        }
      } catch (failure) {
        if (!abort.signal.aborted && !isAbort(failure)) setPollError(errorText(failure));
      } finally {
        polling = false;
        if (!abort.signal.aborted) { setLoading(false); timer = setTimeout(() => void poll(), document.hidden ? 15_000 : active ? 1500 : 5000); }
      }
    }
    void poll();
    const visible = () => { if (!document.hidden) { clearTimeout(timer); void poll(); } };
    document.addEventListener("visibilitychange", visible);
    return () => { abort.abort(); clearTimeout(timer); document.removeEventListener("visibilitychange", visible); };
  }, [token, revision]);
  const refreshConfig = useCallback(async (published?: KeiConfig) => {
    if (!token || published) return;
    try {
      await readKei(token);
    } catch (failure) { if (alive.current) setError(errorText(failure)); }
  }, [token]);
  useEffect(() => {
    if (!token) return;
    const stop = watchKei(token, next => setGateway({ token, config: next }), true);
    void refreshConfig();
    return stop;
  }, [token, refreshConfig]);
  async function act(method: string, params: Record<string, unknown>) {
    if (!token || operation.current) return;
    operation.current = true;
    const version = ++generation.current;
    const refresh = method === "teams/refreshAffected";
    const budget = method === "teams/setBudget";
    const recovery = method === "teams/recover";
    const schedule = method === "teams/admin" && !!params.branch_schedule;
    setBusy(true); setError("");
    try {
      const result = await rpc<{ team: Team; accepted?: boolean }>(token, method, params);
      if (!alive.current) return;
      const limits = (budget ? params.limits : params.budget) as BudgetLimits | null | undefined;
      if (limits) {
        if (version !== generation.current) return;
        const saved = result.team?.usage_budget;
        if (!saved?.revision || !sameLimits(saved.limits, limits))
          throw new Error("团队回执中的预算与提交的上限不一致，请先核对任务预算。");
      }
      // A late acknowledgement must not reopen an archived team or pull
      // focus away from the conversation the user switched to.
      if (schedule) {
        if (version !== generation.current) return;
        if (!result.accepted || result.team?.id !== params.id || result.team.admin?.phase !== "planning" ||
            !result.team.admin.request_id) throw new Error("未收到本次分支续办的确认，请核对当前团队。");
      } else if (recovery) {
        if (version !== generation.current) return;
        const before = teams.find(team => team.id === params.id);
        const updates = (params as RecoveryRequest).changes;
        if (result.accepted !== true || result.team?.id !== params.id || !Array.isArray(result.team.agents) ||
            !updates.every(change => result.team.agents.some(a => a.id === change.agent_id &&
              a.profile_id === change.profile_id)) ||
            before?.agents.some(a => !result.team.agents.some(next => next.id === a.id && next.session_id === a.session_id)))
          throw new Error("未收到对应泳道的续办确认，请核对会话状态。");
      } else if (budget) {
        if (version !== generation.current) return;
        const current = result.team?.usage_budget;
        if (result.team?.id !== params.id || (params.limits ? !current?.revision : !!current))
          throw new Error("返回的任务预算与当前团队不一致，请重新核对。");
      } else if (refresh) {
        if (version !== generation.current) return;
        if (!result.accepted || result.team?.id !== params.id) throw new Error("未收到本次更新的确认，请重新核对交付依赖。");
      } else select(result.team.id);
      reconcile(result.team);
      return result.team;
    } catch (failure) {
      if (refresh || budget || recovery) throw failure;
      if (alive.current && (!schedule || version === generation.current)) setError(errorText(failure));
      if (schedule) throw failure;
    }
    finally {
      operation.current = false;
      generation.current++;
      if (alive.current) {
        setBusy(false);
        // A budget write already returns the team. The ordinary team observer
        // will pick up external changes without any additional read loop.
        if (!budget) setRevision((value) => value + 1);
      }
    }
  }
  function applyConversationChange(id: string, change: ConversationChange) {
    // Ignore a poll that began before the metadata write was acknowledged.
    generation.current++;
    if ("archived" in change) {
      if (change.archived) {
        setTeams(items => items.filter(item => item.id !== id));
        select(current => current === id ? undefined : current);
      } else setRevision(value => value + 1);
    } else {
      setTeams(items => items.map(item => item.id === id ? { ...item, ...change } : item));
    }
  }
  return {
    applyConversationChange,
    teams, selectedId, select, config, refreshConfig, busy, loading, pollError, error: error || pollError,
    team: teams.find((item) => item.id === selectedId),
    retry: () => { setError(""); setRevision((value) => value + 1); },
    create: (draft: TeamDraft & { budget?: BudgetLimits }) => act("teams/create", draft),
    plan: (goal: string, profile_id?: string, template_id?: string) => act("teams/plan", { goal, profile_id, template_id }),
    admin: (message: string, id?: string, profile_id?: string, budget?: BudgetLimits) =>
      act("teams/admin", { message, id, profile_id, ...(!id && budget && { budget }) }),
    scheduleBranch: (id: string, branch_schedule: BranchSelection, profile_id?: string) =>
      act("teams/admin", { message: "按已确认的分工续办项目记忆分支。", id, profile_id, allow_new_roles: false, branch_schedule }),
    setBudget: (workspace: string, id: string, expected_revision: string | null, limits: BudgetLimits | null) =>
      act("teams/setBudget", { workspace, id, expected_revision, limits }),
    model: (id: string, agent_id: string, profile_id: string) => act("teams/model", { id, agent_id, profile_id }),
    run: (id: string) => act("teams/run", { id }),
    recover: (request: RecoveryRequest) => act("teams/recover", request),
    refreshAffected: (id: string, revision: string) => act("teams/refreshAffected", { id, revision }),
    cancel: (id: string) => act("teams/cancel", { id }),
    checkpoint: (id: string, label: string) => act("teams/checkpoint", { id, label }),
    restore: (id: string, checkpoint_id: string) => act("teams/restore", { id, checkpoint_id }),
    message: (id: string, message: string, agent_id?: string) => act("teams/message", { id, message, agent_id }),
  };
}
