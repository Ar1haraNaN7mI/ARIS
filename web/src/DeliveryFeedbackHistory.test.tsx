import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import DeliveryFeedbackHistory from "./DeliveryFeedbackHistory";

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
