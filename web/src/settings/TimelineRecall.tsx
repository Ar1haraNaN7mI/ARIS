import { useId } from "react";
import { CounterClockwiseClockIcon, ScissorsIcon } from "@radix-ui/react-icons";
import { ruleMatches, validPolicy, type RecallPolicy, type RecallRule } from "./MemoryRecallPolicy";
import type { Revision } from "./memoryOrigins";

// History can omit individual damaged notes. Match each current head independently,
// without promoting an older, still-visible revision when the feed is filtered.
export function timelineRules(policy: RecallPolicy | undefined, heads: ReadonlyMap<string, Revision>) {
  const rules = new Map<string, RecallRule>();
  if (!validPolicy(policy)) return rules;
  const seen = new Set<string>();
  for (const item of policy.items) {
    const head = heads.get(item?.id);
    if (!head || head.action === "deleted") continue;
    if (seen.has(item.id)) rules.delete(item.id);
    else if (ruleMatches(item, head.entry, policy.fade_days)) rules.set(item.id, item);
    seen.add(item.id);
  }
  return rules;
}

export function currentMode(rule: RecallRule) {
  if (rule.mode === "pinned") return rule.blocked ? "常驻暂停" : "常驻";
  if (rule.mode === "search_only") return "仅检索";
  return rule.faded ? "自动 · 已淡出" : "自动";
}

function impact(rule: RecallRule) {
  if (rule.mode === "search_only") return "保留仅检索";
  if (rule.mode === "pinned") return rule.blocked ? "需核对后重新设为常驻" : "常驻需重设";
  if (rule.faded) return "解除淡出";
  return rule.blocked ? "请重新核对使用方式" : "保留自动匹配";
}

export function restoredMode(now: RecallRule, before?: RecallRule) {
  const current = "新版本由你维护，当前使用方式为" + currentMode(now) + "。";
  if (now.blocked) return current + "请核对整理提醒。";
  if (now.mode === "auto" && before?.mode === "pinned") return current + "如需常驻，请重新设置。";
  if (now.mode === "auto" && before?.faded && !now.faded) return current + "已解除淡出。";
  return current;
}

export function RollbackButton({ row, rule, busy, undo, onRestore, onPartial, selecting }: {
  row: Revision; rule?: RecallRule; busy: boolean; undo?: boolean; onRestore: () => void;
  onPartial?: () => void; selecting?: boolean;
}) {
  const hint = useId();
  const title = (undo ? "恢复回滚前的「" : "恢复「") + row.entry.title + "」的标题和内容，保留全部历史";
  return <span className="mt-restore-action">
    <span className="mt-restore-options">
      {onPartial && <button type="button" className="sc-button mt-rollback" disabled={busy}
        aria-label={"局部回滚 · 从 v" + row.version + " 选择内容"} aria-expanded={!!selecting}
        aria-describedby={rule ? hint : undefined} onClick={onPartial}>
        <ScissorsIcon aria-hidden="true" />{selecting ? "收起选择" : "局部回滚"}
      </button>}
      <button type="button" className="sc-button mt-rollback" disabled={busy || selecting} title={title} onClick={onRestore}
        aria-describedby={rule ? hint : undefined}>
        <CounterClockwiseClockIcon aria-hidden="true" />{undo ? "撤销本次回滚 · 恢复 v" : "回滚到 v"}{row.version}
      </button>
    </span>
    {rule && <small id={hint}>新版本由你维护 · {impact(rule)}</small>}
  </span>;
}
