import { useId, useState } from "react";
import { BellIcon, ChevronRightIcon, ExclamationTriangleIcon, ReloadIcon, UpdateIcon } from "@radix-ui/react-icons";
import { openAttention, type AttentionDestination, type AttentionState, type AttentionSummary } from "./projectAttention";
import "./project-attention.css";

type Marker = NonNullable<AttentionSummary["conversations"]>[number];
type Entry = { page: AttentionDestination["page"]; label: string; count: number; unit: string };

// Counts have different units and accepted suggestions are a subset. Use the
// highest-priority item as a preview, never a sum across these categories.
function entries(summary: AttentionSummary): Entry[] {
  const list: Entry[] = [
    { page: "sync", label: "自动复核需处理", count: summary.blocked, unit: "项" },
    { page: "proposals", label: "备选方案", count: summary.proposals, unit: "份" },
    { page: "issues", label: "记忆整理提醒", count: summary.issues, unit: "项" },
    { page: "reviews", label: "KEI 待跟进建议", count: summary.suggestions, unit: "条" },
    { page: "accepted", label: "其中已采纳", count: summary.accepted, unit: "条" },
    { page: "sync", label: "排队或复核中", count: summary.reviewing, unit: "项" },
  ];
  if (summary.conversations?.length)
    list.splice(1, 0, { page: "updates", label: "待核对会话", count: summary.conversations.length, unit: "个" });
  return list.filter(item => item.count > 0);
}

export function ProjectAttentionPanel({ workspace, state, locked }: {
  workspace: string; state: AttentionState; locked: boolean;
}) {
  const [expanded, setExpanded] = useState(false);
  const id = useId();
  const { summary, error, loading, refresh } = state;
  const links = summary ? entries(summary) : [];
  const partial = summary?.incomplete || !!summary?.warnings.length;
  const unknown = summary?.has_history && !summary.conversations;
  if (!expanded && !links.length && !error && !partial) return null;
  const first = links[0];
  const preview = error ? "读取失败" : partial ? "部分记录缺失"
    : first ? first.label + " " + first.count : loading ? "" : unknown ? "待核对" : "已处理";
  const Icon = error || partial || summary?.blocked ? ExclamationTriangleIcon : BellIcon;
  return <div className="pr-attention">
    <button type="button" className="pr-attention-toggle" aria-expanded={expanded} aria-controls={expanded ? id : undefined}
      title={preview ? "项目提醒 · " + preview : "项目提醒"}
      onClick={() => setExpanded(open => !open)}>
      <Icon aria-hidden="true" /><strong>项目提醒</strong> <span>{preview}</span><ChevronRightIcon aria-hidden="true" />
    </button>
    {expanded && <div className="pr-attention-list" id={id} aria-busy={loading}>
      {error && <p role="alert">{error}</p>}
      {partial && <p role="status">{summary?.warnings.length ? summary.warnings.join(" ") : "仅显示已读取的记录。"}</p>}
      {links.map(({ page, label, count, unit }) => <button key={label} type="button"
        disabled={locked} onClick={() => openAttention({ workspace, page })}>
        <span>{label}</span> <strong>{count} {unit}</strong>
      </button>)}
      {unknown && !loading && <button type="button" disabled={locked}
        onClick={() => openAttention({ workspace, page: "updates" })}>会话影响尚未核对<ChevronRightIcon aria-hidden="true" /></button>}
      {!links.length && !error && !partial && !unknown && !loading && <p role="status">当前没有待处理的提醒。</p>}
      <button className="pr-attention-refresh" type="button" aria-label="刷新项目提醒" disabled={locked || loading} onClick={refresh}>
        <ReloadIcon aria-hidden="true" />{loading ? "刷新中" : "刷新"}
      </button>
    </div>}
  </div>;
}

export function ConversationAttention({ workspace, name, item, locked }: {
  workspace: string; name: string; item: Marker; locked: boolean;
}) {
  const { kind, id, pending, delivery } = item;
  const label = (kind === "team" ? "协作会话" : "独立聊天") + "「" + name + "」有 " + pending + " 条记忆记录待核对" +
    (delivery ? "，其中 " + delivery + " 条涉及交付" : "");
  return <button type="button" className="pr-attention-badge" disabled={locked} title={label} aria-label={label}
    onClick={() => openAttention({ workspace, page: "updates", conversation: { kind, id } })}>
    <UpdateIcon aria-hidden="true" />{pending}
  </button>;
}
