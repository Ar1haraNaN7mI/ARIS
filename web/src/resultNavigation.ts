import { rpc } from "./api";
import { nonempty, record, samePublication, type ResultMeta } from "./resultDocument";
import { conversationAgents, ADMIN_VIEW } from "./teamConversationModel";
import type { ProjectNavigation, Destination } from "./ProjectSidebar";
import type { ResultReader } from "./ResultReaders";
import type { Team } from "./teamTypes";
import { checkedThreads, discussionOnly, type ThreadTarget } from "./resultThreadModel";

type Open = Pick<ProjectNavigation, "open">;
type Origin = NonNullable<Destination["origin"]>;
type Read = { session_id: string; turn_id: string; result_id: string };
export type ResultReadTarget = {
  workspace: string; kind: "chat" | "team"; id: string; at: string;
  turn: string; resultId: string; currentId: string; prepare: boolean;
};
export type ResultAuthorTarget = {
  workspace: string; team: string; run: string; turn: string; prior: string; focus?: string;
};
const changed = "原稿、当前交付或接收会话已变化，请重新核对。";

// Bind the jump to a successful read and the live publisher. Do not forward
// any text, team names, file names or model-supplied tool arguments as prompts.
export async function checkLink(token: string, workspace: string, anchor: Read, publisher: ResultMeta, signal: AbortSignal) {
  const { session_id, turn_id, result_id } = anchor;
  signal.throwIfAborted();
  const link = await rpc<unknown>(token, "teams/resultLink", {
    workspace, session_id, turn_id, result_id, current_id: publisher.result_id,
  }, signal);
  signal.throwIfAborted();
  if (!record(link) || link.workspace !== workspace || link.session_id !== session_id || link.turn_id !== turn_id ||
      link.result_id !== result_id || !samePublication(link.publisher, publisher) || !nonempty(link.run_id) ||
      typeof link.current !== "boolean" || typeof link.reread !== "boolean") throw new Error(changed);
  return { current: link.current, reread: link.reread, run: link.run_id };
}

export async function openResultReader(token: string, workspace: string, reader: ResultReader, publisher: ResultMeta,
  navigation: Open, signal: AbortSignal, prepare: boolean) {
  if (reader.session_id === publisher.session_id || (prepare && reader.current) ||
      (reader.kind === "chat" && (reader.agent_id || reader.id !== reader.session_id))) throw new Error(changed);
  const link = await checkLink(token, workspace, reader, publisher, signal);
  if (link.current !== reader.current) throw new Error(changed);
  if (prepare && link.reread) throw new Error("这个会话后来已读过当前稿，请刷新读者列表查看回复。");
  const { kind, id, at } = reader;
  await navigation.open(token, workspace, { kind, id, origin: {
    session: reader.session_id, agent: reader.agent_id,
    resultRead: { workspace, kind, id, at, turn: reader.turn_id, resultId: reader.result_id,
      currentId: publisher.result_id, prepare },
  } }, undefined, signal);
}

export async function openResultAuthor(token: string, workspace: string, reader: Omit<Read, "result_id">,
  before: ResultMeta, publisher: ResultMeta, navigation: Open, signal: AbortSignal, focus?: string) {
  if (before.team_id !== publisher.team_id || before.agent_id !== publisher.agent_id ||
      before.session_id !== publisher.session_id || (focus !== undefined && !focus.trim())) throw new Error(changed);
  const anchor = { session_id: reader.session_id, turn_id: reader.turn_id, result_id: before.result_id };
  const link = await checkLink(token, workspace, anchor, publisher, signal);
  if (link.current !== (before.turn_id === publisher.turn_id)) throw new Error(changed);
  await navigation.open(token, workspace, { kind: "team", id: publisher.team_id, origin: {
    agent: publisher.agent_id, session: publisher.session_id,
    resultAuthor: { workspace, team: publisher.team_id, run: link.run, turn: publisher.turn_id,
      prior: before.turn_id, focus: focus?.trim() },
  } }, undefined, signal);
}

export async function resultQuestionDraft(token: string, target: ThreadTarget, reader: Omit<Read, "result_id">,
  before: ResultMeta, publisher: ResultMeta, signal: AbortSignal, focus: string) {
  const { result_id } = publisher;
  if (!focus.trim() || target.session_id !== reader.session_id || target.team_id === publisher.team_id ||
      target.session_id === publisher.session_id || before.team_id !== publisher.team_id ||
      before.agent_id !== publisher.agent_id || before.session_id !== publisher.session_id ||
      !result_id.startsWith(publisher.team_id + ".") || !/^[a-zA-Z0-9._:-]+$/.test(result_id)) throw new Error(changed);
  const anchor = { session_id: reader.session_id, turn_id: reader.turn_id, result_id: before.result_id };
  const link = await checkLink(token, target.workspace, anchor, publisher, signal);
  if (link.current !== (before.turn_id === publisher.turn_id)) throw new Error(changed);
  const raw = await rpc<unknown>(token, "teams/resultThreads", target, signal);
  signal.throwIfAborted();
  const report = checkedThreads(raw, target);
  if (report.threads.some(({ side, binding, messages }) => side === "reader" &&
    binding.publisher.team_id === publisher.team_id && binding.publisher.agent_id === publisher.agent_id &&
    binding.publisher.session_id === publisher.session_id && binding.published_turn === publisher.turn_id &&
    !["close", "accept"].includes(messages.at(-1)!.kind))) {
    throw new Error("这份稿件已有进行中的讨论，请在当前角色上方的「成果协商」中继续。");
  }
  return [
    discussionOnly,
    "请用 project_results " + JSON.stringify({ action: "read", result_id }) +
      " 读取当前交付。长文请读完所有分页，版本有变化时告诉我。",
    "收到完整内容后，用 agent_tunnel " + JSON.stringify({ action: "ask_author", result_id }) +
      " 向原作者提问，在 text 中写明需要核对的事实和问题。",
    "保留现有交付，提问后直接告诉我结果，无需等待或轮询。",
    "我要核对的问题：" + focus.trim(),
  ].join("\n");
}

// Resolve again using the roster loaded after the project switch. In
// particular an absent agent ID on a team read denotes its real Admin.
export function resolveResultRole(team: Team, origin: Origin, workspace: string) {
  const { resultAuthor: author, resultRead: read, session, agent } = origin;
  if (!session || team.archived || (!!read === !!author) ||
      (author && (author.workspace !== workspace || author.team !== team.id || !agent)) ||
      (read && (read.workspace !== workspace || read.kind !== "team" || read.id !== team.id))) return;
  const admin = session === team.admin?.session_id;
  if (admin !== (agent === undefined)) return;
  const members = conversationAgents(team);
  const roles = members.filter(row => row.session_id === session);
  const role = roles[0];
  if (roles.length !== 1 || !role.id || (agent && (role.id !== agent || agent === ADMIN_VIEW || agent === "overview")) ||
      members.filter(row => row.id === role.id).length !== 1) return;
  if (author && (role.run_id !== author.run || team.status !== "completed" || role.status !== "completed" ||
      team.admin?.phase === "planning")) return;
  if (read?.prepare && (team.status !== "completed" || role.status !== "completed" || team.admin?.phase === "planning")) return;
  return role;
}

export function authorRequest(author: ResultAuthorTarget) {
  if (!author.focus?.trim()) return;
  return [
    "请核对你在本会话交付的当前稿（轮次 " + author.turn + "）。",
    author.prior !== author.turn && "反馈源于较早的交付（轮次 " + author.prior + "），请先确认问题在当前稿中是否仍存在。",
    author.focus.trim(),
    "请说明核对依据。需要修订时，保留有效内容，交付完整修订稿并列出改动。"
  ].filter(Boolean).join("\n");
}

export function readerRequest(read: ResultReadTarget) {
  return [
    "请复核本会话此前使用的项目成果（读取轮次 " + read.turn + "）。",
    "用 project_results 读取当前稿 " + JSON.stringify({ action: "read", result_id: read.currentId }) +
      "。如果该版本已不可用，先告诉我。",
    "对照当时的回答或文件，指出受影响的结论及依据，必要时更新交付。若结论仍成立，请说明理由。"
  ].join("\n");
}
