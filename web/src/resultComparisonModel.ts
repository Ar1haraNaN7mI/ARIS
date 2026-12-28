import { rpc } from "./api";
import { comparable, metadata, nonempty, record, sameDocument, samePublication, type ResultMeta } from "./resultDocument";
import type { ResultDocument } from "./ResultChanges";
import type { ResultSource } from "./types";

export type ComparisonAnchor = { session_id: string; turn_id: string; result_id: string };
type Expected = { anchor: ComparisonAnchor } & (
  | { publisher: ResultMeta; currentRead: boolean; original?: never; source?: never }
  | { original: ResultDocument; publisher?: never; source?: never }
  | { source: ResultSource; publisher?: never; original?: never }
);
export type ComparisonData = {
  original: ResultDocument;
  status: "changed" | "same" | "unavailable";
  missing: boolean;
  current?: ResultDocument;
  native: boolean;
  reread?: { turn_id: string; at: string; result?: ResultMeta };
};

// Renames can change only the catalog ID and the two display labels.
function sameEdition(alias: ResultMeta, latest: ResultMeta) {
  return samePublication({ ...alias, result_id: latest.result_id,
    team_name: latest.team_name, agent_name: latest.agent_name }, latest);
}

export function checkComparison(value: unknown, props: Expected): ComparisonData | undefined {
  const { anchor, original } = props;
  if (!record(value) || value.session_id !== anchor.session_id || value.turn_id !== anchor.turn_id ||
      value.result_id !== anchor.result_id) return;
  const before = comparable(value.before);
  if (!before || before.result.result_id !== anchor.result_id || (original && !sameDocument(original, before))) return;
  const { status } = value;
  if (status !== "same" && status !== "changed" && status !== "unavailable") return;
  if (props.source && (!samePublication(before.result, props.source) || typeof value.native_read !== "boolean" ||
      value.truncated || value.error || value.ok === false ||
      (value.reason != null && !(status === "unavailable" && value.reason === "missing_snapshot")))) return;
  const next: ComparisonData = { original: before, status, native: value.native_read === true,
    missing: status === "unavailable" && value.reason === "missing_snapshot" };
  if (status === "changed") {
    const current = comparable(value.current);
    if (!current || current.result.result_id === before.result.result_id ||
        current.result.team_id !== before.result.team_id || current.result.agent_id !== before.result.agent_id ||
        current.result.session_id !== before.result.session_id ||
        (current.result.turn_id === before.result.turn_id &&
          (current.result.saved_at !== before.result.saved_at ||
           (props.source && !sameEdition(current.result, before.result)) ||
           !sameDocument({ ...before, result: current.result }, current)))) return;
    next.current = current;
  } else if (value.current !== null) return;
  // The author's list contains metadata only. Verify the live publication
  // before showing either body. A rename can change its ID within one turn.
  if (props.publisher) {
    const { publisher, currentRead } = props;
    if (status === "unavailable" || !samePublication(next.current?.result ?? before.result, publisher) ||
        currentRead !== (before.result.turn_id === publisher.turn_id)) return;
  }
  const read = value.reread;
  if (read !== null) {
    if (status === "unavailable" || !record(read) || !nonempty(read.turn_id) || read.turn_id === anchor.turn_id ||
        !nonempty(read.at) || !Number.isFinite(Date.parse(read.at))) return;
    next.reread = { turn_id: read.turn_id, at: read.at };
    if (read.result !== undefined) {
      // Only display labels and their catalog ID may have changed since
      // this re-read. Match the same author, turn, timestamp and files.
      const alias = read.result;
      const lastRead = next.current ?? before;
      const latest = lastRead.result;
      if (!metadata(alias) || !sameEdition(alias, latest) ||
        (props.source && [before.result, latest].some(meta => meta.result_id === alias.result_id &&
          !samePublication(alias, meta))) ||
        (alias.reference_count !== undefined && alias.reference_count !== lastRead.references.length)) return;
      next.reread.result = alias;
    }
  }
  return next;
}

export type ReadingCheck = {
  state: "current" | "reread" | "older" | "unavailable";
  current?: ResultMeta;
  reread?: { turn_id: string; at: string };
  native: boolean;
  missing: boolean;
};

// Metadata comes from the wire. Pick each retained field explicitly so a
// summary never keeps a document, receipt body, URL list or alias payload.
function summary({ result_id, team_id, team_name, agent_id, agent_name, session_id, turn_id, saved_at, files,
  reference_count }: ResultMeta): ResultMeta {
  return { result_id, team_id, team_name, agent_id, agent_name, session_id, turn_id, saved_at, files: [...files],
    ...(reference_count !== undefined && { reference_count }) };
}

export async function compareReading(token: string, anchor: ComparisonAnchor, source: ResultSource,
  signal: AbortSignal): Promise<ReadingCheck> {
  signal.throwIfAborted();
  const { session_id, turn_id, result_id } = anchor;
  const mismatch = "结果与原稿或接收会话不一致，请重新核对。";
  if (![session_id, turn_id, result_id].every(nonempty) || !metadata(source) || source.result_id !== result_id)
    throw new Error(mismatch);
  const locator = { session_id, turn_id, result_id };
  const value = await rpc<unknown>(token, "teams/compareResult", locator, signal);
  signal.throwIfAborted();
  const data = checkComparison(value, { anchor: locator, source });
  if (!data) throw new Error(mismatch);
  const { status, native, missing, reread } = data;
  if (status === "unavailable") return { state: status, native, missing };
  const current = (data.current ?? data.original).result;
  const state = current.turn_id === source.turn_id ? "current" : reread ? "reread" : "older";
  return { state, current: summary(current), native, missing,
    ...(reread && { reread: { turn_id: reread.turn_id, at: reread.at } }) };
}
