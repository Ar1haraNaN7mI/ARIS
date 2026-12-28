import { CollaborationIcon } from "./CollaborationIcon";
import { branchActions } from "./BranchScheduleModel";
import type { BranchDispatch } from "./branchDispatches";
import { verdictLabels } from "./proposalReviews";

function Stamp({ at }: { at: string }) {
  return <time dateTime={at} title={at}>{new Date(at).toLocaleString("zh-CN", { hour12: false })}</time>;
}

export function BranchDispatchCard({ record, agentNames, raw, onAgent, onTunnel, teamId }: {
  record: BranchDispatch; teamId: string; raw: string; agentNames: Map<string, string>; onAgent: (id: string) => void;
  onTunnel?: (id: string, message: string) => void;
}) {
  return <article className="lp-source-card" aria-label="分支续办记录"
    data-anchor-key={`message:${teamId}:${record.agent}:${record.id}`}>
    <div className="lp-tunnel-byline">
      <CollaborationIcon action="dispatch" />
      <strong>Admin · 分支续办</strong>
      <button type="button" onClick={() => onAgent(record.agent)}>{record.name}</button>
      <Stamp at={record.at} />
    </div>
    {record.items.map(({ work, title }, index) => {
      const [label, icon] = branchActions[work.kind];
      return <div key={index} className="lp-source-ref">
        <div className="lp-tunnel-byline">
          <CollaborationIcon action={icon} />
          <strong>{label} · {title}</strong>
          {work.version && <span>第 {work.version} 稿</span>}
        </div>
        {work.opinions.map(o => {
          const text = (agentNames.get(o.reviewer_id) || o.reviewer_id) + " · " + verdictLabels[o.verdict];
          return onTunnel ? <button type="button" className="lp-peer-topic" key={o.reviewer_id}
            onClick={() => onTunnel(o.tunnel_id, o.message_id)}>{text} ↗</button> : <div key={o.reviewer_id}>{text}</div>;
        })}
      </div>;
    })}
    <div className="lp-tunnel-byline">{record.completed
      ? <>角色已完成 <Stamp at={record.completed} /></> : "已派工 · 暂无完成回执"}</div>
    <details className="lp-source-ref"><summary>查看原始分工</summary>
      <div dir="auto" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{raw}</div>
    </details>
  </article>;
}
