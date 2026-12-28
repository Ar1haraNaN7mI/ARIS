import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { ComponentProps } from "react";
import { rpc } from "../api";
import { SettingsCenter } from "../SettingsCenter";
import { ProjectMemory } from "./ProjectMemory";
import type { RecallPolicy } from "./MemoryRecallPolicy";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "D:/reports";
const stamp = "2026-06-01T09:30:00.123456788Z";
const nextStamp = "2026-06-01T09:30:00.123456789Z";
const entry = { id: "profit", title: "收入统计", content: "按月统计", source: "agent", updated_at: stamp };
const other = { ...entry, id: "region", title: "统计范围", source: "user" };
const base = { workspace, inject: true, generate: true, entries: [entry] };
const rule: RecallPolicy["items"][number] = { id: entry.id, updated_at: stamp, mode: "auto", faded: false, blocked: false };
const policy = { revision: "a", fade_days: 90, items: [rule] };
const initial = { ...base, recall_policy: policy };
const pinned = { ...base, recall_policy: { ...policy, revision: "b", items: [{ ...rule, mode: "pinned" }] } };
const panel = <ProjectMemory token="test" workspace={workspace} />;
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const open = async () => fireEvent.click(await screen.findByText(entry.title));
const editDays = () => screen.getByLabelText<HTMLInputElement>("自动记忆淡出天数");
const change = (target: HTMLElement, value: string) => fireEvent.change(target, { target: { value } });
const filter = () => screen.getByLabelText<HTMLSelectElement>("按记忆使用方式筛选");

it("keeps the original panel and local search usable for servers without policies", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(base);
  render(panel);
  await open();
  expect(screen.queryByLabelText("记忆使用方式")).toBeNull();
  expect(screen.queryByLabelText("按记忆使用方式筛选")).toBeNull();
  expect(screen.queryByText(/设置暂不可用/)).toBeNull();
  click("编辑");
  expect(screen.getByLabelText<HTMLTextAreaElement>("内容").value).toBe(entry.content);
  expect(rpc).toHaveBeenCalledTimes(1);
});

it.each([
  { ...base, recall_policy_unavailable: true },
  { ...initial, recall_policy: { ...policy, items: [{ ...rule, updated_at: nextStamp }] } },
  { ...initial, recall_policy: { ...policy, items: [] } },
  { ...initial, entries: [entry, other], recall_policy: { ...policy, items: [rule, rule] } },
  { ...initial, recall_policy: { ...policy, items: [{ ...rule, mode: "other" }] } },
])("keeps editing available while rejecting unavailable, stale and incomplete rules %#", async result => {
  vi.mocked(rpc).mockResolvedValueOnce(result);
  render(panel);
  await open();
  expect(screen.getByText(/设置暂不可用/)).toBeTruthy();
  expect(screen.queryByLabelText("记忆使用方式")).toBeNull();
  expect(button("编辑").disabled).toBe(false);
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("filters locally by mode and fading, including an independently paused pin", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...initial, entries: [entry, other], recall_policy: {
    ...policy, items: [{ ...rule, faded: true, last_used_at: stamp },
      { ...rule, id: other.id, mode: "pinned", blocked: true }],
  } });
  render(panel);
  await screen.findByText("常驻暂停");
  change(filter(), "auto");
  expect(screen.queryByText(other.title)).toBeNull();
  change(filter(), "faded");
  await open();
  expect(screen.getByText(/本轮直接匹配/)).toBeTruthy();
  expect(screen.getByText(/最近使用/)).toBeTruthy();
  change(screen.getByLabelText("搜索项目记忆"), "范围");
  expect(screen.getByText("没有匹配的记忆")).toBeTruthy();
  change(filter(), "pinned");
  fireEvent.click(screen.getByText(other.title));
  expect(button("常驻").disabled).toBe(true);
  expect(button("自动").disabled).toBe(false);
  expect(screen.getByText(/解除限制后自动恢复/)).toBeTruthy();
  change(filter(), "search_only");
  expect(screen.getByText("没有匹配的记忆")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("locks old controls after a failed refresh and restores them only with a matching project", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(initial)
    .mockResolvedValueOnce({ ...pinned, workspace: "/wrong" }).mockResolvedValueOnce(pinned);
  render(panel);
  await open();
  click("刷新项目记忆");
  await screen.findByText(/项目目录已变化/);
  expect(screen.queryByLabelText("记忆使用方式")).toBeNull();
  expect(button("编辑").disabled).toBe(false);
  click("刷新列表");
  await screen.findByLabelText("记忆使用方式");
  expect(button("常驻").getAttribute("aria-pressed")).toBe("true");
  expect(vi.mocked(rpc).mock.calls.map(([, method]) => method)).toEqual(Array(3).fill("projectMemory/list"));
});

it("uses verified revisions for each update, prevents double submission and respects removal", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockReturnValueOnce(new Promise(done => { finish = done; }))
    .mockResolvedValueOnce({ ...initial, recall_policy: { ...policy, revision: "c", items: [{ ...rule, mode: "search_only" }] } });
  render(panel);
  await open();
  click("自动");
  expect(rpc).toHaveBeenCalledTimes(1);
  click("常驻");
  click("仅检索");
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(rpc).toHaveBeenLastCalledWith("test", "projectMemory/setRecallPolicy", {
    workspace, revision: "a", action: "mode", id: entry.id, updated_at: stamp, mode: "pinned",
  }, expect.any(AbortSignal));
  expect(button("编辑").disabled).toBe(true);
  await act(async () => finish(pinned));
  expect(screen.getByText("已设为常驻")).toBeTruthy();
  expect(screen.getByText(/修改后需重新设为常驻/)).toBeTruthy();
  click("仅检索");
  await screen.findByText("已设为仅检索");
  expect(rpc).toHaveBeenLastCalledWith("test", "projectMemory/setRecallPolicy", {
    workspace, revision: "b", action: "mode", id: entry.id, updated_at: stamp, mode: "search_only",
  }, expect.any(AbortSignal));
  expect(screen.getByText(/修改正文后保留此设置/)).toBeTruthy();
  click("删除");
  expect(button("自动").disabled).toBe(true);
  expect(button("90 天淡出").disabled).toBe(true);
});

it.each([
  { ...pinned, workspace: "/other" }, initial, { ...pinned, recall_policy: undefined },
  { ...initial, recall_policy: { ...policy, revision: "b" } },
  { ...pinned, entries: [{ ...entry, updated_at: nextStamp }], recall_policy: {
    ...pinned.recall_policy, items: [{ ...rule, mode: "pinned", updated_at: nextStamp }],
  } },
])("requires an exact project and version in the mode receipt, case %#", async receipt => {
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce(receipt);
  render(panel);
  await open();
  click("常驻");
  await screen.findByRole("alert");
  expect(screen.queryByText("已设为常驻")).toBeNull();
  expect(screen.queryByLabelText("记忆使用方式")).toBeNull();
  expect(screen.getByText(entry.content)).toBeTruthy();
});

it("keeps the unsaved day count through a conflict and requires explicit review before retrying", async () => {
  const changed = { ...initial, recall_policy: { ...policy, revision: "b", fade_days: 45 } };
  const editing = vi.fn();
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce(changed)
    .mockResolvedValueOnce(changed).mockResolvedValueOnce({ ...initial,
      recall_policy: { ...policy, revision: "c", fade_days: 0 } });
  render(<ProjectMemory token="test" workspace={workspace} onReviewEditing={editing} />);
  await screen.findByText(entry.title);
  click("90 天淡出");
  expect(editDays().value).toBe("90");
  expect(button("保存淡出设置").disabled).toBe(true);
  for (const invalid of ["", "-2", "2.5", "1e2"]) {
    change(editDays(), invalid);
    expect(button("保存淡出设置").disabled).toBe(true);
    expect(screen.getByText(/请输入非负整数/)).toBeTruthy();
  }
  change(editDays(), "4294967296");
  expect(button("保存淡出设置").disabled).toBe(true);
  expect(screen.getByText(/淡出天数过大/)).toBeTruthy();
  change(editDays(), "4294967295");
  expect(button("保存淡出设置").disabled).toBe(false);
  change(editDays(), "0");
  expect(editing).toHaveBeenLastCalledWith(true, "fade");
  click("保存淡出设置");
  await screen.findByText(/淡出天数与保存值不符/);
  expect(editDays().value).toBe("0");
  expect(button("保存淡出设置").disabled).toBe(true);
  click("刷新列表");
  await screen.findByText(/当前为 45 天淡出/);
  expect(button("保存淡出设置").disabled).toBe(true);
  click("已核对，保留草稿");
  expect(editDays().value).toBe("0");
  click("保存淡出设置");
  await screen.findByText("永不淡出");
  expect(rpc).toHaveBeenLastCalledWith("test", "projectMemory/setRecallPolicy", {
    workspace, revision: "b", action: "fade", fade_days: 0,
  }, expect.any(AbortSignal));
  expect(editing).toHaveBeenLastCalledWith(false);
});

it("retires in-flight settings and drafts on project change, even for identical note IDs", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockReturnValueOnce(new Promise(done => { finish = done; }))
    .mockResolvedValueOnce({ ...initial, workspace: "/other", entries: [{ ...entry, title: "新项目" }] });
  const view = render(panel);
  await screen.findByText(entry.title);
  click("90 天淡出");
  change(editDays(), "17");
  click("保存淡出设置");
  const signal = vi.mocked(rpc).mock.lastCall?.[3];
  view.rerender(<ProjectMemory token="other" workspace="/other" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish({ ...initial, recall_policy: { ...policy, revision: "b", fade_days: 17 } }));
  await screen.findByText("新项目");
  expect(screen.queryByText(entry.title)).toBeNull();
  click("90 天淡出");
  expect(editDays().value).toBe("90");
});

it("protects the fade draft when the user navigates out of settings", async () => {
  const harness = { data: {
    token: "test", workspace, profile: { username: "用户", badge_id: "test" },
    model: { backend: "local", name: "stub", ready: true, local: true },
  } } as unknown as ComponentProps<typeof SettingsCenter>["harness"];
  const onOpenChange = vi.fn();
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "projectMemory/list") return initial;
    if (method === "sessions/list") return { sessions: [] };
    if (method === "settings/get") return { settings: {}, effective: {} };
    if (method === "memory/list") return { memories: [], total: 0, feedback: [], feedback_total: 0 };
    throw new Error(method);
  });
  render(<SettingsCenter harness={harness} open onOpenChange={onOpenChange} />);
  click("项目记忆");
  fireEvent.click(await screen.findByText("90 天淡出"));
  change(editDays(), "31");
  click("关闭设置");
  await screen.findByText("放弃未保存的淡出设置？");
  expect(onOpenChange).not.toHaveBeenCalled();
  click("继续编辑");
  expect(editDays().value).toBe("31");
  click("关闭设置");
  click("放弃草稿");
  expect(onOpenChange).toHaveBeenCalledExactlyOnceWith(false);
});

it("reloads the policy after a partial edit receipt and uses the new version for the next pin", async () => {
  const updated = { ...entry, updated_at: nextStamp, content: "按周统计" };
  const refresh = { ...initial, entries: [updated], recall_policy: {
    ...policy, revision: "fresh", items: [{ ...rule, updated_at: nextStamp }],
  } };
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "projectMemory/list") return refresh;
    if (method === "projectMemory/save") return { entry: updated };
    if (method === "projectMemory/setRecallPolicy") return { ...refresh, recall_policy: {
      ...refresh.recall_policy, revision: "last", items: [{ ...rule, mode: "pinned", updated_at: nextStamp }],
    } };
    return {};
  }).mockResolvedValueOnce(pinned);
  render(panel);
  await open();
  click("编辑");
  expect(screen.getByText(/保存新版本后将恢复自动匹配/)).toBeTruthy();
  change(screen.getByLabelText("内容"), updated.content);
  click("保存记忆");
  await screen.findByText(updated.content);
  expect((await screen.findByRole("button", { name: "自动" })).getAttribute("aria-pressed")).toBe("true");
  click("常驻");
  await screen.findByText("已设为常驻");
  expect(rpc).toHaveBeenCalledWith("test", "projectMemory/setRecallPolicy", {
    workspace, revision: "fresh", id: entry.id, updated_at: nextStamp, action: "mode", mode: "pinned",
  }, expect.any(AbortSignal));
});
