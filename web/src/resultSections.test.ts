import { expect, it } from "vitest";
import { changedSections } from "./resultSections";

it("keeps the exact numbers, lists and paragraph breaks under a named heading", () => {
  const old = "# 华东\n## 一、**关键发现**\n净收入 1,200.40 元。\n\n- 增长 6.5%\n- 退订 2 人\n## 数据来源\n旧资料";
  const next = "# 华东\n## 2. 关键发现： ##\n净收入 1,240.40 元。\n\n- 增长 6.8%\n- 退订 2 人\n## 数据来源\n新资料";
  expect(changedSections(old, next)).toEqual([{
    label: "华东 / 关键发现", before: "净收入 1,200.40 元。\n\n- 增长 6.5%\n- 退订 2 人",
    after: "净收入 1,240.40 元。\n\n- 增长 6.8%\n- 退订 2 人",
  }]);
});

it("recognizes common numbered and bold labels without absorbing the next line", () => {
  const old = "（一）**建议：** 保留 **A**\n统计口径未变。\n- __Decision__: Ship 10 units.\n**二、结论**：增幅 +0.3%";
  const next = "1. 建议: 暂停 **A**\n(2) **DECISION:** Ship 50 units.\n结论：增幅 +0.8%";
  expect(changedSections(old, next)).toEqual([
    { label: "建议", before: "保留 **A**", after: "暂停 **A**" },
    { label: "Decision", before: "Ship 10 units.", after: "Ship 50 units." },
    { label: "结论", before: "增幅 +0.3%", after: "增幅 +0.8%" },
  ]);
});

it("limits standalone labels to their paragraph and reads English heading bodies", () => {
  const text = "**摘要**\r\n\r\n原文首行\r\n次行 50%。\r\n\r\n背景资料。\r\n## Executive Summary\r\nQ3: 12.4%";
  expect(changedSections("", text)).toEqual([
    { label: "摘要", after: "原文首行\n次行 50%。" },
    { label: "Executive Summary", after: "Q3: 12.4%" },
  ]);
});

it("keeps same-name sections under separate parents, even when order changes", () => {
  const old = "# 产品甲\n## 国内\n### 结论\nA\n# 产品乙\n## 国内\n### 结论\nB";
  const next = "# 产品乙\n## 国内\n### 结论\nB\n# 产品甲\n## 国内\n### 结论\nC";
  expect(changedSections(old, next)).toEqual([{ label: "产品甲 / 国内 / 结论", before: "A", after: "C" }]);
});

it("does not align different labels or contexts by semantic similarity", () => {
  expect(changedSections("# A\n## 建议\n选甲\n## 结论\n观察", "# B\n## 建议\n选乙\n# A\n## 核心结论\n发布"))
    .toEqual([
      { label: "A / 建议", before: "选甲" }, { label: "A / 结论", before: "观察" },
      { label: "B / 建议", after: "选乙" }, { label: "A / 核心结论", after: "发布" },
    ]);
});

it("cancels duplicate occurrences but never infers a pairing from the remaining two", () => {
  expect(changedSections("建议：A\n建议：B", "建议：C\n建议：A")).toEqual([
    { label: "建议", before: "B" }, { label: "建议", after: "C" },
  ]);
  expect(changedSections("## Key Findings\nA\n## Key Findings\nA", "## Key Findings\nA"))
    .toEqual([{ label: "Key Findings", before: "A" }]);
  expect(changedSections("建议：A\n建议：B", "建议：B\n建议：A")).toEqual([]);
});

it("ignores quotes, fenced and indented code, and words inside prose", () => {
  const text = [
    "有人提出建议：扩大试点。", "建议继续观察。", "## 结论的局限性", "> ## 摘要", "> 建议：转述",
    "    结论：缩进示例", "\t决策：命令", "````md", "## 结论", "```", "建议：代码里", "````",
    "~~~text", "Decision: Test", "~~~", "- ~~~", "  建议：列表中的示例代码", "  ~~~",
    "`结论：行内代码`", "```", "摘要：未闭合",
  ].join("\n");
  expect(changedSections(text, "")).toEqual([]);
});

it("retains all original text and ignores unrelated changes within a code block", () => {
  const body = "成本 " + "数据".repeat(5000) + " +1.8%";
  const draft = (n: number) => "## 结论\n" + body + "\n~~~\n测试 " + n + "\n~~~\n> 示例 " + n;
  expect(changedSections(draft(1), draft(2))).toEqual([]);
  expect(changedSections(draft(1), "")).toEqual([{ label: "结论", before: body }]);
});
