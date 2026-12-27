import { rpc } from "./api";
import type { KeiConfig } from "./teamTypes";

// Share only local reads for the exact project token. No credentials, model
// records, workspace paths, authorization URLs or tokens leave this window.
type Subscriber = (config: KeiConfig) => void;
type Feed = {
  listeners: Set<Subscriber>;
  value?: KeiConfig;
  flight?: { abort: AbortController; result: Promise<KeiConfig | undefined> };
};
const feeds = new Map<string, Feed>();
let channel: BroadcastChannel | undefined;
let refreshTimer: ReturnType<typeof setTimeout> | undefined;
let workspaces = 0;

function invalidate(except?: string) {
  for (const token of feeds.keys()) {
    if (token !== except) void readKei(token, true).catch(() => {});
  }
}
function scheduleRefresh() {
  if (refreshTimer !== undefined) return;
  refreshTimer = setTimeout(() => {
    refreshTimer = undefined;
    invalidate();
  }, 75);
}
function visible() {
  if (!document.hidden) scheduleRefresh();
}

export function watchKei(token: string, listener: Subscriber, workspace = false) {
  if (!feeds.size) {
    window.addEventListener("focus", visible);
    document.addEventListener("visibilitychange", visible);
    try {
      if (window.BroadcastChannel) {
        channel = new window.BroadcastChannel("aris-kei-v1");
        channel.onmessage = ({ data }) => { if (data === "changed") scheduleRefresh(); };
      }
    } catch { /* Some webviews only allow focus-based refresh. */ }
  }
  const feed: Feed = feeds.get(token) ?? { listeners: new Set() };
  feeds.set(token, feed);
  feed.listeners.add(listener);
  if (workspace) workspaces++;
  if (feed.value) listener(feed.value);
  return () => {
    if (workspace) workspaces--;
    feed.listeners.delete(listener);
    if (!feed.listeners.size) {
      feed.flight?.abort.abort();
      feeds.delete(token);
    }
    if (!feeds.size) {
      window.removeEventListener("focus", visible);
      document.removeEventListener("visibilitychange", visible);
      clearTimeout(refreshTimer);
      refreshTimer = undefined;
      channel?.close();
      channel = undefined;
    }
  };
}

function accept(feed: Feed, next: KeiConfig) {
  const prior = feed.value;
  if (prior && next.revision && prior.revision === next.revision &&
    JSON.stringify(prior.effective_model) === JSON.stringify(next.effective_model)) {
    // Health changes do not create a configuration revision. Cache the latest
    // snapshot for a newly mounted panel without restarting chat observers.
    feed.value = next;
    return;
  }
  feed.value = next;
  for (const listener of feed.listeners) listener(next);
}

export function readKei(token: string, force = false): Promise<KeiConfig | undefined> {
  const feed = feeds.get(token);
  if (!feed) return Promise.resolve(undefined);
  if (feed.flight && !force) return feed.flight.result;
  feed.flight?.abort.abort();
  const abort = new AbortController();
  const result = rpc<KeiConfig>(token, "kei/config", {}, abort.signal)
    .then(next => {
      if (abort.signal.aborted) return;
      accept(feed, next);
      return next;
    }).catch(error => {
      if (!abort.signal.aborted) throw error;
      return undefined;
    }).finally(() => {
      if (feed.flight?.abort === abort) feed.flight = undefined;
    });
  feed.flight = { abort, result };
  return result;
}

// Only a successful write or completed import broadcasts. Reads never echo.
export function keiChanged(token: string, saved?: KeiConfig) {
  const feed = feeds.get(token);
  if (saved && feed) {
    feed.flight?.abort.abort();
    feed.flight = undefined;
    accept(feed, saved);
  }
  invalidate(saved ? token : undefined);
  channel?.postMessage("changed");
}

// When a model panel closes, the workspace takes over only a known live
// authorization. Reading its terminal state refreshes each active project with
// that project's own token, even if the user has switched projects meanwhile.
const detached = new Map<string, AbortController>();
const panels = new Map<string, number>();
export function attachImport(token: string) {
  const inWorkspace = workspaces > 0;
  detached.get(token)?.abort();
  panels.set(token, (panels.get(token) ?? 0) + 1);
  return (pending: boolean) => {
    const others = (panels.get(token) ?? 1) - 1;
    if (others) { panels.set(token, others); return; }
    panels.delete(token);
    if (!pending) return;
    // Allow React to mount the next workspace before checking for listeners.
    void Promise.resolve().then(() => {
      if (panels.has(token) || (!inWorkspace && !workspaces) || detached.has(token)) return;
      const abort = new AbortController();
      detached.set(token, abort);
      let timer: ReturnType<typeof setTimeout>;
      abort.signal.addEventListener("abort", () => {
        clearTimeout(timer);
        detached.delete(token);
      }, { once: true });
      let failures = 0;
      async function poll() {
        if (!workspaces) { abort.abort(); return; }
        try {
          const result = await rpc<{ status: string }>(token, "kei/import/status", {}, abort.signal);
          if (abort.signal.aborted) return;
          if (result.status !== "pending" && result.status !== "exchanging") {
            abort.abort();
            if (result.status === "completed") keiChanged(token);
            return;
          }
          failures = 0;
        } catch {
          if (abort.signal.aborted) return;
          if (++failures >= 3) { abort.abort(); return; }
        }
        timer = setTimeout(() => void poll(), 1500 * (1 + failures));
      }
      timer = setTimeout(() => void poll(), 1500);
    });
  };
}
