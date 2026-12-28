import { useEffect, useState } from "react";
import { rpc } from "../api";
import type { Team } from "../teamTypes";
import { teamIsActive } from "../teamConversationModel";
import { readBranchPlan, readBranchProgress } from "./branchTask";
import { progressRows } from "./branchProgressModel";
import type { Preview } from "./MemoryBranchesEditor";

export type BranchTask = { id: string; name: string; branch: string; count: number; status: string; peer: boolean };

export async function inspectDraftTask(token: string, workspace: string, task: BranchTask, signal: AbortSignal) {
  const { team } = await rpc<{ team: Team }>(token, "teams/inspect", { workspace, id: task.id }, signal);
  signal.throwIfAborted();
  const plan = team?.id === task.id && readBranchPlan(team.goal);
  if (!plan || team.archived || plan.branch !== task.branch || plan.notes.length !== task.count || plan.peer !== task.peer)
    throw new Error("起草任务已变化或归档，请刷新分支列表。");
  return { team, plan };
}

type Summary = { label: string; count: number; running: boolean; issues: string[] };
async function compare(token: string, preview: Preview, task: BranchTask, signal: AbortSignal): Promise<Summary> {
  const workspace = preview.items[0].workspace;
  const { team, plan } = await inspectDraftTask(token, workspace, task, signal);
  const data = await readBranchProgress(token, workspace, team, plan, signal);
  const rows = progressRows(team, data, plan);
  const selected = new Map(preview.items.map(item => [item.current.id, item]));
  let count = 0;
  const issues: string[] = [];
  for (const row of rows) {
    const item = selected.get(row.note.id);
    const included = row.drafts.filter(d => d.draft.merged_version === undefined);
    if (included.length) {
      if (!item || item.current_version !== row.note.current_version || included.some(({ draft }) =>
        !item.proposals.some(p => p.id === draft.id && p.versions[0].version === draft.versions[0].version &&
          p.versions[0].updated_at === draft.versions[0].updated_at))) throw new Error("稿件已变化");
      count++;
    }
    if (!included.length || ["revise", "pending", "blocked"].includes(row.status))
      issues.push(row.title + " · " + row.label + (!included.length ? "（本次未含该团队投稿）" : ""));
  }
  return { label: team.name, running: teamIsActive(team), count, issues };
}

// Only teams that actually authored a proposal in the preview are relevant.
// Never associate a previous task using the same branch name by name alone.
export function BranchCoverage({ token, preview, tasks, incomplete, disabled }: {
  token: string; preview: Preview; tasks: BranchTask[]; incomplete: boolean; disabled: boolean;
}) {
  const [reports, setReports] = useState<Map<string, Summary | null>>(new Map());
  const [revision, refresh] = useState(0);
  const authors = new Set(preview.items.flatMap(item => item.proposals.flatMap(p => {
    const source = p.versions.at(-1);
    return source?.branch === preview.name && source.actor?.kind === "agent" && source.actor.team_id
      ? [source.actor.team_id] : [];
  })));
  const groups = tasks.filter(t => authors.has(t.id) && t.branch === preview.name);
  useEffect(() => {
    const check = new AbortController();
    setReports(new Map());
    void (async () => {
      for (const task of groups) {
        let report: Summary | null;
        try { report = await compare(token, preview, task, check.signal); } catch { report = null; }
        if (check.signal.aborted) return;
        setReports(old => new Map(old).set(task.id, report));
      }
    })();
    return () => check.abort();
  }, [token, preview, tasks, revision]);

  if (!groups.length && !(authors.size && incomplete)) return null;
  return <section className="mb-coverage" aria-label="核对团队投稿">
    <div className="pm-heading"><strong>团队投稿范围</strong>
      {!!groups.length && <button type="button" className="sc-button" disabled={disabled || reports.size < groups.length}
        onClick={() => refresh(n => n + 1)}>重新核对投稿</button>}</div>
    {incomplete && <p className="mp-warning">部分团队的起草清单暂时无法核对。</p>}
    {groups.map(task => {
      const report = reports.get(task.id);
      return <div key={task.id} title={task.id}>
        <strong>{report?.label || task.name} · {task.id.slice(0, 8)}</strong>
        {report ? <>
          <span> · 本次包含 {report.count}/{task.count} 条计划记忆的投稿</span>
          {report.running && <p className="mp-warning">团队仍在执行，后续可能有新稿。</p>}
          {report.issues.map((issue, i) => <p className="mp-warning" key={i}>{issue}</p>)}
        </> : report === null ? <p className="mp-warning">无法核对当前投稿，请刷新分支预览。</p> : <span> · 正在核对投稿…</span>}
      </div>;
    })}
    <p className="mp-credit">本次只合并下方清单中的稿件。想等其他记忆一起发布，可以先返回编辑。</p>
  </section>;
}
