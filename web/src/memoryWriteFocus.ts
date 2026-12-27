import type { SessionEvent } from "./types";

export type WriteFocus = {
  turn: string;
  id: string;
  updatedAt: string;
  proposal?: { id: string; version: number };
};

function matchesResult(event: SessionEvent, write: WriteFocus): boolean {
  const tool = write.proposal ? "project_memory_propose" : "project_memory_save";
  if (event.type !== "tool_result" || event.name !== tool || event.ok !== true ||
      !event.id?.trim() || typeof event.content !== "string" ||
      (event.turn_id !== undefined && event.turn_id !== write.turn)) return false;

  let parsed: unknown;
  try {
    parsed = JSON.parse(event.content);
  } catch {
    return false;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return false;
  const receipt = parsed as Record<string, unknown>;
  if (receipt.id !== write.id || receipt.truncated === true) return false;

  if (write.proposal) {
    // A proposal records the baseline timestamp. The official revision is dated at merge.
    return receipt.status === "pending_user_review" && receipt.official_changed === false &&
      receipt.proposal_id === write.proposal.id && receipt.version === write.proposal.version;
  }
  // Keep the full timestamp, including any sub-millisecond digits.
  return receipt.saved === true && receipt.updated_at === write.updatedAt;
}

export function findWritingResult(events: SessionEvent[], write: WriteFocus): SessionEvent | undefined {
  if (!write.turn.trim() || !write.id.trim()) return undefined;
  if (write.proposal) {
    if (!write.proposal.id.trim() || !Number.isSafeInteger(write.proposal.version) ||
        write.proposal.version < 1) return undefined;
  } else if (!write.updatedAt.trim()) return undefined;

  let inTurn = false;
  let match: SessionEvent | undefined;
  for (const event of events) {
    if (event.type === "turn_start") {
      inTurn = event.id === write.turn;
    } else if (event.type === "turn_end") {
      inTurn = false;
    } else if (inTurn && matchesResult(event, write)) {
      if (match) return undefined;
      match = event;
    }
  }
  return match;
}
