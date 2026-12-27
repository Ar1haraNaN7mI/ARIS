import { useEffect, useState } from "react";
import { BarChartIcon, ChevronRightIcon, FileTextIcon } from "@radix-ui/react-icons";
import { errorText } from "../api";
import { TurnUsage } from "../TurnUsage";
import { Difference } from "./MemoryDifference";
import { checkedUpdate, type Comparison } from "./checkedUpdate";

type Props = Comparison & { busy: boolean };

export default function UpdateComparison(props: Props) {
  const [open, setOpen] = useState(false);
  return <div className="mu-comparison">
    <button type="button" className="mu-link mu-expand" disabled={props.busy} aria-expanded={open}
      onClick={() => setOpen(!open)}>
      <FileTextIcon aria-hidden="true" />{open ? "收起回答对比" : "对比两次回答与用量"}<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <CheckedPair {...props} />}
  </div>;
}

function CheckedPair(props: Props) {
  const { token, workspace, before, after, busy } = props;
  const [result, setResult] = useState<Awaited<ReturnType<typeof checkedUpdate>>>();
  const [error, setError] = useState("");
  const [usage, setUsage] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    void checkedUpdate(props, controller.signal).then(data => {
      if (!controller.signal.aborted) setResult(data);
    }, reason => {
      if (!controller.signal.aborted) setError(errorText(reason) || "查阅记录暂时无法核对。");
    });
    return () => controller.abort();
  }, []); // Each new scan, project, session, version and expansion remounts the comparison.
  if (error) return <div role="alert" className="mi-warning">{error}</div>;
  if (!result) return <span role="status">正在核对原回答和记忆版本…</span>;
  const { oldNote, newNote, oldText, newText } = result;
  const sameTurn = before.turn_id === after.turn_id;
  const versions: [number, number] = [before.version, after.version];
  const turns = (sameTurn ? [before] : [before, after]).map(row => ({
    session_id: row.session_id, turn_id: row.turn_id,
    label: sameTurn ? "同一轮次" : "v" + row.version + " 回答轮次",
  }));
  return <div className="mu-pair">
    {newNote.needs_confirmation && <p className="mi-warning">当前记忆有待确认的整理提醒。</p>}
    {oldNote.title !== newNote.title && <Difference field="记忆标题" versions={versions} before={oldNote.title} after={newNote.title} />}
    {oldNote.content !== newNote.content
      ? <Difference field="记忆正文" versions={versions} before={oldNote.content} after={newNote.content} />
      : <p>两版记忆正文相同。</p>}
    {oldText === newText ? <><strong>两次回答相同</strong><p>{oldText}</p></>
      : <Difference field="对应回答" versions={versions} before={oldText} after={newText} />}
    <div className="cu-usage">
      <button className="mu-link mu-expand" type="button" aria-expanded={usage} disabled={busy}
        onClick={() => setUsage(!usage)}><BarChartIcon aria-hidden="true" />
        {sameTurn ? "同一轮回答 · 查看本轮用量" : "对比两轮用量"}<ChevronRightIcon aria-hidden="true" />
      </button>
      {usage && <TurnUsage items={turns} token={token} workspace={workspace} label="记忆查阅轮次用量" />}
    </div>
  </div>;
}
