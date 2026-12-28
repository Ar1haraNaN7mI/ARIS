import { useState } from "react";
import { CollaborationIcon } from "./CollaborationIcon";
import { useEditions } from "./EditionScope";
import { threadTarget } from "./resultThreadModel";
import { revisionLabel, revisionNote, type RevisionDispatchData } from "./revisionDispatchModel";
import type { Team } from "./teamTypes";
import "./revision-dispatch.css";

export function RevisionDispatch({ plan, raw, team, workspace }: {
  plan: RevisionDispatchData; raw: string; team: Team; workspace?: string;
}) {
  const open = useEditions();
  const target = threadTarget(workspace, team, plan.author);
  const [showRaw, setShowRaw] = useState(false);
  const previous = plan.result_id !== plan.current_id;
  const title = revisionLabel(plan);
  return <section className="lp-revision" aria-label={title}>
    <header><CollaborationIcon action="dispatch" /><strong>{title}</strong><span>交给 {plan.author.name}</span></header>
    <div className="lp-revision-editions">
      <span title={plan.result_id}>{previous ? "原稿 " : ""}稿次 {plan.result_id.slice(-12)}</span>
      {previous && <span title={plan.current_id}>修订基于 {plan.current_id.slice(-12)}</span>}
    </div>
    {plan.instruction.trim() && <div className="lp-revision-instruction"><strong>整稿要求</strong><p>{plan.instruction}</p></div>}
    <details>
      <summary>逐条要求</summary>
      <ol>{plan.items.map(item => <li key={item.tunnel_id}>{revisionNote(item.note)}</li>)}</ol>
    </details>
    <footer>
      {open && target && <button type="button" onClick={() => open({ ...target, mode: "view",
        result_id: plan.result_id, published_turn: plan.published_turn })}>打开本稿协商</button>}
      <button type="button" aria-expanded={showRaw} onClick={() => setShowRaw(value => !value)}>
        {showRaw ? "收起原始指令" : "查看原始指令"}
      </button>
    </footer>
    {showRaw && <pre tabIndex={0}>{raw}</pre>}
  </section>;
}
