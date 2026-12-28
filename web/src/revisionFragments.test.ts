import { expect, it } from "vitest";
import type { ResultDocument } from "./ResultChanges";
import { revisionFragments } from "./revisionFragments";

function draft(text = "", files: [string, string][] = []): ResultDocument {
  return {
    result: { result_id: "r", team_id: "team", team_name: "调研", agent_id: "writer", agent_name: "作者",
      session_id: "session", turn_id: "turn", saved_at: "2026-12-26T15:00:00Z", files: files.map(([path]) => path) },
    text,
    files: files.map(([path, text]) => ({ path, text, sha256: "verified-" + text })),
    references: [],
  };
}
const side = (start: number, end: number, text: string, heading = "") => ({ start, end, text, heading });

it("pairs adjacent edits and tracks both coordinates across unequal replacements", () => {
  const old = draft("# 报告\n## **价格** ##\n旧价\n保留\n删去\n备注\n结束");
  const next = draft("# 报告\n## 定价\n新价\n含税\n保留\n备注\n附录\n结束");
  const changes = revisionFragments(old, next);
  expect(changes.map(({ id, ...change }) => change)).toEqual([
    { path: null, before: side(2, 3, "## **价格** ##\n旧价\n", "报告 / 价格"),
      after: side(2, 4, "## 定价\n新价\n含税\n", "报告 / 定价") },
    { path: null, before: side(5, 5, "删去\n", "报告 / 价格") },
    { path: null, after: side(7, 7, "附录\n", "报告 / 定价") },
  ]);
});

it("orders body and exact file paths and distinguishes absence, empty files and blank lines", () => {
  const old = draft("旧", [["Z/a.md", ""], ["a.md", "\n"], ["A.md", ""], ["a/b", "相同"]]);
  const next = draft("新", [["a/b", "相同"], ["新.md", ""], ["A.md", "\n"], ["a.md", ""]]);
  expect(revisionFragments(old, old)).toEqual([]);
  expect(revisionFragments(old, next).map(({ id, ...change }) => change)).toEqual([
    { path: null, before: side(1, 1, "旧"), after: side(1, 1, "新") },
    { path: "Z/a.md", before: side(1, 1, "") },
    { path: "a.md", before: side(1, 1, "\n") },
    { path: "A.md", after: side(1, 1, "\n") },
    { path: "新.md", after: side(1, 1, "") },
  ]);
});

it("keeps repeated occurrences separate, with stable IDs even across matching file contents", () => {
  const make = (word: string) => {
    const text = ["相同", word, "相同", word, "相同"].join("\n");
    return draft(text, [["null", text]]);
  };
  const old = make("甲"), next = make("乙");
  const changes = revisionFragments(old, next);
  expect(changes.map(change => [change.path, change.before?.start, change.after?.start]))
    .toEqual([[null, 2, 2], [null, 4, 4], ["null", 2, 2], ["null", 4, 4]]);
  expect(new Set(changes.map(change => change.id)).size).toBe(4);
  expect(revisionFragments(old, next)).toEqual(changes);
});

it("preserves mixed terminators, trailing spaces, blank lines and a missing final newline", () => {
  const old = draft("开头\r\n甲 \r\n\r末");
  const next = draft("开头\r\n甲 \n\n末\r\n");
  expect(revisionFragments(old, next)).toMatchObject([{
    before: side(2, 4, "甲 \r\n\r末"), after: side(2, 4, "甲 \n\n末\r\n"),
  }]);
});

it("ignores heading lookalikes inside fenced code and resolves setext headings", () => {
  const prefix = "报告\n===\n小节\n---\n~~~~md\n~~~\n# 示例\n~~~~\n    # 缩进\n";
  expect(revisionFragments(draft(prefix + "甲"), draft(prefix + "乙"))).toMatchObject([{
    before: side(10, 10, "甲", "报告 / 小节"), after: side(10, 10, "乙", "报告 / 小节"),
  }]);
});

it("bounds alignment for rewrites, preserving both complete middles while exact insertions remain precise", () => {
  const a = "旧说明\r\n".repeat(1500), b = "新说明\n".repeat(1700);
  const old = draft("# 报告\n" + a + "\n署名"), next = draft("# 报告\n" + b + "\n署名");
  expect(revisionFragments(old, next)).toMatchObject([{
    coarse: true, before: side(2, 1501, a, "报告"), after: side(2, 1701, b, "报告"),
  }]);
  const [added] = revisionFragments(draft(), draft("", [["原始记录.md", b]]));
  expect(added.coarse).toBeUndefined();
  expect(added.after).toEqual(side(1, 1700, b));
});
