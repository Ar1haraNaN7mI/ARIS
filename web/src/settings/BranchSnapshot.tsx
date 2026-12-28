import { useEffect, useRef, useState } from "react";
import { errorText, rpc } from "../api";
import type { Milestone } from "./MemoryMilestones";
import type { Preview } from "./MemoryBranchesEditor";

// Capture the official heads from this exact preview. Publication is a
// separate user action and must still pass its own branch guard afterwards.
export function BranchSnapshot({ token, preview, finish }: {
  token: string; preview: Preview; finish: (name?: string) => void;
}) {
  const [name, setName] = useState(preview.name + " · 合并前");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef<AbortController | null>(null);
  useEffect(() => () => { pending.current?.abort(); }, []);

  async function save() {
    const title = name.trim();
    if (!title || pending.current) return;
    const request = pending.current = new AbortController();
    const signal = request.signal;
    setBusy(true);
    setError("");
    try {
      const workspace = preview.items[0]?.workspace;
      if (!workspace || preview.items.some(item => item.workspace !== workspace))
        throw new Error("项目目录已变化，请刷新分支预览。");
      const entries = preview.items.map(({ current: { id, updated_at } }) => ({ id, updated_at }));
      const reply = await rpc<{ workspace: string; milestone: Milestone }>(token,
        "projectMemory/createMilestone", { workspace, name: title, entries }, signal);
      signal.throwIfAborted();
      const mark = reply?.milestone;
      if (reply?.workspace !== workspace || !mark || typeof mark.id !== "string" || !mark.id.trim() ||
          mark.name !== title || mark.count !== entries.length || !Number.isFinite(Date.parse(mark.created_at)))
        throw new Error("未能核对保存结果，请先到项目快照查看。");
      finish(mark.name);
    } catch (failure) {
      if (!signal.aborted) setError(errorText(failure));
    } finally {
      if (!signal.aborted) setBusy(false);
      pending.current = null;
    }
  }

  return <div className="pm-conflict">
    <label className="sc-field">合并前快照名称
      <input autoFocus className="sc-input" value={name} disabled={busy}
        onChange={e => { setName(e.target.value); setError(""); }} />
    </label>
    <p>仅保存清单中 {preview.items.length} 条记忆的当前正式版。稍后可从「项目快照」一起恢复。</p>
    {error && <p role="alert" className="pm-error">{error}</p>}
    <div className="pm-actions">
      <button type="button" className="sc-button" disabled={busy} onClick={() => finish()}>取消保存</button>
      <button type="button" className="sc-button sc-primary" disabled={busy || !name.trim()}
        onClick={() => void save()}>{busy ? "正在保存…" : "保存快照"}</button>
    </div>
  </div>;
}
