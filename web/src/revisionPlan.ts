import { rpc } from "./api";
import { nonempty, record } from "./resultDocument";
import { marker, type ResultThread } from "./resultThreadModel";
import { verifyRevision } from "./revisionVerify";

export type RevisionItem = { thread: ResultThread; note: string };
export type Selection = { items: RevisionItem[]; instruction: string };
type Input = ReturnType<typeof requestFor>;
export type RevisionPreview = {
  input: Input; id: string; message: string; previous: boolean; profile: string;
  currentId: string; currentTurn: string; model?: string; protocol?: string; problem?: string;
};
export { marker };
const changed = "本次预览与选定的协商、作者或当前稿不一致，请刷新后重试。";
const unknown = "派工回执未能核对，请先查看修订派工记录，避免重复提交。";

function requestFor(workspace: string, choice: Selection) {
  const { items, instruction } = choice;
  if (!items.length) throw new Error("请先选中一条已采纳意见。");
  const { publisher, result_id, published_turn } = items[0].thread.binding;
  return { workspace, id: publisher.team_id, agent_id: publisher.agent_id, session_id: publisher.session_id,
    result_id, published_turn, instruction, items: items.map(({ thread, note }) => ({
      message_id: thread.messages.at(-1)!.id, note,
    })) };
}

function checkPlan(value: unknown, choice: Selection, input: Input, currentId: string, currentTurn: string) {
  if (!record(value) || value.session_id !== input.session_id || value.result_id !== input.result_id ||
    value.published_turn !== input.published_turn || value.current_id !== currentId || value.current_turn !== currentTurn ||
    value.instruction !== choice.instruction || !Array.isArray(value.items) || value.items.length !== choice.items.length)
    throw new Error(changed);
  for (const [index, item] of value.items.entries()) {
    const { thread, note } = choice.items[index];
    const { messages } = thread;
    if (!record(item) || item.tunnel_id !== thread.id || item.reader_turn !== thread.binding.reader_turn ||
        item.message_id !== messages.at(-1)?.id || item.reply_id !== messages.at(-2)?.id ||
        item.question_id !== messages.at(-3)?.id || item.note !== note) throw new Error(changed);
  }
}

export async function previewRevision(token: string, workspace: string, choice: Selection, signal: AbortSignal): Promise<RevisionPreview> {
  const input = requestFor(workspace, choice);
  const { publisher, run, previous } = await verifyRevision(token, workspace, choice.items.map(i => i.thread), signal);
  signal.throwIfAborted();
  const value = await rpc<unknown>(token, "teams/previewRevision", input, signal);
  signal.throwIfAborted();
  if (!record(value) || value.workspace !== workspace || value.id !== input.id || value.agent_id !== input.agent_id ||
      value.session_id !== input.session_id || value.run_id !== run || value.current_id !== publisher.result_id ||
      value.current_turn !== publisher.turn_id || value.previous !== previous || !nonempty(value.profile_id) ||
      !nonempty(value.preview_id) || !/^[a-f0-9]{64}$/.test(value.preview_id) || !record(value.model) ||
      !nonempty(value.message) || !value.message.startsWith(marker + "\n")) throw new Error(changed);
  checkPlan(value.plan, choice, input, publisher.result_id, publisher.turn_id);
  let sent: unknown;
  try { sent = JSON.parse(value.message.split("\n", 2)[1]); } catch { throw new Error(changed); }
  checkPlan(sent, choice, input, publisher.result_id, publisher.turn_id);
  const { model, protocol, state } = value.model;
  const problem = state === "ready" && nonempty(model) ? undefined :
    state === "missing_key" ? "缺少 Key" : state === "missing_model" ? "缺少模型 ID" :
    state === "removed" ? "档案已移除" : "模型配置未就绪";
  return { input, id: value.preview_id, message: value.message, previous, profile: value.profile_id,
    currentId: publisher.result_id, currentTurn: publisher.turn_id,
    model: nonempty(model) ? model : undefined, protocol: nonempty(protocol) ? protocol : undefined, problem };
}

// The server accepts only the exact inputs bound by the preview. Never submit
// a client-supplied prompt, and never fall back to an ordinary chat message.
export async function dispatchRevision(token: string, preview: RevisionPreview, signal: AbortSignal) {
  if (preview.problem) throw new Error(preview.problem);
  signal.throwIfAborted();
  const { input, id, profile, message } = preview;
  const reply = await rpc<unknown>(token, "teams/reviseEdition", { ...input, preview_id: id }, signal);
  signal.throwIfAborted();
  if (!record(reply) || reply.accepted !== true || !nonempty(reply.request_id) || reply.preview_id !== id ||
      !record(reply.team) || reply.team.id !== input.id || reply.team.archived || !Array.isArray(reply.team.agents) ||
      !Array.isArray(reply.team.events) || !Array.isArray(reply.team.messages)) throw new Error(unknown);
  const { request_id, team } = reply;
  const roles = reply.team.agents.filter(a => record(a) && (a.id === input.agent_id || a.session_id === input.session_id));
  const instructions = reply.team.messages.filter(row => record(row) && row.id === request_id);
  const events = reply.team.events.filter(row => record(row) && row.kind === "edition_revision" && row.message === request_id);
  const author = roles[0], sent = instructions[0];
  if (roles.length !== 1 || author.id !== input.agent_id || author.session_id !== input.session_id ||
      author.profile_id !== profile || (record(team.admin) && team.admin.session_id === input.session_id) ||
      instructions.length !== 1 || sent.source !== "user" || sent.agent_id !== input.agent_id ||
      sent.text !== message || sent.queued !== false || sent.cascade !== false ||
      events.length !== 1 || events[0].agent_id !== input.agent_id) throw new Error(unknown);
  return request_id;
}
