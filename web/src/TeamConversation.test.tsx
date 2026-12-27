import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { flowEventLabel, MessageComposer, TeamTimeline } from "./TeamConversation";
import { dispatchWave } from "./dispatchWave";
import type { Team, TeamAgent } from "./teamTypes";
import type { SessionResult } from "./types";
afterEach(cleanup);
const agent: TeamAgent = { id: "review", name: "审查员", role: "reviewer", profile_id: "gpt", prompt: "Review", depends_on: [], files: [], status: "completed" };
describe("Team and agent conversation boundaries", () => {
  it("sends a team message and clears it only after acceptance", async () => {
    const send = vi.fn().mockResolvedValue({ id: "team" });
    render(<MessageComposer running={false} busy={false} onSend={send} />);
    fireEvent.change(screen.getByLabelText("发送给整个团队"), { target: { value: "  补充来源证据  " } });
    fireEvent.click(screen.getByRole("button", { name: "发送并继续执行" }));
    await waitFor(() => expect(send).toHaveBeenCalledWith("补充来源证据"));
    await waitFor(() => expect((screen.getByLabelText("发送给整个团队") as HTMLTextAreaElement).value).toBe(""));
  });
  it("keeps a rejected sub-agent instruction for correction", async () => {
    render(<MessageComposer agent={agent} running={false} busy={false} onSend={vi.fn().mockResolvedValue(undefined)} />);
    fireEvent.change(screen.getByLabelText("发送给 审查员"), { target: { value: "仅复查第二部分" } });
    fireEvent.click(screen.getByRole("button", { name: "发送并继续执行" }));
    await waitFor(() => expect((screen.getByLabelText("发送给 审查员") as HTMLTextAreaElement).value).toBe("仅复查第二部分"));
  });
  it("accepts a queued message while a team is executing", async () => {
    const send = vi.fn().mockResolvedValue({ id: "team" });
    render(<MessageComposer agent={agent} running busy={false} onSend={send} />);
    const input = screen.getByLabelText("发送给 审查员");
    expect((input as HTMLTextAreaElement).disabled).toBe(false);
    fireEvent.change(input, { target: { value: "下一轮补充来源" } });
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true });
    expect(send).not.toHaveBeenCalled();
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(send).toHaveBeenCalledWith("下一轮补充来源"));
  });
  it("inserts only actual shared file paths", () => {
    render(<MessageComposer running={false} busy={false} files={["notes/research.md"]} onSend={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "@ 引用文件" }));
    fireEvent.click(screen.getByRole("option", { name: "notes/research.md" }));
    expect((screen.getByLabelText("发送给整个团队") as HTMLTextAreaElement).value).toBe("@notes/research.md ");
  });
  it("keeps the draft when the recipient changes", () => {
    const send = vi.fn();
    const view = render(<MessageComposer running={false} busy={false} onSend={send} />);
    fireEvent.change(screen.getByLabelText("发送给整个团队"), { target: { value: "不要丢失这条草稿" } });
    view.rerender(<MessageComposer agent={agent} running={false} busy={false} onSend={send} />);
    expect((screen.getByLabelText("发送给 审查员") as HTMLTextAreaElement).value).toBe("不要丢失这条草稿");
  });
  it("presents readable dispatch batches in the full timeline, including damaged records, without a role link", () => {
    const message = JSON.stringify({ parallel_limit: 1, active: [], starting: ["review"],
      queued: [{ agent_id: "writer", reason: "files", blocked_by: ["review"] }] });
    const event = { at: "2026-11-19T00:00:00Z", kind: "dispatch_wave", message };
    const team = { id: "team", agents: [agent, { ...agent, name: "主笔", id: "writer" }],
      events: [event, { ...event, agent_id: agent.id, message: '{"parallel_limit":' }] } as Team;
    expect(flowEventLabel(event)).toBe("团队派工");
    const { container } = render(<TeamTimeline team={team} sessions={{}} onSelectAgent={vi.fn()} />);
    fireEvent.click(screen.getByRole("tab", { name: "流程" }));
    expect(screen.getByText("第 1 批派工 · 启动 1 · 排队 1")).toBeTruthy();
    expect(screen.getByText("第 2 批派工")).toBeTruthy();
    expect(container.querySelectorAll('[data-action-icon="dispatch"]')).toHaveLength(2);
    expect(container.querySelector(".aw-text-link")).toBeNull();
    expect(container.textContent).not.toContain("parallel_limit");
    fireEvent.click(screen.getAllByText("查看派工详情")[0]);
    expect(screen.getByText(/本批启动 · 审查员.*排队 · 主笔 · 等待文件释放 · 审查员/)).toBeTruthy();
    expect(screen.getByText(/派工记录不完整/)).toBeTruthy();
  });

  it("replays settled usage in active order without charging unknown tokens as zero", () => {
    const wave = { parallel_limit: 4, active: ["writer", "review", "copy"], starting: ["proof"],
      queued: [{ agent_id: "next", reason: "requests" }] };
    const message = JSON.stringify({ ...wave, settled: [
      { agent_id: "review", requests: 1 }, { agent_id: "copy", requests: 2, tokens: 0 },
      { agent_id: "writer", requests: 3, tokens: 2345 }, { agent_id: "proof", requests: 17, tokens: 83 },
      { agent_id: "next", requests: 18, tokens: 84 }, { agent_id: "secret", requests: 19 }, null,
    ] });
    const team = { id: "team", agents: [agent, { ...agent, name: "主笔", id: "writer" }, { ...agent, id: "copy" }],
      events: [{ at: "2026-11-19T00:00:00Z", kind: "dispatch_wave", message }] } as Team;
    const { container } = render(<TeamTimeline team={team} sessions={{}} onSelectAgent={vi.fn()} />);
    fireEvent.click(screen.getByText("查看派工详情"));
    const detail = container.querySelector("pre")!.textContent!;
    expect(detail.split("\n").filter(line => line.startsWith("本轮已结算"))).toEqual([
      "本轮已结算 · 主笔 · 3 次请求 · 2,345 Token",
      "本轮已结算 · 审查员（review） · 1 次请求 · Token 用量不完整，沿用原估算",
      "本轮已结算 · 审查员（copy） · 2 次请求 · 0 Token",
    ]);
    expect(detail).toContain("扣除本轮已结算");
    expect(detail).not.toMatch(/secret|agent_id|settled/);
    const replay = (settled: unknown) => dispatchWave(team, JSON.stringify({ ...wave, settled }), 1);
    expect(replay([{ agent_id: "writer", requests: 2, tokens: -1 }]).detail).toContain("2 次请求 · Token 用量不完整");
    for (const settled of [{}, "secret", [null, {}, { agent_id: "writer", requests: "2" }, { agent_id: "copy", requests: -1 },
      { agent_id: "review", requests: 3 }, { agent_id: "review", requests: 2 }]]) {
      expect(replay(settled)).toEqual(replay(undefined));
      expect(replay(settled).waiting.get("next")).toBe("请求余量有限");
    }
  });

  it("keeps actual tool results available in the complete execution trace", () => {
    const team = { id: "team", agents: [agent], events: [{ at: "2026-11-19T00:00:00Z", kind: "agent_started", message: "审查员开始", agent_id: "review" }] } as Team;
    const sessions = { review: { session: { events: [{ id: "tool-1", type: "tool_result", at: "2026-11-19T00:00:01Z", ok: false, content: "file missing" }] } } as SessionResult };
    render(<TeamTimeline team={team} sessions={sessions} onSelectAgent={vi.fn()} />);
    fireEvent.click(screen.getByRole("tab", { name: "工具" }));
    expect(screen.queryByText("审查员开始")).toBeNull();
    expect(screen.getByText("工具返回 · 失败")).toBeTruthy();
    fireEvent.click(screen.getByText("查看参数与结果"));
    expect(screen.getByText("file missing")).toBeTruthy();
  });
});
