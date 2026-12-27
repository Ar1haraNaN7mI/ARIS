import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { WorkflowReview } from "./WorkflowReview";

vi.mock("./api", () => ({ rpc: vi.fn(), errorText: (e: Error) => e.message }));
const read = vi.mocked(rpc);
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const pair = { from: "分析员", to: "主笔", requester_model: "model-a", model: "model-b", category: "review" };
const advice = { ...pair, policy: "earlier", samples: 4 };
const delivered = {
  ...pair, invite_id: "internal-id", idle_only: true, verified: true, status: "delivered",
  start_ms: 71, result_ms: 1560, overlap_ms: 1100, tail_ms: 389,
  requests: 3, tokens: 2230, cost_microusd: 410,
};
const review = (rows: unknown[], offers = 1, tips: unknown = [advice]) => ({
  id: "recent", status: "completed", evidence: { work_sharing: { offers, rows } }, assist_advice: tips,
  findings: [{ evidence: "work_sharing", lesson: "主笔核对了两个数字。" }], changes: [],
});
async function open(current: unknown, history?: unknown[]) {
  read.mockResolvedValue({ review: current, history });
  render(<WorkflowReview token="demo" subject="team_id" id="team" />);
  fireEvent.click(await screen.findByText("工作流复盘"));
}

it("takes a finding directly to the current round's timing, prices and project advice", async () => {
  await open(review([delivered]));
  const panel = screen.getByText("分担复盘").closest("details")!;
  expect(panel.open).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "查看分担复盘" }));
  expect(panel.open).toBe(true);
  expect(document.activeElement).toBe(panel.querySelector("summary"));
  expect(panel.textContent).toContain("动态建议 1 次 · 邀请 1 次 · 交回 1 次");
  expect(panel.textContent).toContain("分析员 → 主笔");
  expect(panel.textContent).toContain("动态分担 · 审查");
  expect(panel.textContent).toContain("回执已核实 · model-a → model-b");
  expect(panel.textContent).toContain("邀请到开工71 毫秒邀请到交回1.56 秒并行时段1.1 秒发起人结束后389 毫秒");
  expect(panel.textContent).toContain("3 次请求2,230 Token估价上限 $0.00041");
  expect(panel.textContent).toContain("实际费用以账单为准");
  expect(panel.textContent).toContain("本项目最近 4 个团队的同类记录");
  expect(panel.textContent).toContain("首次有效操作后就提醒分担");
  expect(document.body.textContent).not.toMatch(/internal-id|work_sharing|节省|阻塞/);
  expect(read).toHaveBeenCalledTimes(1);
});

it("shows an early decision and actual zeros separately from missing measurements", async () => {
  await open(review([
    { ...delivered, early: true, start_ms: 0, tail_ms: 0, overlap_ms: 1560, tokens: 0, cost_microusd: 0 },
    { ...delivered, idle_only: false, start_ms: null, overlap_ms: null, tail_ms: null, tokens: null, cost_microusd: null },
  ], 1, [{ ...advice, policy: "keep", row_index: 0 }, { ...advice, row_index: 1 }]));
  fireEvent.click(screen.getByText("分担复盘"));
  const [early, regular] = screen.getByText("分担复盘").closest("details")!.querySelectorAll("li");
  expect(early.textContent).toContain("已提前提醒");
  expect(early.textContent).toContain("发起人结束后0 毫秒");
  expect(early.textContent).toContain("0 Token估价上限 $0.00");
  expect(early.textContent).toContain("完成两项有效操作后提醒");
  expect(regular.textContent).toContain("普通协作");
  expect(regular.textContent).toContain("邀请到开工暂无记录");
  expect(regular.textContent).toContain("Token 记录不全整轮估价暂缺");
  expect(regular.textContent).not.toMatch(/后续派工|0 毫秒|提前提醒/);
});

it("changes estimates, status and timing when switching history and omits the panel on legacy records", async () => {
  const latest = review([]);
  const older = { ...review([{ ...delivered, cost_microusd: null }], 2, [{ ...advice, policy: "observe", samples: 1 }]), id: "older" };
  const legacy = { id: "oldest", status: "completed", summary: "早期记录" };
  await open(latest, [latest, older, legacy]);
  fireEvent.click(screen.getByText("分担复盘"));
  expect(screen.getByText("本轮仅有建议，未发出协作邀请。")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("复盘记录"), { target: { value: "older" } });
  expect(screen.getByText("分担复盘").closest("details")!.open).toBe(false);
  fireEvent.click(screen.getByText("分担复盘"));
  expect(screen.getByText("动态建议 2 次 · 邀请 1 次 · 交回 1 次")).toBeTruthy();
  expect(screen.getByText(/继续观察后续交付时机/)).toBeTruthy();
  expect(screen.getByText("整轮估价暂缺")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("复盘记录"), { target: { value: "oldest" } });
  expect(screen.queryByText("分担复盘")).toBeNull();
  expect(screen.getByText("早期记录")).toBeTruthy();
  expect(read).toHaveBeenCalledTimes(1);
});

it("keeps partial and non-delivery records visible without inventing timing, use or quotes", async () => {
  await open(review([null, { ...delivered, from: {}, invite_id: "private" },
    ...["pending", "closed", "declined"].map(status => ({ ...delivered, status })),
    { ...delivered, start_ms: 9000, overlap_ms: -9, tail_ms: "0", verified: false },
  ], 0));
  fireEvent.click(screen.getByText("分担复盘"));
  const panel = screen.getByText("分担复盘").closest("details")!;
  expect(panel.textContent).toContain("可读邀请 4 次 · 交回 1 次");
  expect(panel.textContent).toContain("已婉拒");
  expect(panel.textContent).toContain("待交回");
  expect(panel.textContent).toContain("已结束，未交回");
  expect(panel.textContent).toContain("回执未核实");
  expect(panel.textContent).toContain("并行时段暂无记录发起人结束后暂无记录");
  expect(panel.textContent).toContain("部分邀请记录不完整");
  expect(panel.textContent).not.toMatch(/internal-id|private|model-a|后续派工|3 次请求|估价|9 秒/);
});

it("only applies matching role pairs, requested models and categories to verified dynamic handoffs", async () => {
  const mismatches = [{ from: "主编" }, { to: "主编" }, { requester_model: "other" }, { model: "other" },
    { category: "writing" }, { policy: "unknown" }, { samples: -1 }, { samples: 2 }, { samples: 10 },
    { row_index: 1 }, { row_index: "0" }].map(change => ({ ...advice, ...change }));
  await open(review([{ ...delivered, tokens: -5, cost_microusd: 1.5 }], 1, mismatches));
  fireEvent.click(screen.getByText("分担复盘"));
  expect(screen.getByText("Token 记录不全")).toBeTruthy();
  expect(screen.getByText("整轮估价暂缺")).toBeTruthy();
  expect(screen.queryByText("后续派工")).toBeNull();
});

it("retains the backend index across invalid and indistinguishable rows", async () => {
  await open(review([null, delivered, delivered], 2, [advice, { ...advice, row_index: 2 }]));
  fireEvent.click(screen.getByText("分担复盘"));
  const [first, second] = screen.getByText("分担复盘").closest("details")!.querySelectorAll("li");
  expect(first.textContent).not.toContain("后续派工");
  expect(second.textContent).toContain("首次有效操作后就提醒分担");
});
