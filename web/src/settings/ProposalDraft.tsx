import { Difference } from "./MemoryDifference";
import { MergeReview } from "./MergeReview";
import { fields, ProposalComparison, type TextFields } from "./ProposalComparison";
import type { ProposalVersion } from "./memoryOrigins";
import type { Entry } from "./ProjectMemory";

type Field = keyof TextFields;
export type Proposal = {
  id: string; name: string; base: TextFields; base_version: number;
  versions: ProposalVersion[];
  preview: TextFields & { conflicts: Field[] };
};
export type Proposals = { workspace: string; current: Entry; current_version: number; proposals: Proposal[] };
export type Draft = TextFields & {
  action: "propose" | "mergeProposal" | "discardProposal";
  name: string; updated_at: string; proposal_id?: string; version?: number; previous?: TextFields;
};

export function startDraft(view: Proposals, proposal?: Proposal, action: Draft["action"] = "propose"): Draft {
  const latest = proposal?.versions[0];
  const text = action === "mergeProposal" && proposal ? proposal.preview : latest ?? view.current;
  const conflicts = action === "mergeProposal" ? proposal?.preview.conflicts : undefined;
  // A conflicted preview contains the current field as a placeholder, not a decision.
  return { action, name: proposal?.name ?? "", updated_at: view.current.updated_at,
    proposal_id: proposal?.id, version: latest?.version,
    title: conflicts?.includes("title") ? "" : text.title,
    content: conflicts?.includes("content") ? "" : text.content };
}

type Props = {
  token: string; view: Proposals; draft: Draft; busy: boolean; retryRequired: boolean;
  change: (draft?: Draft) => void; submit: () => void;
};

export function ProposalDraft({ token, view, draft, busy, retryRequired, change, submit }: Props) {
  const { current } = view;
  const proposal = view.proposals.find(item => item.id === draft.proposal_id);
  const latest = proposal?.versions[0];
  const merge = draft.action === "mergeProposal";
  const discard = draft.action === "discardProposal";
  const stale = draft.version !== latest?.version || (!discard && draft.updated_at !== current.updated_at);
  const duplicate = !draft.proposal_id && view.proposals.some(item =>
    item.name.toLowerCase() === draft.name.trim().toLowerCase());
  const same = (text: TextFields) => draft.title.trim() === text.title && draft.content === text.content;
  const unchanged = same(current) || (!merge && latest && same(latest));
  const valid = !busy && !stale && !retryRequired && (discard || (!duplicate && !unchanged &&
    draft.name.trim() && draft.title.trim() && draft.content.trim()));
  const setField = (key: Field, value: string) => change({ ...draft, [key]: value });
  const title = discard ? "确认放弃" : merge ? "确认合并到正式版" : "保存方案";

  function editor(key: Field) {
    const label = fields[key];
    const conflict = merge && !stale && proposal?.preview.conflicts.includes(key) && latest;
    const previous = draft.previous?.[key];
    return <div className="mp-field">
      {conflict && <>
        <strong>{label}冲突 · 选用一侧或直接填写</strong>
        <Difference field={label} before={current[key]} after={conflict[key]} labels={["当前正式版", draft.name]} />
        <div className="mp-tools">
          <button type="button" className="sc-button" disabled={busy} onClick={() => setField(key, current[key])}>选用正式版{label}</button>
          <button type="button" className="sc-button" disabled={busy} onClick={() => setField(key, conflict[key])}>选用方案{label}</button>
        </div>
      </>}
      {previous && previous !== draft[key] && <details>
        <summary>查看刷新前填写的{label}</summary><p>{previous}</p>
        <button type="button" className="sc-button" disabled={busy} onClick={() => setField(key, previous)}>沿用之前的{label}</button>
      </details>}
      <label>{merge ? "合并后" : "方案"}{label}
        {key === "title"
          ? <input className="sc-input" required value={draft.title} disabled={busy} onChange={e => setField(key, e.target.value)} />
          : <textarea className="sc-textarea" rows={6} required value={draft.content} disabled={busy} onChange={e => setField(key, e.target.value)} />}
      </label>
    </div>;
  }

  return <div className="pm-editor mp-editor">
    <strong>{discard ? "放弃「" + draft.name + "」及全部稿次？" : merge ? "合并预览 · " + draft.name
      : draft.proposal_id ? "编辑方案 · " + draft.name : "从正式版 v" + view.current_version + " 新建方案"}</strong>
    {discard && <span>正式记忆保持原样。放弃后，方案将从备选列表移除。</span>}
    {stale && <div className="pm-conflict" role="alert">
      {discard ? "方案已有变化，请返回重新选择。" : draft.proposal_id && !proposal ? <>
        <p>原方案已结束。下方保留了你的草稿。</p>
        <button type="button" className="sc-button" disabled={busy}
          onClick={() => change({ ...startDraft(view), title: draft.title, content: draft.content })}>改为新方案</button>
      </> : <>
        <strong>正式版或方案已更新，请核对最新内容。</strong>
        {latest ? <ProposalComparison before={current} after={latest} labels={["当前正式版", "最新方案"]} />
          : <><p>{current.title}</p><p>{current.content}</p></>}
        <button type="button" className="sc-button" disabled={busy} onClick={() => change(merge
          ? { ...startDraft(view, proposal, "mergeProposal"), previous: { title: draft.title, content: draft.content } }
          : { ...draft, updated_at: current.updated_at, version: latest?.version })}>
          {merge ? "按新版重新预览" : "已核对，保留草稿继续编辑"}
        </button>
      </>}
    </div>}
    {!discard && <>
      {!draft.proposal_id && <label>方案名称
        <input className="sc-input" autoFocus required value={draft.name} disabled={busy} placeholder="例如，按自然月统计"
          onChange={e => change({ ...draft, name: e.target.value })} />
      </label>}
      {duplicate && <span className="pm-error">已有同名备选方案，请换个名称。</span>}
      {merge && proposal && !stale && <>
        <span>从 v{proposal.base_version} 到正式版 v{view.current_version} · 方案第 {draft.version} 稿</span>
        {proposal.base_version !== view.current_version && <span>{proposal.preview.conflicts.length
          ? "请对照两版原文，选择或填写有冲突的标题、内容。" : "正式版已有更新，已自动合并双方改动。请核对结果。"}</span>}
        <details><summary>对照当前正式版与方案</summary>
          <ProposalComparison before={current} after={proposal.versions[0]} labels={["当前正式版", draft.name]} />
        </details>
        {!retryRequired && <MergeReview token={token} workspace={view.workspace} memoryId={current.id}
          stamp={current.updated_at} drafts={[proposal]} text={draft} disabled={busy} />}
      </>}
      {editor("title")}{editor("content")}
      {unchanged && <span className="mp-credit">{merge ? "与当前正式版相同。可返回放弃这个方案。" : "修改标题或内容后即可保存。"}</span>}
      {merge && <span>确认后将写入正式记忆，保留本方案的修改记录。其他方案仍可继续编辑。</span>}
    </>}
    <div className="pm-actions">
      <button type="button" className="sc-button" disabled={busy} onClick={() => change()}>取消</button>
      <button type="button" className={discard ? "sc-button sc-danger" : "sc-button sc-primary"} disabled={!valid} onClick={submit}>{title}</button>
    </div>
  </div>;
}
