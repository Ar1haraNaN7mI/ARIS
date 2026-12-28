import { useEffect, useMemo, useRef } from "react";
import { rpc } from "./api";
import {
  invalidateAttention, watchAttentionChanges, type AttentionFeed, type AttentionState, type AttentionSummary,
} from "./projectAttention";
import type { Team } from "./teamTypes";
import { checkedInbox } from "./resultInboxModel";
import { createInboxOrganizer } from "./inboxOrganizer";

const probeDelay = 90_000;
const reviewDelay = 10_000;
const activityDelay = 800;
const count = (n: unknown): n is number => typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
const id = (s: unknown): s is string => typeof s === "string" && !!s.trim();

// Rebuild the summary from its public fields only. Never preserve response
// bodies or a previous project's data in the notification store.
function checked(value: AttentionSummary, workspace: string, scan: boolean): AttentionSummary {
  const invalid = new Error("项目提醒与当前项目不一致，请刷新。");
  if (value?.workspace !== workspace || !id(value.revision) || typeof value.has_history !== "boolean" ||
    typeof value.incomplete !== "boolean" || !Array.isArray(value.warnings) || !value.warnings.every(id) ||
    ![value.proposals, value.issues, value.suggestions, value.accepted, value.reviewing, value.blocked].every(count) ||
    value.accepted > value.suggestions) throw invalid;
  const { revision, has_history, proposals, issues, suggestions, accepted, reviewing, blocked, incomplete, warnings } = value;
  const result: AttentionSummary = { workspace, revision, has_history, proposals, issues, suggestions, accepted,
    reviewing, blocked, incomplete, warnings };
  if (!scan && value.result_inbox !== undefined) {
    try { result.result_inbox = checkedInbox(value.result_inbox, workspace); }
    catch { result.result_inbox = { workspace, enabled: true, incomplete: true, items: [] }; }
  }
  if (scan && value.conversations != null) {
    if (!Array.isArray(value.conversations)) throw invalid;
    const seen = new Set<string>();
    result.conversations = value.conversations.map(row => {
      if (!row || !["team", "chat"].includes(row.kind) || !id(row.id) || !count(row.pending) || !row.pending ||
        !count(row.delivery) || row.delivery > row.pending || (row.kind === "chat" && row.delivery)) throw invalid;
      const key = JSON.stringify([row.kind, row.id]);
      if (seen.has(key)) throw invalid;
      seen.add(key);
      return { kind: row.kind, id: row.id, pending: row.pending, delivery: row.delivery };
    });
  } else if (scan && has_history && !incomplete) throw invalid;
  if (!has_history && !incomplete) result.conversations ??= [];
  return result;
}

// One observer per mounted, unlocked project. The App survives a change
// of conversation within the same project. The feed never survives logout.
export function createAttentionFeed(token: string, workspace: string): AttentionFeed & { start: () => () => void } {
  const listeners = new Set<() => void>();
  let manual: ((scan: boolean) => void) | undefined;
  const refresh = () => manual?.(true);
  const refreshInbox = () => manual?.(false);
  let state: AttentionState = { loading: true, error: "", refresh, refreshInbox };
  function publish(update: Partial<AttentionState>) {
    state = { ...state, ...update };
    for (const notify of listeners) notify();
  }

  function start() {
    let alive = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let active: AbortController | undefined;
    let queued = false, force = false, due = 0;
    let lastScan: number | undefined;
    let lastProbe: number | undefined;
    let edits = 0;
    const schedule = (delay: number, scan = false) => {
      if (!alive) return;
      force ||= scan;
      const next = Date.now() + delay;
      if (!queued || next < due) due = next;
      queued = true;
      if (active || document.hidden) return;
      clearTimeout(timer);
      timer = setTimeout(run, Math.max(0, due - Date.now()));
    };

    const inbox = createInboxOrganizer({
      token, workspace, current: () => state.summary?.result_inbox,
      reload: () => schedule(150),
      accept: result_inbox => {
        if (!alive || !state.summary) return;
        edits++;
        publish({ summary: { ...state.summary, result_inbox } });
      },
    });
    publish({ organizeInbox: inbox.organize });

    async function run() {
      if (active || !alive || document.hidden) return;
      const controller = new AbortController();
      active = controller;
      const scan = force;
      const beforeEdits = edits;
      force = queued = false;
      // Avoid flicker on a quiet background poll. A deliberate refresh or
      // a changed revision gets an explicit progress indicator.
      if (!state.summary || scan) publish({ loading: true });
      const query = async (include_updates: boolean) => {
        const timeout = setTimeout(() => controller.abort(), include_updates ? 90_000 : 15_000);
        try {
          const value = await rpc<AttentionSummary>(token, "projectMemory/attention",
            { workspace, include_updates }, controller.signal);
          controller.signal.throwIfAborted();
          return checked(value, workspace, include_updates);
        } finally { clearTimeout(timeout); }
      };
      let light: AttentionSummary | undefined;
      try {
        light = await query(false);
        if (!alive) return;
        if (beforeEdits !== edits) {
          // A receipt arrived after this probe began. Leave it visible
          // and fetch a snapshot that also includes any newer messages.
          schedule(0, scan);
          return;
        }
        lastProbe = Date.now();
        const previous = state.summary;
        const changed = previous?.revision !== light.revision;
        let next = light;
        const retry = (!previous?.conversations || previous.incomplete) &&
          (lastScan === undefined || Date.now() - lastScan >= probeDelay);
        if (light.has_history && (scan || changed || retry)) {
          if (document.hidden || force) {
            schedule(0, true);
            return;
          }
          // Make the inbox usable while the independent memory scan runs.
          if (changed || light.result_inbox || previous?.result_inbox)
            publish({ loading: true, inboxLoading: false, error: "",
              summary: changed ? light : { ...light, conversations: previous?.conversations } });
          next = await query(true);
          const currentInbox = beforeEdits === edits ? light.result_inbox : state.summary?.result_inbox;
          if (currentInbox) next.result_inbox = currentInbox;
          lastScan = Date.now();
        } else if (light.has_history && previous) {
          next = { ...light, conversations: previous.conversations,
            incomplete: light.incomplete || previous.incomplete,
            warnings: [...new Set([...light.warnings, ...previous.warnings])] };
        }
        if (alive && !force) publish({ summary: next, loading: false, inboxLoading: false, error: "" });
      } catch {
        if (!alive || force) return;
        if (beforeEdits !== edits) {
          schedule(0, scan);
          return;
        }
        // Do not present stale badges as a clean scan after a failed read.
        publish({ loading: false, inboxLoading: false, summary: light, error: light
          ? "会话影响暂时无法核对，请刷新项目提醒。"
          : "项目提醒暂时不可用，请刷新重试。" });
      } finally {
        active = undefined;
        if (alive) {
          const interval = !state.error && state.summary?.reviewing ? reviewDelay : probeDelay;
          schedule(queued ? Math.max(0, due - Date.now()) : interval);
        }
      }
    }

    const visibility = () => {
      if (document.hidden) { clearTimeout(timer); return; }
      const stale = lastScan !== undefined && Date.now() - lastScan > probeDelay;
      if (!active && (lastProbe === undefined || Date.now() - lastProbe > 2_000 || stale)) schedule(100, stale);
      else if (queued) schedule(Math.max(0, due - Date.now()));
    };
    const remove = watchAttentionChanges((path, reason) => {
      if (path === workspace) schedule(reason === "activity" ? activityDelay : 150, reason === "activity");
    });
    document.addEventListener("visibilitychange", visibility);
    window.addEventListener("focus", visibility);
    manual = scan => {
      if (!scan) publish({ inboxLoading: true });
      schedule(0, scan);
    };
    schedule(350);
    return () => {
      alive = false;
      inbox.close();
      manual = undefined;
      clearTimeout(timer);
      active?.abort();
      remove();
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("focus", visibility);
    };
  }
  return {
    workspace, start, snapshot: () => state,
    subscribe(listener) { listeners.add(listener); return () => { listeners.delete(listener); }; },
  };
}

export function useAttentionFeed(token?: string, workspace?: string) {
  const feed = useMemo(() => token && workspace ? createAttentionFeed(token, workspace) : undefined, [token, workspace]);
  useEffect(() => feed?.start(), [feed]);
  return feed;
}

// A consultation can restore the prior delivery run. If polling missed its
// running state, the tunnel receipt is the only evidence of a new message.
function tunnelReceipt(team: Team) {
  for (let i = (team.events?.length ?? 0) - 1; i >= 0; i--) {
    const event = team.events[i];
    if (event.kind === "tool_finished" && event.message === "agent_tunnel: completed")
      return JSON.stringify([i, event.at, event.agent_id]);
  }
  return "";
}

export function useTeamAttention(workspace: string | undefined, teams: Team[], ready: boolean) {
  const before = useRef<{ workspace: string; runs: Map<string, string>; receipts: Map<string, string> } | undefined>(undefined);
  useEffect(() => {
    if (!workspace || !ready) return;
    const runs = new Map(teams.map(team => [team.id,
      ["completed", "failed", "cancelled", "waiting_input"].includes(team.status)
        ? JSON.stringify([team.status, team.admin?.request_id, ...team.agents.map(role => role.run_id)]) : ""]));
    const prior = before.current;
    const receipts = new Map(teams.map(team => [team.id, tunnelReceipt(team)]));
    before.current = { workspace, runs, receipts };
    if (prior?.workspace !== workspace) return;
    if ([...prior.runs.keys()].some(key => !runs.has(key)) ||
      [...runs].some(([key, value]) => value && value !== prior.runs.get(key))) invalidateAttention(workspace);
    else if ([...receipts].some(([key, value]) => value && value !== prior.receipts.get(key)))
      invalidateAttention(workspace, "settings");
  }, [workspace, teams, ready]);
}
