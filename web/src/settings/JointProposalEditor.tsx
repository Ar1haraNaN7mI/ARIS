import { useId, useState } from "react";
import type { Proposals } from "./ProposalDraft";
import { fields, ProposalComparison, type TextFields } from "./ProposalComparison";
import { Timestamp } from "./MergedProposalSources";
import { byline } from "./memoryOrigins";
import { MergeReview } from "./MergeReview";

type Field = keyof TextFields;
type MergePart = { text: string; choices: { text: string; proposal_ids: string[] }[] };
export type JointPreview = Proposals & Record<Field, MergePart[]>;
export type JointDraft = { chosen?: Record<string, number>; edited?: Partial<TextFields> };
type Props = {
  token: string; preview: JointPreview; previous?: TextFields;
  busy: boolean; stale: boolean;
} & ({ branch: { draft: JointDraft; change: (draft: JointDraft) => void } } | {
  branch?: never; canPreview: boolean;
  onRefresh: (text: TextFields) => void; onConfirm: (text: TextFields) => void; onChoose: (text: TextFields) => void;
});

const keys = ["title", "content"] as const;

// The branch overview and the active editor must resolve the same text,
// including drafts whose editor isn't mounted.
export function resolveJoint(preview: JointPreview, { chosen = {}, edited = {} }: JointDraft = {}) {
  const { current } = preview;
  const pending = { title: 0, content: 0 };
  const assembled = { title: "", content: "" };

  // Keep fragment boundaries and line endings verbatim. Empty strings can be
  // deliberate deletions, so only an absent choice is still unresolved.
  for (const key of keys) {
    assembled[key] = preview[key].map((part, index) => {
      const option = chosen[key + index];
      if (part.choices.length && option === undefined) pending[key]++;
      return option > 0 ? part.choices[option - 1].text : part.text;
    }).join("");
  }
  const text = { title: edited.title ?? assembled.title, content: edited.content ?? assembled.content };
  const unresolved = pending.title + pending.content;
  const unchanged = text.title.trim() === current.title && text.content === current.content;
  const valid = !unresolved && !unchanged && !!text.title.trim() && !!text.content.trim();
  return { pending, assembled, text, unresolved, unchanged, valid };
}

export function JointProposalEditor(props: Props) {
  const { token, preview, previous, busy, stale, branch } = props;
  const prefix = useId();
  const [local, setLocal] = useState<JointDraft>({});
  const { chosen = {}, edited = {} } = branch?.draft ?? local;
  const update = branch?.change ?? setLocal;
  const { current, proposals } = preview;
  const names = new Map(proposals.map(item => [item.id, item.name]));
  const { pending, assembled, text, unresolved, unchanged, valid } = resolveJoint(preview, { chosen, edited });
  const canPreview = branch ? !busy : props.canPreview;

  function edit(key: Field, value: string) {
    update({ chosen, edited: { ...edited, [key]: value === assembled[key] ? undefined : value } });
  }

  function field(key: Field) {
    const label = fields[key];
    const disabled = busy || stale;
    let number = 0;
    return <div key={key} className="mp-field">
      {preview[key].map((part, index) => {
        if (!part.choices.length) return null;
        const id = key + index;
        const heading = label + "冲突 " + (++number);
        const options = [{ label: "当前正式版", text: part.text },
          ...part.choices.map(item => ({ label: item.proposal_ids.map(id => names.get(id)).join("、"), text: item.text }))];
        return <fieldset key={id} disabled={disabled || edited[key] !== undefined} className="jp-conflict">
          <legend>{heading}</legend>
          {options.map((option, i) => <label key={i} data-selected={chosen[id] === i}>
            <input type="radio" name={prefix + id} checked={chosen[id] === i} aria-label={heading + " · " + option.label}
              onChange={() => update({ edited, chosen: { ...chosen, [id]: i } })} />
            <span><strong>{option.label}</strong>
              <span className="jp-text">{option.text || (i === 0 ? "此处保持空白" : "删除这一段")}</span>
            </span>
          </label>)}
        </fieldset>;
      })}
      {previous && previous[key] !== text[key] && <details>
        <summary>查看之前的{label}</summary><p>{previous[key]}</p>
        <button type="button" className="sc-button" disabled={disabled || !!pending[key]}
          onClick={() => edit(key, previous[key])}>沿用之前的{label}</button>
      </details>}
      <label>合并后{label}
        {key === "title"
          ? <input className="sc-input" value={text.title} readOnly={!!pending[key]} disabled={disabled}
            onChange={event => edit(key, event.currentTarget.value)} />
          : <textarea className="sc-textarea" rows={6} value={text.content} readOnly={!!pending[key]} disabled={disabled}
            onChange={event => edit(key, event.currentTarget.value)} />}
      </label>
      {edited[key] !== undefined && <div className="mp-tools">
        <span>已手动编辑{label}</span>
        <button type="button" className="sc-button" disabled={disabled}
          onClick={() => edit(key, assembled[key])}>恢复自动拼合的{label}</button>
      </div>}
    </div>;
  }

  return <div className="pm-editor mp-editor jp-panel">
    <div>
      <strong>合并预览 · 正式版 v{preview.current_version} · {proposals.length} 份方案</strong>
      {proposals.map(item => branch ? <details key={item.id}>
        <summary>{item.name} · 第 {item.versions[0].version} 稿 · 起草于 v{item.base_version} · {byline(item.versions[0].actor)}</summary>
        <span className="mp-credit">提交于 <Timestamp value={item.versions[0].updated_at} /></span>
        <ProposalComparison before={current} after={item.versions[0]} labels={["当前正式版", item.name]} />
      </details> : <div key={item.id} className="mp-credit">
        {item.name} · 第 {item.versions[0].version} 稿 · {byline(item.versions[0].actor)}
      </div>)}
    </div>
    {stale ? !branch && <div role="alert" className="pm-conflict">
      <strong>正式版或所选方案已更新，已保留之前的合并稿。</strong>
      {canPreview ? <button type="button" className="sc-button" onClick={() => props.onRefresh(text)}>按新版重新预览</button>
        : <span>请核对最新的备选方案后重新选择。</span>}
    </div> : <span className={unresolved ? "mp-warning" : "mp-credit"} role="status">
      {unresolved ? "还有 " + unresolved + " 处冲突。请选择每处要保留的内容，再编辑合并稿。未选择处暂显示正式版。"
        : "已合并可独立采用的改动。请核对下方差异，也可以直接编辑。"}
    </span>}
    {!stale && canPreview && <MergeReview token={token} workspace={preview.workspace} memoryId={current.id}
      stamp={current.updated_at} drafts={proposals} text={text} disabled={busy} />}
    {keys.map(field)}
    <ProposalComparison before={current} after={{ ...text, title: text.title.trim() }}
      labels={["当前正式版", "合并稿"]} />
    {!unresolved && unchanged && <span className="mp-warning">与当前正式记忆相同，请修改标题或内容。</span>}
    {!branch && <>
      <span className="mp-credit">确认后只新增一个正式版本，记录每份已选方案的投稿历史。未选方案保持原样。</span>
      <div className="pm-actions">
        <button type="button" className="sc-button" disabled={busy} onClick={() => props.onChoose(text)}>重选方案</button>
        <button type="button" className="sc-button sc-primary" disabled={!valid || !canPreview || stale}
          onClick={() => props.onConfirm(text)}>确认合并到正式版</button>
      </div>
    </>}
  </div>;
}
