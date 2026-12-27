import { rpc } from "../api";
import type { ImpactRow } from "./MemoryImpact";
import type { Delivery, Note } from "./inboxItems";

export type ReviewPointer = { reviewed_at: string; check_id: string };
export type ReviewCheck = {
  id: string; kind: "answer" | "delivery"; conversation: string; role: string; agent_id?: string;
  relation: string; versions: number[]; files: string[]; reason: string; action: string;
};
type Stamp = Pick<Note, "id" | "version" | "updated_at">;
type Resolution = Stamp & {
  workspace: string; reviewed_at: string; check: ReviewCheck; answer?: ImpactRow; delivery?: Delivery;
};

const stale = "建议或来源已变化，请刷新更新中心。";

// Pass only the receipt pointer. In particular, neither a routing target nor
// text to insert in the composer may come from the caller.
export async function resolveReviewCheck(token: string, workspace: string, note: Stamp,
  pointer: ReviewPointer, signal: AbortSignal): Promise<Resolution> {
  const { id, version, updated_at } = note;
  const { check_id, reviewed_at } = pointer;
  if (!workspace || !id || !updated_at || !reviewed_at || !check_id || !Number.isSafeInteger(version) || version < 2)
    throw new Error(stale);
  signal.throwIfAborted();
  const result = await rpc<Resolution>(token, "projectMemory/reviewCheck",
    { id, version, updated_at, reviewed_at, check_id }, signal);
  signal.throwIfAborted();
  if (result?.workspace !== workspace) throw new Error("项目已切换，请重新打开更新中心。");
  const { check, answer, delivery } = result;
  if (result.id !== id || result.version !== version || result.updated_at !== updated_at ||
      result.reviewed_at !== reviewed_at || check?.id !== check_id ||
      !Array.isArray(check.versions) || !check.versions.length ||
      !check.versions.every(v => Number.isSafeInteger(v) && v > 0 && v < version) ||
      !Array.isArray(check.files) || !check.reason?.trim() || !check.action?.trim()) throw new Error(stale);
  if (check.kind === "answer") {
    if (!answer || delivery || answer.archived || answer.active || !answer.id || !answer.session_id ||
        !answer.turn_id || !answer.assistant_id || answer.agent_id !== check.agent_id ||
        (answer.kind !== "team" && (answer.kind !== "chat" || answer.id !== answer.session_id || answer.agent_id)) ||
        check.versions.length !== 1 || answer.version !== check.versions[0] ||
        check.relation !== (answer.cited ? "cited" : answer.searched ? "searched" :
          answer.via_results?.length ? "result" : undefined)) throw new Error(stale);
  } else {
    if (check.kind !== "delivery" || answer || !delivery?.team_id || !delivery.revision || delivery.archived ||
        !check.agent_id || !Array.isArray(delivery.lanes)) throw new Error(stale);
    const lanes = delivery.lanes.filter(lane => lane.agent_id === check.agent_id);
    const lane = lanes[0];
    if (lanes.length !== 1 || !lane.session_id || lane.status !== "affected" ||
        !lane.memories.some(m => m.id === id && (check.relation === "downstream"
          ? m.relation === "downstream" && m.change === "downstream"
          : check.relation === "direct" && m.change === "memory_updated" && m.version != null && check.versions.includes(m.version))))
      throw new Error(stale);
  }
  return result;
}
