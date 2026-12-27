import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { ReviewDeliveryDiff, type DeliverySnapshot } from "./ReviewDeliveryDiff";

afterEach(cleanup);

const artifact = (path: string, text: string, sha256: string) =>
  ({ path, text, sha256, size_bytes: new TextEncoder().encode(text).length });
const snapshot = (text: string, artifacts: NonNullable<DeliverySnapshot["artifacts"]> = []): DeliverySnapshot =>
  ({ text, artifacts, files: artifacts.map(f => f.path) });
const prior = "2026-10-01T11:32:00.004112Z";
const later = "2026-10-08T13:07:04.123456Z";
const toggle = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const texts = (scope: Element, selector: string) => Array.from(scope.querySelectorAll(selector), node => node.textContent);

it("shows the exact two turns and highlights body changes independently of file changes", () => {
  const before = { ...snapshot("按签约日结算。\n保留明细。"), model: "author-v1", at: prior };
  const after = { ...snapshot("按到账日结算。\n保留明细。"), model: "author-v2", at: later };
  const { container } = render(<ReviewDeliveryDiff before={before} after={after} />);
  expect(screen.getByText("正文已修改")).toBeTruthy();
  expect(screen.getByText(/原稿 · author-v1/)).toBeTruthy();
  expect(screen.getByText(/更新稿 · author-v2/)).toBeTruthy();
  expect(Array.from(container.querySelectorAll("time"), time => time.dateTime)).toEqual([prior, later]);
  expect(texts(container, ".mt-difference p")).toEqual([before.text, after.text]);
  expect(texts(container, "mark")).toEqual(["签约", "到账"]);
  expect(screen.queryByRole("group", { name: "留存文件对比" })).toBeNull();
});

it("matches exact paths across reordered receipts, displays stored content only on expansion", () => {
  const unchanged = artifact("east/report.md", "保持 7 天", "same");
  const before = snapshot("月报", [unchanged, artifact("west/report.md", "销量 31", "v1"), artifact("a.md", "旧稿附录", "a")]);
  const after = snapshot("月报", [artifact("b.md", "<img src='invented'>", "b"), artifact("west/report.md", "销量 42", "v2"), unchanged]);
  render(<ReviewDeliveryDiff before={before} after={after} />);
  expect(screen.getByText("正文相同")).toBeTruthy();
  const group = screen.getByRole("group", { name: "留存文件对比" });
  expect(group.querySelector("pre")).toBeNull();
  expect(within(group).queryByText(/销量/)).toBeNull();
  toggle("已修改 · west/report.md");
  expect(texts(group, "mark")).toEqual(["31", "42"]);
  expect(texts(group, ".mt-difference p")).toEqual(["销量 31", "销量 42"]);
  toggle("已修改 · west/report.md");
  expect(group.querySelector("mark")).toBeNull();
  toggle("相同 · east/report.md");
  toggle("仅原稿 · a.md");
  toggle("新增 · b.md");
  expect(texts(group, "pre")).toEqual(["保持 7 天", "旧稿附录", "<img src='invented'>"]);
  expect(group.querySelector("img")).toBeNull();
  expect(group.textContent).not.toContain("删除");
});

it("distinguishes missing receipts from empty receipts and never infers new files without a baseline", () => {
  const proof = snapshot("", [artifact("proof.md", "附录", "a")]);
  const view = render(<ReviewDeliveryDiff before={null} after={proof} />);
  expect(screen.getByText(/原稿回执缺失/)).toBeTruthy();
  expect(screen.getByText("（空）")).toBeTruthy();
  toggle("仅更新稿 · proof.md");
  expect(screen.getByText("附录")).toBeTruthy();
  view.rerender(<ReviewDeliveryDiff before={proof} after={null} />);
  expect(screen.getByText(/更新稿回执缺失/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "仅原稿 · proof.md" })).toBeTruthy();
  view.rerender(<ReviewDeliveryDiff before={null} after={null} />);
  expect(screen.getByRole("status").textContent).toContain("缺少原稿和更新稿");
  expect(screen.queryByText("附录")).toBeNull();
});

it("flags matching names with missing, duplicate or contradictory file data", () => {
  const a = artifact("a", "相同文字", "old");
  const before = { ...snapshot("", [a, artifact("b", "原记录", "b")]), files: ["a", "b", "c"] };
  const after = { ...snapshot("", [{ ...a, sha256: "new" }, artifact("b", "不应显示", "duplicate"),
    artifact("b", "也不应显示", "duplicate2"), artifact("other", "无关文件", "x")]), files: ["c", "b", "a"] };
  render(<ReviewDeliveryDiff before={before} after={after} />);
  toggle("待核对 · a");
  expect(screen.getByText(/文件校验信息有差异/)).toBeTruthy();
  toggle("待核对 · b");
  expect(screen.getByText("原记录")).toBeTruthy();
  expect(screen.queryByText(/不应显示/)).toBeNull();
  expect(screen.queryByRole("button", { name: /other/ })).toBeNull();
  toggle("待核对 · c");
  expect(screen.getAllByText(/文件名相同不代表内容相同/)).toHaveLength(2);
});

it("accepts older file lists without assuming matched content", () => {
  render(<ReviewDeliveryDiff before={{ text: "报告", files: ["old", "same"] }} after={{ text: "报告", files: ["new", "same"] }} />);
  toggle("待核对 · same");
  toggle("仅原稿 · old");
  toggle("新增 · new");
  expect(screen.getByText(/文件名相同不代表内容相同/)).toBeTruthy();
  expect(screen.getAllByText("回执仅保留了文件名。")).toHaveLength(2);
});

it("locates the first changed emoji in long reports and reveals both verbatim texts on demand", () => {
  const prefix = "开篇\n" + "原始数据".repeat(30000);
  const before = snapshot(prefix + "😀" + "详情".repeat(5000) + "\n原稿结尾  ");
  const after = snapshot(prefix + "😁" + "详情".repeat(5000) + "\n新版结尾   ");
  const { container } = render(<ReviewDeliveryDiff before={before} after={after} />);
  expect(texts(container, "mark")).toEqual(["😀", "😁"]);
  expect(screen.queryByText(/原稿结尾/)).toBeNull();
  toggle("查看完整对照");
  expect(texts(container, "pre")).toEqual([before.text, after.text]);
  toggle("收起全文");
  expect(container.querySelector("pre")).toBeNull();
});

it("aligns inserted text without inventing a deletion at the clipped edge of a file", () => {
  const trailing = "保留原有文字".repeat(4000);
  const before = snapshot("报告", [artifact("a", "月报" + trailing, "first")]);
  const after = snapshot("报告", [artifact("a", "月报新" + trailing, "next")]);
  const view = render(<ReviewDeliveryDiff before={before} after={after} />);
  toggle("已修改 · a");
  expect(texts(view.container, "mark")).toEqual(["新"]);
  view.rerender(<ReviewDeliveryDiff before={after} after={before} />);
  expect(view.container.querySelector("mark")).toBeNull();
  toggle("已修改 · a");
  expect(texts(view.container, "mark")).toEqual(["新"]);
  expect(view.container.querySelector(".mt-difference > div:first-child mark")).toBeTruthy();
});
