import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { fallbackOptions } from "./KeiFallbacks";
import { KeiSettings } from "./KeiSettings";
import { keiChanged } from "./keiSync";
import type { KeiConfig, ModelProfile } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const profile = (id: string, name: string, patch: Partial<ModelProfile> = {}): ModelProfile => ({
  id, name, model: id, family: "gpt", vision: true, ...patch,
});
const editor = profile("main", "编辑");
const review = profile("review", "审阅", { base_url: "https://KEI-code.com:443/v1/chat/completions/" });
const copy = profile("copy", "校对", { base_url: "https://kei-code.com/responses" });
function snapshot(profiles = [editor, review, copy]): KeiConfig {
  return {
    base_url: "https://kei-code.com", profiles, configured: true, revision: "one",
    profile_status: Object.fromEntries(profiles.map(p => [p.id, {
      state: "ready", model: p.model || "resolved", key_source: "gateway",
    }])),
  };
}

it("only offers distinct ready models on the same normalized endpoint with matching vision support", () => {
  const stable = "kei-gpt-0123456789abcdef";
  const saved = snapshot([editor, review, copy,
    profile("gpt", "默认", { model: "other" }), profile(stable, "稳定", { model: "other" }),
    profile("same", "重复", { model: "main" }), profile("env", "环境", { model: "" }),
    profile("text", "文本", { vision: false }), profile("key", "缺失"), profile("unchecked", "旧档案"),
    ...["https://kei-code.com:444/v1", "https://kei-code.com/fork/v1", "https://other.example/v1",
      "http://kei-code.com/v1", "https://kei-code.com/v1?q=x", "invalid"].map((url, i) =>
      profile("other-" + i, "其他", { base_url: url })),
  ]);
  saved.profile_status!.key.state = "missing_key";
  delete saved.profile_status!.unchecked;
  const choices = (draft: KeiConfig) => fallbackOptions(draft, saved)[0].choices().map(item => item.profile.id);
  expect(choices(saved)).toEqual(["review", "copy", stable, "env"]);
  expect(choices({ ...saved, profiles: saved.profiles.map(p =>
    p.id === "review" ? { ...p, api_key_env: "UNSAVED" } :
    p.id === "main" ? { ...p, fallback_profile_ids: [stable] } : p) })).toEqual(["copy", "env"]);
  expect(choices({ ...saved, profiles: [{ ...editor, model: "changed" }, review] })).toEqual([]);
  const invalid = { ...saved, profiles: [{ ...editor, fallback_profile_ids: [
    "main", "same", "review", "review", "text", "other-2", "removed",
  ] }, ...saved.profiles.slice(1)] };
  expect(fallbackOptions(invalid, saved)[0].rows.map(row => !!row.problem)).toEqual([true, true, false, true, true, true, true]);
});

const group = () => within(screen.getByRole("group", { name: "编辑" }));
const save = () => screen.getByRole<HTMLButtonElement>("button", { name: "保存配置" });
function sent() {
  return vi.mocked(rpc).mock.calls.filter(call => call[1] === "kei/update")
    .map(call => call[2] as { profiles: ModelProfile[]; revision: string });
}
async function mount(initial: KeiConfig, onSave?: () => Promise<KeiConfig>) {
  vi.mocked(rpc).mockImplementation(async (_, method, params) => {
    if (method === "kei/config") return initial;
    if (method === "kei/import/status") return { status: "idle" };
    if (method === "kei/update") return onSave ? onSave() : { ...initial, ...params, revision: "new" };
    throw Error(method);
  });
  render(<KeiSettings token="local" />);
  await screen.findByLabelText("API Base URL");
  fireEvent.click(group().getByText(/^备用模型 ·/));
  return group().findByLabelText<HTMLSelectElement>("添加备用模型");
}

it("starts off, adds in order, moves either direction, and sends an explicit empty list after clearing", async () => {
  const saved = snapshot([editor, { ...review, fallback_profile_ids: ["copy"] }, copy]);
  const menu = await mount(saved);
  expect(group().getByText("备用模型 · 未启用")).toBeTruthy();
  expect(group().getByText(/首包前.*部分 5xx.*鉴权失败、余额不足.*不切换.*只用这一层备用.*额外计费/)).toBeTruthy();
  fireEvent.change(menu, { target: { value: "review" } });
  expect(Array.from(menu.options).map(option => option.value)).toEqual(["", "copy"]);
  fireEvent.change(menu, { target: { value: "copy" } });
  expect(menu.disabled).toBe(true);
  fireEvent.click(group().getByRole("button", { name: "下移备用模型 审阅 · review" }));
  expect(group().getByText("1. 校对 · copy")).toBeTruthy();
  fireEvent.click(group().getByRole("button", { name: "上移备用模型 审阅 · review" }));
  expect(group().getByText("1. 审阅 · review")).toBeTruthy();
  expect(sent()).toHaveLength(0);
  fireEvent.click(save());
  await screen.findByText("网关与模型档案已保存。");
  expect(sent()[0].profiles[0]).toEqual({ ...editor, fallback_profile_ids: ["review", "copy"] });
  expect(sent()[0].profiles[1].fallback_profile_ids).toEqual(["copy"]);
  fireEvent.click(group().getByText("清空备用"));
  fireEvent.click(save());
  await screen.findByText("网关与模型档案已保存。");
  expect(sent()[1].profiles[0].fallback_profile_ids).toEqual([]);
});

it("uses the ID for unnamed profiles and lets the user remove a backup that later loses its key", async () => {
  const saved = snapshot([editor, profile("backup-id", "", { model: "backup-model" })]);
  const menu = await mount(saved);
  expect(group().getByRole("option", { name: "backup-id · backup-model" })).toBeTruthy();
  fireEvent.change(menu, { target: { value: "backup-id" } });
  fireEvent.click(save());
  await screen.findByText("网关与模型档案已保存。");
  expect(sent()[0].profiles[0].fallback_profile_ids).toEqual(["backup-id"]);
  expect(sent()[0].profiles[1].name).toBe("");
  act(() => keiChanged("local", { ...saved, profiles: sent()[0].profiles, revision: "imported",
    profile_status: { ...saved.profile_status, "backup-id": { state: "missing_key", key_source: "gateway" } } }));
  expect(group().getByText("未就绪，运行时会跳过")).toBeTruthy();
  expect(save().disabled).toBe(false);
  expect(group().getByRole("button", { name: /移除备用模型 backup-id/ })).toBeTruthy();
});

it("rebases explicit edits over imported credentials and adopts remote order after local edits are undone", async () => {
  const saved = snapshot([{ ...editor, fallback_profile_ids: ["review"] }, review, copy]);
  const menu = await mount(saved);
  fireEvent.change(menu, { target: { value: "copy" } });
  fireEvent.click(group().getByRole("button", { name: "移除备用模型 校对 · copy" }));
  expect(group().getByText("本地就绪")).toBeTruthy();
  const imported = { ...saved, revision: "two", profiles: [
    { ...editor, fallback_profile_ids: ["copy"], api_key_env: "IMPORTED_REF" }, review, copy,
  ] };
  act(() => keiChanged("local", imported));
  expect(group().getByText("1. 校对 · copy")).toBeTruthy();
  fireEvent.change(menu, { target: { value: "review" } });
  act(() => keiChanged("local", { ...imported, revision: "three",
    profiles: [{ ...editor, api_key_env: "NEW_REF" }, review, copy] }));
  fireEvent.click(save());
  await screen.findByText("网关与模型档案已保存。");
  expect(sent()[0].revision).toBe("three");
  expect(sent()[0].profiles[0]).toEqual({ ...editor, fallback_profile_ids: ["copy", "review"], api_key_env: "NEW_REF" });
});

it("keeps a newer order edited while saving and drops all references to a deleted profile", async () => {
  let finish!: (value: KeiConfig) => void;
  const saved = snapshot([{ ...editor, fallback_profile_ids: ["review"] }, review, { ...copy, fallback_profile_ids: ["review"] }]);
  const menu = await mount(saved, () => new Promise(resolve => { finish = resolve; }));
  fireEvent.change(menu, { target: { value: "copy" } });
  fireEvent.click(save());
  fireEvent.click(group().getByRole("button", { name: "上移备用模型 校对 · copy" }));
  await act(async () => finish({ ...saved, revision: "two", profiles: sent()[0].profiles }));
  expect(group().getByText("1. 校对 · copy")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "删除模型 审阅" }));
  fireEvent.click(save());
  expect(sent()[1].profiles.map(p => p.fallback_profile_ids)).toEqual([["copy"], []]);
  await act(async () => finish({ ...saved, revision: "three", profiles: sent()[1].profiles }));
});

it("blocks both save paths for a mismatched gateway and lets the user remove stale entries", async () => {
  const saved = snapshot([{ ...editor, fallback_profile_ids: ["review"] }, review, copy]);
  await mount(saved);
  fireEvent.change(screen.getByLabelText("API Base URL"), { target: { value: "https://other.example/v1" } });
  expect(group().getByText("需使用同一网关")).toBeTruthy();
  expect(save().disabled).toBe(true);
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "从网关获取模型" }).disabled).toBe(true);
  fireEvent.click(group().getByRole("button", { name: "移除备用模型 审阅 · review" }));
  expect(save().disabled).toBe(false);
  fireEvent.click(save());
  await screen.findByText("网关与模型档案已保存。");
  expect(sent()[0].profiles[0].fallback_profile_ids).toEqual([]);
});
