import { ArrowRightIcon, ChevronRightIcon } from "@radix-ui/react-icons";
import type { ReactNode } from "react";
import { CollaborationIcon } from "./CollaborationIcon";
import { nonempty, record } from "./resultDocument";
import type { Annotation } from "./revisionComparison";
import "./delivery-audit.css";

const entryLabels: Record<Annotation["state"], string> = {
  located: "改动中找到引文", retained: "两稿都有这段文字", unchanged: "另一稿也有该引文",
  multiple: "引文有多处匹配", missing: "未找到引文", path: "交付清单中没有此文件",
  pending: "待作者确认", unknown: "需手动核对",
};
const requests = { question: "提问", message: "消息", proposal: "提案", cowork_invite: "协作邀请" };

type Entry = {
  number: number; state: keyof typeof entryLabels;
  path?: string | null; line?: number | null; side?: "before" | "after" | null;
};
export type AuditRevision = {
  agent_id: string; session_id: string; request_id: string;
  delivered_turn: string | null; result_id: string | null; published_turn: string | null;
  state: "checked" | "unavailable" | "undelivered"; entries: Entry[];
};
type Figure = { label: string; occurrences: { path: string; line: number; value: string }[] };
type Discussion = {
  tunnel_id: string; message_id: string; from: string; to: string;
  kind: keyof typeof requests; sent_at: string; state: "awaiting_reply" | "awaiting_work";
};
export type Audit = {
  version: 1; documents: number; skipped_files: number; count: number;
  figures: Figure[]; discussions: Discussion[]; revisions: AuditRevision[];
};
type Props = {
  children?: ReactNode;
  audit: Audit; names: Record<string, string>;
  onOpenTunnel?: (tunnelId: string, messageId: string) => void;
  onRevision?: (ref: AuditRevision) => void;
  onReceipt?: (ref: AuditRevision) => void;
};

function integer(value: unknown, min = 0): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= min;
}

function figure(row: unknown): row is Figure {
  return record(row) && nonempty(row.label) && Array.isArray(row.occurrences) && row.occurrences.length >= 2 &&
    row.occurrences.every(item => record(item) && nonempty(item.path) && integer(item.line, 1) && nonempty(item.value));
}

function discussion(row: unknown): row is Discussion {
  return record(row) && nonempty(row.tunnel_id) && nonempty(row.message_id) &&
    nonempty(row.from) && nonempty(row.to) && row.from !== row.to &&
    nonempty(row.sent_at) && Number.isFinite(Date.parse(row.sent_at)) &&
    nonempty(row.kind) && Object.hasOwn(requests, row.kind) &&
    row.state === (row.kind === "cowork_invite" ? "awaiting_work" : "awaiting_reply");
}

function entry(row: unknown): row is Entry {
  return record(row) && integer(row.number, 1) && nonempty(row.state) && Object.hasOwn(entryLabels, row.state) &&
    (row.path == null || nonempty(row.path)) && (row.line == null || integer(row.line, 1)) &&
    (row.side == null || row.side === "before" || row.side === "after");
}

function revision(row: unknown): row is AuditRevision {
  return record(row) && nonempty(row.agent_id) && nonempty(row.session_id) && nonempty(row.request_id) &&
    [row.result_id, row.published_turn, row.delivered_turn].every(id => id === null || nonempty(id)) &&
    (row.state === "checked" || row.state === "unavailable" || row.state === "undelivered") &&
    Array.isArray(row.entries) && (row.state !== "checked" || row.entries.length > 0) &&
    row.entries.every(entry) && new Set(row.entries.map(e => e.number)).size === row.entries.length;
}

function pending(item: Entry) {
  return item.state !== "located" && item.state !== "retained";
}

function messageKey(row: Discussion) {
  return JSON.stringify([row.tunnel_id, row.message_id]);
}

// A partial snapshot could show a misleading zero. Older reviews simply omit this panel.
export function deliveryAudit(raw: unknown): Audit | undefined {
  if (!record(raw) || raw.version !== 1 || !integer(raw.documents) || !integer(raw.skipped_files)) return;
  const { figures, discussions, revisions } = raw;
  if (!Array.isArray(figures) || !figures.every(figure) ||
      !Array.isArray(discussions) || !discussions.every(discussion) ||
      !Array.isArray(revisions) || !revisions.every(revision)) return;
  if (new Set(discussions.map(messageKey)).size !== discussions.length ||
      new Set(revisions.map(row => row.request_id)).size !== revisions.length) return;
  const count = figures.length + discussions.length + revisions.reduce((sum, row) =>
    sum + (row.state === "checked" ? row.entries.filter(pending).length : 1), 0);
  return { version: 1, documents: raw.documents, skipped_files: raw.skipped_files, figures, discussions, revisions, count };
}

function location(item: Entry) {
  const side = item.side === "before" ? "底稿" : item.side === "after" ? "交付稿" : "";
  if (!side && !item.line && !item.path) return;
  return [side, item.path ?? "正文", item.line && `第 ${item.line} 行`].filter(Boolean).join(" · ");
}

export function DeliveryAudit({ audit, names, onOpenTunnel, onRevision, onReceipt, children }: Props) {
  const { documents, skipped_files, figures, discussions, revisions, count } = audit;
  function actor(id: string) {
    const name = Object.hasOwn(names, id) && nonempty(names[id]) ? names[id] : id;
    const duplicate = name !== id && Object.keys(names).some(other => other !== id && names[other] === name);
    return <bdi title={id}>{name}{duplicate && `（${id}）`}</bdi>;
  }
  return <details className="wr-audit">
    <summary>
      <CollaborationIcon action="final_review" /><strong>交付核对</strong>
      <span className="wr-model">待核对 {count} 项</span>
      {skipped_files > 0 && <span className="wr-model">未检查 {skipped_files} 个文件</span>}
      <ChevronRightIcon className="wr-chevron" aria-hidden="true" />
    </summary>
    <p className="wr-hint">复盘时检查了 {documents} 份文本。{skipped_files > 0 && "未检查的文件另计。"}</p>
    {children}
    {figures.length > 0 && <section aria-label="数字差异">
      <h3>数字差异 · {figures.length} 项</h3>
      <ul>{figures.map(({ label, occurrences }, i) => <li key={i}>
        <strong>{label}</strong>
        {occurrences.map(({ value, path, line }, j) => <div className="wr-audit-line" key={j}>
          <bdi className="wr-audit-value">{value}</bdi>
          <span className="wr-model">{path} · 第 {line} 行</span>
        </div>)}
      </li>)}</ul>
    </section>}
    {discussions.length > 0 && <section aria-label="未收尾的协商">
      <h3>未收尾的协商 · {discussions.length} 条</h3>
      <ul>{discussions.map(row => <li key={messageKey(row)}>
        <div className="wr-audit-line">
          <CollaborationIcon action={row.kind} />
          <strong>{actor(row.from)} → {actor(row.to)}</strong>
          <span>{requests[row.kind]} · {row.state === "awaiting_work" ? "待交回" : "待回复"}</span>
        </div>
        <div className="wr-audit-line">
          <time className="wr-model" dateTime={row.sent_at} title={row.sent_at}>{new Date(row.sent_at).toLocaleString("zh-CN")}</time>
          {onOpenTunnel && <button type="button" className="wr-memory"
            onClick={() => onOpenTunnel(row.tunnel_id, row.message_id)}>查看原消息<ArrowRightIcon aria-hidden="true" /></button>}
        </div>
      </li>)}</ul>
    </section>}
    {revisions.length > 0 && <section aria-label="修订依据">
      <h3>修订依据 · {revisions.length} 单</h3>
      <p className="wr-model">引文定位只标出文字所在位置，意见落实情况请对照原稿和交付稿。</p>
      <ul>{revisions.map((row, i) => <li key={row.request_id}>
        <div className="wr-audit-line">
          <strong>{actor(row.agent_id)}</strong>
          <span className="wr-model" title={row.request_id}>修订单 {i + 1}</span>
          {row.state === "checked" ? <span>{row.entries.length} 条意见 · 待核对 {row.entries.filter(pending).length} 条</span>
            : <span>{row.state === "unavailable" ? "核对资料不足" : "作者尚未交付"}</span>}
          {row.result_id && row.published_turn && onRevision && <button type="button" className="wr-memory"
            onClick={() => onRevision(row)}>查看本稿协商<ArrowRightIcon aria-hidden="true" /></button>}
          {row.state === "checked" && row.delivered_turn && onReceipt && <button type="button" className="wr-memory"
            onClick={() => onReceipt(row)}>查看修订回执<ArrowRightIcon aria-hidden="true" /></button>}
        </div>
        {row.state === "checked" && row.entries.map(item => <div className="wr-audit-line" key={item.number}>
          <span className={pending(item) ? undefined : "wr-hint"}>第 {item.number} 条 · {entryLabels[item.state]}</span>
          <span className="wr-model">{location(item)}</span>
        </div>)}
      </li>)}</ul>
    </section>}
  </details>;
}
