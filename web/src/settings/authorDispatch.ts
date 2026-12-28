import { rpc } from "../api";
import { teamChanged } from "../teamChange";
import { recoveryBackupOrder, recoveryId, recoveryProfiles } from "../modelChoices";
import { hasText } from "../peerSources";
import { exactWorker } from "../proposalReviews";
import type { KeiConfig, Team } from "../teamTypes";
import { authorAttempts } from "./authorAttempts";
import { checkAuthorRetry } from "./authorProgress";
import {
  authorDispatches, authorMessage, checkAuthorTeam, matchesAuthorOpinion, type AuthorInput, type TeamMessage,
} from "./authorRequest";
import { canInviteReviewer } from "./memoryOrigins";
import { sameSubmitter } from "./mergeReviewUsage";
import type { Proposals } from "./ProposalDraft";

export type AuthorModelChoice = Readonly<{ profileId: string; model: string; revision: string }>;
export type AuthorPreview = {
  author: string; model: string; profileId: string; teamName: string; final: boolean;
  retryOf?: string; canChoose: boolean; vision: boolean; choice?: AuthorModelChoice;
  keySource: string; backups: string;
};

export class AuthorModelUnavailable extends Error {
  constructor(readonly original: string, readonly vision: boolean, reason: string) { super(reason); }
}

export class AuthorAlreadySent extends Error {
  constructor() { super("这条意见已发给原作者，请查看处理进度。"); }
}

export class AuthorSendUncertain extends Error {
  constructor() { super("转交回执暂时无法核对，请先查询处理进度，避免重复派工。"); }
}

class AuthorRejected extends Error {}

type Settings = { effective: { memory_inject: boolean; memory_generate: boolean; permissions: string } };
type Inspection = { workspace?: string; team: Team; proposal_followup?: boolean; proposal_followup_retry?: boolean; proposal_followup_route?: boolean };
const changed = "原作者、模型或审阅记录已变化，请刷新后重新核对。";
const archived = "来源会话已归档，请先在项目侧栏恢复会话。";

function checkDraft(input: AuthorInput, view: Proposals) {
  const { workspace, stamp, target, draft, teamId } = input;
  const matches = view?.proposals?.filter(item => item.id === target.proposal_id);
  const proposal = matches?.length === 1 ? matches[0] : undefined;
  const latest = proposal?.versions?.[0], selected = draft.versions?.[0];
  if (view?.workspace !== workspace || view.current?.id !== target.id || view.current.updated_at !== stamp)
    throw new Error("正式记忆已更新或项目已切换，请重新打开方案。");
  if (!proposal || !latest || !selected || !canInviteReviewer(proposal.versions, latest) ||
      !canInviteReviewer(draft.versions, selected) || draft.id !== proposal.id || draft.name !== proposal.name ||
      latest.version !== target.version || latest.updated_at !== target.updated_at ||
      latest.actor.team_id !== teamId || latest.actor.agent_id !== target.author_id ||
      latest.actor.session_id !== target.author_session_id || !sameSubmitter(latest.actor, selected.actor) ||
      selected.version !== latest.version || selected.updated_at !== latest.updated_at ||
      selected.title !== latest.title || selected.content !== latest.content)
    throw new Error("方案已更新、关闭或有其他人编辑，请重新打开最新稿。");
}

async function inspect(token: string, input: AuthorInput, signal: AbortSignal, retryOf?: string, choice?: AuthorModelChoice) {
  signal.throwIfAborted();
  if (retryOf !== undefined && !hasText(retryOf)) throw new Error("请先核对上次转交记录。");
  const { workspace, stamp, teamId, target, read } = input;
  const { id, proposal_id, author_id, author_session_id } = target;
  if (![token, workspace, teamId, id, proposal_id, author_id, author_session_id, stamp].every(hasText) ||
      !Number.isFinite(Date.parse(stamp)) || !["question", "revise"].includes(read.review?.verdict))
    throw new Error("请选择一条待澄清或建议修改的审阅意见。");

  await checkAuthorTeam(token, input, signal);
  signal.throwIfAborted();

  const [snapshot, view, config] = await Promise.all([
    rpc<Settings>(token, "settings/get", {}, signal),
    rpc<Proposals>(token, "projectMemory/proposals", { id, proposal_id }, signal),
    rpc<KeiConfig>(token, "kei/config", {}, signal),
  ]);
  signal.throwIfAborted();
  // Settings can take time to load. Check the roster and prior dispatches
  // last so a second client has less time to start work between read and send.
  const inspected = await rpc<Inspection>(token, "teams/inspect", { id: teamId, workspace }, signal);
  signal.throwIfAborted();
  const team = inspected?.team;
  if ((inspected?.workspace !== undefined && inspected.workspace !== workspace) || team?.id !== teamId ||
      !Array.isArray(team.agents) || !Array.isArray(team.events) || !Array.isArray(team.messages))
    throw new Error("无法核对原团队和派工记录。");
  if (team.archived) throw new Error(archived);
  const latest = authorDispatches(input, team).at(-1);
  if (latest && latest.id !== retryOf) throw new AuthorAlreadySent();
  if (retryOf && !latest) throw new Error("未找到上次转交，请重新查看处理进度。");
  if (inspected.proposal_followup !== true)
    throw new Error("请更新 ARIS 内核后再转交审阅意见，以便保留原交付。");
  if (retryOf && inspected.proposal_followup_retry !== true)
    throw new Error("请更新 ARIS 内核后再续办。");
  if (team.status !== "completed" || team.admin?.phase === "planning" || team.messages.some(m => m.queued))
    throw new Error("请等原团队完成当前任务后再转交。");
  if (team.usage_budget?.blocked) throw new Error("原团队的任务预算已用尽，请先检查预算。");
  const author = exactWorker(team, author_id, author_session_id);
  if (!author || author.status !== "completed" || !hasText(author.subagent_id) || !hasText(author.profile_id) ||
      team.agents.some(a => a !== author && a.subagent_id === author.subagent_id)) throw new Error(changed);
  if (!hasText(author.task_id) || !hasText(author.run_id))
    throw new Error("原作者缺少可核对的交付记录，暂时无法转交。");
  checkDraft(input, view);
  if (!matchesAuthorOpinion(input, team)) throw new Error("审阅意见或通道已变化，请刷新审阅记录。");
  const access = snapshot?.effective;
  if (access?.memory_inject !== true) throw new Error("请先开启项目记忆读取。");
  if (read.review.verdict === "revise" && access.memory_generate !== true)
    throw new Error("请先开启项目记忆自动保存，原作者才能续写方案。");
  // agent_tunnel advertises read-only metadata. Only a revision needs
  // project_memory_propose and permission to write project memory.
  if (access.permissions === "read-only") {
    if (read.review.verdict === "revise") throw new Error("当前是只读模式，原作者无法续写方案。");
  } else if (!["auto", "full-access"].includes(access.permissions)) throw new Error("无法核对当前项目权限。");
  const prior = retryOf ? await checkAuthorRetry(token, input, team, retryOf, signal) : [];
  signal.throwIfAborted();
  const profileId = author.profile_id;
  const canChoose = inspected.proposal_followup_route === true;
  const vision = !!(author.requires_vision || author.model_choice?.requires_vision);
  if (choice && !canChoose) throw new Error("请更新 ARIS 内核后再单独选择模型。");
  if (!hasText(config?.revision)) throw new Error("无法核对 KEI 配置版本，请刷新模型配置。");
  const selected = choice?.profileId ?? recoveryId(profileId);
  const status = config.profile_status?.[selected];
  const ready = recoveryProfiles(config, vision);
  const profile = ready.find(p => p.id === selected);
  if (!profile || !status || (choice && (choice.revision !== config.revision || choice.model !== profile.model))) {
    const reason = choice ? "所选模型或 KEI 配置已变化，请重新选择。" :
      vision ? "原作者需要可用的视觉模型，请核对档案和密钥。" : "原作者的模型不可用，请在 KEI API 中检查模型和密钥。";
    if (canChoose) throw new AuthorModelUnavailable(profileId, vision, reason);
    throw new Error(reason);
  }
  const message = authorMessage(input);
  const sharedName = author.name && team.agents.some(a => a !== author && a.name === author.name);
  const model = profile.model;
  const backups = recoveryBackupOrder(profile, ready);
  const preview: AuthorPreview = {
    author: sharedName ? author.name + "（" + author.id + "）" : author.name || author.id,
    model, profileId, canChoose, vision, backups, keySource: status.key_source === "profile" ? "独立 Key" : "网关 Key",
    ...(choice && { choice: Object.freeze({ profileId: selected, model, revision: config.revision }) }),
    teamName: team.name || team.id, final: author.delivery === "final", ...(retryOf && { retryOf }),
  };
  // The service compares the review verbatim before accepting this task. The
  // model's user instruction contains only the stable references in message.
  const params = {
    workspace, team_id: teamId, agent_id: author.id, session_id: author_session_id, profile_id: profileId,
    subagent_id: author.subagent_id, task_id: author.task_id, run_id: author.run_id, message,
    review_text: read.review.text, review_read_at: read.at, model: preview.model, revision: config.revision,
    ...(retryOf && { retry_of: retryOf }),
    ...(choice && { route_profile_id: selected }),
  };
  const fingerprint = JSON.stringify([params, preview, status.protocol, author.delivery, team.created_at,
    team.messages.length, team.messages.at(-1)?.id,
    prior.map(({ message, receipt, usageTurn, route }) => [message.id, message.at, receipt, usageTurn, route])]);
  return { preview, fingerprint, params, team, author, messages: team.messages, prior };
}

// A confirmation belongs to this particular preview. Do not retain the text of
// the review in storage, or reuse a preview after a possibly successful write.
const previews = new WeakMap<AuthorPreview, string>();
const pending = new Set<string>();

export async function prepareAuthorRequest(token: string, input: AuthorInput, signal: AbortSignal,
    retryOf?: string, choice?: AuthorModelChoice): Promise<AuthorPreview> {
  const { preview, fingerprint } = await inspect(token, input, signal, retryOf, choice && { ...choice });
  previews.set(preview, fingerprint);
  return Object.freeze(preview);
}

async function confirmRequest(token: string, input: AuthorInput, preview: AuthorPreview, signal: AbortSignal) {
  const checked = await inspect(token, input, signal, preview.retryOf, preview.choice);
  signal.throwIfAborted();
  if (previews.get(preview) !== checked.fingerprint) throw new Error(changed);
  previews.delete(preview);
  const { team: before, author, params, messages, prior } = checked;
  try {
    const reply = await rpc<Inspection & { accepted: boolean; rejected?: boolean; reason?: string }>(
      token, "teams/answerProposal", params, signal);
    if (reply?.accepted === false && reply.rejected === true && !reply.team && hasText(reply.reason))
      throw new AuthorRejected(reply.reason);
    const team = reply?.team;
    if (reply?.accepted !== true || team?.id !== before.id || team.archived || team.status !== "running" ||
        (reply.workspace !== undefined && reply.workspace !== input.workspace) ||
        team.dispatch_agent_ids?.length !== 1 || team.dispatch_agent_ids[0] !== author.id ||
        !Array.isArray(team.messages) || team.messages.length !== messages.length + 1)
      throw new AuthorSendUncertain();
    // The service appends a new dispatch under the team lock. An otherwise
    // valid retry must not replace a previous instruction or its receipt.
    const after = team.messages;
    if (messages.some((m, i) => m.id !== after[i].id || m.at !== after[i].at || m.text !== after[i].text ||
          m.agent_id !== after[i].agent_id || m.source !== after[i].source ||
          m.queued !== after[i].queued || m.cascade !== after[i].cascade) ||
        before.events.some((e, i) => e.kind !== team.events[i]?.kind || e.message !== team.events[i].message ||
          e.at !== team.events[i].at || e.agent_id !== team.events[i].agent_id)) throw new AuthorSendUncertain();
    const worker = exactWorker(team, author.id, input.target.author_session_id);
    const attempts = authorAttempts(input, team);
    const last = attempts.at(-1), sent = last?.message;
    if (!worker || worker.profile_id !== author.profile_id || worker.subagent_id !== author.subagent_id ||
        attempts.length !== prior.length + 1 || last?.outcome !== "pending" ||
        !sent || sent !== after.at(-1) || sent.text !== params.message ||
        sent.queued !== false || sent.cascade !== false || messages.some(m => m.id === sent.id))
      throw new AuthorSendUncertain();
    const requested = preview.choice?.profileId ?? recoveryId(preview.profileId);
    if (preview.canChoose && (!last.route || last.route.originalProfileId !== preview.profileId ||
        last.route.profileId !== requested || last.route.model !== preview.model))
      throw new AuthorSendUncertain();
    const started = team.events.filter(e => e.kind === "proposal_followup" && e.message === sent.id);
    if (started.length !== 1 || started[0].agent_id !== author.id ||
        before.events.some(e => e.kind === "proposal_followup" && e.message === sent.id))
      throw new AuthorSendUncertain();
    if (!matchesAuthorOpinion(input, team)) throw new AuthorSendUncertain();
    teamChanged(token, { workspace: input.workspace, teamId: input.teamId, retryOf: preview.retryOf, accepted: true });
    return sent;
  } catch (error) {
    if (error instanceof AuthorRejected) throw error;
    // The service may have saved a dispatch before an interruption. On an
    // ambiguous result only a read can establish whether it already ran.
    teamChanged(token, { workspace: input.workspace, teamId: input.teamId, retryOf: preview.retryOf, accepted: false });
    throw new AuthorSendUncertain();
  }
}

export async function sendAuthorRequest(token: string, input: AuthorInput, preview: AuthorPreview,
    signal: AbortSignal): Promise<TeamMessage> {
  signal.throwIfAborted();
  const key = "aris.author." + JSON.stringify([input.workspace, input.teamId]);
  const busy = "原团队正在接收另一条指派，请稍后查看进度。";
  if (pending.has(key)) throw new Error(busy);
  pending.add(key);
  try {
    if (typeof navigator !== "undefined" && navigator.locks) {
      return await navigator.locks.request(key, { ifAvailable: true }, lock => {
        if (!lock) throw new Error(busy);
        return confirmRequest(token, input, preview, signal);
      });
    }
    return await confirmRequest(token, input, preview, signal);
  } finally {
    pending.delete(key);
  }
}
