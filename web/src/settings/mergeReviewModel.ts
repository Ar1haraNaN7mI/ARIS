import { rpc } from "../api";
import { hasText } from "../peerSources";
import { exactWorker, proposalActivities, type ProposalRead, type ProposalReviewTarget } from "../proposalReviews";
import type { Team } from "../teamTypes";
import { authorDispatches, authorInput, type TeamMessage } from "./authorRequest";
import type { ProposalVersion } from "./memoryOrigins";

export type DraftInput = { id: string; name: string; versions?: ProposalVersion[] };
export type ReviewRow = { draft: DraftInput; problem?: string; reads: (ProposalRead & { name: string; sent?: TeamMessage[] })[] };
export type ReviewBatch = { rows: ReviewRow[]; incomplete: boolean };
type Candidate = { row: ReviewRow; target: ProposalReviewTarget };
type Directory = { workspace?: string; conversations: { kind: string; id: string; archived?: boolean }[] };

const archived = "来源会话已归档，请先在项目侧栏恢复会话。";

function key(target: ProposalReviewTarget) {
  return JSON.stringify([target.id, target.proposal_id, target.version, target.updated_at,
    target.author_id, target.author_session_id]);
}

// One pass over this team's events, even when several authors submitted drafts.
// proposalActivities pairs the original read with a verified tunnel notice.
// The review event itself is not an additional read or an independent vote.
function collect(team: Team, candidates: Candidate[], workspace: string) {
  const index = new Map<string, ReviewRow>();
  for (const { row, target } of candidates) {
    if (!exactWorker(team, target.author_id, target.author_session_id))
      row.problem = "原作者会话已变化，无法核对本稿的审阅记录。";
    else index.set(key(target), row);
  }
  if (!index.size) return;
  for (const event of proposalActivities(team).values()) {
    if (event.action !== "proposal_read") continue;
    const row = index.get(key(event.target));
    if (!row) continue;
    const read = event.row;
    const reader = exactWorker(team, read.actorId, read.sessionId);
    if (!reader) continue;
    const duplicate = reader.name && team.agents.some(a => a.id !== reader.id && a.name === reader.name);
    const input = authorInput(workspace, "", event.target.id, row.draft, read);
    const sent = input && authorDispatches(input, team);
    row.reads.push({ ...read, ...(sent?.length && { sent }),
      name: duplicate ? reader.name + "（" + reader.id + "）" : reader.name || reader.id });
  }
}

export async function readMergeReviews(token: string, workspace: string, id: string,
  drafts: DraftInput[], signal: AbortSignal): Promise<ReviewBatch> {
  signal.throwIfAborted();
  const rows: ReviewRow[] = drafts.map(draft => ({ draft, reads: [] }));
  const result = () => ({ rows, incomplete: rows.some(row => !!row.problem) });
  const teams = new Map<string, Candidate[]>();
  const ids = new Set<string>(), duplicates = new Set<string>();
  for (const draft of drafts) {
    if (ids.has(draft.id)) duplicates.add(draft.id);
    ids.add(draft.id);
  }
  for (const row of rows) {
    const { draft } = row;
    const latest = draft.versions?.[0];
    const author = latest?.actor;
    if (!hasText(token) || !hasText(workspace) || !hasText(id) || !hasText(draft.id) || duplicates.has(draft.id)) {
      row.problem = "无法确定本项目中的方案编号。";
    } else if (!latest || !Number.isSafeInteger(latest.version) || latest.version < 1 ||
      !hasText(latest.updated_at) || !Number.isFinite(Date.parse(latest.updated_at)) ||
      draft.versions?.some((item, i) => i > 0 && item?.version >= latest.version)) {
      row.problem = "缺少可核对的最新稿次记录。";
    } else if (author?.kind === "user") {
      row.problem = "本稿由用户提交，未关联团队审阅。";
    } else if (author?.kind !== "agent" || author.via !== "team" || !hasText(author.team_id) ||
      !hasText(author.agent_id) || !hasText(author.session_id)) {
      row.problem = "本稿缺少可核对的团队作者会话。";
    } else {
      const target = { id, proposal_id: draft.id, version: latest.version, updated_at: latest.updated_at,
        author_id: author.agent_id, author_session_id: author.session_id };
      const group = teams.get(author.team_id) ?? [];
      group.push({ row, target });
      teams.set(author.team_id, group);
    }
  }
  if (!teams.size) return result();

  // The directory belongs to this project. Do not follow an archived team,
  // a chat with the same ID, or a team from an earlier workspace.
  let directory: Directory;
  try {
    directory = await rpc<Directory>(token, "projects/history", { path: workspace, all: true }, signal);
    signal.throwIfAborted();
    if (!Array.isArray(directory?.conversations) ||
      (directory.workspace !== undefined && directory.workspace !== workspace)) throw new Error();
  } catch {
    signal.throwIfAborted();
    for (const group of teams.values()) for (const { row } of group)
      row.problem = "无法核对当前项目的会话列表，请重试。";
    return result();
  }
  const owners = new Map<string, Directory["conversations"][number] | null>();
  for (const item of directory.conversations) {
    if (item?.kind === "team" && teams.has(item.id)) owners.set(item.id, owners.has(item.id) ? null : item);
  }
  const queue = [...teams];
  let cursor = 0;
  async function inspect() {
    while (cursor < queue.length) {
      signal.throwIfAborted();
      const [teamId, group] = queue[cursor++];
      const entry = owners.get(teamId);
      let problem = "";
      if (!entry) problem = "当前项目中找不到唯一的来源团队。";
      else if (entry.archived) problem = archived;
      else try {
        const response = await rpc<{ team: Team; workspace?: string }>(token, "teams/inspect", { id: teamId, workspace }, signal);
        signal.throwIfAborted();
        const team = response?.team;
        if ((response?.workspace !== undefined && response.workspace !== workspace) || team?.id !== teamId ||
          !Array.isArray(team.agents) || !Array.isArray(team.events)) problem = "无法核对这份方案的原团队。";
        else if (team.archived) problem = archived;
        else collect(team, group, workspace);
      } catch {
        signal.throwIfAborted();
        problem = "暂时无法核对来源团队的审阅记录。";
      }
      if (problem) for (const { row } of group) { row.problem = problem; row.reads = []; }
    }
  }
  await Promise.all([inspect(), inspect()]);
  signal.throwIfAborted();
  return result();
}
