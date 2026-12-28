import { memo, useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import type { Revision } from "./memoryOrigins";
import "./partial-restore.css";

export type PartialSelection = {
  digest: string; title: boolean; parts: number[]; expectedTitle: string; expectedContent: string;
};
type Props = {
  token: string; workspace: string; head: Revision; source: Revision; busy: boolean;
  onCancel: () => void; onApply: (selection: PartialSelection) => void;
};
type Segment = { current: string } | { current: string; previous: string; part: number };
type Preview = {
  id: string; version: number; base_version: number; updated_at: string; digest: string;
  current_title: string; previous_title: string; segments: Segment[];
};
type Response = { workspace: string; preview: Preview };
type Checked = { preview: Preview; options: number[]; original: string };
const mismatch = "无法核对这两个版本的差异，请刷新版本历史后重试。";

// Check both originals, including whitespace and line endings. Never display a
// partial response or send a selection indexed against a different diff.
function verify(result: Response, workspace: string, head: Revision, source: Revision): Checked {
  const data = result?.preview;
  if (result?.workspace !== workspace || data?.id !== head.entry.id || data.base_version !== head.version ||
      data.version !== source.version || data.updated_at !== head.entry.updated_at ||
      data.current_title !== head.entry.title || data.previous_title !== source.entry.title ||
      typeof data.digest !== "string" || !/^[0-9a-f]{64}$/.test(data.digest) || !Array.isArray(data.segments))
    throw new Error(mismatch);
  const options = data.current_title === data.previous_title ? [] : [0];
  let current = 0, previous = 0, next = 1;
  for (const segment of data.segments) {
    if (typeof segment?.current !== "string" || !head.entry.content.startsWith(segment.current, current))
      throw new Error(mismatch);
    current += segment.current.length;
    let old = segment.current;
    if ("part" in segment || "previous" in segment) {
      if (!("part" in segment) || !("previous" in segment) || segment.part !== next ||
          typeof segment.previous !== "string" || segment.current === segment.previous) throw new Error(mismatch);
      options.push(next++);
      old = segment.previous;
    }
    if (!source.entry.content.startsWith(old, previous)) throw new Error(mismatch);
    previous += old.length;
  }
  if (current !== head.entry.content.length || previous !== source.entry.content.length) throw new Error(mismatch);
  return { preview: data, options, original: head.entry.content };
}

const Change = memo(function Change({ current, previous, part, selected, busy, toggle }: {
  current: string; previous: string; part: number; selected: boolean; busy: boolean; toggle: (part: number) => void;
}) {
  const action = !current ? "补回原文" : !previous ? "移除新增内容" : "替换内容";
  return <div className="mt-part-choice" data-selected={selected}>
    <label>
      <input type="checkbox" checked={selected} disabled={busy} onChange={() => toggle(part)} />
      {part ? "第 " + part + " 处 · " + action : "恢复标题"}
    </label>
    {current && <div className="mt-part-remove">
      <small>移除{!current.trim() && "空白"}</small><del>{current}</del>
    </div>}
    {previous && <div className="mt-part-add">
      <small>写入{!previous.trim() && "空白"}</small><ins>{previous}</ins>
    </div>}
  </div>;
});

function Choices({ checked, busy, onApply, onCancel }: Pick<Props, "busy" | "onApply" | "onCancel"> & {
  checked: Checked;
}) {
  const { preview, options, original } = checked;
  // The title occupies option zero locally. Only positive body part numbers
  // travel over the wire, always in source order regardless of click order.
  const [selected, setSelected] = useState<Set<number>>(() => new Set());
  const title = selected.has(0);
  const expectedTitle = title ? preview.previous_title : preview.current_title;
  const expectedContent = useMemo(() => selected.size === Number(title) ? original :
    preview.segments.map(segment => "part" in segment && selected.has(segment.part)
      ? segment.previous : segment.current).join(""), [preview, selected, title, original]);
  const unchanged = expectedTitle === preview.current_title && expectedContent === original;
  const invalid = !expectedTitle.trim() ? "标题不能为空，请保留原标题。"
    : !expectedContent.trim() ? "正文不能为空，请保留至少一段内容。"
    : selected.size && unchanged ? "所选改动相互抵消，结果与当前版本相同。" : undefined;
  const toggle = useCallback((part: number) => {
    setSelected(values => {
      const next = new Set(values);
      if (next.has(part)) next.delete(part);
      else next.add(part);
      return next;
    });
  }, []);
  function apply() {
    if (!busy && !invalid && !unchanged && selected.size) onApply({
      digest: preview.digest, title, parts: options.filter(part => part > 0 && selected.has(part)),
      expectedTitle, expectedContent,
    });
  }
  const all = selected.size === options.length;
  return <>
    <header>
      <strong>从 v{preview.version} 选择要恢复的内容</strong>
      {options.length > 1 && <button type="button" className="sc-button" disabled={busy}
        onClick={() => setSelected(new Set(all ? [] : options))}>{all ? "清空选择" : "全选"}</button>}
    </header>
    {!options.length ? <p role="status">两个版本的标题和正文相同。</p> : <>
      <p>未勾选的部分沿用当前版本 v{preview.base_version}。</p>
      {options[0] === 0 && <Change current={preview.current_title} previous={preview.previous_title}
        part={0} selected={title} busy={busy} toggle={toggle} />}
      {options.some(part => part > 0) && <div className="mt-part-context">
        {preview.segments.map((segment, index) => "part" in segment
          ? <Change key={index} {...segment} selected={selected.has(segment.part)} busy={busy} toggle={toggle} />
          : <span key={index}>{segment.current}</span>)}
      </div>}
      <div className="mt-part-preview" role="region" aria-label="保存结果预览">
        <small aria-live="polite">保存结果预览 · 已选 {selected.size} / {options.length} 处</small>
        <strong>{expectedTitle}</strong>
        <p>{expectedContent}</p>
      </div>
      {invalid && <p role="alert">{invalid}</p>}
    </>}
    <div className="pm-actions">
      {!!options.length && <span>新版本由你维护</span>}
      <button type="button" className="sc-button" onClick={onCancel} disabled={busy}>取消局部回滚</button>
      {!!options.length && <button type="button" className="sc-button sc-primary" onClick={apply}
        disabled={busy || !!invalid || !selected.size || unchanged}>保存为新版本</button>}
    </div>
  </>;
}

export function PartialRestore({ token, workspace, head, source, busy, onCancel, onApply }: Props) {
  const [view, setView] = useState<Checked | { error: string }>();
  const [attempt, retry] = useState(0);
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => {
    setView(undefined);
    if (!token || !workspace || !head.entry.id || source.entry.id !== head.entry.id ||
        head.action === "deleted" || source.action === "deleted" || !head.entry.updated_at ||
        !Number.isSafeInteger(head.version) || !Number.isSafeInteger(source.version) ||
        source.version < 1 || source.version >= head.version) {
      setView({ error: mismatch });
      return;
    }
    const controller = request.current = new AbortController();
    const { signal } = controller;
    void rpc<Response>(token, "projectMemory/previewPartial", {
      workspace, id: head.entry.id, version: source.version, updated_at: head.entry.updated_at,
    }, signal).then(result => {
      if (!signal.aborted) setView(verify(result, workspace, head, source));
    }).catch(failure => {
      if (!signal.aborted) setView({ error: errorText(failure) || "读取差异失败，请重试。" });
    });
    return () => { controller.abort(); request.current = null; };
  }, [token, workspace, attempt, head.version, head.action, head.entry.id, head.entry.updated_at, head.entry.title,
    head.entry.content, source.version, source.action, source.entry.id, source.entry.updated_at, source.entry.title,
    source.entry.content]);

  function cancel() {
    request.current?.abort();
    onCancel();
  }
  return <section className="mt-partial" aria-label="局部回滚" aria-busy={!view || busy}>
    {view && "preview" in view ? <Choices checked={view} busy={busy} onCancel={cancel} onApply={onApply} /> : <>
      {view ? <p role="alert">{view.error}</p> : <p role="status">正在核对两个版本的差异…</p>}
      <div className="pm-actions">
        <button type="button" className="sc-button" onClick={cancel} disabled={busy}>取消局部回滚</button>
        {view && <button type="button" className="sc-button" disabled={busy}
          onClick={() => retry(value => value + 1)}><ReloadIcon aria-hidden="true" />重新读取</button>}
      </div>
    </>}
  </section>;
}
