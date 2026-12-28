import { nonempty, record } from "./resultDocument";
import type { Team, TeamAgent } from "./teamTypes";
import type { ReviewFix } from "./reviewFixModel";

type Message = NonNullable<Team["messages"]>[number];
type Issue = Pick<ReviewFix, "id" | "kind" | "title" | "detail">;
export type FixDispatch = {
  review_id: string; batch_id: string; author: TeamAgent; profile_id: string; model: string;
  items: Issue[]; raw: string;
};

const heading = "【按复盘清单修订】";
const digest = (value: unknown): value is string => nonempty(value) && /^[0-9a-f]{64}$/.test(value);
const uuid = (value: unknown): value is string => nonempty(value) &&
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(value);

function packet(team: Team, message: Message): FixDispatch | undefined {
  if (!nonempty(message.text) || !nonempty(message.agent_id)) return;
  const [marker, json] = message.text.split(/\r?\n/, 2);
  if (marker !== heading || !json) return;
  let data: unknown;
  try { data = JSON.parse(json); } catch { return; }
  if (!record(data) || !digest(data.review_id) || !uuid(data.batch_id) ||
      data.agent_id !== message.agent_id || !nonempty(data.session_id) || data.session_id === team.admin?.session_id ||
      !nonempty(data.profile_id) || !nonempty(data.model) || !Array.isArray(data.items) || !data.items.length) return;
  const owners = team.agents.filter(a => a.id === message.agent_id || a.session_id === data.session_id);
  const [author] = owners;
  if (owners.length !== 1 || author.id !== message.agent_id || author.session_id !== data.session_id ||
      !nonempty(author.subagent_id) || team.agents.some(a => a !== author && a.subagent_id === author.subagent_id)) return;
  const items: Issue[] = [];
  const ids = new Set<string>();
  for (const item of data.items) {
    if (!record(item) || !digest(item.id) || ids.has(item.id) || !nonempty(item.title) || !nonempty(item.detail) ||
        (item.kind !== "revision" && item.kind !== "discussion" && item.kind !== "figure")) return;
    ids.add(item.id);
    items.push({ id: item.id, kind: item.kind, title: item.title, detail: item.detail });
  }
  // The live model can change after delivery. Display the dispatch snapshot.
  return { author, items, raw: message.text, review_id: data.review_id, batch_id: data.batch_id,
    profile_id: data.profile_id, model: data.model };
}

// Each worker receives one request per batch. A pasted packet alone carries
// no routing authority, and a colliding edition event makes the ID ambiguous.
export function reviewFixDispatches(team: Team) {
  const plans = new Map<string, FixDispatch>();
  const mirrors = new Set<number>();
  const indices = new Map<string, number>();
  for (const [i, event] of team.events.entries()) {
    if ((event.kind === "review_followup" || event.kind === "edition_revision") && uuid(event.message))
      indices.set(event.message, indices.has(event.message) ? -1 : i);
  }
  if (!indices.size) return { plans, mirrors };
  const messages = new Map<string, Message | undefined>();
  for (const message of team.messages ?? []) {
    if (indices.has(message.id)) messages.set(message.id, messages.has(message.id) ? undefined : message);
  }
  const batches = new Map<string, { review: string; authors: Set<string>; items: Set<string> }>();
  const ambiguous = new Set<string>();
  for (const [request, i] of indices) {
    const event = team.events[i], message = messages.get(request);
    if (event?.kind !== "review_followup" || !message || message.source !== "user" || message.queued !== false ||
        message.cascade !== false || message.agent_id !== event.agent_id ||
        !nonempty(message.at) || !nonempty(event.at) || !(Date.parse(message.at) <= Date.parse(event.at))) continue;
    const plan = packet(team, message);
    if (!plan) continue;
    const batch = batches.get(plan.batch_id) ?? { review: plan.review_id, authors: new Set<string>(), items: new Set<string>() };
    if (batch.review !== plan.review_id || batch.authors.has(plan.author.id) || plan.items.some(item => batch.items.has(item.id)))
      ambiguous.add(plan.batch_id);
    batch.authors.add(plan.author.id);
    for (const item of plan.items) batch.items.add(item.id);
    batches.set(plan.batch_id, batch);
    plans.set(request, plan);
  }
  for (const [request, plan] of plans) {
    if (ambiguous.has(plan.batch_id)) { plans.delete(request); continue; }
    const i = indices.get(request)!;
    const before = team.events[i - 1], after = team.events[i + 1];
    if (before?.kind === "user_message" && before.agent_id === plan.author.id && before.message === plan.raw) {
      mirrors.add(i - 1);
      if (after?.kind === "messages_applied" && !after.agent_id) mirrors.add(i + 1);
    }
  }
  return { plans, mirrors };
}

export function latestFixReview(team: Team): string | undefined {
  const { plans } = reviewFixDispatches(team);
  return Array.from(plans.values()).at(-1)?.review_id;
}

export const fixLabel = (plan: FixDispatch) => `复盘修订 · ${plan.items.length} 项`;
export function fixDetail(plan: FixDispatch) {
  return [`原作者 · ${plan.author.name || plan.author.id}`, `派发模型 · ${plan.model}`,
    ...plan.items.map((item, i) => `${i + 1}. ${item.title}\n${item.detail}`)].join("\n");
}
