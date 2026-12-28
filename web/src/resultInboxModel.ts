import { nonempty, record } from "./resultDocument";

type InboxEndpoint = {
  team_id: string; agent_id: string; session_id: string; team_name: string; agent_name: string;
};
export type InboxItem = {
  tunnel_id: string; message_id: string; kind: "question" | "followup" | "reply"; at: string;
  result_id: string; published_turn: string; reader_turn: string;
  reader: InboxEndpoint; publisher: InboxEndpoint;
};
export type ResultInboxSummary = {
  workspace: string; enabled: boolean; incomplete: boolean; items: InboxItem[];
};

export function inboxTarget(item: InboxItem) {
  return item.kind === "reply" ? item.reader : item.publisher;
}

const identifier = (value: unknown): value is string => nonempty(value) && /^[a-zA-Z0-9_:-][a-zA-Z0-9._:-]*$/.test(value);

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

function deliveryKey({ reader, publisher, published_turn }: InboxItem) {
  return JSON.stringify([reader.team_id, reader.agent_id, reader.session_id,
    publisher.team_id, publisher.agent_id, publisher.session_id, published_turn]);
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
  const valid: InboxItem[] = [];
  for (const raw of value.items) {
    if (!record(raw)) continue;
    if (identifier(raw.tunnel_id)) tunnels.set(raw.tunnel_id, (tunnels.get(raw.tunnel_id) ?? 0) + 1);
    if (identifier(raw.message_id)) messages.set(raw.message_id, (messages.get(raw.message_id) ?? 0) + 1);
    const entry = item(raw);
    if (!entry) continue;
    const key = deliveryKey(entry);
    deliveries.set(key, (deliveries.get(key) ?? 0) + 1);
    valid.push(entry);
  }
  const items = valid.filter(row => tunnels.get(row.tunnel_id) === 1 && messages.get(row.message_id) === 1 &&
    deliveries.get(deliveryKey(row)) === 1);
  return { workspace, enabled, incomplete: incomplete || items.length !== value.items.length, items };
}
