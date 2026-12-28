import { byline, partialOrigin, type Revision } from "./memoryOrigins";

// Show both historical inputs even when a subsequent full rollback is being
// viewed. Avoid suggesting that a single earlier model wrote the mixed text.
export function PartialLineage({ source, history, busy, onVersion }: {
  source: Revision; history: Revision[]; busy: boolean; onVersion?: (row: Revision) => void;
}) {
  const selection = partialOrigin(source);
  if (!selection) return null;
  const { base_version: base, from_version: old, title, parts } = selection;
  function lookup(version: number) {
    const rows = history.filter(row => row.entry.id === source.entry.id && row.version === version);
    return rows.length === 1 && rows[0].action !== "deleted" ? rows[0] : undefined;
  }
  const prior = lookup(base), origin = lookup(old);
  const fields = [title && "标题", parts.length > 0 && "正文第 " + parts.join("、") + " 处"].filter(Boolean);
  const verified = prior && origin && source.entry.title === (title ? origin : prior).entry.title &&
    (parts.length > 0 || source.entry.content === prior.entry.content);
  return <div className="mt-part-origin" role="group" aria-label={"v" + source.version + " 局部回滚来源"}>
    <span>以 v{base} 为底稿，从 v{old} 恢复了{fields.join("和")}。</span>
    {verified ? <>
      <span>底稿 · {byline(prior.actor)}</span>
      <span>来源 · {byline(origin.actor)}</span>
      {onVersion && <div className="mt-jumps">
        <button className="sc-button" type="button" disabled={busy} onClick={() => onVersion(prior)}>查看底稿 v{base}</button>
        <button className="sc-button" type="button" disabled={busy} onClick={() => onVersion(origin)}>查看来源 v{old}</button>
      </div>}
    </> : <span>原版本记录不完整，请刷新历史后核对。</span>}
  </div>;
}
