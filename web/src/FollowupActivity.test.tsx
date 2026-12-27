import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { Summary } from "./ConversationBreakdown";
import { headline, type Activity } from "./FollowupActivity";
import { FollowupUsage, type Followup } from "./FollowupUsage";
import type { Team, TeamAgent, TeamTunnel, TunnelMessage } from "./teamTypes";

afterEach(cleanup);
const at = "2026-12-19T12:00:00Z";
const cost = (attempts: number, low: number, billed: number) => ({
  attempts, priced_attempts: attempts, low_usd: low, high_usd: low, matched_attempts: attempts, billed_usd: billed,
});
const previous: Summary = { ...cost(2, .17, .15), calls: 2, turns: 1, input_tokens: 1000,
  output_tokens: 50, cache_read_tokens: 400, billing: "matched", incomplete: false };
const now: Summary = { ...previous, ...cost(5, .34, .27), calls: 4, turns: 2, input_tokens: 3000, cache_read_tokens: 500, output_tokens: 120 };
const primary: Activity["routes"][number] = { ...cost(3, .12, .09), route: "primary", model: "new",
  extra_attempts: 0, failed: 0, timeouts: 1, truncated: 0, cancelled: 0, skipped: 0 };
const link = { tunnel_id: "channel", message_id: "request" };
const activity: Activity = {
  previous, previous_models: ["old"], extra: cost(1, .07, .06),
  routes: [
    primary,
    { ...primary, ...cost(1, .07, .06), route: "protocol_retry", timeouts: 0, extra_attempts: 1 },
    { ...primary, ...cost(1, .15, .12), route: "fallback", timeouts: 0, skipped: 1, model: "other" },
  ],
  turns: [
    { id: "assist", kind: "cowork", links: [link, link], actual: previous },
    { id: "review", kind: "final_review", links: [], actual: { ...previous, ...cost(3, .17, .12) } },
  ],
};
const basis = { roles: 1, usage_roles: 1, priced_roles: 1, calls: 2, attempts: 2, low_usd: .21, high_usd: .27 };
const role: Followup["roles"][number] = { agent_id: "editor", session_id: "s1", selected: true, name: "编辑",
  previous_status: "affected", model: "new", fallback_models: ["other"], previous_turn: "draft",
  previous: basis, actual: now, activity };
const item: Followup = {
  id: "followup", at, selected: basis, all: basis, skipped: { ...basis, roles: 0 },
  admin: previous, workers: now, roles: [role],
  admin_activity: { previous: null, previous_models: [], turns: [], routes: [
    { ...primary, ...cost(2, .17, .15), route: "fallback", model: "admin-backup", timeouts: 0, skipped: 1 },
  ] },
};
const editor: TeamAgent = { id: role.agent_id, session_id: role.session_id, name: role.name, role: "editor",
  profile_id: "p", prompt: "", status: "completed", depends_on: [], files: [] };
const peer = { ...editor, id: "author", name: "主笔", session_id: "s2" };
const invite: TunnelMessage = { id: link.message_id, at, seq: 1, kind: "cowork_invite", from: peer.id, to: editor.id,
  session_id: peer.session_id, turn_id: "write", expects_reply: true, text: "复核引用" };
const channel: TeamTunnel = { id: link.tunnel_id, topic: "交叉审稿", participants: [peer.id, editor.id], status: "closed",
  created_at: at, updated_at: at, messages: [invite] };
const plan = { id: item.id, admin_session: "admin", admin_turn: "dispatch", roles: [
  { agent_id: role.agent_id, session_id: role.session_id, selected: true, previous_turn: "draft", turns: ["assist", "review"] },
  { agent_id: peer.id, session_id: peer.session_id, selected: true, turns: ["write"] },
] };
const team: Team = { id: "team", name: "文案", goal: "审稿", status: "completed", created_at: at, files: [],
  checkpoints: [], events: [], handoffs: [], agents: [editor, peer], followups: [plan], tunnels: [channel] };
const props = { view: { open: true }, onChange: vi.fn(), items: [item], billing: true, cached: true };
const openRole = () => {
  const summary = screen.getByText("编辑 · 已派工");
  fireEvent.click(summary);
  return summary.closest("details")!;
};

it("compares observed requests and tokens independently of repricing and separates extra attempts from extra work", () => {
  render(<FollowupUsage {...props} />);
  const detail = openRole();
  expect(detail.querySelector("summary")?.textContent).toContain("含 1 轮协作 · 比上次多 2 次调用");
  expect(detail.textContent).toContain("调用 2 → 4 · 请求 2 → 5");
  expect(detail.textContent).toContain("输入 1,000 → 3,000 · 每次请求平均 500 → 600 · 缓存读取 400 → 500");
  expect(detail.textContent).toContain("输出 50 → 120");
  expect(detail.textContent).toContain("请求模型 old → new、other");
  expect(detail.textContent).toContain("KEI 额度折算 $0.15 → $0.27，增加 $0.12");
  expect(detail.textContent).toContain("临时协作 · 2 次请求 · 参考 $0.17");
  expect(detail.textContent).toContain("终稿复核 · 3 次请求 · 参考 $0.17");
  expect(headline({ ...activity, turns: [] }, { ...previous, calls: 2, attempts: 3 })).toBe("比上次多 1 次额外尝试");
  expect(headline({ ...activity, turns: [] }, { ...previous, calls: 1, attempts: 1 })).toBe("比上次少 1 次调用");
});

it("keeps a fallback used on the first request out of the cost of retries, including for Admin", () => {
  render(<FollowupUsage {...props} />);
  const detail = openRole();
  const line = (name: string) => screen.getByText(name).parentElement!.textContent;
  expect(line("主线路 · new")).toContain("超时 1 次");
  expect(line("协议重试 · new")).toContain("1 次请求 · 其中 1 次额外尝试 · 参考 $0.07 · 折算 $0.06");
  expect(line("备用线路 · other")).toContain("1 次请求 · 请求前跳过 1 条冷却线路 · 参考 $0.15 · 折算 $0.12");
  expect(line("备用线路 · other")).not.toContain("额外尝试");
  expect(detail.textContent).toContain("其中 1 次额外尝试 · 参考 $0.07 · 折算 $0.06（已含在线路用量中）");
  fireEvent.click(screen.getByText("Admin"));
  expect(line("备用线路 · admin-backup")).toContain("2 次请求 · 请求前跳过 1 条冷却线路");
});

it("does not infer deltas from incomplete records, missing tokens, a partial bill or a historical projection", () => {
  const incomplete = { ...now, incomplete: true };
  const page = render(<FollowupUsage {...props} items={[{ ...item, roles: [{ ...role, actual: incomplete }] }]} />);
  const detail = openRole();
  expect(detail.textContent).not.toMatch(/比上次|上次交付 →|增加|减少/);
  expect(screen.getByText("协议重试 · new").parentElement?.textContent).not.toContain("$");
  const partial: Activity = { ...activity, previous: { ...previous, input_tokens: null, cache_read_tokens: null,
    billing: "partial", matched_attempts: 1 }, extra: { ...cost(1, .95, .98), matched_attempts: 0 } };
  page.rerender(<FollowupUsage {...props} cached={false} items={[{ ...item, roles: [{ ...role, activity: partial }] }]} />);
  expect(detail.textContent).toContain("请求 2 → 5");
  expect(detail.textContent).not.toMatch(/每次请求平均|缓存读取 0 →|增加|减少|\$0\.95|\$0\.98/);
  page.rerender(<FollowupUsage {...props} billing={false} items={[{ ...item, roles: [{ ...role,
    activity: { ...activity, previous: null } }] }]} />);
  expect(detail.textContent).not.toMatch(/比上次|上次交付 →|折算|实省/);
});

it("opens only the exact collaboration trigger and retains both turn and original delivery receipts", () => {
  const navigation = { team, open: vi.fn(), openTunnel: vi.fn() };
  render(<FollowupUsage {...props} navigation={navigation} />);
  openRole();
  const source = screen.getByRole("button", { name: "查看与主笔的协作 · 交叉审稿" });
  expect(source.parentElement?.textContent).toContain("临时协作");
  fireEvent.click(source);
  expect(navigation.openTunnel).toHaveBeenCalledExactlyOnceWith(channel.id, invite.id);
  expect(navigation.open).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "上次交付回执" }));
  fireEvent.click(screen.getByRole("button", { name: "本次第 2 轮回执" }));
  expect(navigation.open.mock.calls).toEqual([
    [{ session: "s1", agent: "editor", turn: "draft", kind: "previous" }],
    [{ session: "s1", agent: "editor", turn: "review", kind: "current" }],
  ]);
});

it("drops stale and ambiguous collaboration links while retaining the read-only history", () => {
  const renderFor = (current: Team) =>
    <FollowupUsage {...props} navigation={{ team: current, open: vi.fn(), openTunnel: vi.fn() }} />;
  const page = render(renderFor(team));
  const detail = openRole();
  expect(detail.textContent).toContain("查看与主笔的协作");
  for (const stale of [
    { ...team, agents: [editor, { ...peer, session_id: "new-peer" }] },
    { ...team, agents: [{ ...editor, session_id: "new-editor" }, peer] },
    { ...team, followups: [{ ...plan, id: "other" }] },
    { ...team, tunnels: [channel, channel] },
    { ...team, tunnels: [{ ...channel, participants: ["someone", editor.id] }] },
    { ...team, tunnels: [{ ...channel, messages: [invite, invite] }] },
    { ...team, tunnels: [{ ...channel, messages: [{ ...invite, session_id: "another" }] }] },
    { ...team, tunnels: [{ ...channel, messages: [{ ...invite, turn_id: "prior" }] }] },
    { ...team, tunnels: [{ ...channel, messages: [{ ...invite, kind: "notice" as const }] }] },
    { ...team, tunnels: [{ ...channel, messages: [{ ...invite, expects_reply: false }] }] },
    { ...team, tunnels: [{ ...channel, messages: [{ ...invite, id: "request-2" }] }] },
    { ...team, tunnels: [{ ...channel, messages: [{ ...invite, to: peer.id, from: editor.id }] }] },
  ]) {
    page.rerender(renderFor(stale));
    expect(detail.textContent).not.toContain("查看与主笔的协作");
    expect(detail.textContent).toContain("临时协作");
  }
});
