import { useEffect, useState } from "react";
import { errorText, rpc } from "./api";
import { MemoryReferences } from "./MemoryReferences";
import { projection } from "./ProjectResultReceipt";
import { answerReferences } from "./memoryTrace";
import { comparable, nonempty, record, sameDocument, samePublication } from "./resultDocument";
import { readReceipt } from "./resultRead";
import type { ResultThread } from "./resultThreadModel";
import type { MemoryReference, SessionResult } from "./types";

type Props = { binding: ResultThread["binding"]; token: string; workspace: string };
const changed = "原读取回执与协商记录不符，请刷新协商。";

async function source({ binding, token, workspace }: Props, signal: AbortSignal) {
  const { reader, publisher, result_id, reader_turn, published_turn } = binding;
  const anchor = { session_id: reader.session_id, turn_id: reader_turn, result_id };
  const value = await rpc<unknown>(token, "teams/compareResult", anchor, signal);
  signal.throwIfAborted();
  if (!record(value) || value.native_read !== true || value.session_id !== reader.session_id ||
      value.turn_id !== reader_turn || value.result_id !== result_id) throw new Error(changed);
  const doc = comparable(value.before);
  if (!doc || doc.result.result_id !== result_id || doc.result.turn_id !== published_turn ||
      doc.result.session_id !== publisher.session_id || doc.result.team_id !== publisher.team_id ||
      doc.result.agent_id !== publisher.agent_id) throw new Error(changed);

  const { session } = await rpc<SessionResult>(token, "sessions/get", { id: reader.session_id }, signal);
  signal.throwIfAborted();
  if (session?.id !== reader.session_id || session.cwd !== workspace || session.archived ||
      !Array.isArray(session.events)) throw new Error(changed);
  const read = readReceipt(session.events, reader_turn, result_id);
  const saved = read && comparable(read.payload);
  if (!read || !saved || !sameDocument(saved, doc)) throw new Error(changed);
  const end = session.events[read.end];
  const completed = end?.type === "turn_end" && end.id === reader_turn;
  const references = new Map<string, MemoryReference>();
  // Limit the disclosure to the memory versions transmitted with this exact
  // publication. Omit the reader's own context and other reads in the turn.
  if (completed) {
    const events = session.events.slice(read.start, read.end);
    const answers = answerReferences(events);
    for (const event of events.slice(read.index - read.start + 1)) {
      if (event.turn_id && event.turn_id !== reader_turn) continue;
      for (const ref of answers.get(event) ?? []) {
        if (!nonempty(ref?.id) || !nonempty(ref.updated_at) || !Array.isArray(ref.via_results)) continue;
        const via = ref.via_results.find(item => samePublication(item, doc.result) &&
          ["cited", "searched", "result"].includes(item.relation));
        if (!via) continue;
        const { id, updated_at, needs_confirmation } = ref;
        references.set(JSON.stringify([id, updated_at]), { id, updated_at, needs_confirmation,
          provided: false, searched: false, cited: false, via_results: [via] });
      }
    }
  }
  return { completed, references: [...references.values()], payload: read.payload, args: read.args,
    missing: value.reason === "missing_snapshot" };
}

export function ResultThreadSource(props: Props) {
  const [result, setResult] = useState<Awaited<ReturnType<typeof source>>>();
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    source(props, signal).then(next => { if (!signal.aborted) setResult(next); })
      .catch(reason => { if (!signal.aborted) setError(errorText(reason) || changed); });
    return () => controller.abort();
  }, []); // Parent keys the disclosure by project, reader, publication and thread head.
  if (error) return <p role="alert">{error}</p>;
  if (!result) return <p role="status">正在核对提问时的稿件…</p>;
  return <div className="project-result-receipt">
    {result.missing && <p>原交付快照缺失，以下为读者当时保留的回执。</p>}
    {projection(result.payload, result.args)}
    {result.references.length ? <>
      <p>以下记忆版本随这份稿件传递给读者。</p>
      <MemoryReferences token={props.token} workspace={props.workspace} references={result.references} fromThread />
    </> : <p>{result.completed ? "这次阅读未记录随稿传递的记忆。" : "本轮结束后可刷新查看随稿记忆。"}</p>}
  </div>;
}
