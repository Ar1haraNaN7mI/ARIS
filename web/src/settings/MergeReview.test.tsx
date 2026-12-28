import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MergeReview } from "./MergeReview";
import { readMergeReviews, type ReviewBatch, type ReviewRow } from "./mergeReviewModel";
import { mergeReviewUsage, publishedInputs } from "./mergeReviewUsage";
import type { Actor, MergedProposal } from "./memoryOrigins";

vi.mock("./mergeReviewModel", () => ({ readMergeReviews: vi.fn() }));
vi.mock("../api", async load => ({ ...(await load<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/reports", at = "2026-10-03T09:00:00.000000001Z";
const actor: Actor = { kind: "agent", via: "team", agent_id: "east", agent_name: "编审",
  team_id: "finance", session_id: "first", turn_id: "submit" };
const author = { ...actor, agent_id: "west", session_id: "second" };
const text = { title: "时间", content: "采用签约日" };
function row(id: string, writer: Actor = actor): ReviewRow {
  return { draft: { id, name: id, versions: [{ ...text, actor: writer, version: 2, updated_at: at },
    { ...text, actor: { ...writer, turn_id: "earlier" }, version: 1, updated_at: "2026-10-01T00:00:00Z" }] }, reads: [] };
}
const observation = { actorId: "west", sessionId: "second", turnId: "submit", name: "编审", at };
const review = { verdict: "revise" as const, at, tunnelId: "t", messageId: "m", text: "请标明采用哪个时区。" };
const east = { ...row("币种"), reads: [{ ...observation, review }] };
const west = row("汇率", author);
const extra = { ...row("时间"), reads: [observation] };
const sample: ReviewBatch = { rows: [east, west, extra], incomplete: false };
const props = { token: "local", workspace, memoryId: "rates", stamp: at,
  drafts: sample.rows.map(r => r.draft), text: { ...text, content: "以北京时间为准" }, disabled: false };
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));
const load = vi.mocked(readMergeReviews);

it("groups an author's own submission and peer review in the same turn, leaving manual edits and old drafts out", () => {
  const manual = { ...row("用户稿", { kind: "user", via: "panel" }), problem: "手动" };
  const plan = mergeReviewUsage({ incomplete: true, rows: [...sample.rows, manual] });
  expect(plan.incomplete).toBe(false);
  expect(plan.turns.map(t => [t.session_id, t.turn_id, t.messages])).toEqual([["first", "submit", 2], ["second", "submit", 3]]);
  expect([...plan.turns[1].actions]).toEqual(["审阅「币种」第 2 稿", "提交「汇率」第 2 稿", "查阅「时间」第 2 稿"]);
});

it("excludes missing and ambiguous origins instead of claiming full billing coverage", () => {
  const rows = [east, row("另一团队", { ...author, team_id: "other" }), row("无轮次", { ...actor, turn_id: undefined }),
    row("错误", { ...author, session_id: "../outside" }), { ...row("未知"), problem: "缺失" }];
  const plan = mergeReviewUsage({ rows, incomplete: true });
  expect(plan.incomplete).toBe(true);
  expect(plan.turns.map(t => t.session_id)).toEqual(["first"]);
  const origin: MergedProposal = { ...east.draft, base_version: 1, version: 2, creator: actor, author: actor, adjusted: false };
  const inputs = publishedInputs([origin, { ...origin, version: 3 }, { ...origin, author: { ...actor, turn_id: "another" } }]);
  expect(inputs.map(x => !!x.versions)).toEqual([true, false, false]);
});

it("rechecks only changed suggestions, keeps comparison in sync and never posts an acknowledgement", async () => {
  load.mockResolvedValue(sample);
  const ui = render(<MergeReview {...props} />);
  expect(load).not.toHaveBeenCalled();
  click("核对审阅意见");
  await screen.findByText(review.text);
  click(/仅看待核对/);
  click("对照合并稿");
  const comparison = () => document.querySelector(".mr-draft .mp-comparison")!.textContent;
  expect(comparison()).toContain("以北京时间为准");
  ui.rerender(<MergeReview {...props} text={{ ...text, content: "以 UTC 为准" }} />);
  expect(comparison()).toContain("以 UTC 为准");
  expect(load).toHaveBeenCalledTimes(1);
  click("标为已核对");
  expect(screen.getByText("修改建议和疑问已全部核对。")).toBeTruthy();
  click("刷新审阅");
  await screen.findByText("已核对");
  load.mockResolvedValue({ ...sample, rows: [{ ...east, reads: [{ ...observation, review: { ...review, text: "核对币种" } }] }] });
  click("刷新审阅");
  await screen.findByText("核对币种");
  expect(screen.queryByText("已核对")).toBeNull();
  expect(rpc).not.toHaveBeenCalled();
});

it("bills only by explicit request with no proposal text, and keeps the same scope while filtering", async () => {
  load.mockResolvedValue(sample);
  vi.mocked(rpc).mockImplementation(async (_, __, params) => {
    const { session_id, turn_id, with_billing } = params!;
    const totals = { turns: 1, calls: 1, attempts: 1, priced_attempts: 1, incomplete: false,
      input_tokens: 200, output_tokens: 15, cache_read_tokens: 45, high_usd: 0.03, low_usd: 0.03,
      billing: with_billing ? "matched" : "off", matched_attempts: with_billing ? 1 : 0, billed_usd: with_billing ? 0.02 : null };
    return { workspace, session_id, turn_id, team_id: null, prices_at: at, price_refresh_failed: false, totals,
      with_billing: !!with_billing, lanes: [{ session_id, stage: "worker", agent_id: null, models: ["codex"], totals }] };
  });
  render(<MergeReview {...props} />);
  click("核对审阅意见");
  await screen.findByText(review.text);
  expect(rpc).not.toHaveBeenCalled();
  click("投稿与审阅用量");
  const panel = within(screen.getByRole("region", { name: "投稿与审阅用量明细" }));
  await panel.findByText("完整回执 2/2 轮");
  click(/仅看待核对/);
  click("按请求模型");
  expect(rpc).toHaveBeenCalledTimes(2);
  click(/用 KEI Key 核对/);
  // Both the whole batch and its single model group cover the same two turns.
  expect(await panel.findAllByText("已匹配 2/2 次请求")).toHaveLength(2);
  expect(panel.getAllByText("KEI 额度折算 $0.04")).toHaveLength(2);
  const expected = ["first", "second"].map(session_id => ({ workspace, session_id, turn_id: "submit" }));
  expect(vi.mocked(rpc).mock.calls.map(c => [c[1], c[2]])).toEqual(
    [...expected, ...expected.map(p => ({ ...p, with_billing: true }))].map(p => ["usage/conversation", p]));
});

it("retires a pending review on close or exact submission change and ignores late completion", async () => {
  let done!: (batch: ReviewBatch) => void;
  load.mockImplementation(() => new Promise(resolve => { done = resolve; }));
  const ui = render(<MergeReview {...props} />);
  click("核对审阅意见");
  click("核对审阅意见");
  expect(load.mock.calls[0][4].aborted).toBe(true);
  await act(async () => done(sample));
  click("核对审阅意见");
  ui.rerender(<MergeReview {...props} drafts={[{ ...east.draft, versions: [
    { ...east.draft.versions![0], updated_at: "2026-10-03T09:00:00.000000002Z" }] }]} />);
  expect(load.mock.calls[1][4].aborted).toBe(true);
  await act(async () => done(sample));
  expect(screen.queryByText(review.text)).toBeNull();
});
