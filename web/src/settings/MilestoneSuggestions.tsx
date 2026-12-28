import { useState, type ReactNode } from "react";
import { ChevronRightIcon } from "@radix-ui/react-icons";
import { Timestamp } from "./MergedProposalSources";
import type { Milestone, Preview } from "./MemoryMilestones";

export type Suggestion = Milestone & { reason: string; kind: string; review_id: string };
const sources = new Map([
  ["before_batch", "改写前"], ["decision", "协作结论"], ["delivery", "交付引用"],
  ["search", "检索时"], ["batch", "本轮写入"], ["citation", "答复引用"],
]);
export const versionLabel = (row: Suggestion) => sources.get(row.kind) ?? "建议";
type Actions = { busy: boolean; dismiss: (row: Suggestion) => void };

export function ReviewerSuggestions({ rows, busy, dismiss, open }: Actions & {
  rows: Suggestion[]; open: (row: Suggestion) => void;
}) {
  return <section className="ms-suggestions" aria-label="Reviewer 建议">
    <h4>Reviewer 建议 <span>{rows.length}</span></h4>
    <div className="pm-list">
      {rows.map(row => <div className="pm-item ms-row" key={row.id}>
        <button type="button" className="pm-summary" disabled={busy} onClick={() => open(row)}>
          <ChevronRightIcon aria-hidden="true" />
          <span>{row.name}
            <small><Timestamp value={row.created_at} /> · {row.count} 条记忆 · 查看建议</small>
            <span className="ms-review-reason">{row.reason}</span>
          </span>
        </button>
        <button className="ms-ignore" type="button" aria-label={"忽略建议 " + row.name}
          disabled={busy} onClick={() => dismiss(row)}>忽略</button>
      </div>)}
    </div>
  </section>;
}

// Saving pins the suggested revisions. A title clash or a later deletion
// can prevent a restore but does not invalidate a still-readable version.
export function ReviewSuggestion({ row, preview, busy, dismiss, accept, saved, children }: Actions & {
  row: Suggestion; preview?: Preview; saved: Milestone[]; accept: (name: string, guard: string) => void;
  children: ReactNode;
}) {
  const [name, setName] = useState(row.name);
  const title = name.trim();
  const duplicate = saved.some(m => m.name.toLowerCase() === title.toLowerCase());
  const missing = preview?.items.filter(item => !item.target || item.status === "unavailable").length;
  const guard = typeof preview?.guard === "string" && preview.guard.trim() ? preview.guard : "";
  const canSave = !busy && !!title && !duplicate && !!guard && missing === 0;
  return <div className="ms-review">
    <strong>{row.name}</strong>
    <small className="ms-created">Reviewer · <Timestamp value={row.created_at} /> · {row.count} 条记忆</small>
    <p className="ms-review-reason">{row.reason}</p>
    {children}
    {preview && (!!missing
      ? <p role="alert" className="pm-error">{missing} 条原记忆已清除或无法读取，暂时无法保存整组快照。</p>
      : !guard && <p role="alert" className="pm-error">预览信息不完整，请刷新预览后再保存。</p>)}
    <label className="sc-field">快照名称
      <input type="text" className="sc-input" value={name} disabled={busy} onChange={e => setName(e.target.value)}
        aria-invalid={duplicate} />
    </label>
    {duplicate && <p role="alert" className="pm-error">已存在同名快照，请换个名称。</p>}
    <div className="pm-actions">
      <button type="button" className="sc-button" disabled={busy} onClick={() => dismiss(row)}>忽略建议</button>
      <button type="button" className="sc-button sc-primary" disabled={!canSave}
        onClick={() => accept(title, guard)}>保存为快照</button>
    </div>
  </div>;
}
