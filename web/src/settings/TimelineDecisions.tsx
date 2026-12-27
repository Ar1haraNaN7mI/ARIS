import { Timestamp } from "./MergedProposalSources";
import { ReviewReceipts } from "./ReviewReceipts";
import { ReviewUsage } from "./ReviewUsage";
import type { Revision } from "./memoryOrigins";
import { decisionLabels, isDecisionLog, type DecisionEvent, type DecisionLog } from "./reviewDecision";

const entryKey = (id: string, version: number) => JSON.stringify([id, version]);
const via = (event: DecisionEvent) => event.via === "cli" ? "用户 · 命令行" : "用户 · 项目记忆面板";

// A rollback can restore the same text. Only the revision that was actually
// reviewed owns these decisions. Do not follow the content's ancestry here.
export function indexDecisions(rows: Revision[], decisions?: DecisionLog[]) {
  const index = new Map<Revision, DecisionLog[]>();
  if (!Array.isArray(decisions) || !decisions.length) return index;
  const revisions = new Map<string, Revision | undefined>();
  const removed = new Set<string>();
  const seen = new Set<string>();
  for (const row of rows) {
    const id = row.entry.id;
    if (!seen.has(id) && row.action === "deleted") removed.add(id);
    seen.add(id);
    const key = entryKey(id, row.version);
    revisions.set(key, revisions.has(key) ? undefined : row);
  }
  const unique = new Map<string, DecisionLog | undefined>();
  for (const log of decisions) {
    if (!isDecisionLog(log) || !log.events.length || removed.has(log.id)) continue;
    const key = JSON.stringify([log.id, log.version, log.check.id]);
    unique.set(key, unique.has(key) ? undefined : log);
  }
  for (const log of unique.values()) {
    if (!log) continue;
    const row = revisions.get(entryKey(log.id, log.version));
    if (!row || row.action === "deleted" || row.entry.updated_at !== log.updated_at) continue;
    const group = index.get(row) ?? [];
    group.push(log);
    index.set(row, group);
  }
  return index;
}

export function matchesDecision(log: DecisionLog, term: string) {
  const { check, model, returned_model, events } = log;
  const matches = (text?: string | null) => text?.toLocaleLowerCase().includes(term);
  return ["KEI 复核记录", check.id, check.conversation, check.role, check.agent_id, check.reason, check.action,
    model, returned_model, ...check.files].some(matches) ||
    events.some(event => [event.note, decisionLabels[event.status], via(event)].some(matches));
}

export function TimelineDecisions({ logs, onOpen, token, workspace, disabled }: {
  logs: DecisionLog[]; onOpen?: (log: DecisionLog) => void; token: string; workspace: string; disabled: boolean;
}) {
  return <section className="mt-decisions" aria-label="KEI 复核记录">
    <ReviewUsage token={token} workspace={workspace} logs={logs} disabled={disabled} />
    {logs.map(({ check, reviewed_at, version, model, returned_model, events }, index) =>
      <details key={JSON.stringify([reviewed_at, check.id])}>
        <summary>
          <b>{decisionLabels[events[events.length - 1].status]}</b>
          {check.kind === "answer" ? "回答" : "交付"} {check.id} · {check.conversation} · {check.role}
        </summary>
        <div className="mt-decision-source">
          <span>复核于 <Timestamp value={reviewed_at} /> · 指派 {model}{returned_model && " · 回执 " + returned_model}</span>
          <span>对比 {check.versions.map(v => "v" + v).join("、")} → v{version}
            {check.files.length > 0 && " · " + check.files.join("、")}</span>
        </div>
        <p><b>影响</b>{check.reason}</p>
        <p><b>建议</b>{check.action}</p>
        <ol aria-label={check.id + " 处理顺序"}>
          {events.map(event => <li key={event.sequence}>
            <b>{decisionLabels[event.status]}</b>
            <span>{via(event)} · <Timestamp value={event.at} /></span>
            {event.note && <p>{event.note}</p>}
          </li>)}
        </ol>
        <ReviewReceipts token={token} workspace={workspace} log={logs[index]} disabled={disabled} />
        {onOpen && <button type="button" className="sc-button" aria-label={"在更新中心处理 · " + check.id}
          onClick={() => onOpen(logs[index])}>在更新中心处理</button>}
      </details>)}
  </section>;
}
