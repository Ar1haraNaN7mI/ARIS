import { expect, it } from "vitest";
import type { Actor, MergedProposal, Revision } from "./memoryOrigins";
import { historyOptions } from "./timelineFilters";
import { timelineModels } from "./timelineModels";

const user: Actor = { kind: "user", via: "panel", model: "recipient-only" };
const agent = (model: string, agent_name: string): Actor => ({ kind: "agent", via: "team", model, agent_name });
const original: Revision = {
  version: 1, action: "created", actor: agent("first", "作者"),
  entry: { id: "note", source: "agent", title: "日期", content: "周五", updated_at: "2026-10-01T00:00:00Z" },
};
const edit: Revision = { ...original, version: 2, action: "edited", actor: agent("KEI/gpt", "资料员") };
const confirmed: Revision = { ...edit, action: "confirmed", version: 3, actor: user, entry: { ...edit.entry, source: "user" } };
const rollback: Revision = { ...confirmed, action: "rollback", version: 4, restored_from: 3 };
const draft = (version: number, actor: Actor) => ({ ...edit.entry, version, actor });
const creator = agent("draft", "撰稿人");
const author = agent("KEI/gpt", "分析员");
const proposal: MergedProposal = {
  name: "海外方案", id: "overseas", base_version: 1, version: 3, adjusted: true, creator, author,
  versions: [draft(3, author), draft(2, author), draft(1, creator)],
};
const merged: Revision = { ...confirmed, action: "edited", proposal };

it("counts confirmed and restored text against its historical writer, leaving the committers intact", () => {
  const manual: Revision = { ...confirmed, version: 5, action: "edited" };
  const other = { ...edit, entry: { ...edit.entry, id: "different" } };
  const rows = [manual, rollback, other, confirmed, edit, original];
  const before = historyOptions(rows);
  const { options, byRow } = timelineModels(rows);
  expect(options).toEqual([
    { value: "KEI/gpt", label: "KEI/gpt · 4" },
    { value: "first", label: "first · 1" },
  ]);
  expect(byRow.get(rollback)?.get("KEI/gpt")).toEqual(["v2 · 资料员写入"]);
  expect(byRow.get(confirmed)).toBe(byRow.get(edit));
  expect(byRow.get(manual)?.size).toBe(0);
  expect(historyOptions(rows)).toEqual(before);
  expect(confirmed.actor).toBe(user);
});

it("collects every draft of a joint merge while counting each model once per official version", () => {
  const local: MergedProposal = { ...proposal, id: "local", name: "国内方案", version: 2,
    versions: [draft(2, user), draft(1, agent("KEI/gpt", "校对员"))], author: user };
  const joint = { ...merged, proposal: undefined, proposals: [proposal, local] };
  const { options, byRow } = timelineModels([rollback, joint]);
  expect(options).toEqual([
    { value: "KEI/gpt", label: "KEI/gpt · 2" },
    { value: "draft", label: "draft · 2" },
  ]);
  expect(byRow.get(rollback)).toBe(byRow.get(joint));
  expect(byRow.get(joint)?.get("KEI/gpt")).toEqual([
    "v3 · 海外方案第 3 稿 · 分析员", "v3 · 海外方案第 2 稿 · 分析员", "v3 · 国内方案第 1 稿 · 校对员",
  ]);
  expect(byRow.get(joint)?.get("draft")).toEqual(["v3 · 海外方案第 1 稿 · 撰稿人"]);
});

it("keeps single-merge creator and author snapshots on old receipts without inventing other drafts", () => {
  const legacy = { ...merged, proposal: { ...proposal, versions: undefined } };
  const { options, byRow } = timelineModels([legacy, { ...legacy }]);
  expect(options.map(o => o.label)).toEqual(["KEI/gpt · 1", "draft · 1"]);
  expect(byRow.get(legacy)?.get("draft")).toEqual(["v3 · 海外方案第 1 稿 · 撰稿人"]);
  expect(byRow.get(legacy)?.get("KEI/gpt")).toEqual(["v3 · 海外方案第 3 稿 · 分析员"]);
  const partial = { ...merged, proposal: { ...proposal, versions: [draft(2, agent("proof", "外审"))] } };
  expect(timelineModels([partial]).byRow.get(partial)?.size).toBe(3);
  const single = { ...legacy, proposal: { ...legacy.proposal, version: 1, creator: author } };
  expect(timelineModels([single]).byRow.get(single)?.get("KEI/gpt")).toEqual(["v3 · 海外方案第 1 稿 · 分析员"]);
});

it("rejects unverified attribution across a gap, duplicate, deletion, different note or text change", () => {
  const direct = { ...rollback, restored_from: 2 };
  const histories: Revision[][] = [
    [edit], [edit, confirmed, { ...edit }], [confirmed, { ...edit, action: "deleted" }],
    [confirmed, { ...edit, entry: { ...edit.entry, id: "another" } }],
    [confirmed, { ...edit, entry: { ...edit.entry, content: "周一" } }],
  ];
  for (const history of histories) {
    const { byRow } = timelineModels([direct, ...history]);
    expect(byRow.get(direct)?.size).toBe(0);
  }
  expect(timelineModels([rollback, confirmed]).options).toEqual([]);
});

it("accepts only recorded agent model IDs and never reads a profile or assignment as the writer", () => {
  const actors: Actor[] = [user, { ...agent("unknown", "旧记录"), kind: "unknown" },
    agent("", "空"), agent("   ", "空格"), agent("https://invalid.example/model", "链接"), agent("//example.org", "网址"),
    { kind: "agent", via: "team", assignment: { profile_id: "active", model: "now", category: "writing", mode: "fixed" } },
    { kind: "agent", via: "chat", agent_id: "writer", model: "  old/model:1  " }];
  const rows = actors.map((actor, i) => ({ ...original, version: i + 1, actor }));
  const { options, byRow } = timelineModels(rows);
  expect(options).toEqual([{ value: "old/model:1", label: "old/model:1 · 1" }]);
  expect(byRow.get(rows.at(-1)!)?.get("old/model:1")).toEqual(["v8 · writer写入"]);
});

it("traces a long chain once and reads the merged drafts once, with no cache surviving another history", () => {
  let links = 0, drafts = 0;
  const root = { ...merged, proposal: { ...proposal, get versions() { drafts++; return proposal.versions; } } };
  const chain = Array.from({ length: 4096 }, (_, i): Revision => ({
    ...rollback, version: i + 4, get restored_from() { links++; return i + 3; },
  })).reverse();
  const { options, byRow } = timelineModels([...chain, root]);
  expect(links).toBe(chain.length);
  expect(drafts).toBe(1);
  expect(byRow.get(chain[0])).toBe(byRow.get(root));
  expect(options.map(o => o.label)).toEqual(["KEI/gpt · 4097", "draft · 4097"]);
  expect(timelineModels(chain).options).toEqual([]);
});
