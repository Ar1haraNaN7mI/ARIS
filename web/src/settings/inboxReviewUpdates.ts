import { useEffect, useState } from "react";
import { errorText, rpc } from "../api";
import { watchAuthorResults, watchTeamChange } from "../teamChange";
import type { Inbox, InboxAuthorReview } from "./inboxItems";

export async function readInbox(token: string, workspace: string, signal: AbortSignal) {
  const value = await rpc<Inbox>(token, "projectMemory/inbox", {}, signal);
  signal.throwIfAborted();
  if (value?.workspace !== workspace) throw new Error("项目已切换，请重新打开待审中心。");
  if (![value.notes, value.issues, value.proposals, value.teams, value.warnings].every(Array.isArray))
    throw new Error("待审记录缺失，请刷新后重试。");
  return value;
}

// Standalone chat has no team feed. Check only directory metadata while
// pending and visible. A terminal team status is a reason to reread the
// snapshot, never proof that the corresponding author succeeded.
function watchDirectory(token: string, workspace: string, rows: InboxAuthorReview[], refresh: () => void) {
  const ids = new Set(rows.map(r => r.team_id));
  let active = true;
  let timer: ReturnType<typeof setTimeout>;
  let request: AbortController | undefined;
  let delay = 6000;
  function schedule() {
    clearTimeout(timer);
    if (active && !request && !document.hidden) timer = setTimeout(() => void poll(), delay);
  }
  async function poll() {
    if (document.hidden || !active || request) return;
    const controller = request = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 15_000);
    try {
      type Directory = { workspace?: string; conversations: { id: string; kind: string; status?: string; archived?: boolean }[] };
      const directory = await rpc<Directory>(token, "projects/history", { path: workspace, all: true }, controller.signal);
      if (!controller.signal.aborted && active && (directory.workspace === undefined || directory.workspace === workspace)
          && directory.conversations.some(c => c.kind === "team" && ids.has(c.id) && (c.archived ||
            ["completed", "cancelled", "failed", "idle", "waiting_input"].includes(c.status ?? "")))) {
        active = false;
        refresh();
      }
    } catch {
      // A failed probe does not retire a pending item or close its details.
    } finally {
      clearTimeout(timeout);
      request = undefined;
      delay = Math.min(30_000, delay * 2);
      schedule();
    }
  }
  function visibility() {
    if (document.hidden) { clearTimeout(timer); request?.abort(); }
    else { delay = 6000; void poll(); }
  }
  document.addEventListener("visibilitychange", visibility);
  schedule();
  return () => {
    active = false;
    clearTimeout(timer);
    request?.abort();
    document.removeEventListener("visibilitychange", visibility);
  };
}

// Keep background reads independent of manual operations. In particular a
// receipt for team A must not disable or abort team B's open confirmation.
export function useInboxReviewUpdates(token: string, workspace: string, standalone: boolean,
    report: Inbox | undefined, rows: InboxAuthorReview[], busy: boolean, accept: (value: Inbox) => void) {
  const [due, setDue] = useState<{ message: string }>();
  const [notice, setNotice] = useState("");
  useEffect(() => {
    if (!report) { setNotice(""); return; }
    if (!rows.length) return;
    const release = watchTeamChange(token, event => {
      if (event?.workspace === workspace && rows.some(r => r.dispatch_id === event.retryOf && r.team_id === event.teamId)) {
        setDue({ message: event.accepted ? "已交给原作者续办。" : "尚未收到明确的转交回执，请先核对最新进度。" });
      }
    });
    const pending = rows.filter(r => r.status === "pending" && !r.archived);
    const refresh = () => setDue({ message: "原作者处理状态已更新。" });
    const stop = !pending.length ? undefined : standalone ? watchDirectory(token, workspace, pending, refresh)
      : watchAuthorResults(token, pending, refresh);
    return () => { release(); stop?.(); };
  }, [token, workspace, report, rows, standalone]);

  useEffect(() => {
    if (!due || busy) return;
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 30_000);
    let alive = true;
    void readInbox(token, workspace, controller.signal).then(value => {
      if (alive) { accept(value); setNotice(due.message); }
    }).catch(error => {
      if (alive) setNotice("未能刷新审阅进度，请手动刷新待审中心。" +
        (controller.signal.aborted ? "" : errorText(error)));
    }).finally(() => {
      clearTimeout(timeout);
      if (alive) setDue(current => current === due ? undefined : current);
    });
    return () => { alive = false; controller.abort(); clearTimeout(timeout); };
  }, [token, workspace, due, busy, accept]);
  return notice;
}
