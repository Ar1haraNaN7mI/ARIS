import { proposalSources, revisionTraces, type Actor, type Revision } from "./memoryOrigins";

type Contributions = Map<string, string[]>;

function contributions(source: Revision): Contributions {
  const evidence = new Map<string, Set<string>>();
  if (source.action !== "created" && source.action !== "edited") return new Map();

  function record(actor: Actor, draft?: string) {
    if (actor?.kind !== "agent" || typeof actor.model !== "string") return;
    const model = actor.model.trim();
    if (!model || model.includes("://") || model.startsWith("//")) return;
    const who = actor.agent_name?.trim() || actor.agent_id?.trim() || "智能体";
    const line = "v" + source.version + " · " + (draft ? draft + " · " + who : who + "写入");
    let lines = evidence.get(model);
    if (!lines) evidence.set(model, lines = new Set());
    lines.add(line);
  }

  record(source.actor);
  for (const proposal of proposalSources(source)) {
    const name = proposal.name || proposal.id;
    const draft = (n: number) => name + "第 " + n + " 稿";
    let first = false, last = false;
    for (const row of proposal.versions ?? []) {
      if (!Number.isSafeInteger(row.version) || row.version < 1 || row.version > proposal.version) continue;
      record(row.actor, draft(row.version));
      if (row.version === 1) first = true;
      if (row.version === proposal.version) last = true;
    }
    // Older merge receipts retain the creator and last submitter even when
    // the individual drafts are unavailable. Never infer intermediate authors.
    if (!last) record(proposal.author, draft(proposal.version));
    if (!first) record(proposal.creator, draft(1));
  }
  return new Map(Array.from(evidence, ([model, lines]) => [model, Array.from(lines)]));
}

export function timelineModels(rows: Revision[]) {
  const traces = revisionTraces(rows);
  const byRow = new Map<Revision, Contributions>();
  const sources = new Map<Revision, { models: Contributions; count: number }>();
  const counted = new Set<string>();
  for (const row of rows) {
    const source = traces.get(row)?.source ?? row;
    let usage = sources.get(source);
    if (!usage) sources.set(source, usage = { models: contributions(source), count: 0 });
    byRow.set(row, usage.models);
    const key = JSON.stringify([row.entry.id, row.version]);
    if (!counted.has(key)) {
      counted.add(key);
      usage.count++;
    }
  }
  // Even a merge with many contributing models is counted once per source,
  // regardless of how often that exact text was confirmed or restored.
  const totals = new Map<string, number>();
  for (const { models, count } of sources.values()) {
    if (count) for (const id of models.keys()) totals.set(id, (totals.get(id) ?? 0) + count);
  }
  const options = Array.from(totals, ([value, count]) => ({ value, label: value + " · " + count }));
  return { options, byRow };
}
