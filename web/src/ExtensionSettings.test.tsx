import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ExtensionSettings } from "./ExtensionSettings";
import * as api from "./api";

vi.mock("./api", async (original) => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const plugin = { id: "echo", name: "Echo", version: "1.0", description: "Local echo plugin", root: "C:/ARIS/plugins/echo", enabled: true, mounted: true, managed: true, tools: ["echo"], skills: ["skills/helper/SKILL.md"] };
const skill = { name: "helper", description: "Read actual instructions", path: "C:/ARIS/plugins/echo/skills/helper/SKILL.md", source: "plugin", enabled: true };
const snapshot = { plugins: [plugin], skills: [skill], install_root: "C:/ARIS/plugins" };

beforeEach(() => vi.mocked(api.rpc).mockReset());
afterEach(cleanup);

describe("ARIS extension management", () => {
  it("waits for persisted server state before displaying a disabled plugin", async () => {
    let commit!: (value: typeof snapshot) => void;
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "plugins/disable") return new Promise((resolve) => { commit = resolve as typeof commit; });
      return snapshot;
    });
    const changed = vi.fn();
    render(<ExtensionSettings token="token" onChanged={changed} />);
    fireEvent.click(await screen.findByRole("button", { name: "停用" }));
    expect(screen.getByText("已加载")).toBeTruthy();
    expect(changed).not.toHaveBeenCalled();
    commit({ ...snapshot, plugins: [{ ...plugin, enabled: false, mounted: false }], skills: [] });
    await screen.findByText("已停用");
    expect(api.rpc).toHaveBeenCalledWith("token", "plugins/disable", { id: "echo" });
    expect(changed).toHaveBeenCalledOnce();
    expect(screen.getByRole("button", { name: "Skills (0)" })).toBeTruthy();
  });

  it("surfaces failed persistence and keeps actual activation state", async () => {
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "plugins/disable") throw new Error("activation file cannot be written");
      return snapshot;
    });
    const changed = vi.fn();
    render(<ExtensionSettings token="token" onChanged={changed} />);
    fireEvent.click(await screen.findByRole("button", { name: "停用" }));
    expect(await screen.findByRole("alert")).toHaveProperty("textContent", "activation file cannot be written");
    await waitFor(() => expect((screen.getByRole("button", { name: "停用" }) as HTMLButtonElement).disabled).toBe(false));
    expect(screen.getByText("已加载")).toBeTruthy();
    expect(changed).not.toHaveBeenCalled();
  });

  it("uninstalls only after confirmation and refreshes from the returned registry", async () => {
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => method === "plugins/uninstall" ? { ...snapshot, plugins: [], skills: [] } : snapshot);
    render(<ExtensionSettings token="token" />);
    fireEvent.click(await screen.findByRole("button", { name: "卸载" }));
    const confirmation = screen.getByRole("group", { name: "确认卸载 Echo" });
    expect(vi.mocked(api.rpc).mock.calls.some(([, method]) => method === "plugins/uninstall")).toBe(false);
    fireEvent.click(within(confirmation).getByRole("button", { name: "取消" }));
    expect(screen.queryByRole("group", { name: "确认卸载 Echo" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "卸载" }));
    fireEvent.click(screen.getByRole("button", { name: "确认卸载" }));
    await screen.findByText("没有匹配的本机插件。");
    expect(api.rpc).toHaveBeenCalledWith("token", "plugins/uninstall", { id: "echo" });
  });

  it("sends the selected local install path and reads actual skill instructions", async () => {
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "skills/read") return { name: "helper", content: "Actual ARIS instructions from disk." };
      if (method === "extensions/install") return { ...snapshot, installed: { kind: "plugin", names: ["echo"] } };
      return snapshot;
    });
    render(<ExtensionSettings token="token" />);
    const input = await screen.findByRole("textbox", { name: "GitHub 链接或本机路径" });
    fireEvent.change(input, { target: { value: "C:/Packages/echo" } });
    fireEvent.click(screen.getByRole("button", { name: "安装插件" }));
    await screen.findByText("已安装 · Echo（已加载）");
    expect(api.rpc).toHaveBeenCalledWith("token", "extensions/install", { source: "C:/Packages/echo", kind: "plugin" });
    fireEvent.click(screen.getByRole("button", { name: "Skills (1)" }));
    fireEvent.click(screen.getByRole("button", { name: "查看指令" }));
    expect(await screen.findByText("Actual ARIS instructions from disk.")).toBeTruthy();
    expect(api.rpc).toHaveBeenCalledWith("token", "skills/read", { name: "helper" });
  });

  it("does not offer deletion for external plugin sources", async () => {
    vi.mocked(api.rpc).mockResolvedValue({ ...snapshot, plugins: [{ ...plugin, managed: false }] });
    render(<ExtensionSettings token="token" />);
    await screen.findByText("Echo");
    expect(screen.queryByRole("button", { name: "卸载" })).toBeNull();
    expect(screen.getByRole("button", { name: "停用" })).toBeTruthy();
  });

  it("installs the featured skill in one click and reports the returned registry status", async () => {
    const brand = { ...skill, name: "brand-guidelines", enabled: false, when_to_use: "Prepare a brand presentation" };
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => method === "extensions/install"
      ? { ...snapshot, skills: [skill, brand], installed: { kind: "skill", names: [brand.name] } } : snapshot);
    render(<ExtensionSettings token="token" initialTab="skills" />);
    fireEvent.click(await screen.findByRole("button", { name: "一键安装Anthropic 品牌规范" }));
    expect(api.rpc).toHaveBeenCalledWith("token", "extensions/install", { kind: "skill", source: "https://github.com/anthropics/skills/tree/main/skills/brand-guidelines" });
    await screen.findByText("已安装 · brand-guidelines（已停用）");
    expect(screen.queryByRole("button", { name: "一键安装Anthropic 品牌规范" })).toBeNull();
    expect(screen.getByText("Prepare a brand presentation", { exact: false })).toBeTruthy();
  });

  it("sends the optional Git ref and surfaces a package missing from the runtime snapshot", async () => {
    const url = "https://github.com/example/skills/tree/main/copy";
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => method === "extensions/install"
      ? { ...snapshot, installed: { kind: "skill", names: ["copy"] } } : snapshot);
    render(<ExtensionSettings token="token" initialTab="skills" />);
    const source = await screen.findByRole("textbox", { name: "GitHub 链接或本机路径" });
    fireEvent.change(source, { target: { value: url } });
    fireEvent.click(screen.getByText("指定 Git 版本"));
    fireEvent.change(screen.getByRole("textbox", { name: "分支、标签或提交" }), { target: { value: "v2.0" } });
    fireEvent.click(screen.getByRole("button", { name: "安装技能" }));
    await screen.findByRole("alert");
    expect(screen.getByRole("alert").textContent).toContain("运行时尚未登记技能 copy");
    expect(api.rpc).toHaveBeenCalledWith("token", "extensions/install", { kind: "skill", source: url, ref: "v2.0" });
    expect((source as HTMLInputElement).value).toBe(url);
  });

  it("uses the old local plugin method only if the service does not implement unified installation", async () => {
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => {
      if (method === "extensions/install") throw new api.ApiError("method not found: extensions/install", -32601);
      return snapshot;
    });
    render(<ExtensionSettings token="token" />);
    fireEvent.change(await screen.findByRole("textbox", { name: "GitHub 链接或本机路径" }), { target: { value: "C:/Packages/echo" } });
    fireEvent.click(screen.getByRole("button", { name: "安装插件" }));
    await screen.findByText("扩展清单已刷新，请在下方核对已安装条目。");
    expect(api.rpc).toHaveBeenCalledWith("token", "plugins/install", { path: "C:/Packages/echo" });
  });
});
