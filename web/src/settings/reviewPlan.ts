import { rpc } from "../api";
import { acceptedForTeams, type AcceptedReview, type AcceptedTeam } from "./queuePlan";
import type { ReviewCheck } from "./reviewCheck";
import { sameReviewCheck } from "./reviewDecision";

export type SelectedCheck = { request: AcceptedReview; title: string; check: ReviewCheck };
export type PlanStep = SelectedCheck & { team_id?: string | null; unavailable?: string | null };
export type PlanTeam = {
  team_id: string; name: string; revision: string;
  roles: { name: string; agent_id: string; session_id: string; files: string[] }[];
};
export type ReviewPlan = {
  workspace: string; generated_at: string; incomplete: boolean; items: PlanStep[]; teams: PlanTeam[];
};

const stale = "复核计划与所选建议不一致，请刷新复核状态后重新准备。";
const text = (value: unknown): value is string => typeof value === "string" && !!value.trim();
const key = (value: unknown) => text(value) && !/\s/.test(value);
const stamp = (value: unknown) => text(value) && /^\d{4}-\d{2}-\d{2}T/.test(value) && Number.isFinite(Date.parse(value));
const paths = (value: unknown) => Array.isArray(value) && value.every(text);

function selection(rows: SelectedCheck[]): SelectedCheck[] {
  if (!Array.isArray(rows) || !rows.length) throw new Error(stale);
  const heads = new Map<string, string>();
  const seen = new Set<string>();
  return rows.map(row => {
    if (!row?.request?.pointer || !text(row.title) || !row.check) throw new Error(stale);
    const { expected_sequence, pointer: { id, version, updated_at, reviewed_at, check_id } } = row.request;
    const { kind, conversation, role, agent_id, relation, versions, files, reason, action } = row.check;
    if (!key(id) || !stamp(updated_at) || !stamp(reviewed_at) || !key(check_id) || row.check.id !== check_id ||
        !Number.isSafeInteger(version) || version < 2 || !Number.isSafeInteger(expected_sequence) || expected_sequence < 1 ||
        !text(conversation) || !text(role) || !text(reason) || !text(action) || !paths(files) ||
        !Array.isArray(versions) || !versions.length ||
        !versions.every(v => Number.isSafeInteger(v) && v > 0 && v < version)) throw new Error(stale);
    if (kind === "answer") {
      if (!/^A[1-9]\d*$/.test(check_id) || files.length || versions.length !== 1 ||
          (agent_id !== undefined && !text(agent_id)) || !["cited", "searched", "result"].includes(relation))
        throw new Error(stale);
    } else if (kind !== "delivery" || !/^D[1-9]\d*$/.test(check_id) || !text(agent_id) ||
        !["direct", "downstream"].includes(relation)) throw new Error(stale);
    const head = JSON.stringify([row.title, version, updated_at, reviewed_at]);
    const item = JSON.stringify([id, check_id]);
    if (seen.has(item) || (heads.has(id) && heads.get(id) !== head)) throw new Error(stale);
    seen.add(item);
    heads.set(id, head);
    // Freeze the exact reviewed fields before the async scan. Only request
    // goes to the host. Never carry comments or a search query into the plan.
    return {
      request: { pointer: { id, version, updated_at, reviewed_at, check_id }, expected_sequence },
      title: row.title,
      check: { id: check_id, kind, conversation, role, ...(agent_id && { agent_id }), relation,
        versions: [...versions], files: [...files], reason, action },
    };
  });
}

function sameRequest(actual: AcceptedReview, expected: AcceptedReview) {
  const p = actual?.pointer, q = expected.pointer;
  return p && actual.expected_sequence === expected.expected_sequence && p.id === q.id && p.version === q.version &&
    p.updated_at === q.updated_at && p.reviewed_at === q.reviewed_at && p.check_id === q.check_id;
}

function verifiedTeams(items: PlanStep[], teams: PlanTeam[]): PlanTeam[] {
  // Rust emits teams in order of first executable recommendation. Full
  // refresh plans can include other affected roles from the same team.
  const expected = new Map<string, ReviewCheck[]>();
  for (const { team_id, check } of items) {
    if (!team_id) continue;
    if (!expected.has(team_id)) expected.set(team_id, []);
    expected.get(team_id)!.push(check);
  }
  if (teams.length !== expected.size) throw new Error(stale);
  const order = [...expected.keys()];
  return teams.map((team, index) => {
    if (!team || team.team_id !== order[index] || !text(team.name) || !key(team.revision) ||
        !Array.isArray(team.roles) || !team.roles.length) throw new Error(stale);
    const sessions = new Set<string>();
    const agents = new Map<string, PlanTeam["roles"][number]>();
    for (const worker of team.roles) {
      if (!worker || !text(worker.agent_id) || !key(worker.session_id) || !text(worker.name) || !paths(worker.files) ||
          sessions.has(worker.session_id) || agents.has(worker.agent_id)) throw new Error(stale);
      sessions.add(worker.session_id);
      agents.set(worker.agent_id, { agent_id: worker.agent_id, session_id: worker.session_id,
        name: worker.name, files: [...worker.files] });
    }
    for (const check of expected.get(team.team_id)!) {
      const worker = agents.get(check.agent_id!);
      if (!worker || team.name !== check.conversation || worker.name !== check.role ||
          worker.files.length !== check.files.length || worker.files.some((path, i) => path !== check.files[i]))
        throw new Error(stale);
    }
    return { team_id: team.team_id, revision: team.revision, name: team.name, roles: [...agents.values()] };
  });
}

export async function loadReviewPlan(token: string, workspace: string, selected: SelectedCheck[],
  signal: AbortSignal): Promise<ReviewPlan> {
  signal.throwIfAborted();
  if (!text(token) || !text(workspace)) throw new Error(stale);
  const rows = selection(selected);
  const plan = await rpc<ReviewPlan>(token, "projectMemory/reviewPlan", { accepted: rows.map(row => row.request) }, signal);
  signal.throwIfAborted();
  if (plan?.workspace !== workspace) throw new Error("项目已切换，请重新打开更新中心。");
  if (!stamp(plan.generated_at) || typeof plan.incomplete !== "boolean" || !Array.isArray(plan.teams) ||
      !Array.isArray(plan.items) || plan.items.length !== rows.length) throw new Error(stale);
  const items = rows.map((row, index) => {
    const step = plan.items[index];
    if (!step?.check || !sameRequest(step.request, row.request) || step.title !== row.title ||
        !sameReviewCheck(step.check, row.check)) throw new Error(stale);
    const { team_id, unavailable } = step;
    if (unavailable != null && !text(unavailable)) throw new Error(stale);
    const executable = row.check.kind === "delivery" && unavailable == null;
    if (executable ? !key(team_id) : team_id != null) throw new Error(stale);
    return { ...row, team_id, unavailable };
  });
  return { workspace, generated_at: plan.generated_at, incomplete: plan.incomplete,
    items, teams: verifiedTeams(items, plan.teams) };
}

export function acceptedTeams(plan: ReviewPlan): AcceptedTeam[] {
  const groups = new Map(plan.teams.map(team => [team.team_id, { team_id: team.team_id, requests: [] as AcceptedReview[] }]));
  for (const item of plan.items) {
    if (item.check.kind !== "delivery" || item.unavailable != null || !item.team_id) continue;
    const group = groups.get(item.team_id);
    if (!group) throw new Error(stale);
    group.requests.push(item.request);
  }
  if (!groups.size) return [];
  const accepted = acceptedForTeams(plan.teams, [...groups.values()]);
  if (!accepted) throw new Error(stale);
  return accepted;
}
