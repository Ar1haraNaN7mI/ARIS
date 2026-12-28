import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { GroupedTurnUsage } from "./GroupedTurnUsage";
import { GroupedTurnReceipts } from "./GroupedTurnReceipts";
import type { Reading } from "./editionUsageModel";

vi.mock("./api", async original => ({ ...await original<typeof import("./api")>(), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });
const mock = vi.mocked(rpc);
const turn = { session_id: "member", turn_id: "write", key: "member/write", who: "财务 · 编辑",
  actions: new Set(["提交"]), messages: 1 };
const workspace = "/monthly";
const time = "2026-11-19T00:00:00Z";
const reading: Reading = {
  models: ["codex"], cached: false, billing: false, totals: {
    turns: 1, calls: 1, attempts: 1, input_tokens: 50, output_tokens: 3, cache_read_tokens: 10,
    priced_attempts: 0, low_usd: null, high_usd: null, billing: "off", incomplete: false, matched_attempts: 0, billed_usd: null,
  },
};
const request = {
  type: "model_receipt", at: time, id: "one", turn_id: "write",
  receipt: { stage: "worker", route: "primary", status: "success", call_id: "request", attempt: 1, elapsed_ms: 45,
    assigned_model: "codex", kei_gateway: true, kei_request_id: "log-22",
    usage: { model: "reported", requested_model: "codex", reported_model: "reported", request_id: "log-22",
      protocol: "responses", input_tokens: 50, output_tokens: 3, cache_read_tokens: 10 } },
};
const session = { id: turn.session_id, cwd: workspace, events: [request,
  { id: "private", type: "assistant_message", at: time, text: "未关联内容" }] };
const props = { token: "local", workspace, turn, reading, disabled: false };
const click = () => fireEvent.click(screen.getByRole("button", { name: "查看请求回执" }));

it("shows verified requested and reported models with just the local KEI link for the selected turn", async () => {
  mock.mockResolvedValueOnce({ workspace, session_id: turn.session_id, turn_id: turn.turn_id, team_id: null,
    with_billing: false, prices_at: null, price_refresh_failed: false, totals: reading.totals,
    lanes: [{ stage: "worker", agent_id: null, session_id: turn.session_id, models: reading.models, totals: reading.totals }] })
    .mockResolvedValueOnce({ session });
  render(<GroupedTurnUsage workspace={workspace} token="local" label="投稿用量" turns={[turn]}
    description="仅统计本稿。" incomplete={false} />);
  fireEvent.click(screen.getByText("投稿用量"));
  const detail = (await screen.findByText(/财务 · 编辑 · 提交/)).closest("details")!;
  fireEvent.click(detail.querySelector("summary")!);
  expect(mock).toHaveBeenCalledTimes(1);
  click();
  const link = await within(detail).findByRole<HTMLAnchorElement>("link", { name: "查看 KEI 日志" });
  expect(new URL(link.href).searchParams.get("requestId")).toBe("log-22");
  expect(within(detail).getByText("与请求不同")).toBeTruthy();
  expect(detail.textContent).not.toContain("未关联内容");
  expect(mock).toHaveBeenCalledTimes(2);
  expect(mock).toHaveBeenLastCalledWith("local", "sessions/get", { id: "member" }, expect.any(AbortSignal));
});

it("suppresses inconsistent turns and cancels a late retry when the selected project changes", async () => {
  let finish!: (value: unknown) => void;
  mock.mockResolvedValueOnce({ session: { ...session, archived: true } })
    .mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const page = render(<GroupedTurnReceipts {...props} />);
  click();
  await screen.findByRole("alert");
  expect(screen.queryByRole("link")).toBeNull();
  fireEvent.click(screen.getByText("重试"));
  const signal = mock.mock.calls[1][3]!;
  page.rerender(<GroupedTurnReceipts {...props} workspace="/other" />);
  expect(signal.aborted).toBe(true);
  await act(async () => finish({ session }));
  expect(screen.queryByRole("link")).toBeNull();
  expect(screen.queryByText("reported")).toBeNull();
});
