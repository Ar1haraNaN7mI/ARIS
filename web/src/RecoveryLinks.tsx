import { recoveryStatus } from "./recoveryTrace";
import type { TraceLane, TraceNode } from "./workspaceTrace";

// Receipts are grouped by the session's own turn id. Keep both ends of the
// link local to that lane, even when a different team reuses the same id.
export function RecoveryLinks({ current, lanes, jump }: {
  current: TraceNode; lanes: TraceLane[]; jump: (node: TraceNode) => void;
}) {
  if (!current.recovery && !current.receipts) return null;
  const owner = lanes.find(l => l.id === current.laneId && l.team.id === current.teamId);
  if (!owner) return null;
  const byTurn = new Map<string, TraceNode | null>();
  const receipts = new Map<string, TraceNode>();
  for (const node of owner.nodes) {
    if (node.recovery && node.recovery.lane.session_id === owner.agent.session_id) {
      for (const turn of node.recovery.lane.turns)
        byTurn.set(turn, byTurn.has(turn) ? null : node);
    }
    const turn = node.receipts?.[0]?.turn_id;
    if (turn && node.receipts?.every(r => r.turn_id === turn && r.receipt.stage === "worker"))
      receipts.set(turn, node);
  }
  const links: { node: TraceNode; label: string }[] = [];
  if (current.recovery) {
    const { lane, run } = current.recovery;
    lane.turns.forEach((turn, index) => {
      const node = receipts.get(turn);
      if (node && byTurn.get(turn) === current)
        links.push({node, label: "第 " + (index + 1) + " 轮回执 · " + node.receipts!.length + " 次请求"});
    });
    for (const peer of lanes) {
      if (peer.id === owner.id || peer.team.id !== current.teamId) continue;
      const node = peer.nodes.find(n => n.recovery?.run.id === run.id &&
        n.recovery.lane.session_id === peer.agent.session_id);
      if (node?.recovery) links.push({node,label:"同批 · " + node.recovery.lane.name + " · " + recoveryStatus(node.recovery.lane,run)});
    }
  } else {
    const turn = current.receipts?.[0]?.turn_id;
    const node = turn && byTurn.get(turn);
    if (node && receipts.get(turn) === current) links.push({node,label:"返回本轮续办详情"});
  }
  if (!links.length) return null;
  return <nav className="rh-links" aria-label="本次续办关联记录">
    {links.map(({node,label}) => <button key={node.id} type="button" onClick={() => jump(node)}>{label}</button>)}
  </nav>;
}
