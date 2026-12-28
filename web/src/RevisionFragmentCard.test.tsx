import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { RevisionFragmentCard } from "./RevisionFragmentCard";
import type { Fragment } from "./revisionFragments";

const before = { text: "当月 7 笔。\n", start: 14, end: 14, heading: "旧目录 / 本月" };
const after = { text: "当月 8 笔。\n", start: 20, end: 20, heading: "新目录 / 汇总" };
const fragment: Fragment = { id: "changes", path: "报表/订单.md", before, after };
const old = () => screen.getByRole("group", { name: "修改前原文" });
const current = () => screen.getByRole("group", { name: "修改后原文" });
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));
afterEach(cleanup);

it("shows both sides with exact locations, character edits and a quote spanning changed and unchanged text", () => {
  render(<RevisionFragmentCard fragment={fragment} highlight={{ side: "after", quote: "月 8 笔" }} />);
  for (const label of ["报表/订单.md", "第 14 行", "第 20 行", before.heading, after.heading])
    expect(screen.getByText(label)).toBeTruthy();
  expect(old().textContent).toBe(before.text);
  expect(current().textContent).toBe(after.text);
  expect(old().querySelector("del")?.textContent).toBe("7");
  expect(current().querySelector("ins")?.textContent).toBe("8");
  expect(old().querySelector("mark")).toBeNull();
  expect(current().querySelector("mark")?.textContent).toBe("月 8 笔");
});

it("reveals later matches only in the selected side and never interprets markup as HTML", () => {
  const source = { ...fragment, path: null, before: { ...before, text: "当月<script>当月</script>\r\n", end: 17 } };
  const { rerender } = render(<RevisionFragmentCard fragment={source} highlight={{ side: "before", quote: "当月" }} />);
  expect(screen.getByText("正文")).toBeTruthy();
  expect(screen.getByText("第 14–17 行")).toBeTruthy();
  expect(old().querySelector("script")).toBeNull();
  expect(old().firstChild?.nodeName).toBe("MARK");
  expect(current().querySelector("mark")).toBeNull();
  click("下一处匹配");
  expect(old().firstChild?.nodeName).not.toBe("MARK");
  expect(old().querySelector("mark")?.textContent).toBe("当月");
  click("首处匹配");
  expect(old().firstChild?.nodeName).toBe("MARK");
  rerender(<RevisionFragmentCard fragment={source} highlight={{ side: "after", quote: "<script>" }} />);
  expect(screen.getByText("在修改后原文中未找到这段引文。")).toBeTruthy();
  expect(old().querySelector("mark")).toBeNull();
  expect(current().querySelector("mark")).toBeNull();
});

it("folds a fragment without removing its controls, and reopens for a different attachment", () => {
  const action = vi.fn();
  const { rerender } = render(<RevisionFragmentCard fragment={fragment}>
    <button onClick={action}>取消关联</button>
  </RevisionFragmentCard>);
  click(/修改.*订单/);
  expect(screen.queryByRole("group")).toBeNull();
  click("取消关联");
  expect(action).toHaveBeenCalledOnce();
  rerender(<RevisionFragmentCard fragment={fragment} highlight={{ side: "after", quote: "8" }} />);
  expect(current().querySelector("mark")?.textContent).toBe("8");
});

it("recognizes file creation and deletion including an empty file", () => {
  const { rerender } = render(<RevisionFragmentCard fragment={{ ...fragment, before: undefined, after: { ...after, text: "" } }} />);
  expect(screen.getByText("新增")).toBeTruthy();
  expect(screen.getByText("内容为空")).toBeTruthy();
  expect(screen.getAllByRole("group")).toHaveLength(1);
  rerender(<RevisionFragmentCard fragment={{ ...fragment, after: undefined }} />);
  expect(screen.getByText("删除")).toBeTruthy();
  expect(old().textContent).toBe(before.text);
  expect(screen.getAllByRole("group")).toHaveLength(1);
});

it("positions an exact quote across a page boundary in a huge rewrite and preserves every character", () => {
  const quote = "首批核验🌱";
  const prefix = "甲".repeat(4095) + "📄" + "乙".repeat(4093);
  const text = prefix + quote + "丙".repeat(1_000_000);
  render(<RevisionFragmentCard fragment={{ ...fragment, coarse: true, after: { ...after, text } }}
    highlight={{ side: "after", quote }} />);
  expect(screen.getByText("整段对照")).toBeTruthy();
  expect(current().querySelector("mark")?.textContent).toBe(quote);
  expect(current().textContent!.length).toBeLessThan(text.length);
  click("修改后上一页");
  expect(current().querySelector("mark")).toBeNull();
  click("回到引文");
  expect(current().querySelector("mark")?.textContent).toBe(quote);
  click("修改后下一页");
  expect(current().textContent).toMatch(/^丙+$/u);
});

it("paginates without splitting surrogate pairs, Windows line endings or losing an extended quote", () => {
  const text = "甲".repeat(4095) + "🌱" + "乙".repeat(4094) + "\r\n收尾";
  render(<RevisionFragmentCard fragment={{ ...fragment, before: { ...before, text } }} highlight={{ side: "before", quote: text }} />);
  const pages = [old().querySelector("mark")!.textContent!];
  for (let i = 0; i < 2; i++) {
    click("修改前下一页");
    pages.push(old().querySelector("mark")!.textContent!);
  }
  expect(pages.join("")).toBe(text);
  expect(pages[1].startsWith("🌱")).toBe(true);
  expect(pages[2].startsWith("\r\n")).toBe(true);
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "修改前下一页" }).disabled).toBe(true);
});
