import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TeamComposer } from "./TeamComposer";
import * as api from "./api";
import type { KeiConfig, TeamDraft, TeamTemplate } from "./teamTypes";
vi.mock("./api", async (original) => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });
const config: KeiConfig = { base_url: "https://gateway.example/v1", configured: true, profiles: [
  { id: "research", name: "真实模型一", family: "grok", model: "gateway-model-a", protocol: "chat_completions" },
  { id: "delivery", name: "真实模型二", family: "gpt", model: "gateway-model-b", protocol: "responses" },
] };
const example: TeamTemplate = { id: "sample", name: "示例模板", goal: "检查数据", builtin: true,
  category: "调研", description: "", files: ["data.csv"], agents: [
    { id: "writer", name: "撰稿", role: "writer", profile_id: "delivery", prompt: "起草", depends_on: [], files: ["draft.md"] },
    { id: "editor", name: "校对", role: "editor", profile_id: "missing", prompt: "校对", depends_on: ["writer"], files: ["final.md"], delivery: "final" },
  ] };
const assignments = () => screen.getAllByLabelText<HTMLSelectElement>("负责模型").map(select => select.value);
describe("Editable team templates", () => {
  it("shares the explicit model across built-in entry points, keeping custom templates and hand-edited drafts pinned", async () => {
    const custom = { ...example, id: "mine", name: "我的模板", builtin: false };
    vi.mocked(api.rpc).mockResolvedValue({ templates: [custom, example] });
    const props = { token: "test", initialTemplate: example, config, selectedProfile: "research",
      busy: false, onCreate: vi.fn(), onConfigure: vi.fn() };
    const view = render(<TeamComposer {...props} />);
    expect(assignments()).toEqual(["research", "research"]);
    await screen.findByRole("option", { name: /我的模板/ });
    const picker = screen.getByLabelText(/模板库/);
    fireEvent.change(picker, { target: { value: custom.id } });
    expect(assignments()).toEqual(["delivery", "missing"]);
    expect(screen.getByText(/自建模板沿用各角色/)).toBeTruthy();
    fireEvent.change(picker, { target: { value: example.id } });
    expect(assignments()).toEqual(["research", "research"]);
    fireEvent.click(screen.getByText("写作"));
    expect(assignments()).toEqual(["research", "research", "research"]);
    fireEvent.change(screen.getAllByLabelText("负责模型")[0], { target: { value: "delivery" } });
    view.rerender(<TeamComposer {...props} config={{ ...config, profiles: [config.profiles[0]] }} />);
    expect(assignments()).toEqual(["delivery", "research", "research"]);
    expect(screen.getByRole<HTMLButtonElement>("button", { name: /创建团队/ }).disabled).toBe(true);
  });

  it("previews only unavailable roles after import, and undo preserves later model and prompt edits", async () => {
    const create = vi.fn().mockResolvedValue({});
    const draft: TeamDraft = { ...example, agents: [...example.agents,
      { ...example.agents[0], id: "fact", name: "事实核查", profile_id: "needs-key" }] };
    const props = { initialTemplate: example, initialDraft: draft, selectedProfile: "research",
      busy: false, onCreate: create, onConfigure: vi.fn() };
    const view = render(<TeamComposer {...props} />);
    expect(assignments()).toEqual(["delivery", "missing", "needs-key"]);
    const keiconfig: KeiConfig = { ...config,
      profiles: [...config.profiles, { ...config.profiles[1], id: "needs-key", name: "旧档案" }],
      profile_status: { "needs-key": { state: "missing_key", key_source: "profile" } } };
    view.rerender(<TeamComposer {...props} config={keiconfig} />);
    expect(assignments()).toEqual(["delivery", "missing", "needs-key"]);
    const preview = screen.getByLabelText("模型修复预览");
    expect(preview.textContent).toContain("旧档案");
    expect(preview.textContent).toContain("缺少独立 Key");
    expect(preview.textContent).toContain("改用 真实模型一 · gateway-model-a");
    expect(preview.textContent).not.toContain("撰稿");
    fireEvent.click(screen.getByText("仅修复未就绪角色（2）"));
    expect(assignments()).toEqual(["delivery", "research", "research"]);
    const changes = screen.getByText("本次草稿已更换 2 位角色的模型");
    fireEvent.click(changes);
    expect(changes.closest("details")?.textContent).toContain("旧档案 · gateway-model-b已改用 真实模型一 · gateway-model-a");
    expect(create).not.toHaveBeenCalled();
    fireEvent.change(screen.getAllByLabelText("职责与交付要求")[1], { target: { value: "校对引用" } });
    fireEvent.change(screen.getAllByLabelText("负责模型")[2], { target: { value: "delivery" } });
    fireEvent.click(screen.getByText("撤销更换"));
    expect(assignments()).toEqual(["delivery", "missing", "delivery"]);
    fireEvent.click(screen.getByText("仅修复未就绪角色（1）"));
    fireEvent.click(screen.getByRole("button", { name: /创建团队/ }));
    await waitFor(() => expect(create).toHaveBeenCalledOnce());
    const saved: TeamDraft = create.mock.calls[0][0];
    expect(saved.agents[1]).toEqual({ ...example.agents[1], profile_id: "research", prompt: "校对引用" });
    expect(saved.agents[0]).toEqual(example.agents[0]);
    expect(example.agents[1].profile_id).toBe("missing");
  });

  it("leaves a vision assignment blocked until a compatible KEI profile is available", () => {
    const role = { ...example.agents[0], requires_vision: true };
    const props = { initialDraft: { ...example, agents: [role] }, busy: false, selectedProfile: "delivery",
      onCreate: vi.fn(), onConfigure: vi.fn() };
    const view = render(<TeamComposer {...props} config={config} />);
    expect(screen.getByText(/请先接入支持视觉输入/)).toBeTruthy();
    expect(screen.queryByText(/仅修复未就绪角色/)).toBeNull();
    view.rerender(<TeamComposer {...props} config={{ ...config, profiles: [
      ...config.profiles, { ...config.profiles[0], id: "vision", vision: true },
    ] }} />);
    fireEvent.click(screen.getByText("仅修复未就绪角色（1）"));
    expect(assignments()).toEqual(["vision"]);
  });

  it("retains an unavailable assignment until the user explicitly changes it or repairs its Key", async () => {
    const create = vi.fn().mockResolvedValue({});
    const configure = vi.fn();
    const draft: TeamDraft = { name: "编辑审查", goal: "检查引用", files: [], agents: [
      { id: "writer", name: "撰稿", profile_id: "delivery", role: "writer", prompt: "检查引用", depends_on: [], files: [] },
    ] };
    const props = { onCreate: create, initialDraft: draft, onConfigure: configure, busy: false };
    const local: KeiConfig = { ...config, configured: false, profile_status: {
      research: {state: "ready", key_source: "profile", model: "env-name" },
      delivery: {state: "missing_key", key_source: "profile" },
    } };
    const view = render(<TeamComposer {...props} config={local} />);
    const choice = screen.getByLabelText("负责模型") as HTMLSelectElement;
    expect(choice.value).toBe("delivery");
    expect(choice.selectedOptions[0].disabled).toBe(true);
    expect(choice.selectedOptions[0].textContent).toContain("缺少独立 Key");
    expect(screen.getByText("真实模型一 · env-name")).toBeTruthy();
    fireEvent.submit(view.container.querySelector("form")!);
    expect(create).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText("配置模型"));
    expect(configure).toHaveBeenCalledOnce();
    view.rerender(<TeamComposer {...props} config={{ ...local, profile_status: {
      ...local.profile_status, delivery: {state:"ready", key_source:"profile", model:"restored" },
    } }} />);
    expect(choice.value).toBe("delivery");
    fireEvent.click(screen.getByRole("button", { name: /创建团队/ }));
    await waitFor(() => expect(create).toHaveBeenCalledOnce());
    expect(create.mock.calls[0][0].agents[0].profile_id).toBe("delivery");
  });
  it("submits independent research agents and explicit fixed models with a dependent delivery agent", async () => {
    const create = vi.fn().mockResolvedValue({});
    render(<TeamComposer config={config} busy={false} onCreate={create} onConfigure={vi.fn()} />);
    fireEvent.change(screen.getByLabelText("团队目标"), { target: { value: "调查与核实行业趋势" } });
    fireEvent.change(screen.getAllByLabelText("负责模型")[0], { target: { value: "delivery" } });
    fireEvent.click(screen.getByRole("button", { name: /创建团队/ }));
    await waitFor(() => expect(create).toHaveBeenCalledOnce());
    const draft: TeamDraft = create.mock.calls[0][0];
    expect(draft.agents.map((a) => a.profile_id)).toEqual(["delivery", "delivery", "research"]);
    expect(draft.agents.map((a) => a.depends_on)).toEqual([[], [], ["agent-1", "agent-2"]]);
    expect(draft.agents.filter((a) => a.delivery === "final").map((a) => a.id)).toEqual(["agent-3"]);
    expect(draft.files).toContain("deliverables/report.md");
  });
  it("loads a saved template without replacing its fixed model assignments and saves edits", async () => {
    const template = { id: "custom-1", name: "运营模板", description: "运营复盘", category: "自定义", builtin: false, goal: "评估渠道", files: ["metrics.csv"], agents: [{ id: "analyst", name: "分析员", role: "analyst", profile_id: "delivery", prompt: "分析共享数据", depends_on: [], files: ["report.md"] }] };
    vi.mocked(api.rpc).mockImplementation(async (_token, method) => method === "templates/list" ? { templates: [template] } : { template: { ...template, id: "copy" } });
    render(<TeamComposer token="token" config={config} busy={false} onCreate={vi.fn()} onConfigure={vi.fn()} />);
    await screen.findByRole("option", { name: /运营模板/ });
    fireEvent.change(screen.getByLabelText(/模板库/), { target: { value: "custom-1" } });
    expect((screen.getByLabelText("负责模型") as HTMLSelectElement).value).toBe("delivery");
    expect((screen.getByLabelText("团队目标") as HTMLTextAreaElement).value).toBe("评估渠道");
    const goal = "保留原始实验说明和官方出处\n".repeat(3500) + "验收尾注";
    fireEvent.change(screen.getByLabelText("团队目标"), { target: { value: goal } });
    fireEvent.click(screen.getByText("保存为可重复使用的模板"));
    fireEvent.click(screen.getByRole("button", { name: "保存为新模板" }));
    await waitFor(() => expect(api.rpc).toHaveBeenCalledWith("token", "templates/save", expect.objectContaining({ template: expect.objectContaining({ goal, agents: expect.arrayContaining([expect.objectContaining({ profile_id: "delivery" })]) }) })));
  });
  it("does not pretend models are available before gateway configuration", () => {
    render(<TeamComposer busy={false} onCreate={vi.fn()} onConfigure={vi.fn()} />);
    expect((screen.getByRole("button", { name: /创建团队/ }) as HTMLButtonElement).disabled).toBe(true);
    expect(screen.queryByRole("option", { name: /deepseek|grok|gemini/i })).toBeNull();
  });
});
