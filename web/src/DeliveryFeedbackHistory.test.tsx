import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import DeliveryFeedbackHistory from "./DeliveryFeedbackHistory";
import { KeiRouting } from "./KeiRouting";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const note = {
  team_name: "市场调研", team_id: "team", agent_id: "writer", agent_name: "作者", run_id: "run",
  token: "a", model: "kei-writer", category: "writing", rating: "adopted", rated_at: "2026-12-01T00:00:00Z",
};
const other = { ...note, model: "kei-audit", agent_name: "审稿", agent_id: "audit", run_id: "run2",
  token: "b", category: "review", rating: "revise" };
const data = { workspace: "/papers", enabled: false, records: [note, other] };
const props = { token: "token", workspace: data.workspace, onChanged: vi.fn() };
const open = () => fireEvent.click(screen.getByRole("button", { name: "本项目交付评价" }));

const setup = () => render(<KeiRouting token="project" busy={false} saved={{
  base_url: "https://example.invalid", configured: true,
  profiles: [{ id: "p", name: "主笔", model: note.model, family: "gpt" }],
}} />);
const routing = (count: number, price?: number) => ({
  workspace: data.workspace, learning_enabled: true, profiles: { p: { model: note.model, history: {},
    collaborations: count ? [{ category: "writing", inputs: [{ category: "research", model: "source" }],
      adopted: count, revise: 0, efficiency: {
        samples: count, median_ms: 6040, median_requests: 3, median_cost_microusd: price,
      } }] : [],
  } },
});
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));

it.each([["刷新本地记录", "kei/routing"], ["刷新 KEI 公开价", "kei/routing/prices"]])(
  "%s updates open history with the comparison and preserves both filters", async (label, method) => {
    const vote = (price?: number) => ({ ...note, efficiency: {
      samples: 1, median_ms: 6040, median_requests: 3, median_cost_microusd: price,
    } });
    const withdrawn = { ...vote(150), token: "outdated", agent_name: "作者旧稿", run_id: "before" };
    vi.mocked(rpc).mockResolvedValueOnce(routing(2, 150))
      .mockResolvedValueOnce({ ...data, enabled: true, records: [vote(150), withdrawn, other] })
      .mockResolvedValueOnce(routing(1))
      .mockResolvedValueOnce({ ...data, enabled: true, records: [vote(), other] });
    setup();
    click("派工参考");
    fireEvent.click(await screen.findByText(/对比搭档/));
    expect(rpc).toHaveBeenCalledTimes(1);
    open();
    await screen.findByText("市场调研 · 作者旧稿");
    expect(screen.getAllByText("整轮估价 $0.00015")).toHaveLength(3);
    fireEvent.change(screen.getByLabelText("筛选交付评价"), { target: { value: "adopted" } });
    fireEvent.change(screen.getByLabelText("搜索交付评价"), { target: { value: "作者" } });
    click(label);
    await screen.findByText(/显示 1 \/ 2/);
    expect(screen.getByDisplayValue("作者")).toBeTruthy();
    expect(screen.getByDisplayValue("已采纳")).toBeTruthy();
    expect(screen.queryByText("市场调研 · 作者旧稿")).toBeNull();
    expect(screen.queryByText(/\$0.00015/)).toBeNull();
    expect(screen.getAllByText("整轮估价暂缺")).toHaveLength(2);
    expect(vi.mocked(rpc).mock.calls.map(([, name]) => name)).toEqual([
      "kei/routing", "teams/feedbackHistory", method, "teams/feedbackHistory",
    ]);
  }
);

it("keeps the post-withdrawal list without another read when the summary catches up", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(routing(1))
    .mockResolvedValueOnce({ ...data, enabled: true, records: [note] })
    .mockResolvedValueOnce({ ...data, enabled: true, records: [] })
    .mockResolvedValueOnce(routing(0));
  setup();
  click("派工参考");
  await screen.findByText(/对比搭档/);
  open();
  fireEvent.click(await screen.findByRole("button", { name: /撤销评价 · 市场调研 · 作者/ }));
  await screen.findByText(/已撤销评价.*还没有交付评价/);
  expect(screen.queryByText(/对比搭档/)).toBeNull();
  expect(vi.mocked(rpc).mock.calls.map(([, name, params]) => [name, params])).toEqual([
    ["kei/routing", {}], ["teams/feedbackHistory", { workspace: data.workspace }],
    ["teams/feedbackHistory", { workspace: data.workspace, forget: note.token }], ["kei/routing", {}],
  ]);
});

it("shows only a single round, keeping filters when fresh KEI prices are available", async () => {
  const record = (price?: number) => ({ ...note, inputs: [{ category: "analysis", model: "source" }],
    efficiency: { samples: 1, median_ms: 1580, median_requests: 2, median_tokens: 3570, median_cost_microusd: price } });
  const report = (price?: number) => ({ ...data, enabled: true, records: [
    record(price), { ...other, efficiency: { ...record().efficiency, samples: 2 } },
  ] });
  vi.mocked(rpc).mockResolvedValueOnce(report(87002)).mockResolvedValueOnce(report());
  const view = render(<DeliveryFeedbackHistory {...props} historyRevision={1} />);
  open();
  await screen.findByText("本轮交付 · 含工具耗时");
  expect(screen.getByText("耗时 1.58 秒")).toBeTruthy();
  expect(screen.getByText("2 次请求")).toBeTruthy();
  expect(screen.getByText("3,570 Token")).toBeTruthy();
  expect(screen.getByText("整轮估价 $0.087002")).toBeTruthy();
  expect(screen.queryByText(/中位数|样本未满/)).toBeNull();
  fireEvent.change(screen.getByLabelText("搜索交付评价"), { target: { value: "作者" } });
  view.rerender(<DeliveryFeedbackHistory {...props} historyRevision={2} />);
  await screen.findByText("整轮估价暂缺");
  expect(screen.queryByText(/\$0.087002/)).toBeNull();
  expect(screen.queryByText("市场调研 · 审稿")).toBeNull();
  expect(screen.getByText(/显示 1 \/ 2/)).toBeTruthy();
  expect(vi.mocked(rpc).mock.calls.map(([, m]) => m)).toEqual(["teams/feedbackHistory", "teams/feedbackHistory"]);
});

it("defers local repricing until an in-flight withdrawal completes", async () => {
  const after = { ...data, records: [other] };
  let finish!: (result: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(data)
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(after);
  const view = render(<DeliveryFeedbackHistory {...props} historyRevision={0} />);
  open();
  fireEvent.click(await screen.findByRole("button", { name: /撤销评价 · 市场调研 · 作者/ }));
  view.rerender(<DeliveryFeedbackHistory {...props} historyRevision={1} />);
  expect(rpc).toHaveBeenCalledTimes(2);
  await act(async () => finish(after));
  expect(vi.mocked(rpc).mock.calls.map(([, , p]) => p)).toEqual([
    { workspace: "/papers" }, { workspace: "/papers", forget: "a" }, { workspace: "/papers" },
  ]);
  expect(screen.queryByText("市场调研 · 作者")).toBeNull();
  expect(props.onChanged).toHaveBeenCalledTimes(1);
});

it("searches stored direct partners without inventing input labels for legacy records", async () => {
  const withPartner = { ...note, inputs: [{ model: "source", category: "analysis" }] };
  vi.mocked(rpc).mockResolvedValueOnce({ ...data, records: [withPartner, other] });
  render(<DeliveryFeedbackHistory {...props} />);
  open();
  await screen.findByText("直接上游 · 分析 source");
  expect(screen.getAllByText(/直接上游/)).toHaveLength(1);
  fireEvent.change(screen.getByLabelText("搜索交付评价"), { target: { value: "分析 SOURCE 作者" } });
  expect(screen.getByText("市场调研 · 作者")).toBeTruthy();
  expect(screen.queryByText("市场调研 · 审稿")).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("reads only on request and revokes an exact filtered vote even after learning was disabled", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(data).mockResolvedValueOnce({ ...data, records: [other] });
  render(<DeliveryFeedbackHistory {...props} />);
  expect(rpc).not.toHaveBeenCalled();
  open();
  await screen.findByText(/显示 2 \/ 2/);
  expect(rpc).toHaveBeenCalledWith("token", "teams/feedbackHistory", { workspace: "/papers" }, expect.any(AbortSignal));
  fireEvent.change(screen.getByLabelText("筛选交付评价"), { target: { value: "revise" } });
  expect(screen.queryByText("市场调研 · 作者")).toBeNull();
  expect(screen.getByText("市场调研 · 审稿")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("筛选交付评价"), { target: { value: "" } });
  fireEvent.change(screen.getByLabelText("搜索交付评价"), { target: { value: "市场 KEI-writer" } });
  expect(screen.getByText(/显示 1 \/ 2/)).toBeTruthy();
  expect(rpc).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: /撤销评价 · 市场调研 · 作者/ }));
  await screen.findByText(/已撤销评价/);
  expect(rpc).toHaveBeenLastCalledWith("token", "teams/feedbackHistory", { workspace: "/papers", forget: "a" }, expect.any(AbortSignal));
  expect(screen.queryByText("市场调研 · 作者")).toBeNull();
  expect(props.onChanged).toHaveBeenCalledTimes(1);
});

it.each([{ ...data, workspace: "/other" }, { ...data, records: [note, note] }])("rejects mismatched or duplicate records", async invalid => {
  vi.mocked(rpc).mockResolvedValueOnce(invalid);
  render(<DeliveryFeedbackHistory {...props} />);
  open();
  await screen.findByRole("alert");
  expect(screen.queryByText("市场调研 · 作者")).toBeNull();
  expect(screen.queryByRole("button", { name: /撤销评价/ })).toBeNull();
});

it("does not acknowledge a stale withdrawal and reloads after conflicts", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(data).mockResolvedValueOnce(data)
    .mockResolvedValueOnce({ ...data, records: [] });
  render(<DeliveryFeedbackHistory {...props} />);
  open();
  fireEvent.click(await screen.findByRole("button", { name: /撤销评价 · 市场调研 · 作者/ }));
  await screen.findByRole("alert");
  expect(props.onChanged).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "刷新交付评价" }));
  await screen.findByText(/还没有交付评价/);
});

it("discards a late reply on switching to a different project", async () => {
  let resolve!: (value: typeof data) => void;
  vi.mocked(rpc).mockReturnValueOnce(new Promise(done => { resolve = done; }));
  const view = render(<DeliveryFeedbackHistory {...props} />);
  open();
  view.rerender(<DeliveryFeedbackHistory {...props} workspace="/new" />);
  await act(async () => resolve(data));
  expect(screen.queryByText(/市场调研/)).toBeNull();
  expect(screen.getByText("本项目交付评价").getAttribute("aria-expanded")).toBe("false");
});
