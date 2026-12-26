import { useEffect, useRef, useState } from "react";
import { rpc } from "./api";
import { attachImport, keiChanged } from "./keiSync";

type DesktopWindow = Window & { __ARIS_DESKTOP__?: boolean; ipc?: { postMessage?: (message: string) => void } };
type Status = {
  status?: "idle" | "pending" | "exchanging" | "completed" | "error";
  import_id?: string;
  remaining_secs?: number;
  url?: string;
  message?: string;
  imported_count?: number;
};
type Waiting = { status: "pending"; url: string; id?: string; seconds?: number } | { status: "exchanging" };
type Operation = "resume" | "start" | "cancel" | "restart" | "refresh";
type Props = {
  token: string;
  disabled: boolean;
  onActive: (active: boolean) => void;
  onCompleted: (signal: AbortSignal, message: string) => Promise<void>;
};

function destination(url?: string) {
  if (!url || !URL.canParse(url)) return;
  const target = new URL(url);
  if (target.username || target.password) return;
  if (target.protocol === "https:" ||
    (target.protocol === "http:" && ["127.0.0.1", "localhost"].includes(target.hostname))) return target.href;
}

export function KeiImport({ token, disabled, onActive, onCompleted }: Props) {
  const [waiting, setWaiting] = useState<Waiting>();
  const [operation, setOperation] = useState<Operation>();
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const request = useRef<AbortController | null>(null);
  const live = useRef(false);
  const completion = useRef(onCompleted);
  completion.current = onCompleted;

  // The server owns the import. Leaving this view stops only our polling;
  // revisiting a project never opens a window or repeats an old completion.
  function run(action: Operation) {
    const cancel = action === "restart" || action === "cancel";
    const importId = waiting?.status === "pending" ? waiting.id : undefined;
    if (cancel && !importId) return;
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    const desktop = window as DesktopWindow;
    const opening = action === "start" || action === "restart";
    if (opening) live.current = true;
    let popup = opening && !desktop.__ARIS_DESKTOP__ ? window.open("about:blank", "_blank") : null;
    if (popup) popup.opener = null;
    let timer: ReturnType<typeof setTimeout>;
    signal.addEventListener("abort", () => {
      clearTimeout(timer);
      popup?.close();
    }, { once: true });
    setError("");
    setNotice("");
    setOperation(action);
    setWaiting(undefined);
    onActive(true);

    function stop() {
      live.current = false;
      popup?.close();
      popup = null;
      setOperation(undefined);
      setWaiting(undefined);
      onActive(false);
    }

    async function follow(initial: boolean, previous?: Waiting) {
      let result: Status;
      try {
        result = await rpc<Status>(token, "kei/import/status", {}, signal);
      } catch {
        if (signal.aborted) return;
        stop();
        setError("暂时无法读取导入进度。请刷新后继续。");
        return;
      }
      if (signal.aborted) return;
      let next: Waiting | undefined;
      if (result.status === "exchanging") {
        next = { status: "exchanging" };
      } else if (result.status === "pending") {
        // A legacy start reply provides the URL once. Never reuse it across imports.
        const last = previous?.status === "pending" && previous.id === result.import_id ? previous : undefined;
        const url = result.url ? destination(result.url) : last?.url;
        if (url && (result.import_id || last) && (result.remaining_secs ?? 1) > 0) {
          next = { status: "pending", url, id: result.import_id, seconds: result.remaining_secs };
        } else if (!initial || result.url) {
          setError("授权链接已失效，请重新发起导入。");
        }
      }
      if (next) {
        live.current = true;
        setWaiting(next);
        setOperation(undefined);
        timer = setTimeout(() => void follow(false, next), 1500);
        return;
      }
      if (!initial && result.status === "completed") {
        live.current = false;
        // Publish the confirmed import before the panel can close. The
        // workspace keeps the shared read alive while this view unmounts.
        keiChanged(token);
        setWaiting(undefined);
        setOperation("refresh");
        if (desktop.__ARIS_DESKTOP__) desktop.ipc?.postMessage?.(JSON.stringify({ event: "aris-imported", version: 1 }));
        try {
          await completion.current(signal, result.message || "已导入 " + (result.imported_count || 0) + " 个模型档案。");
        } catch {
          if (!signal.aborted) setError("模型已导入，重新打开设置即可刷新列表。");
        }
        if (signal.aborted) return;
      } else if (!initial && result.status === "error") {
        setError(result.message || "本次导入未完成，请重新发起。");
      }
      stop();
    }

    async function begin() {
      try {
        if (cancel) {
          const result = await rpc<Status>(token, "kei/import/cancel", { import_id: importId }, signal);
          if (signal.aborted) return;
          if (result.status !== "idle") throw new Error();
          if (action === "cancel") {
            stop();
            setNotice("已取消等待，原授权链接已失效。");
            return;
          }
        }
        if (!opening) return void follow(action === "resume");
        const result = await rpc<Status>(token, "kei/import/start", {}, signal);
        if (signal.aborted) return;
        if (result.status === "exchanging") {
          popup?.close();
          popup = null;
          setWaiting({ status: "exchanging" });
          setOperation(undefined);
          return void follow(false);
        }
        const url = destination(result.url);
        if (!url || (result.status && result.status !== "pending") || (result.remaining_secs ?? 1) <= 0) {
          stop();
          setError("授权链接无效，请检查 KEI API 连接后重试。");
          return;
        }
        if (desktop.__ARIS_DESKTOP__) window.open(url, "_blank");
        else if (popup) popup.location.href = url;
        popup = null;
        const next: Waiting = { status: "pending", url, id: result.import_id, seconds: result.remaining_secs };
        setWaiting(next);
        setOperation(undefined);
        void follow(false, next);
      } catch {
        if (signal.aborted) return;
        popup?.close();
        popup = null;
        // A second panel may have completed or replaced this authorization.
        // Re-read its state, without cancelling or starting another request.
        setError(cancel ? "导入进度已变化，已重新查询。" : "导入未能启动，请检查 KEI API 连接。");
        void follow(!cancel);
      }
    }
    void begin();
  }

  useEffect(() => {
    const release = attachImport(token);
    run("resume");
    return () => {
      request.current?.abort();
      release(live.current);
    };
  }, [token]);

  return <>
    <div className="kei-import" style={{ flexWrap: "wrap" }}>
      {waiting?.status === "pending" ? <>
        <div>
          <strong>等待 KEI API 确认</strong>
          <p>{waiting.seconds != null && "授权将在 " + Math.ceil(waiting.seconds / 60) + " 分钟内到期 · "}
            <a href={waiting.url} target="_blank" rel="noreferrer noopener">
              {waiting.id ? "重新打开授权页" : "未打开时点击这里"}
            </a>
          </p>
        </div>
        {waiting.id && <div className="inline-actions">
          <button type="button" className="outline-button" disabled={disabled} onClick={() => run("cancel")}>取消等待</button>
          <button type="button" className="solid-button" disabled={disabled} onClick={() => run("restart")}>重新开始</button>
        </div>}
      </> : waiting?.status === "exchanging" ? <strong role="status">授权已确认，正在导入模型…</strong> : <>
        <div><strong>已有 KEI API 账号？</strong><p>在 KEI API 页面确认，将连接与模型导入 ARIS。</p></div>
        <button type="button" className="solid-button" disabled={disabled || !!operation} onClick={() => run("start")}>
          {operation === "resume" || operation === "refresh" ? "正在同步导入进度…" : operation ? "正在处理…" : "从 KEIAPI 一键导入"}
        </button>
      </>}
    </div>
    {error && <div className="aris-error" role="alert">{error}
      {!waiting && <button type="button" className="outline-button" disabled={disabled || !!operation} onClick={() => run("refresh")}>刷新进度</button>}
    </div>}
    {notice && <p className="aris-success" role="status">{notice}</p>}
  </>;
}
