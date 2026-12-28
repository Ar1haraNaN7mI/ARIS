import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { LabelConflict } from "./labelHistory";
import { VersionLabels } from "./VersionLabels";

const props = { version: 3, disabled: false, suggestions: ["发布", " 发布 ", "KEI", "kei"], labels: [] };
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const input = () => screen.getByRole<HTMLInputElement>("textbox", { name: "新标签" });
const type = (value: string) => fireEvent.change(input(), { target: { value } });
const enter = () => fireEvent.keyDown(input(), { key: "Enter" });
afterEach(cleanup);

it("adds multiple labels via Enter, suggestions and direct save, deduplicating trimmed exact text", async () => {
  const save = vi.fn().mockResolvedValue(undefined);
  render(<VersionLabels {...props} onSave={save} />);
  click("添加标签");
  expect(screen.getByText(/仅用于 v3.*不改变正文/)).toBeTruthy();
  type("  KEI  ");
  enter();
  expect(input().value).toBe("");
  type("KEI");
  expect(button("添加").disabled).toBe(true);
  enter();
  click("kei");
  click("发布");
  type("  终稿  ");
  click("保存标签");
  await waitFor(() => expect(screen.queryByLabelText("新标签")).toBeNull());
  expect(save).toHaveBeenCalledExactlyOnceWith(["KEI", "kei", "发布", "终稿"], []);
});

it("keeps Chinese composition inside the field and rejects multiline paste without joining labels", () => {
  render(<VersionLabels {...props} onSave={vi.fn()} />);
  click("添加标签");
  fireEvent.compositionStart(input());
  type("候选");
  enter();
  fireEvent.compositionEnd(input());
  fireEvent.keyDown(input(), { key: "Enter", isComposing: true });
  fireEvent.keyDown(input(), { key: "Enter", keyCode: 229 });
  expect(input().value).toBe("候选");
  expect(fireEvent.paste(input(), { clipboardData: { getData: () => "一行\n另一行" } })).toBe(false);
  expect(screen.getByRole("alert").textContent).toContain("一行");
  click("添加");
  expect(button("移除标签 候选")).toBeTruthy();
  expect(input().hasAttribute("maxlength")).toBe(false);
});

it("cancels uncommitted edits, allows clearing every label and disables controls while a save is pending", async () => {
  let finish!: () => void;
  const save = vi.fn(() => new Promise<void>(resolve => { finish = resolve; }));
  const existing = { ...props, labels: ["发布"], onSave: save };
  const view = render(<VersionLabels {...existing} disabled />);
  expect(button("编辑标签").disabled).toBe(true);
  view.rerender(<VersionLabels {...existing} />);
  click("编辑标签");
  click("移除标签 发布");
  type("临时内容");
  click("取消");
  expect(save).not.toHaveBeenCalled();
  click("编辑标签");
  expect(input().value).toBe("");
  expect(button("保存标签").disabled).toBe(true);
  type(" 发布 ");
  click("移除标签 发布");
  expect(input().value).toBe("");
  click("保存标签");
  expect(input().disabled).toBe(true);
  click("正在保存…");
  expect(save).toHaveBeenCalledExactlyOnceWith([], ["发布"]);
  await act(async () => finish());
  expect(screen.queryByLabelText("新标签")).toBeNull();
});

it("retains both selected and pending labels after a failed write and permits retry", async () => {
  const save = vi.fn().mockRejectedValueOnce(new Error("版本标签已变化")).mockResolvedValueOnce(undefined);
  render(<VersionLabels {...props} onSave={save} />);
  click("添加标签");
  click("发布");
  type("  复盘  ");
  click("保存标签");
  expect((await screen.findByRole("alert")).textContent).toContain("版本标签已变化");
  expect(input().value).toBe("  复盘  ");
  expect(button("移除标签 发布")).toBeTruthy();
  click("保存标签");
  await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  expect(save).toHaveBeenNthCalledWith(2, ["发布", "复盘"], []);
});

it("previews merged changes and rebases each subsequent conflict on the latest accepted baseline", async () => {
  const first = ["保留", "本地删除", "其他人新增", "KEI"];
  const second = ["本地删除", "重新加回", "其他人新增", "另一标签"];
  const save = vi.fn().mockRejectedValueOnce(new LabelConflict(first))
    .mockRejectedValueOnce(new LabelConflict(second)).mockResolvedValueOnce(undefined);
  const adopt = vi.fn();
  render(<VersionLabels {...props} labels={["保留", "本地删除", "重新加回"]} onSave={save} onAdopt={adopt} />);
  click("编辑标签");
  click("移除标签 本地删除");
  click("发布");
  type(" KEI ");
  click("保存标签");
  const latest = await screen.findByRole("group", { name: "其他窗口的最新标签" });
  expect(latest.textContent).toContain("其他人新增");
  expect(input().value).toBe(" KEI ");
  expect(button("保存标签").disabled).toBe(true);
  click("保存标签");
  click("合并我的改动");
  expect(screen.getByText(/合并预览/)).toBeTruthy();
  expect(input().value).toBe("");
  expect(screen.queryByLabelText("移除标签 重新加回")).toBeNull();
  expect(save).toHaveBeenCalledExactlyOnceWith(["保留", "重新加回", "发布", "KEI"], ["保留", "本地删除", "重新加回"]);
  click("移除标签 其他人新增");
  click("保存标签");
  await screen.findByRole("button", { name: "合并我的改动" });
  expect(save).toHaveBeenNthCalledWith(2, ["保留", "KEI", "发布"], first);
  click("合并我的改动");
  expect(save).toHaveBeenCalledTimes(2);
  click("保存标签");
  await waitFor(() => expect(screen.queryByLabelText("新标签")).toBeNull());
  expect(save).toHaveBeenNthCalledWith(3, ["重新加回", "另一标签", "发布"], second);
  expect(adopt).not.toHaveBeenCalled();
});

it.each(["采用最新标签", "取消"])("syncs an empty remote result on %s without a second save", async action => {
  const save = vi.fn().mockRejectedValue(new LabelConflict([]));
  const adopt = vi.fn();
  render(<VersionLabels {...props} labels={["旧标签"]} onSave={save} onAdopt={adopt} />);
  click("编辑标签");
  type("我的改动");
  click("保存标签");
  await screen.findByText("暂无标签");
  click(action);
  expect(screen.queryByLabelText("新标签")).toBeNull();
  expect(adopt).toHaveBeenCalledExactlyOnceWith([]);
  expect(save).toHaveBeenCalledTimes(1);
});

it("allows adopting a merge that already matches the remote labels without writing", async () => {
  const save = vi.fn().mockRejectedValue(new LabelConflict(["发布"]));
  const adopt = vi.fn();
  render(<VersionLabels {...props} onSave={save} onAdopt={adopt} />);
  click("添加标签");
  click("发布");
  click("保存标签");
  fireEvent.click(await screen.findByRole("button", { name: "合并我的改动" }));
  expect(button("保存标签").disabled).toBe(true);
  click("采用最新标签");
  expect(adopt).toHaveBeenCalledExactlyOnceWith(["发布"]);
  expect(save).toHaveBeenCalledTimes(1);
});
