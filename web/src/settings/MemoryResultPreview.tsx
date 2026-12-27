import { useEffect, useState, type ReactElement } from "react";
import { ReaderIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { hasText, parseObject } from "../peerSources";
import { projection, samePublication } from "../ProjectResultReceipt";
import type { ResultSource, SessionEvent, SessionResult } from "../types";
import type { ImpactRow } from "./MemoryImpact";
import { checkMemorySource } from "./memoryOrigins";

type Props = {
  token: string; workspace: string; row: ImpactRow; memoryId: string;
  source: ResultSource; stamp?: string; disabled: boolean;
};

// Read the copy in the reader's transcript. Fetching the publisher's current
// version would silently replace the very document the user wants to audit.
function snapshot(events: SessionEvent[], { row, memoryId, source, stamp }: Props) {
  const answers = events.flatMap((e, i) => e.type === "assistant_message" && e.id === row.assistant_id ? [i] : []);
  if (answers.length !== 1 || !hasText(events[answers[0]].text)) return;
  const trace = events[answers[0] + 1];
  if (trace?.type !== "memory_trace" || trace.turn_id !== row.turn_id || trace.assistant_id !== row.assistant_id ||
      !trace.references?.some(ref => ref.id === memoryId && (!stamp || ref.updated_at === stamp) &&
        ref.via_results?.some(item => item.relation === source.relation && samePublication(item, source)))) return;

  const pending = new Map<string, SessionEvent | null>();
  let active = false, started = false;
  let read: { args: unknown; content: string } | undefined;
  for (let i = 0; i < answers[0]; i++) {
    const event = events[i];
    if (event.type === "turn_start" || event.type === "turn_end") {
      active = event.type === "turn_start" && event.id === row.turn_id;
      if (active && started) return;
      started ||= active;
      pending.clear();
      continue;
    }
    if (!active || !hasText(event.call_id)) continue;
    if (event.type === "tool_call") {
      pending.set(event.call_id, pending.has(event.call_id) ? null : event);
      continue;
    }
    if (event.type !== "tool_result") continue;
    const call = pending.get(event.call_id);
    pending.delete(event.call_id);
    if (!call || !hasText(call.id) || !hasText(event.id) || event.ok !== true || !hasText(event.content) ||
        call.name !== "project_results" || event.name !== call.name ||
        (call.turn_id != null && call.turn_id !== row.turn_id) || (event.turn_id != null && event.turn_id !== row.turn_id)) continue;
    const args = parseObject(call.arguments);
    if (args?.action !== "read" || args.result_id !== source.result_id) continue;
    if (read && read.content !== event.content) return;
    read = { args, content: event.content };
  }
  if (active && read) return projection(parseObject(read.content), read.args, source);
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
  return body ? <div className="project-result-receipt">{body}</div> : <span role="status">正在核对当轮成果…</span>;
}
