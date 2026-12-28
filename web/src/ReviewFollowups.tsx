import { ArrowRightIcon } from "@radix-ui/react-icons";
import { nonempty, record } from "./resultDocument";

type Lane = { agent_id: string; session_id: string; name: string; final_assembly: boolean };
export type FollowupPlan = { revision: string; lanes: Lane[]; additional: number };

// Show the frozen outcome for this run, even when the original checklist
// has since accumulated other batches. Never copy quotes into history.
export function capturedRechecks(raw: unknown, previous: Set<string>) {
  const sources = new Set<string>(), seen = new Set<string>();
  let resolved = 0, partial = 0, pending = 0;
  if (!Array.isArray(raw) || raw.length === 0) return;
  for (const item of raw) {
    if (!record(item) || !nonempty(item.review_id) || !previous.has(item.review_id) ||
        !nonempty(item.item_id) || seen.has(item.item_id) || !nonempty(item.turn_id) ||
        !nonempty(item.batch_id) || !nonempty(item.agent_id) || !nonempty(item.request_id)) return;
    if (item.state === "resolved") resolved++;
    else if (item.state === "partial") partial++;
    else if (item.state === "pending") pending++;
    else return;
    seen.add(item.item_id);
    sources.add(item.review_id);
  }
  return { resolved, partial, pending, sources: [...sources] };
}

// The shortcut opens the normal, revision-checked delivery preview. It
// never submits a dispatch or takes a client-provided list of recipients.
export function followupPlan(raw: unknown): FollowupPlan | undefined {
  if (!record(raw) || !nonempty(raw.revision) || !Array.isArray(raw.lanes) || !raw.lanes.length ||
      typeof raw.additional !== "number" || !Number.isSafeInteger(raw.additional) || raw.additional < 0) return;
  const agents = new Set<string>(), sessions = new Set<string>();
  const lanes: Lane[] = [];
  for (const item of raw.lanes) {
    if (!record(item) || !nonempty(item.agent_id) || !nonempty(item.session_id) ||
        typeof item.name !== "string" || typeof item.final_assembly !== "boolean" ||
        agents.has(item.agent_id) || sessions.has(item.session_id)) return;
    agents.add(item.agent_id);
    sessions.add(item.session_id);
    lanes.push({ agent_id: item.agent_id, session_id: item.session_id, name: item.name, final_assembly: item.final_assembly });
  }
  return { revision: raw.revision, lanes, additional: raw.additional };
}

export function ReviewFollowups({ plan, onOpen }: { plan: FollowupPlan; onOpen?: (plan: FollowupPlan) => void }) {
  return <section className="wr-rechecks" aria-label="受修订影响的交付">
    <div className="wr-fixes-bar">
      <strong>这次修订影响了 {plan.lanes.length} 位作者的交付</strong>
      {onOpen && <button type="button" className="wr-memory" onClick={() => onOpen(plan)}>
        查看更新计划<ArrowRightIcon aria-hidden="true" />
      </button>}
    </div>
    <div className="wr-fixes-bar">
      {plan.lanes.map(lane => <bdi key={lane.agent_id} title={lane.agent_id}>
        {lane.name || lane.agent_id}{lane.final_assembly && " · 最终汇总"}
      </bdi>)}
    </div>
    <p className="wr-hint">{plan.additional > 0 && `完整计划还包含另外 ${plan.additional} 位待更新作者。`}
      确认更新后才会调用模型。</p>
  </section>;
}
