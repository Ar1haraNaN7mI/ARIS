import { nonempty, record } from "./resultDocument";
import { validReminder, type InboxAction } from "./inboxSchedule";

type InboxEndpoint = {
  team_id: string; agent_id: string; session_id: string; team_name: string; agent_name: string;
};
export type InboxItem = {
  tunnel_id: string; message_id: string; kind: "question" | "followup" | "reply"; at: string;
  result_id: string; published_turn: string; reader_turn: string;
  reader: InboxEndpoint; publisher: InboxEndpoint;
  priority?: boolean; remind_at?: string | null; reminder_revision?: string;
};
export type ThreadLocator = InboxItem | (Omit<InboxItem, "kind"> & { kind: "accept" | "close" });
export function resolvedThread(item: ThreadLocator): item is Exclude<ThreadLocator, InboxItem> {
  return item.kind === "accept" || item.kind === "close";
}
export type OrganizeInbox = (item: InboxItem, action: InboxAction, remindAt?: string) => Promise<void>;
export type ResultInboxSummary = {
  workspace: string; enabled: boolean; incomplete: boolean; items: InboxItem[];
};

export function inboxTarget(item: ThreadLocator) {
  return item.kind === "reply" ? item.reader : item.publisher;
}

const identifier = (value: unknown): value is string => nonempty(value) && /^[a-zA-Z0-9_:-][a-zA-Z0-9._:-]*$/.test(value);

function reminder(value: Record<string, unknown>) {
  const { priority, remind_at, reminder_revision } = value;
  if (typeof priority === "boolean" && (remind_at === null || validReminder(remind_at)) && identifier(reminder_revision))
    return { priority, remind_at, reminder_revision };
}

// The incoming project and message must still match the item that was
// edited. Retain only the three reminder fields, never arbitrary RPC data.
export function savedReminder(value: unknown, workspace: string, item: InboxItem, action: InboxAction, until?: string) {
  const invalid = new Error("提醒回执与当前协商不一致，请刷新收件箱。");
  if (!record(value) || value.workspace !== workspace || value.tunnel_id !== item.tunnel_id ||
      value.message_id !== item.message_id) throw invalid;
  const fields = reminder(value);
  const priority = action === "prioritize" || (action !== "unprioritize" && !!item.priority);
  const expected = action === "snooze" ? until : action === "resume" ? null : item.remind_at ?? null;
  if (!fields || fields.reminder_revision === item.reminder_revision || fields.priority !== priority ||
      (fields.remind_at !== expected && !(action === "snooze" && fields.remind_at && expected &&
        Date.parse(fields.remind_at) === Date.parse(expected)))) throw invalid;
  return fields;
}

function endpoint(value: unknown): InboxEndpoint | undefined {
  if (!record(value)) return;
  const { team_id, agent_id, session_id, team_name, agent_name } = value;
  // Role IDs are user-defined and may contain non-ASCII characters.
  if (!identifier(team_id) || !identifier(session_id) || !nonempty(agent_id) ||
    typeof team_name !== "string" || typeof agent_name !== "string") return;
  return { team_id, agent_id, session_id, team_name, agent_name };
}

function item(value: Record<string, unknown>): InboxItem | undefined {
  const { tunnel_id, message_id, kind, at, result_id, published_turn, reader_turn } = value;
  const reader = endpoint(value.reader);
  const publisher = endpoint(value.publisher);
  if (!reader || !publisher || reader.team_id === publisher.team_id || reader.session_id === publisher.session_id ||
    !identifier(tunnel_id) || !identifier(message_id) || !identifier(reader_turn) || !identifier(published_turn) ||
    !identifier(result_id) || !result_id.startsWith(publisher.team_id + ".") ||
    !identifier(result_id.slice(publisher.team_id.length + 1)) ||
    !nonempty(at) || !Number.isFinite(Date.parse(at)) ||
    (kind !== "question" && kind !== "followup" && kind !== "reply")) return;
  return { tunnel_id, message_id, kind, at, result_id, published_turn, reader_turn, reader, publisher };
}

function deliveryKey({ reader, publisher }: InboxItem, edition: string) {
  return JSON.stringify([reader.team_id, reader.agent_id, reader.session_id,
    publisher.team_id, publisher.agent_id, publisher.session_id, edition]);
}

// The sidebar retains locators and labels only. A duplicate ID invalidates
// both candidates, including when the second copy is otherwise malformed.
export function checkedInbox(value: unknown, workspace: string): ResultInboxSummary {
  if (!record(value) || !nonempty(workspace) || value.workspace !== workspace || typeof value.enabled !== "boolean" ||
    typeof value.incomplete !== "boolean" || !Array.isArray(value.items))
    throw new Error("协商收件箱与当前项目不符，请刷新。");
  const { enabled, incomplete } = value;
  if (!enabled) return { workspace, enabled, incomplete, items: [] };
  const tunnels = new Map<string, number>();
  const messages = new Map<string, number>();
  const deliveries = new Map<string, number>();
  const results = new Map<string, number>();
  const valid: InboxItem[] = [];
  let damaged = false;
  for (const raw of value.items) {
    if (!record(raw)) continue;
    if (identifier(raw.tunnel_id)) tunnels.set(raw.tunnel_id, (tunnels.get(raw.tunnel_id) ?? 0) + 1);
    if (identifier(raw.message_id)) messages.set(raw.message_id, (messages.get(raw.message_id) ?? 0) + 1);
    const entry = item(raw);
    if (!entry) continue;
    if ("priority" in raw || "reminder_revision" in raw || "remind_at" in raw) {
      const fields = reminder(raw);
      if (fields) Object.assign(entry, fields);
      else damaged = true; // An invalid deadline must not hide an actionable message.
    }
    const key = deliveryKey(entry, entry.published_turn);
    const result = deliveryKey(entry, entry.result_id);
    deliveries.set(key, (deliveries.get(key) ?? 0) + 1);
    results.set(result, (results.get(result) ?? 0) + 1);
    valid.push(entry);
  }
  const items = valid.filter(row => tunnels.get(row.tunnel_id) === 1 && messages.get(row.message_id) === 1 &&
    deliveries.get(deliveryKey(row, row.published_turn)) === 1 && results.get(deliveryKey(row, row.result_id)) === 1);
  return { workspace, enabled, incomplete: incomplete || damaged || items.length !== value.items.length, items };
}
