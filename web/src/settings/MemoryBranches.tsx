import { useContext, useEffect, useRef, useState } from "react";
import { ArrowLeftIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { hasText } from "../peerSources";
import { statusLabels } from "../teamTypes";
import { BranchTeamDraft } from "./BranchTeamDraft";
import { inspectDraftTask, type BranchTask as Task } from "./BranchCoverage";
import { MemoryNavigation } from "./MemoryNavigation";
import { MemoryBranchesEditor, type Before, type Preview, type Resolution } from "./MemoryBranchesEditor";
import type { BranchLink } from "./memoryOrigins";
import type { Entry, Snapshot } from "./ProjectMemory";
import "./JointProposalMerge.css";
import "./MemoryBranches.css";

type Branch = { name: string; count: number; proposals: number; deleted: number };
type Receipt = { name: string; batch: string; entries: Entry[] };
type Props = {
  token: string; workspace: string; entries: Entry[]; onBack: () => void;
  onUpdate: (snapshot: Snapshot) => void; onHistory: (link: BranchLink) => void;
};
const mismatch = "分支记录与当前项目不一致，请刷新后重试。";
const positive = (value: number) => Number.isSafeInteger(value) && value > 0;
const note = (e: Entry) => hasText(e?.id) && hasText(e.title) && hasText(e.content) && hasText(e.source) && hasText(e.updated_at);

function checkList(rows: Branch[]) {
  if (!Array.isArray(rows) || rows.some(row => !hasText(row?.name) || row.name !== row.name.trim() ||
      !positive(row.count) || !positive(row.proposals) || row.proposals < row.count ||
      !Number.isSafeInteger(row.deleted) || row.deleted < 0 || row.deleted > row.count) ||
      new Set(rows.map(row => row.name)).size !== rows.length) throw new Error(mismatch);
  return rows;
}

// Tasks describe a requested scope. They can exist before any draft, and
// several teams can reuse a branch name. Keep this index separate from drafts.
function checkTasks(tasks?: Task[]) {
  if (tasks === undefined) return [];
  if (!Array.isArray(tasks) || tasks.some(row => !hasText(row?.id) || row.id.trim() !== row.id ||
      !hasText(row.name) || !hasText(row.branch) || row.branch.trim() !== row.branch ||
      !positive(row.count) || !hasText(row.status) || !Object.hasOwn(statusLabels, row.status) ||
      typeof row.peer !== "boolean") || new Set(tasks.map(t => t.id)).size !== tasks.length) return null;
  return tasks;
}

function checkPreview(workspace: string, row: Branch, preview: Preview) {
  const invalid = "分支的记忆或方案与清单不一致，请刷新后重新核对。";
  if (preview?.name !== row.name || !hasText(preview.guard) || !Array.isArray(preview.items) ||
      preview.items.length !== row.count) throw new Error(invalid);
  const ids = new Set<string>();
  let count = 0;
  for (const item of preview.items) {
    // The service scopes the whole preview, not each nested JointPreview.
    if (!note(item?.current) || ids.has(item.current.id) || !positive(item.current_version) ||
        (item.workspace !== undefined && item.workspace !== workspace) ||
        !Array.isArray(item.proposals) || !item.proposals.length) throw new Error(invalid);
    ids.add(item.current.id);
    const drafts = new Set<string>();
    for (const draft of item.proposals) {
      const latest = draft?.versions?.[0];
      if (!hasText(draft?.id) || drafts.has(draft.id) || draft.branch !== row.name || !hasText(draft.name) ||
          !positive(draft.base_version) || !positive(latest?.version) || !hasText(latest?.updated_at) ||
          (latest.branch !== undefined && latest.branch !== row.name) ||
          !hasText(latest.title) || !hasText(latest.content) || !hasText(latest.actor?.kind) ||
          !hasText(latest.actor.via)) throw new Error(invalid);
      drafts.add(draft.id);
    }
    count += drafts.size;
    for (const parts of [item.title, item.content]) {
      if (!Array.isArray(parts) || !parts.length || parts.some(part => typeof part?.text !== "string" ||
          !Array.isArray(part.choices) || part.choices.some(choice => typeof choice?.text !== "string" ||
            !Array.isArray(choice.proposal_ids) || !choice.proposal_ids.length ||
            choice.proposal_ids.some(id => !drafts.has(id))))) throw new Error(invalid);
    }
  }
  if (count !== row.proposals) throw new Error(invalid);
  return { ...preview, items: preview.items.map(item => ({ ...item, workspace })) };
}

function contains(snapshot: Snapshot, expected: Entry[]) {
  if (!Array.isArray(snapshot.entries) || !snapshot.entries.every(note)) return false;
  const all = new Map(snapshot.entries.map(row => [row.id, row]));
  return all.size === snapshot.entries.length && expected.every(entry => {
    const current = all.get(entry.id);
    return current?.updated_at === entry.updated_at && current.source === entry.source &&
      current.title === entry.title && current.content === entry.content;
  });
}

function validReceipt(result: Snapshot & { branch: Receipt }, preview: Preview, entries: Resolution[]) {
  const receipt = result.branch;
  if (receipt?.name !== preview.name || !hasText(receipt.batch) || !Array.isArray(receipt.entries) ||
      receipt.entries.length !== entries.length || !receipt.entries.every(note) ||
      !contains(result, receipt.entries)) return false;
  const published = new Map(receipt.entries.map(row => [row.id, row]));
  return entries.every(({ id, title, content }, i) => {
    const entry = published.get(id);
    return entry?.source === "user" && entry.title === title && entry.content === content &&
      entry.updated_at !== preview.items[i].current.updated_at;
  });
}

export function MemoryBranches(props: Props) {
  return <Branches key={JSON.stringify([props.token, props.workspace])} {...props} />;
}

function Branches({ token, workspace, entries, onUpdate, onHistory, onBack }: Props) {
  const navigation = useContext(MemoryNavigation);
  const [list, setList] = useState<Branch[]>();
  const [tasks, setTasks] = useState<Task[] | null>([]);
  const [incomplete, setIncomplete] = useState(false);
  const [view, setView] = useState<{ preview: Preview; previous?: Before }>();
  const [receipt, setReceipt] = useState<Receipt>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);

  async function run(action: (signal: AbortSignal) => Promise<void>) {
    if (request.current) return;
    const controller = request.current = new AbortController();
    setBusy(true);
    setError("");
    try {
      await action(controller.signal);
    } catch (err) {
      if (!controller.signal.aborted) setError(errorText(err) || mismatch);
    } finally {
      if (request.current === controller) {
        request.current = null;
        setBusy(false);
      }
    }
  }
  async function send<T>(method: string, signal: AbortSignal, payload = {}) {
    signal.throwIfAborted();
    const result = await rpc<T & { workspace: string }>(token, "projectMemory/" + method, { workspace, ...payload }, signal);
    signal.throwIfAborted();
    if (result?.workspace !== workspace) throw new Error(mismatch);
    return result;
  }
  async function read(signal: AbortSignal) {
    setTasks([]);
    setIncomplete(false);
    const result = await send<{ branches: Branch[]; tasks?: Task[]; tasks_incomplete?: boolean }>("branches", signal);
    const rows = checkList(result.branches);
    setTasks(checkTasks(result.tasks));
    setIncomplete(result.tasks_incomplete === true);
    setList(rows);
    return rows;
  }
  function reload() {
    setReceipt(undefined);
    void run(async signal => { await read(signal); });
  }
  useEffect(() => {
    reload();
    return () => { request.current?.abort(); request.current = null; };
  }, []);

  function openTask(task: Task) {
    if (!navigation || navigation.busy) return;
    void run(async signal => {
      const { team } = await inspectDraftTask(token, workspace, task, signal);
      await navigation.open(token, workspace, { kind: "team", id: team.id, origin: {} }, undefined, signal);
    });
  }

  function open(name: string, previous?: Before) {
    void run(async signal => {
      const rows = previous ? await read(signal) : list;
      const row = rows?.find(item => item.name === name);
      if (!row) throw new Error("已找不到此分支，请返回列表查看最新状态。");
      if (row.deleted) throw new Error("请先从时间线恢复分支内已删除的记忆。");
      const result = await send<{ preview: Preview }>("previewBranch", signal, { name });
      const preview = checkPreview(workspace, row, result.preview);
      if (previous) {
        // An unrelated note may now occupy a title. Re-read before checking
        // the full set of final names, keeping all old drafts on read failure.
        const snapshot = await send<Snapshot>("list", signal);
        if (!contains(snapshot, preview.items.map(item => item.current)))
          throw new Error("核对期间正式记忆有变动，请重新刷新预览。");
        onUpdate(snapshot);
      }
      setView({ preview, previous });
      setReceipt(undefined);
    });
  }

  function merge(entries: Resolution[]) {
    if (!view || error) return;
    const { name, guard } = view.preview;
    void run(async signal => {
      const result = await send<Snapshot & { branch: Receipt }>("mergeBranch", signal,
        { name, guard, entries, confirm: true });
      if (!validReceipt(result, view.preview, entries))
        throw new Error("合并回执与清单不一致，请先核对正式记忆。");
      onUpdate(result);
      setList(list?.filter(item => item.name !== name));
      setReceipt(result.branch);
      setView(undefined);
    });
  }

  const labels = new Set<string>();
  const repeated = new Set<string>();
  const taskKey = (task: Task) => JSON.stringify([task.branch, task.name]);
  for (const task of tasks ?? []) {
    if (labels.has(taskKey(task))) repeated.add(taskKey(task));
    labels.add(taskKey(task));
  }
  const taskLabel = (task: Task) => task.name + (repeated.has(taskKey(task)) ? " · " + task.id.slice(0, 8) : "");

  return <section className="sc-section pm-section mp-panel mb-panel" aria-label="记忆分支" aria-busy={busy}>
    {error && <div role="alert" className="pm-error">{error}</div>}
    {view ? <MemoryBranchesEditor key={view.preview.guard} token={token} entries={entries} preview={view.preview}
      tasks={tasks} incomplete={incomplete} previous={view.previous} busy={busy} stale={!!error} onMerge={merge}
      onRefresh={before => open(view.preview.name, before)}
      onBack={() => { setView(undefined); reload(); }} /> : <>
      <div className="pm-heading pm-main-heading">
        <div><h3>记忆分支</h3><span className="pm-path" title={workspace}>{workspace}</span></div>
        <button type="button" className="sc-button" onClick={onBack}><ArrowLeftIcon />返回项目记忆</button>
        <button type="button" className="sc-icon-button" disabled={busy} aria-label="刷新分支列表"
          title="刷新分支列表" onClick={reload}><ReloadIcon /></button>
      </div>
      <p className="sc-description">打开各条记忆的「备选方案」，填写相同的分支名。不同智能体提交的方案会汇集在这里，供你一起核对和合并。</p>
      {list && <BranchTeamDraft token={token} workspace={workspace} entries={entries} names={list.map(row => row.name)} disabled={busy} />}
      {receipt && <div className="pm-notice" role="status">
        已合并「{receipt.name}」的 {receipt.entries.length} 条记忆。
        <button type="button" className="sc-button" disabled={busy} onClick={() => onHistory({
          name: receipt.name, batch: receipt.batch, stamps: receipt.entries.map(({ id, updated_at }) => ({ id, updated_at })),
        })}>查看本次合并</button>
      </div>}
      {busy && <p role="status">正在读取记忆分支…</p>}
      {tasks === null && <p role="alert" className="mp-warning">未能核对团队起草任务，请刷新分支列表。</p>}
      {tasks && incomplete && <p role="status" className="mp-warning">部分起草任务暂时无法读取，请刷新分支列表。</p>}
      {!!tasks?.length && <section className="mb-tasks" aria-label="团队起草任务">
        <h4>团队起草任务</h4>
        <div className="mb-task-list">
          {tasks.map(task => <div className="mb-row" key={task.id}>
            <div>
              <strong>{task.branch}</strong>
              <span className="mp-credit" title={task.id}>{taskLabel(task)}</span>
              <span className="mp-credit">计划 {task.count} 条记忆 · {task.peer ? "交叉审阅" : "仅起草"} · 团队{statusLabels[task.status]}</span>
            </div>
            {navigation && <button className="sc-button" type="button" disabled={busy || navigation.busy}
              aria-label={"查看起草进度 · " + task.branch + " · " + taskLabel(task)}
              onClick={() => openTask(task)}>查看起草进度</button>}
          </div>)}
        </div>
      </section>}
      {!!tasks?.length && !!list?.length && <h4>待合并分支</h4>}
      {!busy && !error && list?.length === 0 && <p className="mp-credit">当前没有待合并的分支。</p>}
      {list?.map(row => <div key={row.name} className="mb-row">
        <div><strong>{row.name}</strong><span className="mp-credit">{row.count} 条记忆 · {row.proposals} 份方案</span>
          {!!row.deleted && <span className="mp-warning">{row.deleted} 条记忆已删除，请先从时间线恢复。</span>}
        </div>
        <button type="button" className="sc-button" disabled={busy || !!row.deleted}
          aria-label={"预览分支 · " + row.name} onClick={() => open(row.name)}>预览分支</button>
      </div>)}
    </>}
  </section>;
}
