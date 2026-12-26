import { useEffect, useRef, useState, type FormEvent } from "react";
import { BookmarkIcon, CheckIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import type { TeamTunnel, TunnelMessage } from "./teamTypes";
import "./collaboration-memory.css";

type Props = { token: string; teamId: string; tunnel: TeamTunnel; message: TunnelMessage };

export function CollaborationMemory({ token, teamId, tunnel, message }: Props) {
  const initialTitle = [tunnel.topic.replace(/\s+/g, " ").trim(),
    message.kind === "proposal" ? "确认结论" : "协作交付 " + message.seq].join(" · ");
  const [title, setTitle] = useState(initialTitle);
  const [state, setState] = useState<"idle" | "edit" | "saving" | "saved">("idle");
  const [error, setError] = useState("");
  const pending = useRef<AbortController | null>(null);
  useEffect(() => {
    setTitle(initialTitle);
    setState("idle");
    setError("");
    return () => { pending.current?.abort(); pending.current = null; };
  }, [token, teamId, tunnel.id, message.id, initialTitle]);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!title.trim() || pending.current) return;
    const request = new AbortController();
    pending.current = request;
    setState("saving");
    setError("");
    try {
      await rpc(token, "projectMemory/saveCollaboration", {
        team_id: teamId, tunnel_id: tunnel.id, message_id: message.id, title: title.trim(),
      }, request.signal);
      if (!request.signal.aborted) setState("saved");
    } catch (cause) {
      if (!request.signal.aborted) {
        setError(errorText(cause));
        setState("edit");
      }
    } finally {
      if (pending.current === request) pending.current = null;
    }
  }

  if (state === "saved") return <div className="lp-memory-saved" role="status"><CheckIcon />已存入项目记忆 · {title.trim()}</div>;
  if (state === "idle") return <button type="button" className="lp-memory-save" onClick={() => setState("edit")}>
    <BookmarkIcon />存为项目记忆
  </button>;

  const busy = state === "saving";
  return <form className="lp-memory-editor" aria-label="保存协作原文" onSubmit={submit}>
    <label>记忆标题<input type="text" value={title} autoFocus required disabled={busy}
      onChange={e => { setTitle(e.target.value); setError(""); }} /></label>
    <details open={message.data !== undefined}>
      <summary>将保存的原文{message.data !== undefined && "和数据"}</summary>
      <pre>{message.text}{message.data !== undefined && "\n\n" + (message.data_json ?? JSON.stringify(message.data, null, 2))}</pre>
    </details>
    <div>本项目的会话和智能体共享这条记忆。保存后仅你可以修改。</div>
    {error && <div role="alert">{error}</div>}
    <footer>
      <button type="submit" disabled={busy || !title.trim()}>{busy ? "保存中…" : "确认保存"}</button>
      <button type="button" disabled={busy} onClick={() => { setError(""); setState("idle"); }}>取消</button>
    </footer>
  </form>;
}
