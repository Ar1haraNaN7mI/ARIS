import type { ResultDocument } from "./ResultChanges";

export type ResultMeta = ResultDocument["result"] & { reference_count?: number };
export type Reader = { token?: string; workspace?: string; sessionId?: string | null; turnId?: string };

export const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value);
export const nonempty = (value: unknown): value is string => typeof value === "string" && !!value.trim();
export function metadata(value: unknown): value is ResultMeta {
  return record(value) && [value.result_id, value.team_id, value.agent_id, value.session_id, value.turn_id].every(nonempty)
    && typeof value.team_name === "string" && typeof value.agent_name === "string"
    && nonempty(value.saved_at) && Number.isFinite(Date.parse(value.saved_at))
    && Array.isArray(value.files) && value.files.every(nonempty);
}

export function samePublication(item: unknown, expected: ResultMeta) {
  return metadata(item) && item.result_id === expected.result_id &&
    item.team_id === expected.team_id && item.team_name === expected.team_name &&
    item.agent_id === expected.agent_id && item.agent_name === expected.agent_name &&
    item.session_id === expected.session_id && item.turn_id === expected.turn_id &&
    item.saved_at === expected.saved_at && item.files.length === expected.files.length &&
    item.files.every((path, i) => path === expected.files[i]);
}

export function sourceLink(ref: unknown) {
  if (!record(ref) || !nonempty(ref.url)) return;
  try {
    const url = new URL(ref.url);
    if (["http:", "https:"].includes(url.protocol) && !url.username && !url.password) return url.href;
  } catch { /* The original reference remains in the JSON. */ }
}

export function documentBody(payload: Record<string, unknown>, strict: boolean) {
  const { result, files, text, references } = payload;
  if (!metadata(result) || typeof text !== "string" || !Array.isArray(files) || !Array.isArray(references)
    || (!text.trim() && !files.length) || files.length !== result.files.length
    || !files.every(file => record(file) && nonempty(file.path) && typeof file.text === "string" && nonempty(file.sha256))) return;
  const paths = new Set(files.map(file => file.path));
  if (paths.size !== files.length || !result.files.every(path => paths.delete(path))) return;
  if (strict && (payload.action !== "read" || payload.truncated || payload.error || payload.ok === false ||
      files.some(file => file.truncated || file.error || file.ok === false) ||
      [text, ...files.map(file => file.text)].some(value => /\0|\[(?:compact result )?truncated\]/.test(value)))) return;
  return { result, files, text, references };
}

// Old receipts may still be displayed with unusable URLs omitted. A comparison
// requires both complete source lists, including the exact URLs originally read.
export function comparable(payload: unknown): ResultDocument | undefined {
  const doc = record(payload) ? documentBody(payload, true) : undefined;
  if (!doc || !doc.references.every(ref => sourceLink(ref)) ||
    (doc.result.reference_count !== undefined && doc.result.reference_count !== doc.references.length)) return;
  return doc;
}

export function sameDocument(a: ResultDocument, b: ResultDocument) {
  return samePublication(a.result, b.result) && a.text === b.text &&
    a.files.length === b.files.length && a.files.every((file, i) => file.path === b.files[i].path &&
      file.text === b.files[i].text && file.sha256 === b.files[i].sha256) &&
    a.references.length === b.references.length && a.references.every((ref, i) => ref.url === b.references[i].url);
}
