import type { ComponentProps } from "react";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { SettingsCenter } from "./SettingsCenter";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const comment = () => screen.getByLabelText<HTMLTextAreaElement>("处理备注 · A1");

async function openDecision() {
  const workspace = "/accounts";
  const harness = { data: {
    token: "local", workspace, profile: { username: "用户", badge_id: "test" },
    model: { backend: "local", name: "stub", ready: true, local: true },
  } } as unknown as ComponentProps<typeof SettingsCenter>["harness"];
  const onOpenChange = vi.fn();
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "sessions/list") return { sessions: [] };
    if (method === "settings/get") return { settings: {}, effective: {} };
    if (method === "memory/list") return { memories: [], total: 0, feedback: [], feedback_total: 0 };
    if (method === "projectMemory/list") return { workspace, entries: [] };
    if (method === "projectMemory/updates") return { workspace, notes: [], readers: [], teams: [], warnings: [] };
    if (method === "projectMemory/sync") return {
      workspace, revision: "1", can_review: true, scheduler_enabled: true, paused: false,
      profiles: [], budget_usd: 1, spent_usd: 0, day: "2026-12-02",
      notes: [{ id: "month", title: "结算日", version: 2, updated_at: "2026-12-02T10:00:00Z", enabled: true,
        after_version: 1, status: "complete", result: { model: "review", at: "2026-12-02T10:01:00Z",
          version: 2, estimated_usd: 0, reserved: false, checks: [{ id: "A1", kind: "answer", conversation: "财务",
            role: "主笔", relation: "cited", versions: [1], files: [], reason: "日期已更新", action: "核对月报" }] } }],
    };
    throw new Error(method);
  });
  render(<SettingsCenter harness={harness} open onOpenChange={onOpenChange} />);
  click("项目记忆");
  // The first navigation loads the project memory module on demand.
  for (const name of ["更新中心", "自动复核项目记忆"]) {
    // A missing button is normal while the chunk loads. Avoid constructing
    // an accessibility dump of the entire settings panel on every poll.
    const ready = await waitFor(() => {
      const target = screen.queryByRole<HTMLButtonElement>("button", { name });
      expect(target?.disabled).toBe(false);
      return target!;
    }, { timeout: 5000 });
    fireEvent.click(ready);
  }
  fireEvent.click(await screen.findByText(/最近复核 · v2/));
  click("处理建议 · A1 · 待处理");
  return onOpenChange;
}

it("keeps the review mounted during search and confirms desktop and mobile category changes", async () => {
  await openDecision();
  fireEvent.change(comment(), { target: { value: "正在核对月报" } });
  fireEvent.change(screen.getByLabelText("搜索设置"), { target: { value: "通用" } });
  click("项目记忆");
  expect(comment().value).toBe("正在核对月报");
  click("通用");
  click("继续编辑");
  expect(comment().value).toBe("正在核对月报");
  fireEvent.change(screen.getByLabelText("设置分类", { selector: "select" }), { target: { value: "general" } });
  click("放弃草稿");
  expect(screen.getByLabelText("默认模型")).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.some(([, method]) => method === "projectMemory/decideReview")).toBe(false);
});

it("guards close and the settings shortcut only while the decision has unsaved edits", async () => {
  const close = await openDecision();
  fireEvent.change(comment(), { target: { value: "保留这份备注" } });
  fireEvent.keyDown(comment(), { ctrlKey: true, key: "," });
  click("继续编辑");
  click("关闭设置");
  expect(close).not.toHaveBeenCalled();
  click("继续编辑");
  expect(comment().value).toBe("保留这份备注");
  click("取消编辑");
  click("关闭设置");
  expect(close).toHaveBeenCalledWith(false);
});
