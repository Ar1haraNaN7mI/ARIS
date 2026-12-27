import { lazy, Suspense, useState } from "react";
import { ArrowTopRightIcon, ChevronRightIcon, FileTextIcon, ReaderIcon } from "@radix-ui/react-icons";
import { MemoryResultSources } from "../MemoryResultSources";
import { MemoryActivity, useMemoryImpact } from "./MemoryImpact";
import { changes, deliveryVersion, relations, statuses, type HistoryTarget } from "./inboxItems";
import { readerLabels, receiptRelation, receiptRows, type UpdateItem } from "./updateIndex";

const UpdateComparison = lazy(() => import("./UpdateComparison"));

type Props = {
  token: string; workspace: string; item: UpdateItem; busy: boolean; archived: boolean;
  onHistory: (id: string, target?: HistoryTarget) => void;
};

function Receipts({ token, workspace, item, busy, archived }: Props) {
  const { reader, note } = item;
  const { failure, locked, jump } = useMemoryImpact({ token, workspace, current: note, busy });
  if (!reader) return null;
  const old = reader.previous;
  const check = !archived && !note.deleted && !reader.latest.active && old?.assistant_id &&
    !old.active && receiptRelation(old) !== "provided" && (reader.status === "pending" || reader.status === "mixed");
  return <div className="mu-evidence">
    {failure && <div className="pm-error" role="alert">{failure}</div>}
    <div className="mi-meta">会话编号 <code>{item.session}</code></div>
    {check && jump && <button type="button" className="mu-link" disabled={locked}
      onClick={() => void jump(old, { id: note.id, version: note.version, updated_at: note.updated_at,
        turn_id: old.turn_id, seenVersion: old.version })}>
      回到原回答准备复核 <ArrowTopRightIcon aria-hidden="true" />
    </button>}
    {!archived && !note.deleted && old?.assistant_id && !old.active && reader.current?.assistant_id &&
      !reader.current.active && old.assistant_id !== reader.current.assistant_id && receiptRelation(old) !== "provided" &&
      (reader.status === "current" || reader.status === "indirect") &&
      <Suspense fallback={<span role="status">正在加载对比工具…</span>}>
        <UpdateComparison token={token} workspace={workspace} note={note} before={old} after={reader.current} busy={locked} />
      </Suspense>}
    {receiptRows(reader).map(row => <MemoryActivity key={JSON.stringify([row.version, row.turn_id, row.assistant_id, row.active])}
      token={token} workspace={workspace} current={note} deleted={note.deleted}
      stamp={row.version === note.version ? note.updated_at : undefined}
      rows={[archived ? { ...row, archived: true } : row]} disabled={locked}
      onOpen={!archived && jump ? () => void jump(row) : undefined} />)}
  </div>;
}

export function UpdateEvidence(props: Props) {
  const { item, busy, onHistory } = props;
  const { reader, note, role, lane, links } = item;
  const [open, setOpen] = useState(false);
  const history = (version: number, relation: ReturnType<typeof receiptRelation>, origin = "会话记录") => {
    const target = deliveryVersion(note, { version, relation });
    return target ? <button type="button" className="mu-link" disabled={busy}
      aria-label={`${origin} v${version} · ${note.title} · ${role} · ${relations[relation]}`}
      onClick={() => onHistory(note.id, target)}>v{version} · {relations[relation]}</button> : null;
  };
  return <div className="mu-item">
    <div className="mu-item-head">
      <strong title={item.session}>{role}</strong><span aria-hidden="true">/</span>
      <button type="button" className="mu-link" disabled={busy} onClick={() => onHistory(note.id)}
        aria-label={"版本历史 · " + note.title + " · " + role}>{note.title}</button>
      <span>{note.deleted ? "已删除" : "当前"} v{note.version}</span>
      {reader?.latest.active && <b className="mi-active">本机执行中</b>}
    </div>
    {reader && <>
      <div className="mu-reader" data-state={reader.status}>
        <ReaderIcon aria-hidden="true" />
        <span>{readerLabels[reader.status]}</span>
        {reader.previous && history(reader.previous.version, receiptRelation(reader.previous))}
        {reader.previous && reader.current && <span aria-hidden="true">/</span>}
        {reader.current && history(reader.current.version, receiptRelation(reader.current))}
        <button type="button" className="mu-link mu-expand" aria-expanded={open}
          aria-label={(open ? "收起回执" : "查看回执") + " · " + role + " · " + note.title}
          onClick={() => setOpen(v => !v)}>{open ? "收起回执" : "查看回执"}<ChevronRightIcon aria-hidden="true" /></button>
      </div>
      {reader.status === "mixed" && <div className="mi-note">旧版和当前版出现在同一时间，或之后又查阅过旧版。请展开回执核对。</div>}
      {open && <Receipts {...props} />}
    </>}
    {lane && <>
      <div className="mu-delivery" data-state={lane.status}>
        <FileTextIcon aria-hidden="true" />
        <strong>交付 · {statuses[lane.status] ?? "待核对"}</strong>
        {lane.files.map(file => <code key={file}>{file}</code>)}
      </div>
      {links.map((link, i) => {
        const target = deliveryVersion(note, link);
        return <div key={i} className="mu-source">
          {target ? history(target.version, target.relation, "交付依据") : <span>{relations[link.relation]}</span>}
          {changes[link.change] !== relations[link.relation] && <span>{changes[link.change]}</span>}
          {!note.deleted && <MemoryResultSources sources={link.via_results} />}
        </div>;
      })}
    </>}
  </div>;
}
