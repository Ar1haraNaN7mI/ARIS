import { useEffect, useState, type ReactElement } from "react";
import { ReaderIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { hasText } from "../peerSources";
import { readReceipt } from "../resultRead";
import { projection } from "../ProjectResultReceipt";
import { SourceEdition } from "../SourceEdition";
import { samePublication } from "../resultDocument";
import type { ResultSource, SessionEvent, SessionResult } from "../types";
import type { ImpactRow } from "./MemoryImpact";
import { checkMemorySource } from "./memoryOrigins";

type Props = {
  token: string; workspace: string; row: ImpactRow; memoryId: string;
  source: ResultSource; stamp?: string; disabled: boolean; hideEdition?: boolean;
};

// Read the copy in the reader's transcript. Fetching the publisher's current
// version would silently replace the very document the user wants to audit.
function snapshot(events: SessionEvent[], { row, memoryId, source, stamp, token, workspace }: Props) {
  const answers = events.flatMap((e, i) => e.type === "assistant_message" && e.id === row.assistant_id ? [i] : []);
  if (answers.length !== 1 || !hasText(events[answers[0]].text)) return;
  const trace = events[answers[0] + 1];
  if (trace?.type !== "memory_trace" || trace.turn_id !== row.turn_id || trace.assistant_id !== row.assistant_id ||
      !trace.references?.some(ref => ref.id === memoryId && (!stamp || ref.updated_at === stamp) &&
        ref.via_results?.some(item => item.relation === source.relation && samePublication(item, source)))) return;

  const read = readReceipt(events, row.turn_id, source.result_id, answers[0]);
  if (read) return projection(read.payload, read.args, source, {
    token, workspace, sessionId: row.session_id, turnId: row.turn_id,
  });
}

export function MemoryResultPreview(props: Props) {
  const { token, workspace, row, memoryId, stamp, source } = props;
  const key = [token, workspace, row.id, row.session_id, row.turn_id, row.assistant_id, row.version, memoryId, stamp, source];
  return <Disclosure key={JSON.stringify(key)} {...props} />;
}

function Disclosure(props: Props) {
  const [open, setOpen] = useState(false);
  return <div className="mi-result-preview">
    <button type="button" className="mi-toggle" disabled={props.disabled} aria-expanded={open}
      onClick={() => setOpen(value => !value)}>
      <ReaderIcon aria-hidden="true" />{open ? "收起当时的成果" : "查看当时的成果"}
    </button>
    {open && <Receipt {...props} />}
  </div>;
}

function Receipt(props: Props) {
  const [body, setBody] = useState<ReactElement>();
  const [error, setError] = useState("");
  useEffect(() => {
    const { token, workspace, row } = props;
    const controller = new AbortController();
    const { signal } = controller;
    async function load() {
      try {
        await checkMemorySource(token, workspace, { kind: row.kind, id: row.id }, signal);
        if (signal.aborted) return;
        const { session } = await rpc<SessionResult>(token, "sessions/get", { id: row.session_id }, signal);
        if (signal.aborted) return;
        if (session?.id !== row.session_id || session.cwd !== workspace || session.archived ||
            (row.kind === "chat" && row.session_id !== row.id)) throw new Error("接收会话已归档或与原记录不符。");
        const view = snapshot(session.events, props);
        if (!view) throw new Error("找不到当轮完整的成果回执。可回到接收会话查看留存记录。");
        setBody(view);
      } catch (reason) {
        if (!signal.aborted) setError(errorText(reason) || "读取历史成果失败，请重新展开。");
      }
    }
    void load();
    return () => controller.abort();
  }, []); // Disclosure is keyed by the reader, answer, memory and publication.
  if (error) return <div role="alert" className="mi-warning">{error}</div>;
  return body ? <div className="project-result-receipt">
    {body}
    {!props.hideEdition && <SourceEdition token={props.token} workspace={props.workspace}
      source={props.source} disabled={props.disabled} />}
  </div> : <span role="status">正在核对当轮成果…</span>;
}
