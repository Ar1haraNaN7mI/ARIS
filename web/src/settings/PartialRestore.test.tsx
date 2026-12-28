import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { PartialRestore } from "./PartialRestore";
import type { Revision } from "./memoryOrigins";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "D:/reports";
const digest = "a1".repeat(32);
const intro = "共同说明 🧭\r\n";
const tail = "\n" + "保留原文，".repeat(1200) + "  \n";
const segments = [
  { current: intro }, { current: "自然日", previous: "工作日", part: 1 }, { current: "，" },
  { current: "新增条款", previous: "", part: 2 }, { current: "\n" },
  { current: "", previous: "补充条款", part: 3 }, { current: tail },
];
const head: Revision = { version: 4, action: "edited", actor: { kind: "user", via: "panel" },
  entry: { id: "period", source: "user", updated_at: "2026-11-01T01:00:00.000000004Z",
    title: "新标题", content: intro + "自然日，新增条款\n" + tail } };
const source: Revision = { version: 1, action: "created", actor: { kind: "agent", via: "chat" },
  entry: { id: head.entry.id, source: "agent", updated_at: "2026-11-01T01:00:00.000000001Z",
    title: "原标题", content: intro + "工作日，\n补充条款" + tail } };
const preview = { digest, segments, id: head.entry.id, version: source.version, base_version: head.version,
  updated_at: head.entry.updated_at, current_title: head.entry.title, previous_title: source.entry.title };
const props = { token: "local", workspace, head, source, busy: false, onCancel: vi.fn(), onApply: vi.fn() };
const result = () => screen.getByRole("region", { name: "保存结果预览" });
const save = () => screen.getByRole<HTMLButtonElement>("button", { name: "保存为新版本" });
const choose = (name: string) => fireEvent.click(screen.getByRole("checkbox", { name }));
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));

it("restores only chosen edits in document order and preserves every untouched character", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, preview });
  const view = render(<PartialRestore {...props} />);
  await screen.findByText("新版本由你维护");
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "projectMemory/previewPartial",
    { workspace, id: head.entry.id, version: 1, updated_at: head.entry.updated_at }, expect.any(AbortSignal));
  expect(save().disabled).toBe(true);
  expect(result().querySelector("p")?.textContent).toBe(head.entry.content);
  choose("第 3 处 · 补回原文");
  choose("第 1 处 · 替换内容");
  choose("恢复标题");
  const expectedContent = intro + "工作日，新增条款\n补充条款" + tail;
  expect(result().querySelector("p")?.textContent).toBe(expectedContent);
  expect(within(result()).getByText(source.entry.title)).toBeTruthy();
  expect(props.onApply).not.toHaveBeenCalled();
  view.rerender(<PartialRestore {...props} head={{ ...head }} busy />);
  expect(save().disabled).toBe(true);
  expect(screen.getAllByRole<HTMLInputElement>("checkbox").every(control => control.disabled)).toBe(true);
  view.rerender(<PartialRestore {...props} source={{ ...source }} />);
  fireEvent.click(save());
  expect(props.onApply).toHaveBeenCalledExactlyOnceWith({
    digest, title: true, parts: [1, 3], expectedTitle: source.entry.title, expectedContent,
  });
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("supports pure removals, all and none, without applying choices when cancelled", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, preview });
  render(<PartialRestore {...props} />);
  await screen.findByText("全选");
  choose("第 2 处 · 移除新增内容");
  expect(result().querySelector("p")?.textContent).toBe(intro + "自然日，\n" + tail);
  click("全选");
  expect(result().querySelector("p")?.textContent).toBe(source.entry.content);
  click("清空选择");
  expect(result().querySelector("p")?.textContent).toBe(head.entry.content);
  expect(save().disabled).toBe(true);
  click("取消局部回滚");
  expect(props.onCancel).toHaveBeenCalledOnce();
  expect(props.onApply).not.toHaveBeenCalled();
});

it("allows a title-only restore without changing the body", async () => {
  const target = { ...source, entry: { ...source.entry, content: head.entry.content } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, preview: { ...preview, segments: [{ current: head.entry.content }] } });
  render(<PartialRestore {...props} source={target} />);
  fireEvent.click(await screen.findByRole("checkbox", { name: "恢复标题" }));
  fireEvent.click(save());
  expect(props.onApply).toHaveBeenCalledExactlyOnceWith({
    digest, title: true, parts: [], expectedTitle: source.entry.title, expectedContent: head.entry.content,
  });
});

it("rejects a whitespace-only result and excludes an unchanged title", async () => {
  const live = { ...head, entry: { ...head.entry, content: "本期\r\n" } };
  const target = { ...source, entry: { ...source.entry, title: head.entry.title, content: "\r\n上期" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, preview: { ...preview, previous_title: head.entry.title, segments: [
    { current: "本期", previous: "", part: 1 }, { current: "\r\n" }, { current: "", previous: "上期", part: 2 },
  ] } });
  render(<PartialRestore {...props} head={live} source={target} />);
  await screen.findByText("全选");
  expect(screen.queryByText("恢复标题")).toBeNull();
  choose("第 1 处 · 移除新增内容");
  expect(screen.getByRole("alert").textContent).toMatch(/正文不能为空/);
  expect(save().disabled).toBe(true);
  choose("第 2 处 · 补回原文");
  fireEvent.click(save());
  expect(props.onApply).toHaveBeenCalledExactlyOnceWith({
    digest, title: false, parts: [1, 2], expectedTitle: head.entry.title, expectedContent: target.entry.content,
  });
});

it("offers no write when both titles and bodies match", async () => {
  const target = { ...source, entry: { ...source.entry, title: head.entry.title, content: head.entry.content } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, preview: { ...preview,
    previous_title: head.entry.title, segments: [{ current: head.entry.content }] } });
  render(<PartialRestore {...props} source={target} />);
  await screen.findByText(/标题和正文相同/);
  expect(screen.queryByRole("checkbox")).toBeNull();
  expect(screen.queryByText("保存为新版本")).toBeNull();
});

it("rejects a combination that recreates the current text without changing the title", async () => {
  const live = { ...head, entry: { ...head.entry, content: "订单" } };
  const old = { ...source, entry: { ...source.entry, content: "订单说明" } };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, preview: { ...preview, segments: [
    { current: "订单", previous: "", part: 1 }, { current: "", previous: "订单", part: 2 },
    { current: "", previous: "说明", part: 3 },
  ] } });
  render(<PartialRestore {...props} head={live} source={old} />);
  await screen.findByText("全选");
  choose("第 1 处 · 移除新增内容");
  choose("第 2 处 · 补回原文");
  expect(screen.getByRole("alert").textContent).toContain("相互抵消");
  expect(save().disabled).toBe(true);
  choose("恢复标题");
  expect(save().disabled).toBe(false);
});

it.each([
  { workspace: "/other" }, { preview: { ...preview, id: "other" } },
  { preview: { ...preview, base_version: 5 } }, { preview: { ...preview, version: 2 } },
  { preview: { ...preview, updated_at: "2026-11-01T01:00:00.000000005Z" } },
  { preview: { ...preview, digest: digest.toUpperCase() } },
  { preview: { ...preview, current_title: "别的标题" } }, { preview: { ...preview, previous_title: "错版" } },
  { preview: { ...preview, segments: [{ current: intro.trim() }, ...segments.slice(1)] } },
  { preview: { ...preview, segments: [...segments.slice(0, 5), { ...segments[5], previous: "错版" }, ...segments.slice(6)] } },
  { preview: { ...preview, segments: [...segments.slice(0, 3), { ...segments[3], part: 1 }, ...segments.slice(4)] } },
  { preview: { ...preview, segments: [...segments.slice(0, 3), { current: "新增条款", previous: "" }, ...segments.slice(4)] } },
  { preview: { ...preview, segments: segments.slice(0, -1) } },
])("discards an unverified comparison before showing either version, case %#", async patch => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, preview, ...patch });
  render(<PartialRestore {...props} />);
  await screen.findByRole("alert");
  expect(screen.queryByRole("checkbox")).toBeNull();
  expect(screen.queryByText(/自然日|补充条款|新增条款|新标题|错版/)).toBeNull();
  expect(props.onApply).not.toHaveBeenCalled();
});

it("retires a pending read on project switch and retries only the new scope", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockRejectedValueOnce(new Error("请重试")).mockResolvedValueOnce({ workspace: "/next", preview });
  const view = render(<PartialRestore {...props} />);
  const signal = vi.mocked(rpc).mock.lastCall?.[3];
  view.rerender(<PartialRestore {...props} workspace="/next" token="other" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish({ workspace, preview }));
  expect(screen.getByRole("alert").textContent).toBe("请重试");
  click("重新读取");
  await screen.findByText("全选");
  click("全选");
  view.rerender(<PartialRestore {...props} source={{ ...source, action: "deleted" }} />);
  expect(screen.queryByRole("checkbox")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith("other", "projectMemory/previewPartial",
    { workspace: "/next", id: head.entry.id, version: 1, updated_at: head.entry.updated_at }, expect.any(AbortSignal));
});
