import type { Destination, ProjectNavigation } from "../ProjectSidebar";
import { inspectMemoryDelivery } from "./MemoryNavigation";
import { checkMemorySource } from "./memoryOrigins";
import { resolveReviewCheck, type ReviewCheck } from "./reviewCheck";
import { sameReviewCheck } from "./reviewDecision";
import type { AcceptedReview } from "./queuePlan";

const stale = "复核记录已变化，请刷新复核状态。";

// Cards and prepared plans must both re-resolve the exact receipt on click.
// Do not forward decision notes, list search terms or the project roster.
export async function openReviewSource(token: string, workspace: string, item: ReviewCheck,
  pointer: AcceptedReview["pointer"], navigation: Pick<ProjectNavigation, "open">, signal: AbortSignal) {
  const { id, version, updated_at, reviewed_at, check_id } = pointer;
  const stamp = { id, version, updated_at };
  const review = { reviewed_at, check_id };
  const { check, answer, delivery } = await resolveReviewCheck(token, workspace, stamp, review, signal);
  if (signal.aborted) return;
  if (!sameReviewCheck(item, check)) throw new Error(stale);
  if (check.kind === "answer") {
    if (!answer) throw new Error(stale);
    const target: Destination = { kind: answer.kind, id: answer.id, origin: {
      session: answer.session_id, agent: answer.agent_id, assistant: answer.assistant_id,
      memoryCheck: { ...stamp, turn_id: answer.turn_id, seenVersion: answer.version, review },
    } };
    await checkMemorySource(token, workspace, target, signal);
    if (!signal.aborted) await navigation.open(token, workspace, target, undefined, signal);
  } else {
    const focus = delivery?.lanes.find(lane => lane.agent_id === check.agent_id);
    if (!delivery || !focus) throw new Error(stale);
    await inspectMemoryDelivery(token, workspace, { ...delivery, lanes: [focus], focus }, navigation, signal);
  }
}
