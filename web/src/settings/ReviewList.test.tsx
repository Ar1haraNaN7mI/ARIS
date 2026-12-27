import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemorySync, type SyncState } from "./MemorySync";
import { MemoryNavigation } from "./MemoryNavigation";
import { ProjectQueue } from "./RefreshQueue";
import type { ReviewCheck } from "./reviewCheck";
import { isDecisionLog, saveReviewDecision, type DecisionLog, type DecisionStatus } from "./reviewDecision";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/accounts";
const updated_at = "2026-11-02T11:01:00.000001Z";
const reviewed_at = "2026-11-02T11:02:00.000002Z";
const key = (id: string) => ({ id, version: 2, updated_at });
const check: ReviewCheck = { id: "A1", kind: "answer", conversation: "季报", role: "审核员", relation: "cited",
  versions: [1], files: [], reason: "本月日期有变化。", action: "核对结算时点。" };
const shipping: ReviewCheck = { ...check, id: "D1", kind: "delivery", relation: "downstream", role: "编辑",
  agent_id: "editor", files: ["Revenue.csv"] };
const log = (id: string, status: DecisionStatus, suggestion = check, note?: string): DecisionLog => ({
  ...key(id), reviewed_at, model: "KEI-demo", check: suggestion, events: [
    { sequence: 1, at: "2026-11-02T11:10:01Z", status, via: "panel", note },
  ],
});
function result(id: string, decisions: DecisionLog[]): SyncState["notes"][number] {
  return { ...key(id), title: "统计日期", status: "complete", enabled: true, after_version: 1,
    result: { at: reviewed_at, version: 2, model: "KEI-demo", estimated_usd: 0.01, reserved: false,
      checks: [check, shipping], decisions } };
}
const existing = log("east", "deferred", shipping, "等待华东结算");
const state: SyncState = { workspace, revision: "r", day: "2026-11-02", can_review: true,
  scheduler_enabled: true, paused: false, model: null, profile_id: null, budget_usd: null, spent_usd: 0, profiles: [],
  notes: [result("east", [existing]), result("west", [log("west", "accepted"), log("west", "dismissed", shipping)])],
};
const button = (name: string) => screen.getByRole("button", { name });
const select = (value: string) => fireEvent.change(screen.getByLabelText("按处理状态筛选"), { target: { value } });
const query = (value: string) => fireEvent.change(screen.getByLabelText("搜索复核建议"), { target: { value } });
async function open() {
  vi.mocked(rpc).mockResolvedValueOnce(state);
  const props = { workspace, token: "t", selectedNote: "", busy: false, onReceipts: vi.fn(), onHistory: vi.fn() };
  const view = render(<MemorySync {...props} />);
  fireEvent.click(button("自动复核项目记忆"));
  fireEvent.click(await screen.findByRole("button", { name: "查看建议清单 · 3 条待跟进" }));
  return { props, view };
}

it("scopes decisions across two notes with the same title, check and role without touching policy", async () => {
  await open();
  expect(screen.queryByRole("switch")).toBeNull();
  expect(screen.getAllByRole("article")).toHaveLength(3);
  expect(screen.getByText("统计日期 · east")).toBeTruthy();
  expect(screen.getByText("统计日期 · west")).toBeTruthy();
  select("pending");
  expect(screen.getAllByRole("article")).toHaveLength(1);
  fireEvent.click(button("处理建议 · A1 · 待处理"));
  fireEvent.change(screen.getByLabelText("处理方式 · A1"), { target: { value: "completed" } });
  expect((button("返回复核设置") as HTMLButtonElement).disabled).toBe(true);
  expect((screen.getByLabelText("按处理状态筛选") as HTMLSelectElement).disabled).toBe(true);
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, decision: log("east", "completed") });
  fireEvent.click(button("保存决定"));
  await screen.findByText("没有匹配的建议。");
  expect(vi.mocked(rpc).mock.calls[1][2]).toEqual({
    pointer: { ...key("east"), reviewed_at, check_id: "A1" }, expected_sequence: 0, status: "completed",
  });
  select("all");
  expect(screen.getAllByRole("article")).toHaveLength(4);
  expect(button("处理建议 · A1 · 已完成")).toBeTruthy();
  expect(button("处理建议 · A1 · 已采纳")).toBeTruthy();
  fireEvent.click(button("返回复核设置"));
  expect(screen.getAllByRole("switch")).toHaveLength(2);
  expect(button("查看建议清单 · 2 条待跟进")).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual(["projectMemory/sync", "projectMemory/decideReview"]);
});

it("searches notes, models, roles, paths and previous comments, then restores the filter after version comparison", async () => {
  const { view, props } = await open();
  select("deferred");
  const words = "华东 编辑 revenue.CSV kei-DEMO";
  query(words);
  expect(screen.getAllByRole("article")).toHaveLength(1);
  expect(screen.queryByText("统计日期 · west")).toBeNull();
  const target = "对比 v1 与 v2 · D1";
  fireEvent.click(button(target));
  const back = props.onHistory.mock.calls[0][1];
  expect(back.list).toEqual({ query: words, state: "deferred" });
  view.unmount();
  vi.mocked(rpc).mockResolvedValueOnce(state);
  render(<MemorySync {...props} reviewReturn={back} />);
  expect(await screen.findByDisplayValue(words)).toBeTruthy();
  expect(document.activeElement).toBe(button(target));
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual(["projectMemory/sync","projectMemory/sync"]);
});

it("hides saved decisions on reopen until a fresh read succeeds, even if a watch was withdrawn", async () => {
  await open();
  fireEvent.click(button("处理建议 · D1 · 暂缓"));
  expect(screen.getByText("等待华东结算")).toBeTruthy();
  fireEvent.click(button("自动复核项目记忆"));
  let fail!: (error: Error) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise<SyncState>((_, reject) => { fail = reject; }));
  fireEvent.click(button("自动复核项目记忆"));
  expect(screen.queryByRole("article")).toBeNull();
  expect(screen.queryByText("等待华东结算")).toBeNull();
  fail(new Error("暂时无法读取"));
  await screen.findByText(/暂时无法读取/);
  expect(screen.queryByRole("region", { name: "项目复核建议" })).toBeNull();
  vi.mocked(rpc).mockResolvedValueOnce({ ...state, notes: [] });
  fireEvent.click(button("重试读取"));
  await screen.findByText(/当前没有待跟进/);
  expect(screen.queryByRole("article")).toBeNull();
  fireEvent.click(button("返回复核设置"));
  expect(screen.getByText(/项目中暂无可复核/)).toBeTruthy();
});

it("pins the editor if another host finishes the suggestion during a conflict", async () => {
  await open();
  select("deferred");
  fireEvent.click(button("处理建议 · D1 · 暂缓"));
  const message = screen.getByLabelText("处理备注 · D1");
  fireEvent.change(message, { target: { value: "我的补充" } });
  const completed: DecisionLog = { ...existing, events: [...existing.events,
    { sequence: 2, via: "cli", status: "completed", at: "2026-11-02T11:30:02Z" }] };
  vi.mocked(rpc).mockRejectedValueOnce(new Error("处理序号已变化"))
    .mockResolvedValueOnce({ ...state, notes: [result("east", [completed])] });
  fireEvent.click(button("保存决定"));
  fireEvent.click(await screen.findByRole("button", { name: "核对最新记录" }));
  await screen.findByText(/已读取最新记录/);
  expect(screen.getByDisplayValue("我的补充")).toBe(message);
  expect(within(screen.getByRole("article")).getByText("已完成", { selector: "strong" })).toBeTruthy();
  fireEvent.click(button("取消编辑"));
  await waitFor(() => expect(screen.queryByRole("article")).toBeNull());
  expect(vi.mocked(rpc).mock.calls.filter(c => c[1] === "projectMemory/decideReview")).toHaveLength(1);
});

it("rejects invalid history, mismatched receipts and a replaced prefix after a save", async () => {
  expect(isDecisionLog(existing)).toBe(true);
  for (const change of [{ sequence: 2 }, { at: "unknown" }, { status: "toString" }, { via: "worker" }])
    expect(isDecisionLog({ ...existing, events: [{ ...existing.events[0], ...change }] })).toBe(false);
  const decision = { ...existing, events: [...existing.events,
    { sequence: 2, at: "2026-11-02T11:12:01Z", via: "panel", status: "completed" }] };
  for (const response of [{ workspace: "/different", decision },
    { workspace, decision: { ...decision, reviewed_at: updated_at } },
    { workspace, decision: { ...decision, check } },
    { workspace, decision: { ...decision, events: [{ ...existing.events[0], note: "已被改写" }, decision.events[1]] } }]) {
    vi.mocked(rpc).mockResolvedValueOnce(response);
    await expect(saveReviewDecision("t", workspace, key("east"), reviewed_at, shipping, existing, "completed", "",
      new AbortController().signal)).rejects.toThrow();
  }
});

const pin = (id: string, check_id: string) => ({
  pointer: { ...key(id), reviewed_at, check_id }, expected_sequence: 1,
});
const accepted = [pin("east", "A1"), pin("east", "D1"), pin("west", "A1"), pin("west", "D1")];
const prepared = {
  workspace, generated_at: reviewed_at, incomplete: false,
  items: accepted.map((request, i) => ({ request, title: "统计日期", check: i % 2 ? shipping : check,
    team_id: i % 2 ? "team" : null, unavailable: i === 2 ? "原回答已归档" : null })),
  teams: [{ team_id: "team", name: shipping.conversation, revision: "rev", roles: [
    { agent_id: "writer", session_id: "w", name: "作者", files: ["book.md"] },
    { agent_id: shipping.agent_id, session_id: "e", name: shipping.role, files: shipping.files },
  ] }],
};
async function prepare() {
  const navigate = vi.fn();
  const notes = ["east", "west"].map(id => result(id, [
    log(id, "accepted", check, "内部备注留在本机"), log(id, "accepted", shipping),
  ]));
  vi.mocked(rpc).mockResolvedValueOnce({ ...state, notes }).mockResolvedValueOnce(prepared);
  const view = render(<MemoryNavigation.Provider value={{ open: navigate, busy: false }}>
    <ProjectQueue token="t" workspace={workspace}>
      <MemorySync token="t" workspace={workspace} selectedNote="" busy={false}
        onReceipts={vi.fn()} onHistory={vi.fn()} />
    </ProjectQueue>
  </MemoryNavigation.Provider>);
  fireEvent.click(button("自动复核项目记忆"));
  fireEvent.click(await screen.findByRole("button", { name: "查看建议清单 · 4 条待跟进" }));
  fireEvent.click(button("准备更新 · 已采纳 4 条"));
  await screen.findByText("交付更新 · 1 个团队 · 2 个角色");
  return { view, navigate };
}

it("groups accepted deliveries, discloses other roles and prices only the matching team", async () => {
  await prepare();
  expect(screen.getByText("原回答 1 条 · 暂不可用 1 条")).toBeTruthy();
  expect(screen.getByText("同队待更新")).toBeTruthy();
  expect(screen.getByText(/统计日期 · west · v2 · A1 .*原回答已归档/)).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls[1][2]).toEqual({ accepted });
  vi.mocked(rpc).mockRejectedValueOnce(new Error("参考价格已过期"));
  fireEvent.click(button("预估所选团队用量与费用"));
  await screen.findByText(/参考价格已过期/);
  expect(vi.mocked(rpc).mock.calls[2][2]).toEqual({
    accepted: [accepted[1], accepted[3]], with_billing: false, revisions: [{ team_id: "team", revision: "rev" }],
  });
  query("west revenue.csv");
  expect(screen.queryByText("同队待更新")).toBeNull();
  expect(screen.queryByText(/参考价格已过期/)).toBeNull();
  vi.mocked(rpc).mockRejectedValueOnce(new Error("采纳记录已变化"));
  fireEvent.click(button("准备更新 · 已采纳 1 条"));
  await screen.findByText(/采纳记录已变化/);
  expect(vi.mocked(rpc).mock.calls[3][2]).toEqual({ accepted: [accepted[3]] });
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual([
    "projectMemory/sync", "projectMemory/reviewPlan", "teams/estimateInbox", "projectMemory/reviewPlan",
  ]);
});

it("rechecks the exact answer and navigates without sending or copying comments", async () => {
  const { navigate } = await prepare();
  vi.mocked(rpc).mockResolvedValueOnce({ ...key("east"), workspace, reviewed_at, check, answer: {
    id: "chat", kind: "chat", session_id: "chat", turn_id: "q", assistant_id: "response", version: 1, cited: true,
  } }).mockResolvedValueOnce({ conversations: [{ kind: "chat", id: "chat" }] });
  fireEvent.click(button("去原回答 · 统计日期 · east · v2 · A1"));
  await waitFor(() => expect(navigate).toHaveBeenCalledOnce());
  expect(navigate.mock.calls[0][2]).toEqual({ kind: "chat", id: "chat", origin: {
    session: "chat", assistant: "response", memoryCheck: { ...key("east"), turn_id: "q", seenVersion: 1,
      review: { reviewed_at, check_id: "A1" } },
  } });
  expect(vi.mocked(rpc).mock.calls[2][2]).toEqual(accepted[0].pointer);
  expect(vi.mocked(rpc).mock.calls.map(c => c[1])).toEqual([
    "projectMemory/sync", "projectMemory/reviewPlan", "projectMemory/reviewCheck", "projects/history",
  ]);
});
