import { branchActions, type Schedule } from "./BranchScheduleModel";
import { hasText, parseObject } from "./peerSources";
import { exactWorker, proposalActivities, verdictLabels } from "./proposalReviews";
import { validBranchTime } from "./settings/branchProgressModel";
import { readBranchPlan } from "./settings/branchTask";
import type { Team } from "./teamTypes";

type Work = Schedule["steps"][number];
type Receipt = {
  id: string; at: string; completed?: string; agent: string; name: string;
  items: Array<{ title: string; work: Work }>;
};
export type BranchDispatch = Receipt;

export function branchEvent(record: Receipt, done: boolean) {
  const lines = record.items.map(({ title, work }) =>
    branchActions[work.kind][0] + " · " + title + (work.version ? " · 第 " + work.version + " 稿" : ""));
  const first = lines[0] + (lines.length > 1 ? " 等 " + lines.length + " 项" : "");
  return {
    anchor: record.id, done, action: lines.length === 1 ? branchActions[record.items[0].work.kind][1] : "dispatch" as const,
    label: done ? "续办完成 · " + first : first,
    detail: ["Admin → " + record.name, ...lines, done ? "角色已完成，投稿以实际回执为准。" : "已派工"].join("\n"),
  };
}

// A checklist is historical. Its records remain readable after a new draft,
// a later failure by the same worker or a merge. Never infer that a completed
// discussion changed the memory. Only submission receipts establish that.
export function branchDispatches(team: Team) {
  const records = new Map<string, Receipt>();
  if (!team.messages?.some(m => m.source === "admin" && m.text.startsWith("【项目记忆分支 · 已确认分工】\n"))) return records;
  const plan = readBranchPlan(team.goal);
  if (!plan) return records;
  const notes = new Map(plan.notes.map(note => [note.id, note]));
  const assigned = new Map<string, { agent: string; completed?: string }>();
  const duplicates = new Set<string>();
  for (const event of team.events) {
    const { agent_id: agent, kind, message: key } = event;
    if (!agent || !validBranchTime(event.at)) continue;
    if (kind === "branch_schedule") {
      if (assigned.has(key)) duplicates.add(key);
      assigned.set(key, { agent });
    } else if (kind === "branch_schedule_completed") {
      const row = assigned.get(key);
      if (row?.agent === agent) {
        if (row.completed) duplicates.add(key);
        row.completed = event.at;
      }
    }
  }
  const opinions = new Map<string, string>();
  for (const { row, target, action } of proposalActivities(team).values()) {
    if (action !== "proposal_review" || !row.review) continue;
    const { tunnelId, messageId, verdict } = row.review;
    opinions.set(JSON.stringify([tunnelId, messageId]), JSON.stringify([
      target.id, target.proposal_id, target.version, target.updated_at, target.author_id, row.actorId, verdict,
    ]));
  }

  function worker(id: string) {
    return exactWorker(team, id, team.agents.find(a => a.id === id)?.session_id ?? "");
  }
  function consistent(work: Work, agent: string) {
    if (!hasText(work?.id) || !Object.hasOwn(branchActions, work.kind) ||
        !Array.isArray(work.opinions) || !notes.has(work.id) ||
        work.official_updated_at !== notes.get(work.id)?.updated_at) return false;
    if (work.kind === "draft") return !work.opinions.length && work.version === undefined &&
      work.proposal_id === undefined && work.author_id === undefined && work.updated_at === undefined;
    if (!hasText(work.proposal_id) || !hasText(work.updated_at) || !validBranchTime(work.updated_at) ||
        !hasText(work.author_id) || !worker(work.author_id) || !Number.isSafeInteger(work.version) || work.version! < 1) return false;
    if (work.kind === "review") return plan!.peer && work.author_id !== agent && !work.opinions.length;
    const seen = new Set<string>();
    if (work.author_id !== agent || !work.opinions.length) return false;
    for (const item of work.opinions) {
      if (!item || item.forwarded !== false || seen.has(item.reviewer_id) || !Object.hasOwn(verdictLabels, item.verdict) ||
          opinions.get(JSON.stringify([item.tunnel_id, item.message_id])) !== JSON.stringify([
            work.id, work.proposal_id, work.version, work.updated_at, work.author_id, item.reviewer_id, item.verdict,
          ])) return false;
      seen.add(item.reviewer_id);
    }
    const votes = new Set(work.opinions.map(o => o.verdict));
    return (votes.has("question") || votes.has("revise")) &&
      work.kind === (votes.has("approve") ? "dispute" : votes.has("revise") ? "revise" : "clarify");
  }

  const ids = new Set<string>();
  for (const message of team.messages) {
    const { id, agent_id: agent, at } = message;
    if (ids.has(id)) { records.delete(id); continue; }
    ids.add(id);
    const row = assigned.get(id);
    if (!agent || !hasText(id) || row?.agent !== agent || message.source !== "admin" || message.queued !== false ||
        message.cascade !== false || duplicates.has(id) || !validBranchTime(at)) continue;
    const member = worker(agent);
    const [marker, json] = message.text.split("\n", 2);
    if (!member || marker !== "【项目记忆分支 · 已确认分工】" || !json) continue;
    const packet = parseObject(json);
    if (packet?.team_id !== team.id || packet.agent_id !== agent || packet.branch !== plan.branch ||
        !Array.isArray(packet.work) || !packet.work.length || !packet.work.every(step => consistent(step, agent))) continue;
    records.set(id, { id, at, completed: row.completed, agent, name: member.name || agent,
      items: packet.work.map((work: Work) => ({ title: notes.get(work.id)!.title, work })) });
  }
  return records;
}
