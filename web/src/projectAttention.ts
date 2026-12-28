import { createContext, useContext, useSyncExternalStore } from "react";
import type { OrganizeInbox, ResultInboxSummary } from "./resultInboxModel";

export type AttentionConversation = { kind: "team" | "chat"; id: string };
export type SuggestionTarget = { id: string; review_id: string };
export type AttentionDestination = {
  workspace: string;
  page: "updates" | "proposals" | "issues" | "reviews" | "accepted" | "sync" | "milestones";
  conversation?: AttentionConversation;
  suggestion?: SuggestionTarget;
};
export type AttentionSummary = {
  workspace: string; revision: string; has_history: boolean;
  proposals: number; issues: number; suggestions: number; accepted: number;
  reviewing: number; blocked: number; incomplete: boolean; warnings: string[];
  conversations?: (AttentionConversation & { pending: number; delivery: number })[];
  result_inbox?: ResultInboxSummary;
};
export type AttentionState = {
  summary?: AttentionSummary; loading: boolean; error: string; refresh: () => void;
  inboxLoading?: boolean; refreshInbox?: () => void;
  organizeInbox?: OrganizeInbox;
};
export type AttentionFeed = {
  workspace: string; subscribe: (listener: () => void) => () => void;
  snapshot: () => AttentionState;
};
export const AttentionContext = createContext<AttentionFeed | undefined>(undefined);
const empty = () => undefined;
const noSubscription = () => empty;

export function useProjectAttention(workspace?: string) {
  const feed = useContext(AttentionContext);
  const active = workspace && feed?.workspace === workspace ? feed : undefined;
  return useSyncExternalStore(active?.subscribe ?? noSubscription, active?.snapshot ?? empty);
}

// In-process destinations only. Opening the settings portal should never
// remount the composer, send a message, or publish IDs on DOM events.
type Open = (destination: AttentionDestination) => void | boolean;
type Invalidate = (workspace: string, reason: "activity" | "settings") => void;
const routes = new Set<Open>();
const dirty = new Set<Invalidate>();

export function watchAttentionOpen(listener: Open) {
  routes.add(listener);
  return () => { routes.delete(listener); };
}
export function openAttention(destination: AttentionDestination, unavailable?: () => void) {
  let opened = false;
  for (const listener of routes) if (listener(destination) === true) opened = true;
  if (!opened) unavailable?.();
}
export function watchAttentionChanges(listener: Invalidate) {
  dirty.add(listener);
  return () => { dirty.delete(listener); };
}
export function invalidateAttention(workspace: string, reason: "activity" | "settings" = "activity") {
  for (const listener of dirty) listener(workspace, reason);
}
