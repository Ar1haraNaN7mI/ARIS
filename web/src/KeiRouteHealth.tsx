import { useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, createContext, type ReactNode } from "react";
import { ClockIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { routeReason, routeState } from "./keiHealthLabels";
import type { KeiConfig } from "./teamTypes";
import "./kei-route-health.css";

type Health = NonNullable<KeiConfig["health"]>;
type Props = {
  token: string; saved: KeiConfig; draft: KeiConfig; keyDraft: boolean; busy: boolean; children: ReactNode;
};
const Context = createContext<{
  health: Health; elapsed: number; pending: boolean; notice: string; error: string;
  resettable: boolean; read: (id?: string) => void;
} | null>(null);

// A draft can still have the same profile ID after a change of gateway, model,
// protocol or key. Only associate health and reset actions with saved bindings.
function savedRoutes(saved: KeiConfig, draft: KeiConfig, keyDraft: boolean) {
  const originals = new Map(saved.profiles.map(p => [p.id, p]));
  return new Set(draft.profiles.flatMap(profile => {
    const old = originals.get(profile.id);
    if (!old || profile.model.trim() !== old.model.trim() || profile.family !== old.family ||
      (profile.protocol ?? null) !== (old.protocol ?? null) || (profile.api_key_env ?? null) !== (old.api_key_env ?? null) ||
      (profile.base_url ?? draft.base_url).trim() !== (old.base_url ?? saved.base_url).trim() ||
      (keyDraft && !old.api_key_env)) return [];
    return [profile.id];
  }));
}

export function KeiRouteHealth({ token, saved, draft, keyDraft, busy, children }: Props) {
  const [snapshot, setSnapshot] = useState(() => ({ health: saved.health ?? {}, at: Date.now() }));
  const [now, setNow] = useState(Date.now);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);
  const [visible, setVisible] = useState(!document.hidden);
  const request = useRef<AbortController | null>(null);
  const bindings = useMemo(() => savedRoutes(saved, draft, keyDraft), [saved, draft, keyDraft]);
  const health = useMemo(() => Object.fromEntries(
    Object.entries(snapshot.health).filter(([id]) => bindings.has(id))), [snapshot, bindings]);
  const elapsed = Math.max(0, now - snapshot.at);

  useLayoutEffect(() => {
    setSnapshot({ health: saved.health ?? {}, at: Date.now() });
    setError("");
    setNotice("");
    setPending(false);
    return () => { request.current?.abort(); request.current = null; };
  }, [token, saved]);

  const read = useCallback(async (id?: string) => {
    if (request.current || busy || (id && !saved.revision)) return;
    const controller = new AbortController();
    const { signal } = controller;
    request.current = controller;
    setPending(true);
    setError("");
    setNotice("");
    try {
      const { health } = await rpc<{ health: Health }>(token, id ? "kei/health/reset" : "kei/health",
        id ? { profile_id: id, revision: saved.revision } : {}, signal);
      if (signal.aborted) return;
      if (!health || typeof health !== "object") throw new Error("线路状态暂不可用，请刷新后重试。");
      setSnapshot({ health, at: Date.now() });
      if (id) setNotice("已解除这条线路的冷却，下次任务可重试。");
    } catch (reason) {
      if (!signal.aborted) setError(errorText(reason));
    } finally {
      if (request.current === controller) { request.current = null; setPending(false); }
    }
  }, [token, busy, saved.revision]);

  useEffect(() => {
    let refresh: ReturnType<typeof setTimeout>;
    const update = () => {
      setVisible(!document.hidden);
      setNow(Date.now());
      clearTimeout(refresh);
      if (!document.hidden) refresh = setTimeout(() => void read(), 150);
    };
    window.addEventListener("focus", update);
    document.addEventListener("visibilitychange", update);
    return () => {
      clearTimeout(refresh);
      window.removeEventListener("focus", update);
      document.removeEventListener("visibilitychange", update);
    };
  }, [read]);

  // Count down locally for all aliases. A health read only checks local state,
  // including when the next task is allowed to test a recovering route.
  useEffect(() => {
    if (!visible || !Object.values(snapshot.health).some(row => row.state === "cooldown")) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [snapshot, visible]);
  useEffect(() => {
    const rows = Object.values(snapshot.health);
    if (!rows.length || pending || busy || error || !visible) return;
    const delay = rows.reduce((ms, row) => Math.min(ms, row.state === "probing" ? 2500 :
      row.state === "cooldown" ? Math.max(1000, snapshot.at + row.retry_after_secs * 1000 - Date.now()) : ms), 10000);
    const timer = setTimeout(() => void read(), delay);
    return () => clearTimeout(timer);
  }, [snapshot, pending, busy, error, visible, read]);

  return <Context.Provider value={{ health, elapsed, pending: busy || pending, notice, error,
    read, resettable: !!saved.revision }}>{children}</Context.Provider>;
}

export function HealthSummary() {
  const state = useContext(Context);
  if (!state) return null;
  return <>
    <button type="button" className="icon-button kh-refresh" disabled={state.pending}
      aria-label="刷新线路状态" title="刷新本地线路状态" onClick={() => state.read()}><ReloadIcon /></button>
    {!!Object.keys(state.health).length && <div className="kh-info">
      有可用备用模型时才会跳过冷却线路，固定单模型仍直连。同网关、Key、模型和协议共享冷却状态。提前允许重试只解除冷却，不发送模型请求。
      <details>
        <summary>自动恢复规则</summary>
        首次限流或超时等待 30 秒，连接或服务异常等待 15 秒。连续故障时等待时间翻倍，最长 5 分钟。网关要求更长等待时按网关指示执行。到期后由下一次任务验证恢复情况。
      </details>
    </div>}
    {state.notice && <span role="status">{state.notice}</span>}
    {state.error && <span className="kh-error" role="alert">{state.error}</span>}
  </>;
}

export function ProfileHealth({ id, label }: { id: string; label: string }) {
  const state = useContext(Context);
  const row = state?.health[id];
  if (!state || !row) return null;
  const cooling = row.state === "cooldown" && row.retry_after_secs * 1000 > state.elapsed;
  return <div className="kh-line" title={"最近失败 · " + new Date(row.last_failure_at_ms).toLocaleString("zh-CN")}>
    <ClockIcon aria-hidden="true" />
    <span>{routeReason(row)} · 连续失败 {row.failures} 次</span>
    <strong>{routeState(row, state.elapsed)}</strong>
    {cooling && state.resettable && <button type="button" disabled={state.pending}
      aria-label={"提前允许重试 · " + label} onClick={() => state.read(id)}>提前允许重试</button>}
  </div>;
}

export function BackupHealth({ ids }: { ids: string[] }) {
  const state = useContext(Context);
  const count = ids.filter(id => state?.health[id]).length;
  return count ? <b>{count} 条备用线路待恢复</b> : null;
}
