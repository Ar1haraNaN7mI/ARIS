import { useState } from "react";
import { CollaborationIcon } from "./CollaborationIcon";
import { fixLabel, type FixDispatch } from "./reviewFixDispatch";
import { kinds } from "./reviewFixModel";
import "./revision-dispatch.css";
import "./review-fix-card.css";

export function ReviewFixIssues({ plan }: { plan: FixDispatch }) {
  const [raw, showRaw] = useState(false);
  return <section className="lp-fix-issues">
    <p>派发模型 <bdi>{plan.model}</bdi> · 档案 <bdi>{plan.profile_id}</bdi></p>
    <ol>{plan.items.map(item => <li key={item.id}>
      <details>
        <summary><span>{kinds[item.kind]} · </span>{item.title}</summary>
        <p>{item.detail}</p>
      </details>
    </li>)}</ol>
    <button type="button" aria-expanded={raw} onClick={() => showRaw(!raw)}>
      {raw ? "收起原始指令" : "查看原始指令"}
    </button>
    {raw && <pre tabIndex={0}>{plan.raw}</pre>}
  </section>;
}

export function ReviewFixCard({ plan }: { plan: FixDispatch }) {
  const label = fixLabel(plan);
  return <section className="lp-revision lp-fix-card" aria-label={label}>
    <header><CollaborationIcon action="review_followup" /><strong>{label}</strong>
      <span>交给原作者 <bdi title={plan.author.id}>{plan.author.name || plan.author.id}</bdi></span>
    </header>
    <ReviewFixIssues plan={plan} />
  </section>;
}
