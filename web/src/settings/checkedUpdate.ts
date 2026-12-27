import { rpc } from "../api";
import { samePublication } from "../resultDocument";
import type { Team } from "../teamTypes";
import type { MemoryPointer, MemoryReference, SessionEvent, SessionResult } from "../types";
import { checkMemorySource } from "./memoryOrigins";
import type { ImpactRow } from "./MemoryImpact";
import type { Note } from "./inboxItems";

export type Comparison = {
  token: string; workspace: string; before: ImpactRow; after: ImpactRow; note: Note;
};
type Resolved = MemoryPointer & {
  version: number; title: string; content: string; current: boolean;
  deleted?: boolean; unavailable?: boolean; needs_confirmation?: boolean;
};

function matchesReceipt(row: ImpactRow, ref: MemoryReference) {
  const sources = ref.via_results ?? [];
  return ref.searched === row.searched && ref.provided === row.provided && ref.cited === row.cited &&
    sources.length === (row.via_results?.length ?? 0) && sources.every(s =>
      row.via_results?.some(r => r.relation === s.relation && samePublication(s, r)));
}

// Select the actual text carrying the receipt. A later summary, the last
// message in the session, or a tool's raw output cannot replace this answer.
export function checkedAnswer(events: SessionEvent[], row: ImpactRow, note: Pick<Note, "id">) {
  const turn = row.turn_id;
  const starts: number[] = [], ends: number[] = [], messages: number[] = [];
  events.forEach((e, i) => {
    if (e.type === "turn_start" && e.id === turn) starts.push(i);
    if (e.type === "turn_end" && e.id === turn) ends.push(i);
    if (e.type === "assistant_message" && e.id === row.assistant_id) messages.push(i);
  });
  const [start] = starts, [end] = ends, [index] = messages;
  if (!turn || starts.length !== 1 || ends.length !== 1 || start >= end ||
      events.slice(start + 1, end).some(e => e.type === "turn_start" || e.type === "turn_end"))
    throw new Error("所选轮次尚未结束或记录不完整，请在本轮完成后刷新。");
  const message = events[index], trace = events[index + 1];
  if (!row.assistant_id || messages.length !== 1 || index <= start || index + 1 >= end ||
      message.at !== row.at || !message.text?.trim() || (message.turn_id && message.turn_id !== turn) ||
      trace.type !== "memory_trace" || trace.turn_id !== turn || trace.assistant_id !== row.assistant_id)
    throw new Error("原回答与查阅回执不符，请刷新更新中心。");
  const refs = trace.references?.filter(ref => ref.id === note.id && matchesReceipt(row, ref)) ?? [];
  if (!refs.length) throw new Error("查阅依据已变化，请刷新更新中心。");
  return { index, text: message.text, refs };
}

export async function checkedUpdate({ token, workspace, note, before, after }: Comparison, signal: AbortSignal) {
  if (note.deleted || before.version >= note.version || after.version !== note.version ||
      before.session_id !== after.session_id || before.kind !== after.kind || before.id !== after.id ||
      before.agent_id !== after.agent_id || !before.session_id ||
      [before, after].some(r => r.active || r.archived || !(r.cited || r.searched || r.via_results?.length)) ||
      (before.kind === "chat" && before.id !== before.session_id))
    throw new Error("两份查阅记录与所选会话或记忆版本不符，请刷新更新中心。");
  await checkMemorySource(token, workspace, { kind: before.kind, id: before.id }, signal);
  signal.throwIfAborted();
  if (before.kind === "team") {
    const { team } = await rpc<{ team: Team }>(token, "teams/get", { id: before.id }, signal);
    signal.throwIfAborted();
    const owns = before.agent_id
      ? team?.agents?.some(a => a.id === before.agent_id && a.session_id === before.session_id)
      : team?.admin?.session_id === before.session_id;
    if (!owns || team.id !== before.id || team.archived)
      throw new Error("角色会话已变化，请刷新更新中心。");
  }
  const { session } = await rpc<SessionResult>(token, "sessions/get", { id: before.session_id }, signal);
  signal.throwIfAborted();
  if (session?.cwd !== workspace || session.id !== before.session_id || session.archived || !Array.isArray(session.events))
    throw new Error("会话已归档或与当前项目不符。");
  const first = checkedAnswer(session.events, before, note);
  const second = checkedAnswer(session.events, after, note);
  if (first.index >= second.index) throw new Error("回答先后顺序与回执不符，请刷新更新中心。");
  const dates = new Set([...first.refs, ...second.refs].map(r => r.updated_at));
  const result = await rpc<{ workspace: string; references: Resolved[] }>(token, "projectMemory/resolveReferences", {
    references: [...dates].map(updated_at => ({ id: note.id, updated_at })),
  }, signal);
  signal.throwIfAborted();
  function resolve(row: ImpactRow, refs: MemoryReference[], current: boolean) {
    const found = result.references.filter(r => r.id === note.id && r.version === row.version &&
      refs.some(ref => ref.updated_at === r.updated_at));
    const [value] = found;
    if (result.workspace !== workspace || found.length !== 1 || value.current !== current ||
        value.unavailable || value.deleted || typeof value.content !== "string" || typeof value.title !== "string" ||
        (current && value.updated_at !== note.updated_at))
      throw new Error("记忆版本已变化或无法核对，请刷新更新中心。");
    return value;
  }
  return { oldNote: resolve(before, first.refs, false), newNote: resolve(after, second.refs, true),
    oldText: first.text, newText: second.text };
}
