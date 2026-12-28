import { rpc } from "./api";
import { validReminder } from "./inboxSchedule";
import { savedReminder, type InboxItem, type OrganizeInbox, type ResultInboxSummary } from "./resultInboxModel";

type Options = {
  token: string;
  workspace: string;
  current: () => ResultInboxSummary | undefined;
  accept: (summary: ResultInboxSummary) => void;
  reload: () => void;
};

function sameHead(row: InboxItem, requested: InboxItem) {
  return row.tunnel_id === requested.tunnel_id && row.message_id === requested.message_id &&
    row.kind === requested.kind && row.result_id === requested.result_id &&
    row.reader_turn === requested.reader_turn && row.published_turn === requested.published_turn &&
    row.reader.session_id === requested.reader.session_id && row.publisher.session_id === requested.publisher.session_id &&
    row.reader.team_id === requested.reader.team_id && row.publisher.team_id === requested.publisher.team_id &&
    row.reader.agent_id === requested.reader.agent_id && row.publisher.agent_id === requested.publisher.agent_id;
}

// Owned by the unlocked project feed, so a sidebar remount cannot enqueue
// a second edit. Never transmit identifiers or paths between windows.
export function createInboxOrganizer({ token, workspace, current, accept, reload }: Options) {
  let channel: BroadcastChannel | undefined;
  try {
    if (window.BroadcastChannel) {
      channel = new window.BroadcastChannel("aris-result-inbox-v1");
      channel.onmessage = event => { if (event.data === "changed") reload(); };
    }
  } catch { /* Refresh on focus in webviews without cross-window messaging. */ }
  let closed = false;
  let writing: AbortController | undefined;
  const changed = "协商待办已变化，请刷新收件箱后重新操作。";
  const organize: OrganizeInbox = async (item, action, remindAt) => {
    if (closed) throw new Error("项目已切换，请重新打开收件箱。");
    if (writing) throw new Error("正在更新协商待办，请稍候。");
    const before = current();
    const prior = before?.items.find(row => sameHead(row, item));
    if (!before?.enabled || before.workspace !== workspace || !prior || prior.reminder_revision !== item.reminder_revision)
      throw new Error(changed);
    if (action === "snooze" && (!validReminder(remindAt) || Date.parse(remindAt) <= Date.now()))
      throw new Error("请选择未来的提醒时间。");
    const controller = writing = new AbortController();
    const timer = setTimeout(() => controller.abort(), 15_000);
    try {
      const value = await rpc<unknown>(token, "teams/organizeInbox", { workspace,
        tunnel_id: prior.tunnel_id, message_id: prior.message_id, expected_revision: prior.reminder_revision ?? "",
        action, ...(action === "snooze" && { remind_at: remindAt }) }, controller.signal);
      controller.signal.throwIfAborted();
      const fields = savedReminder(value, workspace, prior, action, remindAt);
      try { channel?.postMessage("changed"); } catch { /* The write already succeeded. */ }
      const latest = current();
      const head = latest?.items.find(row => sameHead(row, prior));
      if (!latest?.enabled || latest.workspace !== workspace || !head ||
          (head.reminder_revision !== prior.reminder_revision && head.reminder_revision !== fields.reminder_revision))
        throw new Error(changed);
      accept({ ...latest, items: latest.items.map(row => row === head ? { ...head, ...fields } : row) });
    } catch (reason) {
      // Re-read after a conflict or lost acknowledgement. Never retry a write.
      if (!closed) reload();
      if (controller.signal.aborted)
        throw new Error(closed ? "项目已切换。" : "提醒保存结果还未确认，请刷新后查看。");
      throw reason;
    } finally {
      clearTimeout(timer);
      writing = undefined;
    }
  };
  return {
    organize,
    close() {
      closed = true;
      writing?.abort();
      channel?.close();
    },
  };
}
