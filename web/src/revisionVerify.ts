import { rpc } from "./api";
import { editionFor, readEditions, threadLocator } from "./editionModel";
import { comparable, nonempty, record, sameDocument, type ResultMeta } from "./resultDocument";
import { checkLink } from "./resultNavigation";
import type { ResultDocument } from "./ResultChanges";
import { checkedThread, sameThread, type ResultThread } from "./resultThreadModel";

const stale = "选中的协商或采纳记录已变化，请刷新本稿协商后重新选择。";
const mismatch = "协商原稿、读取轮次或作者会话不一致，请重新核对稿件。";
// project_results::comparison::MISSING identifies a pruned read. Never
// retry a permission, project, transport or conflicting receipt error.
export const missing = "这一轮没有对应的成功读取记录，请从原会话中选择已读取的项目成果";

export function revisionDocuments(value: unknown, binding: ResultThread["binding"]):
  { before: ResultDocument; current: ResultDocument } | undefined {
  const { reader, reader_turn, publisher, published_turn, result_id } = binding;
  if (!record(value) || value.session_id !== reader.session_id || value.turn_id !== reader_turn ||
      value.result_id !== result_id || typeof value.native_read !== "boolean") throw new Error(mismatch);
  if (value.reason === "missing_snapshot")
    throw new Error("原稿交付快照缺失，仍可查看协商。请从有完整交付记录的稿件起草修订。");
  if (value.status === "unavailable")
    throw new Error("原作者暂无可核对的当前稿，请检查团队是否已完成、归档或交付文件是否有变化。");
  if (!value.native_read) return;
  const before = comparable(value.before);
  if (!before || before.result.result_id !== result_id || before.result.turn_id !== published_turn ||
      before.result.team_id !== publisher.team_id || before.result.agent_id !== publisher.agent_id ||
      before.result.session_id !== publisher.session_id) throw new Error(mismatch);
  if (value.status === "same" && value.current === null) return { before, current: before };
  const current = value.status === "changed" && comparable(value.current);
  if (!current || !current.result.result_id.startsWith(publisher.team_id + ".") ||
      current.result.result_id === result_id || current.result.team_id !== publisher.team_id ||
      current.result.agent_id !== publisher.agent_id || current.result.session_id !== publisher.session_id ||
      !/^[\w.:-]+$/.test(current.result.turn_id) || !/^[\w.:-]+$/.test(current.result.result_id))
    throw new Error(mismatch);
  // Renaming a team can change the catalog ID without publishing a new
  // turn. In that case the original files and contents must still match.
  if (current.result.turn_id === published_turn && (current.result.saved_at !== before.result.saved_at ||
      !sameDocument({ ...before, result: current.result }, current))) throw new Error(mismatch);
  return { before, current };
}

export async function verifyRevision(token: string, workspace: string, selected: ResultThread[], signal: AbortSignal):
  Promise<{ publisher: ResultMeta; run: string; previous: boolean }> {
  signal.throwIfAborted();
  const first = selected[0];
  if (!nonempty(token) || !nonempty(workspace) || !first || !first.messages.length ||
      new Set(selected.map(thread => thread.id)).size !== selected.length) throw new Error(stale);
  const query = editionFor(workspace, threadLocator(first));
  const wanted = selected.map(thread => {
    const checked = checkedThread(thread, query);
    if (!checked || thread.side !== "publisher" || checked.side !== "publisher" ||
        checked.binding.result_id !== query.result_id || checked.binding.published_turn !== query.published_turn ||
        checked.messages.at(-1)?.kind !== "accept") throw new Error(stale);
    return checked;
  });
  // An unrelated reader may be archived. Require all selected discussions
  // to survive the live roster checks with exactly the original messages.
  const report = await readEditions(token, query, signal);
  if (report.mode !== "view") throw new Error(stale);
  const live = new Map(report.threads.map(thread => [thread.id, thread]));
  for (const thread of wanted) {
    const found = live.get(thread.id);
    if (!found || !sameThread(thread, found)) throw new Error(stale);
  }

  // All selected discussions address one immutable publication. One
  // verified native read is sufficient to locate its current author.
  for (const { binding } of wanted) {
    signal.throwIfAborted();
    const anchor = { session_id: binding.reader.session_id, turn_id: binding.reader_turn, result_id: binding.result_id };
    let value: unknown;
    try {
      value = await rpc<unknown>(token, "teams/compareResult", anchor, signal);
    } catch (error) {
      signal.throwIfAborted();
      if (error instanceof Error && error.message === missing) continue;
      throw error;
    }
    signal.throwIfAborted();
    const publisher = revisionDocuments(value, binding)?.current.result;
    if (!publisher) continue;
    const link = await checkLink(token, workspace, anchor, publisher, signal);
    const previous = publisher.turn_id !== binding.published_turn;
    if (link.current === previous) throw new Error(mismatch);
    return { publisher, run: link.run, previous };
  }
  throw new Error("选中协商的原始读取回执已缺失，请选择仍保留读取记录的同稿协商。");
}
