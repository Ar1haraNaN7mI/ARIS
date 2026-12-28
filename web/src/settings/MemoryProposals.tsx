import { useEffect, useRef, useState } from "react";
import { ArrowLeftIcon, MixIcon, Pencil1Icon, PlusIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { ProposalComparison, ProposalHistory, Submission } from "./ProposalComparison";
import { branchChange, ProposalDraft, startDraft, type Draft, type Proposal, type Proposals } from "./ProposalDraft";
import { JointProposalMerge } from "./JointProposalMerge";
import { RefreshProposals } from "./AuthorRequestPanel";
import type { Entry, Snapshot } from "./ProjectMemory";

export type ProposalTarget = {
  id: string; version: number; base_version: number; updated_at: string;
  current_version: number; current_updated_at: string;
};

type Props = {
  token: string; workspace: string; id: string;
  target?: ProposalTarget;
  onChange: (current: Entry, count: number) => void;
  onMerged: (snapshot: Snapshot, entry: Entry, name: string) => void;
  onBack: () => void;
};

function Review({ view, proposal, busy, edit, token, workspace }: {
  token: string; workspace: string;
  view: Proposals; proposal: Proposal; busy: boolean; edit: (draft: Draft) => void;
}) {
  const [against, setAgainst] = useState("current");
  const latest = proposal.versions[0];
  const scope = { token, workspace, memoryId: view.current.id, proposalId: proposal.id, disabled: busy,
    pendingVersions: proposal.versions, draft: proposal, stamp: view.current.updated_at };
  const options = [
    { key: "current", label: "当前正式版 v" + view.current_version, text: view.current },
    { key: "base", label: "起草时原版 v" + proposal.base_version, text: proposal.base },
    ...view.proposals.filter(item => item !== proposal).map(item => ({
      key: "other:" + item.id, label: item.name + " · 第 " + item.versions[0].version + " 稿", text: item.versions[0],
    })),
  ];
  const compared = options.find(item => item.key === against) ?? options[0];
  return <div className="mp-review">
    <div className="mp-tools">
      <strong>{proposal.name} · 第 {latest.version} 稿</strong>
      {(proposal.branch ?? latest.branch) && <span className="mp-branch-tag">分支 · {proposal.branch ?? latest.branch}</span>}
      <span>起草于 v{proposal.base_version}</span>
      {!!proposal.preview.conflicts.length && <span className="mp-warning">合并时需处理冲突</span>}
    </div>
    <Submission version={latest} scope={scope} />
    <label className="mp-tools">对照
      <select className="sc-input" aria-label="选择对照版本" value={compared.key} onChange={e => setAgainst(e.target.value)}>
        {options.map(item => <option key={item.key} value={item.key}>{item.label}</option>)}
      </select>
    </label>
    <ProposalComparison before={compared.text} after={latest} labels={[compared.label, proposal.name]} />
    <ProposalHistory versions={proposal.versions} baseline={proposal.base} label={"起草时原版 v" + proposal.base_version} scope={scope} />
    <div className="pm-actions">
      <button type="button" className="sc-button sc-danger" disabled={busy}
        onClick={() => edit(startDraft(view, proposal, "discardProposal"))}>放弃方案</button>
      <button type="button" className="sc-button" disabled={busy}
        onClick={() => edit(startDraft(view, proposal))}><Pencil1Icon />编辑方案</button>
      <button type="button" className="sc-button sc-primary" disabled={busy}
        onClick={() => edit(startDraft(view, proposal, "mergeProposal"))}>预览合并</button>
    </div>
  </div>;
}

function payload(workspace: string, id: string, draft: Draft) {
  const { proposal_id, version, updated_at, action, name, title, content } = draft;
  const identity = proposal_id ? { id, proposal_id, version } : { id };
  if (action === "discardProposal") return { ...identity, confirm: true };
  const text = { ...identity, updated_at, title: title.trim(), content };
  if (action === "mergeProposal") return { ...text, confirm: true };
  const branch = branchChange(draft);
  return { ...text, workspace, name: name.trim(), ...(branch !== undefined && { branch }) };
}

export function MemoryProposals(props: Props) {
  return <ProposalPanel key={JSON.stringify([props.token, props.workspace, props.id, props.target])} {...props} />;
}

function ProposalPanel({ token, workspace, id, onBack, onMerged, onChange, target }: Props) {
  const [view, setView] = useState<Proposals>();
  const [selected, setSelected] = useState(target?.id ?? "");
  const [draft, setDraft] = useState<Draft>();
  const [joint, setJoint] = useState(false);
  const [pending, setPending] = useState<"read" | "preview" | "save">();
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const active = view?.proposals.find(item => item.id === selected) ?? (target ? undefined : view?.proposals[0]);
  const request = useRef<AbortController | null>(null);
  const busy = !!pending;

  async function sync(write?: Draft) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setPending(write ? "save" : "read");
    setError("");
    setNotice("");
    try {
      const mismatch = "项目或记忆已变化，请重新打开备选方案。";
      if (write?.action === "mergeProposal") {
        const result = await rpc<Snapshot & { entry: Entry }>(token, "projectMemory/mergeProposal", payload(workspace, id, write), signal);
        if (signal.aborted) return;
        if (result.workspace !== workspace || result.entry?.id !== id ||
          !result.entries?.some(item => item.id === id && item.updated_at === result.entry.updated_at)) throw new Error(mismatch);
        onMerged(result, result.entry, write.name);
        return;
      }
      const result = await rpc<Proposals>(token, "projectMemory/" + (write?.action ?? "proposals"),
        write ? payload(workspace, id, write) : target ? { id, proposal_id: selected || target.id } : { id }, signal);
      if (signal.aborted) return;
      if (result.workspace !== workspace || result.current?.id !== id || !result.current.updated_at ||
        !Array.isArray(result.proposals) || result.proposals.some(item => !item.id || !item.versions?.[0]?.version ||
          !item.base || !Array.isArray(item.preview?.conflicts) ||
          (item.branch != null && typeof item.branch !== "string") ||
          item.versions.some(v => v.branch != null && typeof v.branch !== "string"))) throw new Error(mismatch);
      if (target && !view) {
        const match = result.proposals.find(item => item.id === target.id);
        if (match?.versions[0].version !== target.version || match.base_version !== target.base_version ||
          match.versions[0].updated_at !== target.updated_at || result.current_version !== target.current_version ||
          result.current.updated_at !== target.current_updated_at)
          throw new Error("这份方案或正式版已更新，请返回待审中心重新核对。");
      }
      const saved = write && result.proposals.find(item => write.proposal_id
        ? item.id === write.proposal_id : item.name === write.name.trim());
      const move = write?.action === "propose" ? branchChange(write) : undefined;
      if (move !== undefined && (!saved || (saved.branch ?? saved.versions[0].branch ?? "") !== move ||
        saved.versions[0].version !== (write?.version ?? 0) + 1))
        throw new Error("分支变更与返回的稿次不一致，请刷新并核对最新方案。");
      setView(result);
      if (!target || write) onChange(result.current, result.proposals.length);
      // A read may advance either revision. Keep the draft and its original
      // guards until the user has reviewed both sides of the update.
      if (write) {
        setDraft(undefined);
        const discarded = write.action === "discardProposal";
        setSelected(saved?.id ?? "");
        setNotice(discarded ? "已放弃「" + write.name + "」。" : move === undefined ? "已保存方案，正式记忆保持原样。"
          : move ? "已保存方案，加入分支「" + move + "」。" : "已保存方案，移出分支「" + write.initial?.branch + "」。");
      }
    } catch (failure) {
      if (!signal.aborted) setError(errorText(failure) || "读取或保存失败，请刷新后重试。");
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }

  useEffect(() => {
    void sync();
    return () => { request.current?.abort(); request.current = null; };
  }, []); // Mounted only after clicking the specific memory's proposal control.

  function edit(value?: Draft) {
    setDraft(value);
    setNotice("");
  }

  return <section className="sc-section pm-section mp-panel" aria-label="备选方案" aria-busy={busy}>
    <div className="pm-heading">
      <button type="button" className="sc-icon-button" aria-label={target ? "返回待审中心" : "返回项目记忆"}
        title={target ? "返回待审中心" : "返回项目记忆"} disabled={pending === "save" || !!draft || joint}
        onClick={onBack}><ArrowLeftIcon /></button>
      <div><h3>备选方案</h3>
        {view && <span>{view.current.title} · 正式版 v{view.current_version} · {view.proposals.length} 个未合并</span>}
      </div>
      <button type="button" className="sc-icon-button" aria-label="刷新备选方案" disabled={busy}
        onClick={() => void sync()}><ReloadIcon /></button>
    </div>
    <p className="sc-description">备选方案单独保存。确认合并后，其他会话和智能体才能按新版工作。</p>
    {pending && <span role="status">{pending === "read" ? "正在读取方案…" : pending === "preview" ? "正在对照所选方案…" : "正在保存…"}</span>}
    {error && <div className="pm-error" role="alert">
      <span>{error}{draft && " 已保留草稿。"}{joint && " 已保留你的选择和编辑。"}</span>
      <button type="button" className="sc-button" disabled={busy} onClick={() => void sync()}>刷新并核对</button>
    </div>}
    {notice && <p className="pm-notice" role="status">{notice}</p>}
    <RefreshProposals.Provider value={() => void sync()}>
    {view && (joint && !target ? <JointProposalMerge token={token} view={view} busy={busy} retryRequired={!!error}
      onPending={setPending} onError={setError} onExit={() => setJoint(false)} onMerged={onMerged} />
      : draft ? <ProposalDraft token={token} view={view} draft={draft} busy={busy} retryRequired={!!error}
      change={edit} submit={() => void sync(draft)} /> : <>
      {!target && <div className="mp-tools">
        {active && <select className="sc-input" aria-label="选择备选方案" disabled={busy} value={active.id}
          onChange={event => { setSelected(event.target.value); setNotice(""); }}>
          {view.proposals.map(item => <option key={item.id} value={item.id}>{item.name}{item.branch && " · " + item.branch}</option>)}
        </select>}
        <button type="button" className="sc-button" disabled={busy || !!error}
          onClick={() => edit(startDraft(view))}><PlusIcon />新建方案</button>
        {view.proposals.length >= 2 && <button type="button" className="sc-button" disabled={busy || !!error}
          onClick={() => { setJoint(true); setNotice(""); }}><MixIcon aria-hidden="true" />合并多个方案</button>}
      </div>}
      {active ? <Review key={active.id + ":" + active.versions[0].version} view={view} token={token} workspace={workspace}
        proposal={active} busy={busy || !!error} edit={edit} />
        : <p className="pm-empty">{target ? "此方案已结束，请返回待审中心。" : "暂无待合并的方案。可从当前正式版起草多份备选。"}</p>}
    </>)}
    </RefreshProposals.Provider>
  </section>;
}
