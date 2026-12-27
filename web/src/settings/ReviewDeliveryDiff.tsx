import { useId, useMemo, useState } from "react";
import { ChevronRightIcon } from "@radix-ui/react-icons";
import { Difference } from "./MemoryDifference";
import { Timestamp } from "./MergedProposalSources";
import "../result-changes.css";
import "./review-delivery-diff.css";

type Artifact = { path: string; text: string; sha256: string; size_bytes: number };
export type DeliverySnapshot = {
  text: string; files: string[]; at?: string | null; model?: string | null; artifacts?: Artifact[];
};
type Props = { before: DeliverySnapshot | null; after: DeliverySnapshot | null };

// Filenames come from the receipts, never from the current working tree.
// An absent or ambiguous artifact is insufficient evidence of a match.
function index(snapshot: DeliverySnapshot | null) {
  const files = new Map<string, Artifact | null | undefined>();
  for (const path of snapshot?.files ?? []) files.set(path, undefined);
  for (const file of snapshot?.artifacts ?? []) {
    if (files.has(file.path)) files.set(file.path, files.get(file.path) === undefined ? file : null);
  }
  return files;
}

function changes(before: DeliverySnapshot | null, after: DeliverySnapshot | null) {
  const first = index(before), next = index(after);
  const paths = new Set([...first.keys(), ...next.keys()]);
  return Array.from(paths, path => {
    const old = first.get(path), current = next.get(path);
    const status = !next.has(path) ? "仅原稿" : !first.has(path) ? before ? "新增" : "仅更新稿"
      : !old || !current ? "待核对" : old.text !== current.text ? "已修改"
      : old.sha256 === current.sha256 && old.size_bytes === current.size_bytes ? "相同" : "待核对";
    return { path, status, old, current };
  });
}

// Only align a window around the first change for large receipts. Preserve
// both complete strings for the full view, including whitespace and emoji.
function preview(old: string, next: string) {
  let at = 0;
  const end = Math.min(old.length, next.length);
  while (at < end && old.charCodeAt(at) === next.charCodeAt(at)) at++;
  // An insertion shifts the following text. Align a shared suffix before
  // cropping, so its last visible character isn't reported as a deletion.
  let tail = 0;
  while (tail < end - at && old.charCodeAt(old.length - tail - 1) === next.charCodeAt(next.length - tail - 1)) tail++;
  const right = Math.min(100, tail);
  const excerpt = (text: string) => {
    const boundary = (i: number) => i > 0 && /[\uDC00-\uDFFF]/.test(text.charAt(i)) ? i - 1 : i;
    return text.slice(boundary(Math.max(0, at - 100)), boundary(Math.min(at + 420, text.length - tail + right)));
  };
  return [excerpt(old), excerpt(next)];
}

function TextPair({ field, old, next }: { field: string; old?: string; next?: string }) {
  const [full, setFull] = useState(false);
  const large = (old?.length ?? 0) + (next?.length ?? 0) > 16384;
  const compare = old !== undefined && next !== undefined && old !== next;
  const range = useMemo(() => large && compare ? preview(old, next) : undefined, [large, compare, old, next]);
  if (old === undefined && next === undefined) return null;
  if (compare && !large) return <Difference field={field} before={old} after={next} labels={["原稿", "更新稿"]} />;
  const pair = [
    { label: old === next ? "两版" : "原稿", text: old },
    { label: "更新稿", text: old === next ? undefined : next },
  ];
  return <>
    {large && <button type="button" aria-expanded={full} onClick={() => setFull(!full)}>
      <ChevronRightIcon aria-hidden="true" />{full ? "收起全文" : compare ? "查看完整对照" : "查看全文"}
    </button>}
    {!full && range && <>
      <div className="rdd-note">长文预览仅高亮首处变化附近的内容。</div>
      <Difference field={field} before={range[0]} after={range[1]} labels={["原稿", "更新稿"]} />
    </>}
    {(!large || full) && <div className="rdd-texts">{pair.map(({ label, text }) =>
      text !== undefined && <div key={label}><small>{field} · {label}</small><pre>{text || "（空）"}</pre></div>)}</div>}
  </>;
}

function FileChange({ row }: { row: ReturnType<typeof changes>[number] }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const { path, status, old, current } = row;
  return <div className="rcg-entry">
    <button type="button" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>
      <ChevronRightIcon aria-hidden="true" />{status} · {path}
    </button>
    <div id={id} hidden={!open}>{open && <>
      {status === "待核对" && <div className="rdd-note">{old && current
        ? "留存正文相同，文件校验信息有差异。" : "同名文件缺少可核对的正文，文件名相同不代表内容相同。"}</div>}
      {!old && !current && status !== "待核对" && <div className="rdd-note">回执仅保留了文件名。</div>}
      {old && <small title={old.sha256}>原稿 {old.size_bytes.toLocaleString("zh-CN")} 字节</small>}
      {current && <small title={current.sha256}>更新稿 {current.size_bytes.toLocaleString("zh-CN")} 字节</small>}
      <TextPair field={path} old={old?.text} next={current?.text} />
    </>}</div>
  </div>;
}

export function ReviewDeliveryDiff({ before, after }: Props) {
  const rows = useMemo(() => changes(before, after), [before, after]);
  if (!before && !after) return <div role="status">缺少原稿和更新稿的交付回执。</div>;
  const status = !before ? "原稿回执缺失，仅显示更新稿" : !after ? "更新稿回执缺失，仅显示原稿"
    : before.text === after.text ? "正文相同" : "正文已修改";
  return <section aria-label="交付对比" className="result-changes review-delivery-diff"
    key={JSON.stringify([before?.at, after?.at, !!before, !!after])}>
    <div className="rcg-overview"><strong>{status}</strong>
      {before && after && <span>留存文件 · 原稿 {before.files.length} 份 · 更新稿 {after.files.length} 份</span>}
    </div>
    {[before, after].map((item, i) => item && (item.at || item.model) &&
      <div key={i} className="rdd-note">{i ? "更新稿" : "原稿"}{item.model && " · " + item.model}
        {item.at && <> · <Timestamp value={item.at} /></>}
      </div>)}
    <TextPair field="交付正文" old={before?.text} next={after?.text} />
    {!!rows.length && <div role="group" aria-label="留存文件对比">
      <div className="rdd-note">{!before || !after ? "仅列出这份回执中留存的文件。" :
        rows.some(row => row.status === "仅原稿") ? "标为「仅原稿」的文件只在原稿中留存，项目中可能仍有该文件。" :
          "按两次交付留存的文件路径和内容核对。"}</div>
      {rows.map(row => <FileChange key={JSON.stringify([row.path, row.old?.sha256, row.current?.sha256])} row={row} />)}
    </div>}
  </section>;
}
