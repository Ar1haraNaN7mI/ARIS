import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { keiChanged, watchKei } from "../keiSync";
import type { KeiConfig, ModelProfile } from "../teamTypes";
import { AuthorModelPicker } from "./AuthorModelPicker";

vi.mock("../api", () => ({ rpc: vi.fn() }));

const profile = (id: string, vision = true): ModelProfile => ({
  id, vision, family: "gpt", name: "写作", model: "gpt-test",
});
const initial: KeiConfig = {
  revision: "r1", configured: true, base_url: "https://kei-code.com/v1",
  profiles: [profile("gpt"), { ...profile("alt"), model: "", fallback_profile_ids: ["gpt"] },
    profile("text", false), profile("missing"), profile("unknown")],
  profile_status: {
    gpt: { state: "ready", key_source: "gateway" },
    alt: { state: "ready", key_source: "profile", model: "from-env" },
    text: { state: "ready", key_source: "gateway" },
    missing: { state: "missing_key", key_source: "profile" },
  },
};
const saved: KeiConfig = {
  ...initial, revision: "r2", profiles: [...initial.profiles, profile("copy")],
  profile_status: { ...initial.profile_status, copy: { state: "ready", key_source: "profile" } },
};
const props = {
  token: "project-token", workspace: "/work", original: "codex", vision: true, disabled: false,
  onSelect: vi.fn(), onCancel: vi.fn(),
};
const preview = "使用此档案预览";
const picker = () => screen.getByLabelText<HTMLSelectElement>("本次使用的模型档案");
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const choose = (value: string) => fireEvent.change(picker(), { target: { value } });
const ready = () => waitFor(() => expect(picker().disabled).toBe(false));
function enterKey() {
  click("使用新 Key");
  const field = screen.getByLabelText<HTMLInputElement>("KEI API Key");
  expect(field.type).toBe("password");
  fireEvent.change(field, { target: { value: "  secret-value  " } });
  return field;
}
let config: KeiConfig;
let imported: boolean;
beforeEach(() => {
  config = initial;
  imported = false;
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    switch (method) {
      case "kei/config": return config;
      case "kei/import/status": return { status: imported ? "completed" : "idle" };
      case "kei/import/start":
        imported = true;
        config = saved;
        return { status: "pending", url: "https://kei-code.com/authorize", import_id: "pending" };
      case "kei/recoveryKey": return { workspace: "/work", profile_id: "copy", config: saved };
      default: throw new Error("unexpected service " + method);
    }
  });
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.clearAllMocks(); });

it("reads a fresh snapshot, shows ready vision routes and hands back only an explicit preview", async () => {
  const stop = watchKei(props.token, () => {});
  try {
    keiChanged(props.token, saved);
    const view = render(<AuthorModelPicker {...props} />);
    await ready();
    expect(Array.from(picker().options, o => o.value)).toEqual(["gpt", "alt"]);
    expect(picker().value).toBe("gpt");
    expect(screen.getByText(/原档案 \[gpt\].*就绪/)).toBeTruthy();
    expect(screen.getByText(/网关 Key · 无备用/)).toBeTruthy();
    choose("alt");
    expect(screen.getByText(/from-env.*独立 Key.*备用 gpt-test/, { selector: "span" })).toBeTruthy();
    expect(props.onSelect).not.toHaveBeenCalled();
    view.rerender(<AuthorModelPicker {...props} disabled />);
    expect(button(preview).disabled).toBe(true);
    view.rerender(<AuthorModelPicker {...props} />);
    click(preview);
    expect(props.onSelect).toHaveBeenCalledExactlyOnceWith({ profileId: "alt", model: "from-env", revision: "r1" });
    expect(vi.mocked(rpc).mock.calls.map(call => call[1]).sort()).toEqual(["kei/config", "kei/import/status"]);
  } finally { stop(); }
});

it("resolves a legacy writer to gpt and never offers a conflicting codex row with its own Key", async () => {
  config = { ...config, profiles: [...config.profiles, profile("codex")],
    profile_status: { ...config.profile_status, codex: { state: "ready", key_source: "profile" } } };
  render(<AuthorModelPicker {...props} />);
  await ready();
  expect(Array.from(picker().options, row => row.value)).toEqual(["gpt", "alt"]);
  click(preview);
  expect(props.onSelect).toHaveBeenCalledExactlyOnceWith({ profileId: "gpt", model: "gpt-test", revision: "r1" });
});

it("keeps the chosen route through login and requires a fresh choice if the same ID changes model", async () => {
  const popup = vi.spyOn(window, "open").mockReturnValue(null);
  render(<AuthorModelPicker {...props} />);
  await ready();
  choose("alt");
  click("从 KEIAPI 一键导入");
  await screen.findByText(/已导入，请核对/);
  expect(popup).toHaveBeenCalledTimes(1);
  expect(picker().value).toBe("alt");
  expect(picker().querySelector('option[value="copy"]')).toBeTruthy();
  expect(props.onSelect).not.toHaveBeenCalled();
  const changed: KeiConfig = { ...saved, revision: "r3", profile_status: {
    ...saved.profile_status, alt: { state: "ready", key_source: "profile", model: "updated" },
  } };
  act(() => keiChanged(props.token, changed));
  expect(picker().value).toBe("");
  expect(button(preview).disabled).toBe(true);
  choose("alt");
  click(preview);
  expect(props.onSelect).toHaveBeenCalledExactlyOnceWith({ profileId: "alt", model: "updated", revision: "r3" });
});

it("copies a missing-key original only on request, clears the field and never submits the surrounding editor", async () => {
  const submit = vi.fn();
  render(<form onSubmit={e => { e.preventDefault(); submit(); }}>
    <AuthorModelPicker {...props} original="missing" />
  </form>);
  await ready();
  expect(screen.getByText(/原档案.*缺少独立 Key/)).toBeTruthy();
  expect(button(preview).disabled).toBe(true);
  const field = enterKey();
  expect(button("从 KEIAPI 一键导入").disabled).toBe(true);
  fireEvent.keyDown(field, { key: "Enter" });
  expect(field.value).toBe("");
  await screen.findByText(/已选中保存的独立档案/);
  expect(rpc).toHaveBeenCalledWith(props.token, "kei/recoveryKey", {
    workspace: "/work", profile_id: "missing", api_key: "secret-value", revision: "r1",
  }, expect.any(AbortSignal));
  expect(picker().value).toBe("copy");
  expect(props.onSelect).not.toHaveBeenCalled();
  click(preview);
  expect(props.onSelect).toHaveBeenCalledExactlyOnceWith({ profileId: "copy", model: "gpt-test", revision: "r2" });
  expect(submit).not.toHaveBeenCalled();
});

it("discards unsaved keys on rotation or close while retaining a still-identical route", async () => {
  const view = render(<AuthorModelPicker {...props} />);
  await ready();
  choose("alt");
  const field = enterKey();
  const rotated = { ...initial, revision: "rotated", profiles: initial.profiles.map(p =>
    p.id === "alt" ? { ...p, api_key_env: "NEW_LOCAL_KEY" } : p) };
  act(() => keiChanged(props.token, rotated));
  expect(field.value).toBe("");
  expect(screen.queryByLabelText("KEI API Key")).toBeNull();
  expect(picker().value).toBe("alt");
  expect(document.body.textContent).not.toContain("NEW_LOCAL_KEY");
  const draft = enterKey();
  view.unmount();
  expect(draft.value).toBe("");
  expect(props.onSelect).not.toHaveBeenCalled();
  expect(vi.mocked(rpc).mock.calls.some(call => call[1] === "kei/recoveryKey")).toBe(false);
});

it("hides copy for non-KEI origins and does not echo sensitive save failures", async () => {
  render(<AuthorModelPicker {...props} />);
  await ready();
  const field = enterKey();
  vi.mocked(rpc).mockRejectedValueOnce(new Error("invalid key secret-value"));
  click("保存独立档案");
  expect(field.value).toBe("");
  await screen.findByText(/未能确认独立档案/);
  expect(document.body.textContent).not.toContain("secret-value");
  act(() => keiChanged(props.token, { ...initial, base_url: "https://example.org/v1", revision: "other" }));
  choose("gpt");
  expect(screen.queryByRole("button", { name: "使用新 Key" })).toBeNull();
  click("取消选择");
  expect(props.onCancel).toHaveBeenCalledTimes(1);
  expect(props.onSelect).not.toHaveBeenCalled();
});

it("aborts an in-flight copy and discards stale results when the project switches", async () => {
  const view = render(<AuthorModelPicker {...props} />);
  await ready();
  enterKey();
  let finish!: () => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve({ workspace: "/work", profile_id: "copy", config: saved });
  }));
  click("保存独立档案");
  const signal = vi.mocked(rpc).mock.calls.at(-1)?.[3];
  view.rerender(<AuthorModelPicker {...props} workspace="/other" token="other" original="alt" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish());
  await ready();
  expect(picker().value).toBe("alt");
  expect(screen.queryByLabelText("KEI API Key")).toBeNull();
  expect(props.onSelect).not.toHaveBeenCalled();
});

it("recovers from a read failure but never chooses a replacement for a missing original", async () => {
  vi.mocked(rpc).mockRejectedValueOnce(new Error("server details"));
  render(<AuthorModelPicker {...props} original="removed" vision={false} />);
  await screen.findByText(/暂时无法读取 KEI 档案/);
  expect(button(preview).disabled).toBe(true);
  click("刷新档案");
  await ready();
  expect(Array.from(picker().options, o => o.value)).toEqual(["", "gpt", "alt", "text"]);
  expect(button(preview).disabled).toBe(true);
  expect(screen.getByText(/档案已移除/)).toBeTruthy();
});
