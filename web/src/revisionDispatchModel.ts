import { marker } from "./resultThreadModel";
import { nonempty, record } from "./resultDocument";
import type { Team, TeamAgent } from "./teamTypes";

type Message = NonNullable<Team["messages"]>[number];
export type RevisionDispatchData = {
  author: TeamAgent;
  result_id: string;
  published_turn: string;
  current_id: string;
  current_turn: string;
  instruction: string;
  items: { tunnel_id: string; note: string }[];
};
const id = (value: unknown): value is string => nonempty(value) && /^[\w.:-]+$/.test(value);
const timestamp = (value: unknown) => nonempty(value) && Number.isFinite(Date.parse(value));

// Render only what was actually dispatched. Accepted answers and source files
// are read separately, on demand, by the original edition's dialog.
function readPlan(team: Team, message: Message): RevisionDispatchData | undefined {
  if (typeof message.text !== "string" || !nonempty(message.agent_id)) return;
  const [header, json] = message.text.split(/\r?\n/, 2);
  if (header !== marker || !json) return;
  let plan: unknown;
  try { plan = JSON.parse(json); } catch { return; }
  const edition = (value: unknown): value is string => id(value) && value.startsWith(team.id + ".") && id(value.slice(team.id.length + 1));
  if (!record(plan) || !nonempty(plan.session_id) || plan.session_id === team.admin?.session_id ||
      !edition(plan.result_id) || !edition(plan.current_id) || !id(plan.published_turn) || !id(plan.current_turn) ||
      (plan.current_id === plan.result_id && plan.current_turn !== plan.published_turn) ||
      typeof plan.instruction !== "string" || !Array.isArray(plan.items) || !plan.items.length) return;
  const owners = team.agents.filter(role => role.id === message.agent_id || role.session_id === plan.session_id);
  const [author] = owners;
  if (owners.length !== 1 || author.id !== message.agent_id || author.session_id !== plan.session_id || !nonempty(author.subagent_id)) return;
  const tunnels = new Set<string>();
  const messages = new Set<string>();
  const items: RevisionDispatchData["items"] = [];
  for (const row of plan.items) {
    if (!record(row) || !id(row.tunnel_id) || tunnels.has(row.tunnel_id) || !id(row.reader_turn) || typeof row.note !== "string") return;
    for (const ref of [row.question_id, row.reply_id, row.message_id]) {
      if (!id(ref) || messages.has(ref)) return;
      messages.add(ref);
    }
    tunnels.add(row.tunnel_id);
    items.push({ tunnel_id: row.tunnel_id, note: row.note });
  }
  return { author, items, instruction: plan.instruction, result_id: plan.result_id,
    published_turn: plan.published_turn, current_id: plan.current_id, current_turn: plan.current_turn };
}

export function revisionDispatches(team: Team) {
  const plans = new Map<string, RevisionDispatchData>();
  const mirrors = new Set<number>();
  const events = new Map<string, number>();
  for (const [index, event] of team.events.entries()) {
    if (event.kind === "edition_revision" && id(event.message)) {
      events.set(event.message, events.has(event.message) ? -1 : index);
    }
  }
  if (!events.size) return { plans, mirrors };
  const messages = new Map<string, Message | undefined>();
  for (const message of team.messages ?? []) {
    if (events.has(message.id)) messages.set(message.id, messages.has(message.id) ? undefined : message);
  }
  for (const [request, index] of events) {
    const event = team.events[index];
    const message = messages.get(request);
    if (!event || !message || message.source !== "user" || message.queued !== false || message.cascade !== false ||
        message.agent_id !== event.agent_id || !timestamp(message.at) || !timestamp(event.at)) continue;
    const plan = readPlan(team, message);
    if (!plan) continue;
    plans.set(request, plan);
    // Only collapse the adjacent pair written by EditionRevision::stage.
    // The same text can also be sent manually elsewhere in the conversation.
    const before = team.events[index - 1];
    if (before?.kind === "user_message" && before.agent_id === event.agent_id && before.message === message.text) {
      mirrors.add(index - 1);
      const after = team.events[index + 1];
      if (after?.kind === "messages_applied" && !after.agent_id) mirrors.add(index + 1);
    }
  }
  return { plans, mirrors };
}

export const revisionLabel = (plan: RevisionDispatchData) => `修订清单 · ${plan.items.length} 条`;
export const revisionNote = (note: string) => note.trim() ? note : "按已采纳意见核对";
export function revisionDetail(plan: RevisionDispatchData) {
  return [`原稿 · ${plan.result_id}（发布轮次 ${plan.published_turn}）`,
    ...(plan.result_id === plan.current_id ? [] : [`派工时的稿件 · ${plan.current_id}（发布轮次 ${plan.current_turn}）`]),
    ...(plan.instruction.trim() ? ["整稿要求", plan.instruction] : []),
    ...plan.items.map((item, index) => `${index + 1}. ${revisionNote(item.note)}`)].join("\n");
}
