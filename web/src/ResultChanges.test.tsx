import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { ResultChanges, type ResultDocument } from "./ResultChanges";

afterEach(cleanup);

function draft(id: string, text = "", files: [string, string][] = [], urls: string[] = []): ResultDocument {
  return {
    result: { result_id: id, team_id: "team", team_name: "调研", agent_id: "writer", agent_name: "作者",
      session_id: "session", turn_id: id, saved_at: "2026-12-26T15:00:00Z", files: files.map(([path]) => path) },
    text,
    files: files.map(([path, text]) => ({ path, text, sha256: "verified-" + text })),
    references: urls.map(url => ({ url })),
  };
}
const show = (before: ResultDocument, current: ResultDocument) => render(<ResultChanges before={before} current={current} />);
const toggle = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));
const texts = (selector: string) => Array.from(document.querySelectorAll(selector), el => el.textContent);

it("compares complete paths, preserves empty files and reveals each full diff only on demand", () => {
  const before = draft("a", "旧正文", [["src/a.md", "旧文件"], ["out/a.md", "保留"], ["A.md", "移走"]]);
  const current = draft("b", "新正文", [["out/a.md", "保留"], ["a.md", ""], ["src/a.md", "新文件"]]);
  show(before, current);
  expect(screen.getByText("正文有变化")).toBeTruthy();
  expect(screen.getByText("文件修改 1 · 新增 1 · 移除 1")).toBeTruthy();
  expect(screen.queryByText(/out\/a\.md/)).toBeNull();
  expect(texts(".mt-difference, pre")).toHaveLength(0);
  toggle("正文已修改");
  expect(texts(".mt-difference p")).toEqual(["旧正文", "新正文"]);
  expect(texts(".mt-difference mark")).toEqual(["旧", "新"]);
  toggle("正文已修改");
  toggle("修改文件 · src/a.md");
  expect(texts(".mt-difference p")).toEqual(["旧文件", "新文件"]);
  toggle("移除文件 · A.md");
  toggle("新增文件 · a.md");
  expect(texts("pre")).toEqual(["移走", "空文件"]);
});

it("does not mark a republication, file reordering or duplicate links as content changes", () => {
  show(draft("a", "同稿", [["a", "1"], ["b", "2"]], ["https://EXAMPLE.org:443", "https://example.org/"]),
    draft("b", "同稿", [["b", "2"], ["a", "1"]], ["https://example.org"]));
  expect(screen.getByText("正文、文件和可用来源链接相同")).toBeTruthy();
  expect(screen.queryByRole("button")).toBeNull();
});

it("shows only usable added and removed URLs when the links alone changed", () => {
  show(draft("a", "不变", [], ["https://example.org/old", "https://example.org", "javascript:alert(1)"]),
    draft("b", "不变", [], ["https://EXAMPLE.org/", "https://example.org/new", "https://example.org/new",
      "https://user:password@example.org/private", "/relative"]));
  expect(screen.getByText("正文相同")).toBeTruthy();
  expect(screen.getByText("文件相同")).toBeTruthy();
  expect(screen.getByText("来源链接新增 1 · 移除 1")).toBeTruthy();
  expect(screen.queryByRole("link")).toBeNull();
  toggle("查看来源链接变化");
  expect(texts(".rcg-link span")).toEqual(["新增", "移除"]);
  const links = screen.getAllByRole("link");
  expect(links.map(a => a.getAttribute("href"))).toEqual(["https://example.org/new", "https://example.org/old"]);
  for (const link of links) expect(link.getAttribute("rel")).toContain("noreferrer");
});

it("keeps the metric and units visible, marking only changed values in the same statement", () => {
  show(draft("a", "签约 1,200 人，转化率 25.5%。退款率 -0.5%。"),
    draft("b", "签约 1,200 人，转化率 29.5%。退款率 +0.2%。"));
  expect(texts(".rcg-claim")).toHaveLength(0);
  toggle("核对数字表述");
  expect(texts(".rcg-claim strong")).toEqual(["变更 · 正文", "变更 · 正文"]);
  expect(texts(".rcg-claim mark")).toEqual(["25.5", "29.5", "-0.5", "+0.2"]);
  expect(texts(".rcg-claim .rcg-next")[0]).toContain("签约 1,200 人，转化率 29.5%");
});

it("shows explicitly marked conclusions in their own file and section, with the source paragraph intact", () => {
  show(draft("old", "背景", [["研究.md", "# 华东\n## 关键发现\n保留试点。\n## 附录\n旧附录"]]),
    draft("new", "更新后的背景", [["研究.md", "# 华东\n## 关键发现\n扩大试点。\n## 附录\n新附录"]]));
  toggle("重点段落变化 · 1 处");
  toggle("修改 · 研究.md · 华东 / 关键发现");
  expect(texts(".mt-difference p")).toEqual(["保留试点。", "扩大试点。"]);
  expect(document.body.textContent).not.toMatch(/旧附录|新附录/);
});

it.each([
  ["价格 20 元", "价格 21 美元"],
  ["签约率 20%", "流失率 21%"],
  ["2025年签约 20 人", "2026年签约 21 人"],
  ["Q1 收入 20 万", "Q2 收入 21 万"],
  ["# 浙江\n收入 20 万", "# 江苏\n收入 21 万"],
  ["收入 10 万。收入 20 万。", "收入 21 万。收入 19 万。"],
])("does not pair incompatible or ambiguous statements such as %s", (previous, latest) => {
  show(draft("a", previous), draft("b", latest));
  toggle("核对数字表述");
  expect(texts(".rcg-claim strong").join(" ")).toMatch(/移除.*新增/);
  expect(texts(".rcg-claim strong").join(" ")).not.toContain("变更");
});

it("keeps identical labels from different files and the main body independent", () => {
  show(draft("a", "成交 20 笔", [["a", "成交 10 笔"]]), draft("b", "", [["b", "成交 30 笔"]]));
  toggle("核对数字表述");
  expect(texts(".rcg-claim strong")).toEqual(["移除 · 正文", "移除 · 文件 a", "新增 · 文件 b"]);
});

it("cancels matching occurrences first and groups duplicate changes", () => {
  show(draft("a", "收入 2 万。收入 2 万。收入 5 万。支出 3 万。支出 3 万。"),
    draft("b", "收入 5 万。支出 3 万。收入 4 万。收入 4 万。"));
  toggle("核对数字表述");
  expect(texts(".rcg-claim strong")).toEqual(["变更 · 正文 × 2", "移除 · 正文"]);
  expect(texts(".rcg-claim mark")).toEqual(["2", "4", "3"]);
});

it("ignores numbering, calendar labels and link identifiers when no metric changed", () => {
  show(draft("a", "1. 2024-10-11\n数据见 https://example.org/32\n2. 签约 3 人"),
    draft("b", "2. 2025-12-31\n数据见 https://example.org/42\n1. 签约 3 人"));
  toggle("核对数字表述");
  expect(screen.getByText("未发现有变化的数字表述。")).toBeTruthy();
});

it("reveals all remaining numeric claims without clipping long text and resets panels for new versions", () => {
  const before = draft("a", "旧版");
  const current = draft("b", "长".repeat(6000) + "\n" +
    Array.from({ length: 14 }, (_, i) => "成交数量 " + i + " 笔").join("\n") + "\n末尾");
  const view = show(before, current);
  toggle("核对数字表述");
  toggle(/更多数字表述/);
  expect(texts(".rcg-claim")).toHaveLength(14);
  toggle("正文已修改");
  expect(texts(".mt-difference p")).toEqual([before.text, current.text]);
  view.rerender(<ResultChanges before={before} current={draft("c", "成交数量 15 笔")} />);
  expect(texts(".mt-difference, .rcg-claim")).toHaveLength(0);
  expect(screen.getByRole("button", { name: "核对数字表述" }).getAttribute("aria-expanded")).toBe("false");
});
