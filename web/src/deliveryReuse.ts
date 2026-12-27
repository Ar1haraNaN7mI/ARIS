import { hasText, objectValue, parseObject } from "./peerSources";
import type { Team } from "./teamTypes";
import { workerAgents } from "./teamConversationModel";

type TeamEvent = Team["events"][number];
type Actor = { id: string; name: string };
export type ReusedSource = { id: string; turn: string; files: string[]; author?: Actor };
export type ReusedDelivery = { recipient: Actor; turn: string; sources: ReusedSource[] };
type Row = { index: number; event: TeamEvent; reuse?: ReusedDelivery };

export const missingDelivery = "沿用交付记录不完整，无法核对来源。";
export const missingAuthor = "原作者会话已变更或移除";
export const reusedFiles = (source: ReusedSource) => source.files.length ? source.files.join("、") : "仅文字";

function reuseRecord(team: Team, event: TeamEvent): ReusedDelivery | undefined {
  const data = parseObject(event.message);
  if (!data || !hasText(data.turn) || !Array.isArray(data.sources) || !data.sources.length) return;
  const workers = workerAgents(team);
  const resolve = (id: string, session?: string): Actor | undefined => {
    const matches = workers.filter(worker => worker.id === id);
    if (matches.length !== 1 || (session && matches[0].session_id !== session)) return;
    const name = matches[0].name || id;
    return { id, name: workers.some(worker => worker.id !== id && worker.name === name) ? `${name}（${id}）` : name };
  };
  if (data.session_id !== undefined && !hasText(data.session_id)) return;
  const recipient = event.agent_id && resolve(event.agent_id, data.session_id);
  if (!recipient) return;
  const sources: ReusedSource[] = [];
  for (const value of data.sources) {
    const row = objectValue(value);
    if (!row || !hasText(row.agent_id) || !hasText(row.session_id) || !hasText(row.turn_id) ||
      !Array.isArray(row.files) || !row.files.every(hasText) || row.agent_id === recipient.id ||
      sources.some(item => item.id === row.agent_id)) return;
    // An ID can survive an author-session replacement. Keep the historical
    // file list, but never route a reader into the replacement conversation.
    sources.push({ id: row.agent_id, turn: row.turn_id, files: row.files, author: resolve(row.agent_id, row.session_id) });
  }
  return { recipient, turn: data.turn, sources };
}

// Project the same durable events for chat, the timeline and the lane graph.
// A new admin request can independently replan for the same reason.
export function teamEventRows(team: Team): Row[] {
  const rows: Row[] = [];
  const seen = new Set<string>();
  let replanned = false;
  for (const [index, event] of team.events.entries()) {
    if (event.kind === "admin_started") replanned = false;
    if (event.kind === "admin_replanned") {
      if (replanned) continue;
      replanned = true;
      const message = hasText(event.message) && !/^\s*[[{]/.test(event.message) ? event.message : "前序交付发生变化，已重新规划。";
      rows.push({ index, event: { ...event, agent_id: null, message } });
    } else if (event.kind === "delivery_reused") {
      const reuse = reuseRecord(team, event);
      if (reuse) {
        const key = JSON.stringify([reuse.recipient.id, reuse.turn]);
        if (seen.has(key)) continue;
        seen.add(key);
      }
      rows.push({ index, reuse, event: { ...event, agent_id: reuse?.recipient.id, message: reuse ? "沿用交付" : missingDelivery } });
    } else rows.push({ index, event });
  }
  return rows;
}
