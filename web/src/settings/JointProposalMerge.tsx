import { useEffect, useRef, useState } from "react";
import { errorText, rpc } from "../api";
import type { Entry, Snapshot } from "./ProjectMemory";
import type { Proposal, Proposals } from "./ProposalDraft";
import { ProposalComparison, Submission, type TextFields } from "./ProposalComparison";
import { JointProposalEditor, type JointPreview } from "./JointProposalEditor";
import { sameSubmitter } from "./mergeReviewUsage";
import "./JointProposalMerge.css";

type Props = {
  token: string; view: Proposals; busy: boolean; retryRequired: boolean;
  onPending: (phase?: "preview" | "save") => void;
  onError: (message: string) => void; onExit: () => void;
  onMerged: (snapshot: Snapshot, entry: Entry, name: string) => void;
};

function selection(view: Proposals, proposals: Proposal[]) {
  return {
    id: view.current.id, updated_at: view.current.updated_at,
    picks: proposals.map(item => ({ proposal_id: item.id, version: item.versions[0].version })),
  };
}

// A read of the full panel may bring in a newer submission. Only the official
// note and the exact selected heads belong to the pending confirmation.
function matches(view: Proposals, selected: Proposal[], preview: JointPreview) {
  const current = preview?.current;
  if (preview?.workspace !== view.workspace || current?.id !== view.current.id ||
    current.updated_at !== view.current.updated_at || preview.current_version !== view.current_version ||
    current.title !== view.current.title || current.content !== view.current.content ||
    !Array.isArray(preview.proposals) || preview.proposals.length !== selected.length) return false;
  const byId = new Map(preview.proposals.map(item => [item?.id, item]));
  return byId.size === selected.length && selected.every(item => {
    const expected = item.versions[0];
    const other = byId.get(item.id);
    const latest = other?.versions?.[0];
    return other?.base_version === item.base_version && other.name === item.name &&
      latest?.version === expected.version && latest.updated_at === expected.updated_at &&
      latest.title === expected.title && latest.content === expected.content &&
      sameSubmitter(latest.actor, expected.actor);
  });
}

function validParts(preview: JointPreview) {
  const ids = new Set(preview.proposals.map(p => p.id));
  return [preview.title, preview.content].every(parts => Array.isArray(parts) && parts.length &&
    parts.every(part => typeof part?.text === "string" && Array.isArray(part.choices) &&
      part.choices.every(choice => typeof choice?.text === "string" && Array.isArray(choice.proposal_ids) &&
        choice.proposal_ids.length && choice.proposal_ids.every(id => ids.has(id)))));
}

export function JointProposalMerge({ token, view, busy, retryRequired, onPending, onError, onExit, onMerged }: Props) {
  const [ids, setIds] = useState<Set<string>>(() => new Set());
  const [preview, setPreview] = useState<JointPreview>();
  const [previous, setPrevious] = useState<TextFields>();
  const [epoch, setEpoch] = useState(0);
  const request = useRef<AbortController | null>(null);
  useEffect(() => () => request.current?.abort(), []);

  const selected = view.proposals.filter(p => ids.has(p.id));
  const ready = selected.length >= 2 && !busy && !retryRequired;
  const stale = !!preview && !matches(view, selected, preview);

  async function send(action: "preview" | "save", text?: TextFields) {
    if (!ready || request.current || (action === "save" && (!preview || stale || !text))) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    onPending(action);
    try {
      if (action === "preview") {
        const result = await rpc<JointPreview>(token, "projectMemory/previewProposals", selection(view, selected), signal);
        if (signal.aborted) return;
        if (!matches(view, selected, result) || !validParts(result))
          throw new Error("预览与所选稿次不一致，请刷新备选方案。");
        if (text) setPrevious(text);
        setEpoch(version => version + 1);
        setPreview(result);
      } else if (preview && text) {
        const payload = { ...selection(preview, preview.proposals), title: text.title.trim(), content: text.content, confirm: true };
        const result = await rpc<Snapshot & { entry: Entry }>(token, "projectMemory/mergeProposals", payload, signal);
        if (signal.aborted) return;
        const entry = result?.entry;
        if (result?.workspace !== view.workspace || entry?.id !== payload.id || !entry.updated_at ||
          entry.updated_at === payload.updated_at || entry.title !== payload.title || entry.content !== payload.content ||
          !result.entries?.some(item => item.id === payload.id && item.updated_at === entry.updated_at))
          throw new Error("合并回执与当前记忆不一致，请刷新后查看正式版。");
        onMerged(result, entry, preview.proposals.map(p => p.name).join("、"));
      }
    } catch (failure) {
      if (!signal.aborted) onError(errorText(failure) || "请刷新方案后重新核对。");
    } finally {
      if (!signal.aborted) { request.current = null; onPending(); }
    }
  }

  if (preview) return <JointProposalEditor key={epoch} token={token} preview={preview} previous={previous}
    busy={busy} stale={stale} canPreview={ready && selected.length === preview.proposals.length}
    onRefresh={text => void send("preview", text)} onConfirm={text => void send("save", text)}
    onChoose={text => { setPrevious(text); setPreview(undefined); }} />;

  return <div className="mp-review jp-panel">
    <div className="mp-tools">
      <strong>合并多个方案</strong><span>至少选择两份 · 已选 {selected.length} 份</span>
    </div>
    <div className="jp-picks" role="group" aria-label="选择要合并的方案">
      {view.proposals.map(item => {
        const latest = item.versions[0];
        return <div key={item.id} className="jp-pick" data-selected={ids.has(item.id)}>
          <label>
            <input type="checkbox" checked={ids.has(item.id)} disabled={busy} aria-label={"选择方案 · " + item.name}
              onChange={event => {
                const next = new Set(ids);
                if (event.currentTarget.checked) next.add(item.id);
                else next.delete(item.id);
                setIds(next);
              }} />
            <strong>{item.name} · 第 {latest.version} 稿</strong>
            <span className="mp-credit">起草于 v{item.base_version}</span>
          </label>
          <Submission version={latest} scope={{ token, workspace: view.workspace, memoryId: view.current.id,
            proposalId: item.id, disabled: busy, pendingVersions: item.versions }} />
          <details><summary>对照正式版</summary>
            <ProposalComparison before={view.current} after={latest} labels={["当前正式版", item.name]} />
          </details>
        </div>;
      })}
    </div>
    {view.proposals.length < 2 && <p className="mp-warning">当前可选方案不足两份，请返回备选方案。</p>}
    {previous && <details><summary>查看之前的合并稿</summary><p>{previous.title}</p><p>{previous.content}</p></details>}
    <div className="pm-actions">
      <button type="button" className="sc-button" disabled={busy} onClick={onExit}>退出合并</button>
      <button type="button" className="sc-button sc-primary" disabled={!ready}
        onClick={() => void send("preview")}>预览所选方案</button>
    </div>
  </div>;
}
