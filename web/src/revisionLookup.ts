import { rpc } from "./api";
import { nonempty, record } from "./resultDocument";
import type { Dispatch } from "./revisionHistoryModel";

export const mismatch = "项目、作者或修订派工与回执不一致，请刷新派工记录。";
export function revisionLocator(workspace: string, dispatch: Dispatch) {
  const { team_id, agent_id, session_id } = dispatch.items[0].thread.binding.publisher;
  return { workspace, team_id, agent_id, session_id, request_id: dispatch.id };
}

export function checkScope(value: unknown, locator: ReturnType<typeof revisionLocator>): asserts value is Record<string, unknown> {
  if (!record(value) || Object.entries(locator).some(([key, expected]) => !nonempty(expected) || value[key] !== expected))
    throw new Error(mismatch);
}

export async function revisionTurns(token: string, workspace: string, dispatch: Dispatch, signal: AbortSignal): Promise<string[]> {
  const locator = revisionLocator(workspace, dispatch);
  signal.throwIfAborted();
  const data = await rpc<unknown>(token, "teams/revisionTurns", locator, signal);
  signal.throwIfAborted();
  checkScope(data, locator);
  if (!Array.isArray(data.turns) || !data.turns.every(nonempty) || data.turns.includes(dispatch.currentTurn) ||
      new Set(data.turns).size !== data.turns.length) throw new Error(mismatch);
  return data.turns;
}
