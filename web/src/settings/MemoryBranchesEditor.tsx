import { useState } from "react";
import { ArrowLeftIcon, ReloadIcon } from "@radix-ui/react-icons";
import { JointProposalEditor, resolveJoint, type JointDraft, type JointPreview } from "./JointProposalEditor";
import { BranchCoverage, type BranchTask } from "./BranchCoverage";
import { BranchSnapshot } from "./BranchSnapshot";
import { Timestamp } from "./MergedProposalSources";
import { ProposalComparison, type TextFields } from "./ProposalComparison";
import type { Entry } from "./ProjectMemory";

export type Preview = { name: string; guard: string; items: JointPreview[] };
export type Resolution = TextFields & { id: string };
export type Before = { selected: string; drafts: Map<string, TextFields> };
type Props = {
  token: string; entries: Entry[]; preview: Preview; previous?: Before; busy: boolean; stale: boolean;
  tasks: BranchTask[] | null; incomplete: boolean;
  onBack: () => void; onRefresh: (before: Before) => void; onMerge: (entries: Resolution[]) => void;
};

const noTasks: BranchTask[] = [];

function plan(items: JointPreview[], drafts: Map<string, JointDraft>, entries: Entry[]) {
  const members = new Set(items.map(item => item.current.id));
  // Reserve only the titles outside the branch. Its own notes may swap names.
  const titles = new Set(entries.filter(note => !members.has(note.id)).map(note => note.title.toLowerCase()));
  const duplicates = new Set<string>();
  const rows = items.map(item => {
    const id = item.current.id;
    const { text, unresolved, unchanged, valid } = resolveJoint(item, drafts.get(id));
    const name = text.title.trim().toLowerCase();
    if (titles.has(name)) duplicates.add(name);
    titles.add(name);
    return { id, item, text, name, unresolved, unchanged, valid };
  });
  return rows.map(row => ({ ...row, issue: row.unresolved ? row.unresolved + " 处冲突"
    : row.unchanged ? "无改动" : !row.valid ? "标题或内容为空" : duplicates.has(row.name) ? "标题重复" : "" }));
}

export function MemoryBranchesEditor({ token, entries, preview, previous, busy, stale, onBack, onRefresh, onMerge, tasks, incomplete }: Props) {
  const [drafts, setDrafts] = useState(new Map<string, JointDraft>());
  const [selected, setSelected] = useState(previous?.selected);
  const [step, setStep] = useState<"edit" | "exit" | "confirm" | "snapshot">("edit");
  const [saved, setSaved] = useState("");
  const rows = plan(preview.items, drafts, entries);
  const { id, item, issue } = rows.find(row => row.id === selected) ?? rows[0];
  const count = rows.length;
  const proposals = rows.reduce((sum, row) => sum + row.item.proposals.length, 0);
  const ready = rows.filter(row => !row.issue).length;
  const disabled = busy || stale || ready !== count;
  const removed = [...previous?.drafts ?? []].filter(([key]) => !rows.some(row => row.id === key));

  function refresh() {
    const saved = new Map(previous?.drafts);
    // Reapplying a fragment index to a new version can select unrelated text.
    // Keep complete drafts only, including notes that have left the branch.
    for (const row of rows) {
      if (drafts.has(row.id) || !saved.has(row.id)) saved.set(row.id, row.text);
    }
    setStep("edit");
    onRefresh({ selected: id, drafts: saved });
  }

  if (step === "exit") return <div className="pm-conflict">
    <strong>返回后将清除本次合并草稿。正式记忆和已提交的方案会保留。</strong>
    <div className="pm-actions">
      <button type="button" className="sc-button" onClick={() => setStep("edit")}>继续编辑</button>
      <button type="button" className="sc-button sc-danger" onClick={onBack}>放弃草稿并返回</button>
    </div>
  </div>;

  if ((step === "confirm" || step === "snapshot") && !stale) return <>
    <h3>合并分支「{preview.name}」</h3>
    <p>以下 {count} 条记忆将一起更新，每条新增一个正式版本。{proposals} 份方案将随版本留档，其他分支保持原样。</p>
    <BranchCoverage token={token} tasks={tasks ?? noTasks} incomplete={incomplete || !tasks} preview={preview} disabled={busy} />
    {rows.map(row => <details key={row.id}>
      <summary>{row.item.current.title} · v{row.item.current_version} → {row.text.title.trim()}</summary>
      <ProposalComparison before={row.item.current} after={{ ...row.text, title: row.text.title.trim() }}
        labels={["当前正式版", "即将发布"]} />
    </details>)}
    {saved && <p role="status" className="mp-credit">已保存「{saved}」，可在项目快照中恢复合并前的版本。</p>}
    {step === "snapshot" ? <BranchSnapshot token={token} preview={preview} finish={name => {
      if (name) setSaved(name);
      setStep("confirm");
    }} /> : <div className="pm-actions">
      <button type="button" className="sc-button" disabled={busy} onClick={() => setStep("edit")}>返回编辑</button>
      {!saved && <button type="button" className="sc-button" disabled={busy} onClick={() => setStep("snapshot")}>
        保存合并前快照
      </button>}
      <button type="button" className="sc-button sc-primary" disabled={disabled}
        onClick={() => onMerge(rows.map(row => ({ id: row.id, title: row.text.title.trim(), content: row.text.content })))}>
        {busy ? "合并中…" : "确认合并 " + count + " 条记忆"}
      </button>
    </div>}
  </>;

  return <>
    <div className="pm-heading pm-main-heading">
      <div><h3>{preview.name}</h3><span>{count} 条记忆 · {proposals} 份方案 · 可合并 {ready}/{count}</span></div>
      <button type="button" className="sc-button" disabled={busy} onClick={() =>
        drafts.size || previous ? setStep("exit") : onBack()}><ArrowLeftIcon />返回分支列表</button>
      <button type="button" className="sc-button" disabled={busy} onClick={refresh}><ReloadIcon />刷新预览</button>
    </div>
    {stale && <p className="mp-warning">请刷新预览后再合并。当前草稿会保留，供你逐项核对。</p>}
    {previous && <p className="mp-credit">已重新预览。可在各字段查看并沿用上次的草稿。</p>}
    {removed.map(([key, draft]) => <details key={key}><summary>已移出分支 · {draft.title}</summary>
      <p className="jp-text">{draft.content}</p></details>)}
    <div className="mb-members" role="group" aria-label="分支中的记忆">
      {rows.map(row => <button key={row.id} type="button" aria-pressed={row.id === id}
        aria-label={row.item.current.title + " " + (row.issue || "可合并")}
        onClick={() => setSelected(row.id)}>
        <strong>{row.item.current.title}</strong>
        <span className={row.issue ? "mp-warning" : ""}>{row.issue || "可合并"}</span>
      </button>)}
    </div>
    <section aria-label={"核对记忆 · " + item.current.title}>
      <strong>{item.current.title}</strong>
      <span className="mp-credit">正式版 · {item.current.source === "user" ? "用户" : item.current.source === "agent"
        ? "智能体" : item.current.source === "admin" ? "管理员" : item.current.source} · <Timestamp value={item.current.updated_at} /></span>
      {issue === "标题重复" && <span className="mp-warning">合并后存在同名记忆，请修改标题。</span>}
      {issue === "标题或内容为空" && <span className="mp-warning">请填写合并后的标题和内容。</span>}
      <JointProposalEditor key={id} token={token} preview={item} previous={previous?.drafts.get(id)}
        busy={busy} stale={stale} branch={{ draft: drafts.get(id) ?? {},
          change: draft => setDrafts(old => new Map(old).set(id, draft)) }} />
    </section>
    <div className="pm-actions">
      <span>每条记忆都需要有改动，分支内的方案将一起合并。</span>
      <button type="button" className="sc-button sc-primary" disabled={disabled}
        onClick={() => setStep("confirm")}>核对合并清单</button>
    </div>
  </>;
}
