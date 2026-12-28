import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { Cross2Icon, Pencil1Icon, PlusIcon } from "@radix-ui/react-icons";
import { LabelConflict } from "./labelHistory";
import "./version-labels.css";

type Props = {
  labels: string[];
  suggestions: string[];
  version: number;
  disabled: boolean;
  onSave: (labels: string[], expected: string[]) => Promise<void>;
  onEditing?: (editing: boolean) => void;
  onAdopt?: (latest: string[]) => void;
};

const multiline = /[\r\n\u2028\u2029]/;
const singleLineHint = "每个标签请写在一行内。";
const unique = (items: string[]) => [...new Set(items.map(item => item.trim()).filter(Boolean))];

// Apply only this editor's additions and removals. An unchanged local label
// must not resurrect one removed elsewhere, even after repeated conflicts.
function mergeLabels(before: string[], local: string[], latest: string[]) {
  const base = new Set(before);
  const mine = new Set(local);
  const merged = new Set(latest.filter(item => !base.has(item) || mine.has(item)));
  for (const item of local) if (!base.has(item)) merged.add(item);
  return [...merged];
}

export function VersionLabels(props: Props) {
  const [editing, setEditing] = useState(false);
  useLayoutEffect(() => {
    if (!editing || !props.onEditing) return;
    const notify = props.onEditing;
    notify(true);
    return () => notify(false);
  }, [editing, props.onEditing]);
  if (editing) return <LabelEditor {...props} close={() => setEditing(false)} />;
  return <button type="button" className="sc-button vl-open" disabled={props.disabled} onClick={() => setEditing(true)}>
    {props.labels.length ? <><Pencil1Icon aria-hidden="true" />编辑标签</> : <><PlusIcon aria-hidden="true" />添加标签</>}
  </button>;
}

function LabelEditor({ labels, suggestions, version, disabled, onSave, onAdopt, close }: Props & { close: () => void }) {
  const [original] = useState(() => unique(labels));
  const [expected, setExpected] = useState<string[]>();
  const [conflict, setConflict] = useState<LabelConflict>();
  const [chosen, setChosen] = useState(original);
  const [text, setText] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const composing = useRef(false);
  const field = useRef<HTMLInputElement>(null);
  const selected = useMemo(() => new Set(chosen), [chosen]);
  const remaining = useMemo(() => unique(suggestions).filter(item => !selected.has(item) && !multiline.test(item)),
    [suggestions, selected]);
  const pending = text.trim();
  const duplicate = selected.has(pending);
  const invalid = multiline.test(pending);
  const busy = disabled || saving;
  const locked = busy || !!conflict;
  // Saving directly includes the last input even without a final Enter.
  const next = pending && !duplicate ? [...chosen, pending] : chosen;
  const baseline = expected ?? original;
  const changed = next.length !== baseline.length || next.some((item, index) => item !== baseline[index]);

  // Reloading the timeline may replace props while the editor stays open.
  // The draft still belongs to its original snapshot until the user rebases.
  const observed = useRef(labels);
  useLayoutEffect(() => {
    const before = observed.current;
    observed.current = labels;
    if (!saving && (labels.length !== before.length || labels.some((s, i) => s !== before[i]))) {
      setError("");
      setConflict(new LabelConflict(labels));
    }
  }, [labels, saving]);

  function cancel() {
    const latest = conflict?.latest ?? expected;
    if (latest) onAdopt?.([...latest]);
    close();
  }

  function merge() {
    if (!conflict || busy) return;
    setChosen(mergeLabels(baseline, next, conflict.latest));
    setExpected([...conflict.latest]);
    setText("");
    setConflict(undefined);
  }

  function add(label: string) {
    if (locked || !label || multiline.test(label)) return;
    if (!selected.has(label)) setChosen([...chosen, label]);
    if (pending === label) setText("");
    setError("");
    field.current?.focus();
  }

  async function save() {
    if (locked || !changed || invalid) return;
    setSaving(true);
    setError("");
    try {
      await onSave([...next], [...baseline]);
      close();
    } catch (failure) {
      if (failure instanceof LabelConflict) setConflict(failure);
      else {
        const message = failure instanceof Error ? failure.message : typeof failure === "string" ? failure : "";
        setError(message || "标签保存失败，请重试。");
      }
      setSaving(false);
    }
  }

  return <div className="vl-editor" role="group" aria-label={"v" + version + " 版本标签"} aria-busy={saving}>
    <span>标签仅用于 v{version} 的查找和筛选，不改变正文。</span>
    {expected && !conflict && <span className="vl-preview" role="status">合并预览 · {changed
      ? "核对后点击保存标签。" : "与最新标签一致，可直接采用。"}{!chosen.length && !pending && "本版将不含标签。"}</span>}
    {conflict && <strong>我的改动</strong>}
    {!!chosen.length && <div className="vl-line">
      {chosen.map(label => <button type="button" className="vl-chip" key={label} disabled={locked}
        aria-label={"移除标签 " + label} onClick={() => {
          setChosen(chosen.filter(item => item !== label));
          if (pending === label) setText("");
          setError("");
          field.current?.focus();
        }}>
        <span>{label}</span><Cross2Icon aria-hidden="true" />
      </button>)}
    </div>}
    <div className="vl-line">
      <input type="text" className="sc-input" ref={field} autoFocus autoComplete="off" aria-label="新标签"
        disabled={locked} value={text} placeholder="输入标签，按 Enter 添加"
        onChange={e => { setText(e.currentTarget.value); setError(""); }}
        onCompositionStart={() => { composing.current = true; }}
        onCompositionEnd={() => { composing.current = false; }}
        onPaste={e => {
          // A single-line input would silently concatenate pasted lines.
          if (multiline.test(e.clipboardData.getData("text/plain").trim())) {
            e.preventDefault(); setError(singleLineHint);
          }
        }}
        onKeyDown={e => {
          if (e.key !== "Enter" || composing.current || e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
          e.preventDefault(); e.stopPropagation(); add(pending);
        }} />
      <button className="sc-button" type="button" disabled={locked || !pending || duplicate || invalid}
        onClick={() => add(pending)}>添加</button>
    </div>
    {duplicate && <span role="status">此标签已添加。</span>}
    {!conflict && !!remaining.length && <div className="vl-line vl-suggestions" role="group" aria-label="项目已有标签">
      <span>项目已有标签</span>
      {remaining.map(label => <button type="button" className="vl-chip" key={label} disabled={locked}
        onClick={() => add(label)}><PlusIcon aria-hidden="true" /><span>{label}</span></button>)}
    </div>}
    {(error || invalid) && <span role="alert">{invalid ? singleLineHint : error}</span>}
    {conflict && <div className="vl-conflict">
      <span role="alert">{conflict.message || "标签已在其他窗口更新。"}</span>
      <div className="vl-line" role="group" aria-label="其他窗口的最新标签">
        <strong>其他窗口的最新标签</strong>
        {conflict.latest.length ? conflict.latest.map(label => <span className="vl-chip" key={label}>{label}</span>)
          : <span>暂无标签</span>}
      </div>
      <span>合并会保留其他窗口的增删，再应用你的改动。</span>
      <div className="vl-line">
        <button type="button" className="sc-button" disabled={busy} onClick={merge}>合并我的改动</button>
        <button type="button" className="sc-button" disabled={busy} onClick={cancel}>采用最新标签</button>
      </div>
    </div>}
    <div className="vl-line">
      <button type="button" className="sc-button" disabled={busy} onClick={cancel}>取消</button>
      {expected && !conflict && !changed && <button type="button" className="sc-button" disabled={busy}
        onClick={cancel}>采用最新标签</button>}
      <button type="button" className="sc-button sc-primary" disabled={locked || !changed || invalid}
        onClick={() => void save()}>{saving ? "正在保存…" : "保存标签"}</button>
    </div>
  </div>;
}
