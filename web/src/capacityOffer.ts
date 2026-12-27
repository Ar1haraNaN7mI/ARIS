import type { Team } from "./teamTypes";
import { hasText, parseObject } from "./peerSources";
import { workerAgents } from "./teamConversationModel";
import { tunnelRequestState } from "./tunnelMessages";

export const missingOffer = "分担建议记录不完整，无法核对当时的队友。";
export type CapacityOffer = {
  turn: string; actor: string; sender: string; label: string; detail: string;
  invitation?: { tunnel: string; message: string };
};

export const missingReservation = "预留记录不完整，无法核对当时的请求额度。";
export type CapacityReservation = { actor?: string; sender?: string; label: string; detail: string };
export function capacityReservation(team: Team, event: Team["events"][number]): CapacityReservation | undefined {
  const row = parseObject(event.message);
  if (!row || (row.budget !== "team" && row.budget !== "project") ||
    typeof row.requests !== "number" || !Number.isSafeInteger(row.requests) || row.requests < 1) return;
  const workers = workerAgents(team);
  const matches = workers.filter(agent => hasText(event.agent_id) && agent.id === event.agent_id);
  const actor = matches.length === 1 ? matches[0] : undefined;
  const sender = actor && workers.some(other => other.id !== actor.id && other.name === actor.name)
    ? `${actor.name}（${actor.id}）` : actor?.name || actor?.id;
  const budget = row.budget === "team" ? "团队预算" : "项目预算";
  const count = `${row.requests.toLocaleString("zh-CN")} 次请求`;
  return {
    actor: actor?.id, sender, label: `${budget} · 主任务需预留 ${count}`,
    detail: `临时协助已结束。仍有正式任务的角色各预留 1 次请求，共需 ${count}。${budget}剩余请求数已降至预留量或更低。`,
  };
}

// Availability is a historical snapshot, not the current roster status.
// Only a persisted invite from this exact turn can establish a transfer.
export function capacityOffer(team: Team, event: Team["events"][number]): CapacityOffer | undefined {
  const row = parseObject(event.message);
  const actor = event.agent_id;
  if (!row || !hasText(actor) || !hasText(row.turn_id) ||
      !Number.isSafeInteger(row.progress) || Number(row.progress) < 1 ||
      (row.session_id != null && !hasText(row.session_id)) || (row.task_id != null && !hasText(row.task_id))) return;
  const workers = workerAgents(team);
  const names = new Map(workers.map(a => [a.id, workers.some(other => other.id !== a.id && other.name === a.name)
    ? `${a.name}（${a.id}）` : a.name || a.id]));
  const sender = names.get(actor);
  const owner = workers.find(a => a.id === actor);
  if (!sender || names.size !== workers.length || (row.session_id && row.session_id !== owner?.session_id)) return;
  const validList = (ids: unknown): ids is string[] => Array.isArray(ids) && ids.length > 0 &&
    new Set(ids).size === ids.length && ids.every(id => id !== actor && names.has(id));
  const { available, blocked } = row;
  if (!validList(available) || !validList(blocked)) return;
  const description = [
    `${sender} 已完成 ${row.progress} 项不同操作`,
    `当时可分担 · ${available.map(id => names.get(id)).join("、")}`,
    `等待交付 · ${blocked.map(id => names.get(id)).join("、")}`,
  ];
  if (row.early === true && row.progress === 1)
    description.push("本项目至少 3 个团队复盘过同类任务和模型组合，本轮在首次有效操作后提前提醒。");
  const matches = team.tunnels?.flatMap(tunnel => tunnel.messages
    .filter(m => m.kind === "cowork_invite" && m.idle_only === true && m.from === actor &&
      m.turn_id === row.turn_id && available.includes(m.to) && hasText(m.id) && hasText(tunnel.id) &&
      tunnel.participants.includes(actor) && tunnel.participants.includes(m.to) &&
      (!m.session_id || m.session_id === owner?.session_id) && (!row.task_id || !m.task_id || m.task_id === row.task_id) &&
      Date.parse(m.at) >= Date.parse(event.at))
    .map(message => ({ tunnel, message }))) ?? [];
  const offer = { turn: row.turn_id, actor, sender };
  if (matches.length === 1) {
    const [{ tunnel, message }] = matches;
    const recipient = names.get(message.to);
    const status = tunnelRequestState(tunnel, message);
    return { ...offer, label: `已邀请 ${recipient} · ${status}`, detail: description.join("\n"),
      invitation: { tunnel: tunnel.id, message: message.id } };
  }
  return { ...offer, label: matches.length ? "无法确认关联邀请" : "仅建议，暂无邀请记录", detail: description.join("\n") };
}
