import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { App } from "./App";
import { rpc } from "./api";
import type { Bootstrap } from "./types";
// Pay the test runner's module transform cost outside the DOM assertion clock.
import "./settings/ProjectMemory";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); localStorage.clear(); vi.resetAllMocks(); vi.unstubAllGlobals(); });

it("opens the exact team from an actual workbench badge and keeps an unrelated draft mounted", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: true, addEventListener() {}, removeEventListener() {} }));
  const workspace = "/accounts", at = "2026-12-12T04:32:00Z";
  const boot: Bootstrap = { token: "local", workspace, profile: { username: "用户", badge_id: "test" },
    status: "ready", inventory_mode: "mounted", skills: [], plugins: [], latest_sequence: 0,
    model: { backend: "local", name: "stub", local: true, ready: true },
    sessions: [{ id: "same", name: "月报", state: "completed", updated_at: at,
      archived: false, event_count: 2, task_id: null }] };
  const team = { id: "same", name: "月报", status: "completed", goal: "交付", files: [], handoffs: [], events: [],
    checkpoints: [], agents: [], created_at: at };
  const note = { id: "basis", title: "财务口径", version: 2, updated_at: at, deleted: false };
  const role = { agent_id: "writer", session_id: "writer-session" };
  const report = { team_id: team.id, name: team.name, revision: "r", plan: [role], archived: false, lanes: [
    { ...role, name: "主笔", files: ["report.md"], status: "affected",
      memories: [{ id: note.id, version: 1, change: "memory_updated", relation: "cited" }] },
  ] };
  const old = { kind: "chat", id: "same", session_id: "same", name: "一对一", version: 1, archived: false,
    turn_id: "past", assistant_id: "receipt", at, searched: true };
  vi.mocked(rpc).mockImplementation(async (_token, method, params) => {
    switch (method) {
      case "templates/list": return { templates: [] };
      case "teams/list": return { teams: [team] };
      case "projects/list": return { projects: [{ path: workspace, name: "本月", parent: "/", available: true }] };
      case "kei/config": return { profiles: [], configured: false };
      case "sessions/list": return { sessions: boot.sessions };
      case "memory/list": return { memories: [], total: 0, feedback: [], feedback_total: 0 };
      case "settings/get": return { settings: {}, effective: { memory_inject: true, memory_available: true } };
      case "projectMemory/attention": return { workspace, revision: "r", has_history: true, blocked: 0, reviewing: 0,
        accepted: 0, suggestions: 0, issues: 0, proposals: 0, warnings: [], incomplete: false,
        ...(params?.include_updates === true && { conversations: [{ kind: "team", id: "same", pending: 1, delivery: 1 },
          { kind: "chat", id: "same", pending: 1, delivery: 0 }] }) };
      case "projectMemory/updates": return { workspace, generated_at: at, incomplete: false, warnings: [], notes: [note],
        readers: [{ note_id: note.id, status: "pending", latest: old, previous: old, current: null }], teams: [report] };
      default: throw new Error("Unexpected method " + method);
    }
  });
  render(<App initialData={boot} />);
  const draft = await screen.findByLabelText<HTMLTextAreaElement>("新消息");
  fireEvent.change(draft, { target: { value: "未发送的下一轮计划" } });
  const badge = await screen.findByRole("button", { name: /协作会话「月报」有 1 条记忆记录/ }, { timeout: 4_000 });
  fireEvent.click(badge);
  await screen.findByRole("group", { name: "筛选更新记录" }, { timeout: 4_000 });
  expect(screen.getByRole("button", { name: "待核对 1" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByText("仅看团队 · 月报")).toBeTruthy();
  expect(screen.queryByText("一对一")).toBeNull();
  fireEvent.click(screen.getByLabelText("关闭设置"));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(screen.getByLabelText("新消息")).toBe(draft);
  expect(draft.value).toBe("未发送的下一轮计划");
  expect(vi.mocked(rpc).mock.calls.map(([, method]) => method).filter(method =>
    /^(projects\/open|teams\/(admin|message|run|estimate|refresh)|projectMemory\/(save|setSync|merge))/.test(method)))
    .toEqual([]);
}, 15_000);
