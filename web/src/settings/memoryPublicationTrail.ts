import { rpc } from "../api";
import { metadata, nonempty, record, samePublication } from "../resultDocument";
import { compareReading, type ReadingCheck } from "../resultComparisonModel";
import type { ResultSource } from "../types";
import type { ImpactRow } from "./MemoryImpact";

export type SourceReading = {
  key: string; source: ResultSource; records: ImpactRow[]; anchor?: ImpactRow; problem?: string;
};
export type Route = {
  key: string; publisher: string; recipient: string; readings: SourceReading[];
};
export type Trail = {
  routes: Route[]; publications: number; recipients: number; queries: number; signature: string;
};
export type Status = ReadingCheck["state"];
export type Report = {
  states: Map<string, Status>; checks: Map<string, ReadingCheck>; errors: Map<string, string>;
};
export type Scope = { workspace: string; id: string; updatedAt: string; head: number; version: number; stamp: string };

export function recipientKey(row: ImpactRow) {
  return JSON.stringify([row.kind, row.id, row.session_id, row.agent_id]);
}

function readable(row: ImpactRow, source: ResultSource) {
  return !row.archived && !row.active && nonempty(row.id) && nonempty(row.session_id) &&
    nonempty(row.turn_id) && nonempty(row.assistant_id) && row.session_id !== source.session_id &&
    (row.kind === "team" || (row.kind === "chat" && row.id === row.session_id && row.agent_id == null));
}

// Keep every answer for navigation. A publication read several times in one
// conversation only needs one comparison. The earliest retained read lets the
// server find a later re-read even if somebody subsequently opened the old copy.
export function publicationTrail(rows: ImpactRow[], version: number): Trail {
  const routes = new Map<string, Route>();
  const publications = new Map<string, ResultSource>();
  const readers = new Map<string, string>();
  const ambiguous = new Set<string>(), disputed = new Set<string>();
  const readings = new Map<string, SourceReading>();
  const answers = new Set<string>();
  for (const row of rows) {
    if (row.version !== version) continue;
    const recipient = recipientKey(row);
    if (readers.has(row.session_id) && readers.get(row.session_id) !== recipient) ambiguous.add(row.session_id);
    readers.set(row.session_id, recipient);
    for (const source of row.via_results ?? []) {
      if (!metadata(source) || !["result", "searched", "cited"].includes(source.relation)) continue;
      const prior = publications.get(source.result_id);
      if (prior && (!samePublication(prior, source) || prior.relation !== source.relation)) disputed.add(source.result_id);
      publications.set(source.result_id, source);
      const publisher = JSON.stringify([source.team_id, source.agent_id, source.session_id]);
      const key = JSON.stringify([publisher, recipient]);
      const route = routes.get(key) ?? { key, publisher, recipient, readings: [] as SourceReading[] };
      routes.set(key, route);
      const receipt = JSON.stringify([key, source.result_id, source.turn_id]);
      let reading = readings.get(receipt);
      if (!reading) {
        reading = { key: receipt, source, records: [] };
        readings.set(receipt, reading);
        route.readings.push(reading);
      }
      const answer = JSON.stringify([receipt, row.turn_id, row.assistant_id, row.active, row.archived, row.at]);
      if (answers.has(answer)) continue;
      answers.add(answer);
      reading.records.push(row);
      // Impact rows arrive newest-first with nanosecond precision.
      if (readable(row, source)) reading.anchor = row;
    }
  }
  let queries = 0;
  const identity: unknown[] = [];
  for (const reading of readings.values()) {
    const { source, records } = reading;
    if (disputed.has(source.result_id) || ambiguous.has(records[0].session_id))
      reading.problem = "稿件或接收会话的归属不一致。";
    else if (records.some(r => r.archived)) reading.problem = "接收会话已归档。";
    else if (!reading.anchor) reading.problem = records.some(r => r.active) ? "正在执行，收尾后再核对。" : "缺少完整的接收轮次。";
    if (reading.problem) reading.anchor = undefined;
    else queries++;
    identity.push([reading.key, source.team_name, source.agent_name, source.saved_at, source.relation, source.files,
      records.map(r => [r.turn_id, r.assistant_id, r.active, r.archived, r.at]), reading.problem]);
  }
  const all = [...routes.values()];
  return { routes: all, publications: publications.size, recipients: new Set(all.map(r => r.recipient)).size,
    queries, signature: JSON.stringify([version, identity]) };
}

function summarize(plan: Trail, checks: Report["checks"], errors: Report["errors"]): Report {
  const editions = new Map<string, NonNullable<ReadingCheck["current"]>>();
  const changed = new Set<string>();
  // Never combine two different "current" publications into one result.
  for (const route of plan.routes) for (const reading of route.readings) {
    const current = checks.get(reading.key)?.current;
    if (!current) continue;
    const known = editions.get(route.publisher);
    if (known && !samePublication(known, current)) changed.add(route.publisher);
    editions.set(route.publisher, current);
  }
  const states = new Map<string, Status>();
  for (const route of plan.routes) {
    if (changed.has(route.publisher)) for (const reading of route.readings) {
      if (checks.delete(reading.key)) errors.set(reading.key, "核对期间作者的交付有变化，请重新核对。");
    }
    const results = route.readings.map(r => checks.get(r.key)?.state ?? "unavailable");
    const state = results.includes("current") ? "current" : results.includes("reread") ? "reread"
      : results.every(s => s === "older") ? "older" : "unavailable";
    states.set(route.key, state);
  }
  return { states, checks, errors };
}

export async function checkPublications(token: string, scope: Scope, plan: Trail, signal: AbortSignal,
  progress: (done: number) => void) {
  signal.throwIfAborted();
  // The graph may have stayed open while a different session changed the
  // memory, published another answer, or archived one of its recipients.
  const latest = await rpc<unknown>(token, "projectMemory/impact", { id: scope.id }, signal);
  signal.throwIfAborted();
  if (!record(latest) || latest.workspace !== scope.workspace || latest.id !== scope.id ||
      latest.latest_updated_at !== scope.updatedAt || latest.latest_version !== scope.head ||
      latest.deleted !== false || !Array.isArray(latest.rows) ||
      publicationTrail(latest.rows, scope.version).signature !== plan.signature)
    throw new Error("记忆或接收记录已变化，请重新读取关系图。");
  const checks: Report["checks"] = new Map(), errors: Report["errors"] = new Map();
  const queue = plan.routes.flatMap(r => r.readings).filter(read => read.anchor);
  let cursor = 0, done = 0;
  async function consume() {
    while (cursor < queue.length) {
      signal.throwIfAborted();
      const { key, source, anchor } = queue[cursor++];
      if (!anchor) continue;
      const { session_id, turn_id } = anchor;
      try {
        const value = await compareReading(token, { session_id, turn_id, result_id: source.result_id }, source, signal);
        signal.throwIfAborted();
        checks.set(key, value);
      } catch {
        signal.throwIfAborted();
        errors.set(key, "这份稿件的读取回执暂时无法核对。");
      }
      progress(++done);
    }
  }
  // Comparison payloads can be large. Release each pair of documents as
  // soon as its metadata is verified, and bound concurrent local reads.
  await Promise.all([consume(), consume()]);
  signal.throwIfAborted();
  return summarize(plan, checks, errors);
}
