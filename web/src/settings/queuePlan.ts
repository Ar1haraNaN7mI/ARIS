import { createContext } from "react";

export const phases = {
  running: "更新中", stopping: "等待已启动的团队结束", stopped: "已停止派发",
  completed: "全部完成", partial: "部分未完成", interrupted: "已中断",
};
export const states = {
  pending: "待派发", running: "更新中", completed: "已完成", waiting_input: "待补充信息",
  failed: "更新失败", cancelled: "已取消", skipped: "已跳过", interrupted: "已中断",
};

export type MemoryStamp = { id: string; updated_at: string };
export type AcceptedReview = {
  pointer: MemoryStamp & { version: number; reviewed_at: string; check_id: string };
  expected_sequence: number;
};
export type AcceptedTeam = { team_id: string; requests: AcceptedReview[] };
export type SourceOrder = { team_id: string; after_teams?: string[] };

export const changedAcceptance = "采纳记录与所选团队不一致，请重新准备更新。";
const validId = (value: unknown): value is string =>
  typeof value === "string" && !!value && !/\s/.test(value);
const validStamp = (value: string) => validId(value) && /^\d{4}-\d{2}-\d{2}T/.test(value) && Number.isFinite(Date.parse(value));

// Verify the entire roster before narrowing it to the checked teams. The
// same note can have multiple recommendations, but a check belongs to one
// team and every occurrence of a note must reference the same review.
export function acceptedForTeams(rows: { team_id: string; memories?: MemoryStamp[] }[], accepted: AcceptedTeam[]) {
  if (!Array.isArray(accepted) || !accepted.length || accepted.length !== rows.length) return;
  const groups = new Map(accepted.map(group => [group?.team_id, group?.requests]));
  const heads = new Map<string, string>();
  const seen = new Set<string>();
  const ordered: AcceptedTeam[] = [];
  for (const { team_id, memories } of rows) {
    const source = groups.get(team_id);
    if (!validId(team_id) || !Array.isArray(source) || !source.length) return;
    groups.delete(team_id);
    const requests: AcceptedReview[] = [];
    for (const request of source) {
      if (!request?.pointer) return;
      const { expected_sequence, pointer: { id, version, updated_at, reviewed_at, check_id } } = request;
      if (!validId(id) || !validId(check_id) || !/^D[1-9]\d*$/.test(check_id) ||
        !Number.isSafeInteger(version) || version < 2 || !Number.isSafeInteger(expected_sequence) || expected_sequence < 1 ||
        !validStamp(updated_at) || !validStamp(reviewed_at) ||
        (memories && !memories.some(note => note.id === id && note.updated_at === updated_at))) return;
      const head = JSON.stringify([version, updated_at, reviewed_at]);
      const key = JSON.stringify([id, check_id]);
      if (seen.has(key) || (heads.has(id) && heads.get(id) !== head)) return;
      heads.set(id, head);
      seen.add(key);
      // A review object may also contain private comments, search terms and
      // model text. Only these exact fields may cross the RPC boundary.
      requests.push({ pointer: { id, version, updated_at, reviewed_at, check_id }, expected_sequence });
    }
    ordered.push({ team_id, requests });
  }
  return ordered;
}

// Only resolve dependency IDs within this quote/queue. The caller supplies
// the fully labelled roster so duplicate team names retain their suffixes.
export function sourceTeams<T extends { team_id: string; name: string }>(team: SourceOrder, roster: Map<string, T>) {
  return [...new Set(team.after_teams)].flatMap(id => {
    const match = id !== team.team_id && roster.get(id);
    return match ? [match] : [];
  });
}

export function teamNames(teams: { team_id: string; name: string }[]) {
  return teams.map(team => team.name || team.team_id).join("、");
}

export type QueueReturn = "active" | "settled";
type Revision = { team_id: string; revision: string; memories?: MemoryStamp[] };
export type Start = {
  memory_id: string; latest_updated_at: string; revisions: Revision[];
  concurrency: number; budget_usd: number | null; resume_id?: string; inbox?: boolean;
  accepted?: AcceptedTeam[];
};
export type ResumeItem = SourceOrder & {
  name: string; revision: string | null;
  memories?: MemoryStamp[];
  mode: "retry" | "pending" | "completed" | "waiting_input" | "blocked";
  remaining: string[]; retained: string[]; message: string; high_usd: number | null;
  models?: { name: string; model: string | null; previous_model: string | null }[];
};
export type ResumePlan = Omit<Start, "revisions" | "resume_id" | "accepted"> & {
  id: string; workspace: string; items: ResumeItem[];
};
type Commands = {
  locked: boolean; active: boolean; epoch: number; tags?: Map<string, string>; start: (plan: Start) => Promise<boolean>;
};
export const QueueContext = createContext<Commands | null>(null);

export function validMemories(rows?: MemoryStamp[]): rows is MemoryStamp[] {
  return Array.isArray(rows) && rows.length > 0 && rows.every(row =>
    typeof row?.id === "string" && row.id.trim() && typeof row.updated_at === "string" && row.updated_at.trim())
    && new Set(rows.map(row => row.id)).size === rows.length;
}

export function sameMemories(old?: MemoryStamp[], next?: MemoryStamp[]) {
  if (!validMemories(old) || !validMemories(next) || old.length !== next.length) return false;
  const times = new Map(old.map(row => [row.id, row.updated_at]));
  return next.every(row => times.get(row.id) === row.updated_at);
}

// The same note may affect several teams, but a batch cannot be based on
// two different heads of that note.
export function validInboxTargets(rows: { memories?: MemoryStamp[] }[]) {
  const stamps = new Map<string, string>();
  return rows.length > 0 && rows.every(row => validMemories(row.memories) && row.memories.every(note => {
    if (stamps.has(note.id)) return stamps.get(note.id) === note.updated_at;
    stamps.set(note.id, note.updated_at);
    return true;
  }));
}

export function canResume(item: ResumeItem) {
  return (item.mode === "retry" || item.mode === "pending") && !!item.revision && item.remaining.length > 0;
}

export function remainingRoles({ remaining, models }: ResumeItem) {
  const assignments = [...(models ?? [])];
  return remaining.map(name => {
    const index = assignments.findIndex(role => role.name === name);
    if (index === -1) return name;
    const [{ model, previous_model: previous }] = assignments.splice(index, 1);
    const change = model && previous && previous !== model ? previous + " → " : "";
    return name + "（" + change + (model || "本次模型待确认") + "）";
  }).join("、");
}

export { format, upperPrice } from "../publicPrice";
