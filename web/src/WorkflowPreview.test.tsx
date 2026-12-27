import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { MessageComposer } from "./TeamConversation";
import { WorkflowPreview } from "./WorkflowPreview";
import type { WorkflowGroup } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const context = { token: "local", workspace: "/reports" };
const goal = "  调研多家竞品，撰写长篇报告  ";
const current = { ...context, teamId: "editorial", goal, disabled: false };
const flow: WorkflowGroup = {
  intents: ["research", "writing"], scope: "extended", adopted: 3, revise: 1,
  nodes: [{ category: "research", depends_on: [] }, { category: "writing", depends_on: [0] }],
  modes: [{ mode: "serial", adopted: 3, revise: 0, median_ms: 1300, median_requests: 5 }],
};
const example = {
  workspace: context.workspace, id: current.teamId, enabled: true,
  task: { intents: flow.intents, scope: flow.scope }, workflows: [flow],
};
const trigger = () => screen.getByRole<HTMLButtonElement>("button", { name: "派工预览" });
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const open = () => fireEvent.click(trigger());
const close = () => click("关闭派工预览");
const caption = "调研 + 写作 · 多项、深度或长篇";

it("reads the trimmed new draft only on demand and leaves both the draft and submit action intact", async () => {
  const send = vi.fn().mockResolvedValue({ id: "started" });
  vi.mocked(rpc).mockResolvedValueOnce({ ...example, id: null });
  render(<MessageComposer preview={context} running={false} busy={false} newChat onSend={send} />);
  expect(trigger().disabled).toBe(true);
  const draft = screen.getByLabelText<HTMLTextAreaElement>("新消息");
  fireEvent.change(draft, { target: { value: goal } });
  expect(rpc).not.toHaveBeenCalled();
  open();
  expect(await screen.findByText(caption, {}, { timeout: 4000 })).toBeTruthy();
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "teams/workflowPreview",
    { workspace: context.workspace, goal: goal.trim() }, expect.any(AbortSignal));
  expect(screen.getByText("75%")).toBeTruthy();
  expect(screen.getByText("接收 1")).toBeTruthy();
  click("查看串行执行的第 1 种分工图");
  close();
  expect(send).not.toHaveBeenCalled();
  expect(draft.value).toBe(goal);
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.keyDown(draft, { key: "Enter" });
  await waitFor(() => expect(draft.value).toBe(""));
  expect(send).toHaveBeenCalledExactlyOnceWith(goal.trim());
});

it("retires pending previews without another lookup when the session, project, draft or availability changes", async () => {
  const page = render(<WorkflowPreview {...current} />);
  for (const change of [{ teamId: "other" }, { workspace: "/new" }, { token: "other" }, { goal: "补充材料" }, { disabled: true }]) {
    let resolve!: (value: unknown) => void;
    vi.mocked(rpc).mockReturnValueOnce(new Promise(done => { resolve = done; }));
    open();
    const signal = vi.mocked(rpc).mock.lastCall?.[3];
    expect(signal?.aborted).toBe(false);
    page.rerender(<WorkflowPreview {...current} {...change} />);
    expect(signal?.aborted).toBe(true);
    await act(async () => resolve(example));
    expect(screen.queryByRole("dialog")).toBeNull();
    page.rerender(<WorkflowPreview {...current} />);
  }
  expect(rpc).toHaveBeenCalledTimes(5);
});

it("discards a closed request even when it resolves over a newer preview, then clears visible data on edit", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise(done => { finish = done; }))
    .mockResolvedValueOnce({ ...example, workflows: [] });
  const page = render(<WorkflowPreview {...current} />);
  open();
  expect(rpc).toHaveBeenCalledExactlyOnceWith("local", "teams/workflowPreview",
    { workspace: context.workspace, goal: goal.trim(), id: current.teamId }, expect.any(AbortSignal));
  close();
  expect(vi.mocked(rpc).mock.calls[0][3]?.aborted).toBe(true);
  open();
  await screen.findByText(/暂无匹配的分工经验/);
  await act(async () => finish(example));
  expect(screen.queryByRole("table")).toBeNull();
  page.rerender(<WorkflowPreview {...current} goal="改成短文" />);
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("rejects mismatched replies and retries locally without showing another scope or project", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...example, workspace: "/other" })
    .mockResolvedValueOnce({ ...example, id: null })
    .mockResolvedValueOnce({ ...example, workflows: [{ ...flow, scope: "focused" }] })
    .mockResolvedValueOnce({ ...example, workflows: [{ ...flow, scope: undefined }] })
    .mockResolvedValueOnce({ ...example, task: { intents: ["constructor"] } })
    .mockRejectedValueOnce(new Error("暂时离线"))
    .mockResolvedValueOnce(example);
  render(<WorkflowPreview {...current} />);
  open();
  for (const message of ["项目或会话", "项目或会话", "核对", "核对", "核对", "暂时离线"]) {
    expect((await screen.findByRole("alert")).textContent).toContain(message);
    expect(screen.queryByRole("table")).toBeNull();
    click("重新预览");
  }
  expect(await screen.findByText(caption)).toBeTruthy();
  expect(screen.getByText("串行执行")).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(7);
});

it("explains disabled learning and general requests without rendering past roles", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...example, enabled: false })
    .mockResolvedValueOnce({ ...example, task: { intents: ["general"] }, workflows: [] });
  render(<WorkflowPreview {...current} />);
  open();
  expect(await screen.findByText(/项目学习已关闭/)).toBeTruthy();
  expect(screen.queryByRole("table")).toBeNull();
  close();
  open();
  expect(await screen.findByText("通用 · 规模未标明")).toBeTruthy();
  expect(screen.getByText(/通用请求/)).toBeTruthy();
  expect(screen.queryByRole("table")).toBeNull();
});
