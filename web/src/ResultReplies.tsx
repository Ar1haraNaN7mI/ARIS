import { useEffect, useState, type ReactNode } from "react";
import { ChatBubbleIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { Difference } from "./settings/MemoryDifference";
import type { SessionResult } from "./types";
import type { ResultDocument } from "./ResultChanges";
import type { ResultMeta } from "./resultDocument";
import { readerTurn } from "./resultRead";
import "./result-changes.css";

export type ReadPair = {
  token: string; workspace: string;
  reader: { session_id: string; turn_id: string };
  original: ResultDocument; current?: ResultDocument;
  reread?: { turn_id: string; at: string; result?: ResultMeta };
};
type Replies = { first?: string; last?: string };

// The re-read event can arrive well before the agent's next answer. Wait for
// both exact completed turns before showing their replies or comparing costs.
export function CheckedReads({ target, children }: { target: ReadPair; children: (values: Replies) => ReactNode }) {
  const [refresh, setRefresh] = useState(0);
  const [reply, setReply] = useState<Replies>();
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    const { reader, original, current, reread } = target;
    async function load() {
      try {
        const { session } = await rpc<SessionResult>(target.token, "sessions/get", { id: reader.session_id }, signal);
        if (signal.aborted) return;
        if (session?.id !== reader.session_id || session.cwd !== target.workspace || session.archived || !Array.isArray(session.events))
          throw new Error("接收会话已归档或与原记录不符。");
        const first = readerTurn(session.events, reader.turn_id, original);
        const latest = current ?? original;
        const actual = reread?.result ? { ...latest, result: reread.result } : latest;
        const last = reread && readerTurn(session.events, reread.turn_id, actual, reread.at);
        if (last && last.start <= first.start) throw new Error("接收方读取顺序不符，请重新核对。");
        setReply({ first: first.text, last: last?.text });
      } catch (reason) {
        if (!signal.aborted) setError(errorText(reason) || "读取接收会话失败。");
      }
    }
    void load();
    return () => controller.abort();
  }, [refresh]); // Parent remounts on every reader, publication or scope change.
  if (error) return <div role="alert">{error} <button type="button"
    onClick={() => { setError(""); setRefresh(n => n + 1); }}><ReloadIcon aria-hidden="true" />刷新读取记录</button></div>;
  if (!reply) return <span role="status">正在核对接收会话…</span>;
  return children(reply);
}

export function ResultReplies({ target }: { target: ReadPair }) {
  const [open, setOpen] = useState(false);
  if (!target.reread) return null;
  return <div className="result-changes prc-replies">
    <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
      <ChatBubbleIcon aria-hidden="true" />对比接收方两次回答
    </button>
    {open && <CheckedReads target={target}>{({ first, last }) => <>
      <div>接收方两轮读取后的最后一条文字回答</div>
      {first && last ? first === last ? <><strong>两次回答相同</strong><pre>{first}</pre></>
        : <Difference field="接收方回答" labels={["当时读取后", "后续重读后"]} before={first} after={last} />
        : <>{[first, last].map((answer, index) => <div key={index}>
          <small>{index === 0 ? "当时读取后" : "后续重读后"}</small>
          {answer ? <pre>{answer}</pre> : <div>这轮没有可核对的文字回答。</div>}
        </div>)}</>}
    </>}</CheckedReads>}
  </div>;
}
