import type { MemoryReference, SessionEvent } from "./types";

// Read one merged session log at a time. Traces follow their answer, including
// across incremental reads. Compaction can remove the first turn_start.
export function answerReferences(events: SessionEvent[]) {
  const byAnswer = new Map<SessionEvent, MemoryReference[]>();
  let turn: string | undefined;
  for (let index = 0; index < events.length; index++) {
    const trace = events[index];
    if (trace.type === "turn_start") turn = trace.id;
    if (trace.type === "turn_end") turn = undefined;
    if (trace.type !== "memory_trace" || !trace.assistant_id || !trace.turn_id ||
        (turn && turn !== trace.turn_id) || !trace.references?.length) continue;
    const answer = events[index - 1];
    if (answer?.type === "assistant_message" && answer.id === trace.assistant_id && answer.text?.trim())
      byAnswer.set(answer, trace.references);
  }
  return byAnswer;
}
