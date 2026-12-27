import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { TeamDelivery } from "./TeamDelivery";
import { DeliveryDependencies, type DeliveryFocus } from "./DeliveryDependencies";
import { useTeams } from "./useTeams";
import { useDeliveryImpact, type DeliveryImpact } from "./useDeliveryImpact";
import type { KeiConfig, Team, TeamAgent } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const project = { workspace: "/project", token: "local" };
const config: KeiConfig = {
  configured: true, base_url: "https://kei.test/v1",
  profiles: [{ id: "kei", name: "Codex", model: "default", family: "gpt" }],
  profile_status: { kei: { state: "ready", key_source: "gateway", model: "resolved-model" } },
};
function agent(id: string, name: string, depends_on: string[] = []): TeamAgent {
  return { id, name, role: "", prompt: "", status: "completed", profile_id: "kei",
    depends_on, files: [id + ".md"], session_id: "s-" + id, run_id: "r-" + id };
}
const team: Team = {
  id: "team", name: "发布", goal: "调研与发布", status: "completed", created_at: "", events: [], handoffs: [], files: [], checkpoints: [],
  agents: [agent("source", "调研"), agent("copy", "文案", ["source"]), agent("review", "审查"),
    { ...agent("final", "汇总", ["copy", "review"]), delivery: "final" }],
};
const delivery = { agent_id: "final", session_id: "s-final", run_id: "r-final", stale: false, status: "completed",
  text: "交付正文", artifacts: [], sources: [], tunnel_ids: [] };
function plan(): DeliveryImpact {
  return {
    workspace: project.workspace, team_id: team.id, revision: "plan-version", waves: [["copy", "review"], ["final"]],
    lanes: team.agents.map(({ id, session_id, run_id, depends_on, files }) => ({
      agent_id: id, session_id: session_id!, run_id, depends_on, files,
      status: id === "source" ? "current" : "affected",
      reasons: id === "source" ? [] : id === "copy" ? [{ kind: "source_updated", source_id: "source", before: "old", after: "new" }]
        : id === "review" ? [{ kind: "discussion_changed" }] : [{ kind: "upstream_affected", source_id: "copy" }],
    })),
  };
}
const refreshAffected = vi.fn(async (_id: string, _revision: string) => team);
const open = vi.fn();
const state = { config, busy: false, refreshAffected };
function Final({ value = team, busy = false }: { value?: Team; busy?: boolean }) {
  const impact = useDeliveryImpact(value, project, { ...state, busy }, open);
  return <TeamDelivery {...project} impact={impact} team={value} onOpenTunnel={vi.fn()} />;
}
function respond(impact = plan(), draft = delivery) {
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "teams/impact") return { impact };
    if (method === "teams/deliverable") return { delivery: draft };
    throw Error(method);
  });
}
const calls = (method: string) => vi.mocked(rpc).mock.calls.filter(call => call[1] === method);
const update = () => screen.queryByRole("button", { name: "只更新受影响角色" });
afterEach(() => { cleanup(); vi.clearAllMocks(); });

it("marks only the affected role reached from this exact KEI delivery receipt", async () => {
  const focus = { team: team.id, revision: "plan-version", agent: "final", session: "s-final" };
  function Details({ source }: { source?: DeliveryFocus }) {
    const controls = useDeliveryImpact(team, project, state, open);
    return controls && <DeliveryDependencies controls={controls} focus={source} />;
  }
  respond();
  const view = render(<Details source={focus} />);
  const row = (await screen.findByText("本次复核")).closest("li");
  expect(row?.getAttribute("aria-current")).toBe("true");
  expect(row?.textContent).toContain("汇总");
  expect(screen.getByRole("button", { name: "打开汇总的对话" }).closest("li")).toBe(row);
  for (const change of [{ team: "other" }, { session: "s-other" }, { revision: "new" },
    { agent: "copy" }, { agent: "source", session: "s-source" }]) {
    view.rerender(<Details source={{ ...focus, ...change }} />);
    expect(screen.queryByText("本次复核")).toBeNull();
  }
  view.rerender(<Details />);
  expect(screen.queryByText("本次复核")).toBeNull();
  expect(calls("teams/impact")).toHaveLength(1);
  expect(refreshAffected).not.toHaveBeenCalled();
});

it("opens the exact prior note only on demand and keeps commands scoped to the reviewed team", async () => {
  const report = plan();
  const old = "2026-12-22T09:00:00.123456Z";
  report.lanes[1].reasons = [{ kind: "memory_updated", memory_id: "scope", relation: "cited",
    version: 2, current_version: 5, before: old, after: "2026-12-23T09:00:00Z" }];
  report.lanes[2].reasons = [{ kind: "memory_merged", memory_id: "shipping", relation: "searched",
    version: 1, current_version: 3, before: old }];
  respond(report);
  render(<Final />);
  await screen.findByText("回答明确引用 ·");
  expect(screen.getByText(/主动检索命中/)).toBeTruthy();
  expect(screen.getByText(/v2 → v5/)).toBeTruthy();
  expect(calls("projectMemory/resolveReferences")).toHaveLength(0);
  vi.mocked(rpc).mockResolvedValueOnce({workspace: project.workspace, references: [
    { id: "scope", updated_at: old, version: 2, title: "运量口径", content: "按签收日计算", current: false },
  ]});
  fireEvent.click(screen.getByRole("button", { name: /项目记忆 · 明确引用 1\/1/ }));
  await screen.findByText("按签收日计算");
  expect(calls("projectMemory/resolveReferences")[0][2]).toEqual({ references: [{ id: "scope", updated_at: old }] });
  expect(refreshAffected).not.toHaveBeenCalled();
  fireEvent.click(update()!);
  expect(refreshAffected).toHaveBeenCalledExactlyOnceWith(team.id, report.revision);
});

it("keeps a readable final and no automatic work for a note that was only provided", async () => {
  const report = plan();
  report.waves = [];
  for (const lane of report.lanes) { lane.status = "current"; lane.reasons = []; }
  report.lanes[3].reasons = [{ kind: "memory_provided", relation: "provided", version: 1, current_version: 2 }];
  respond(report);
  render(<Final />);
  await screen.findByText("交付正文");
  fireEvent.click(screen.getByRole("button", { name: /交付依赖.*记忆变动提醒/ }));
  expect(screen.getByText("仅提醒")).toBeTruthy();
  expect(screen.getByText(/仅系统提供，供核对/)).toBeTruthy();
  expect(update()).toBeNull();
  expect(refreshAffected).not.toHaveBeenCalled();
});

it.each([
  ["memory_deleted", "记忆已删除"], ["memory_conflict", "记忆有冲突"],
  ["memory_expired", "记忆可能过期"], ["memory_unavailable", "请核对记忆版本"],
] as const)("does not present an unresolved %s as an up-to-date publication", async (kind, label) => {
  const report = plan();
  report.waves = [];
  for (const lane of report.lanes) { lane.status = "current"; lane.reasons = []; }
  report.lanes[3].status = "unverified";
  report.lanes[3].reasons = [{ kind, relation: "cited", memory_id: "scope", version: 2 }];
  respond(report);
  render(<Final />);
  await screen.findByText(new RegExp(label));
  expect(screen.queryByText("交付正文")).toBeNull();
  expect(update()).toBeNull();
});

it("withholds an indirectly outdated final, shows the actual model, sources and parallel batches, and submits once", async () => {
  respond();
  render(<Final />);
  await screen.findByText("第 1 批 · 可并行");
  expect(screen.queryByText("交付正文")).toBeNull();
  expect(screen.queryByText("复制正文")).toBeNull();
  expect(screen.getByText("第 2 批")).toBeTruthy();
  expect(screen.getByText("负责 · source.md")).toBeTruthy();
  expect(screen.getByText("负责 · final.md")).toBeTruthy();
  expect(screen.getAllByText("resolved-model")).toHaveLength(4);
  expect(screen.getByTitle("old → new").textContent).toContain("调研 · 交付已更新");
  expect(screen.getByText("协作结论有变化")).toBeTruthy();
  expect(screen.getByText(/先保存文件快照/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "打开调研的对话" }));
  expect(open).toHaveBeenCalledWith("source");
  const button = update()!;
  fireEvent.click(button);
  fireEvent.click(button);
  await screen.findByText("更新已启动");
  expect(refreshAffected).toHaveBeenCalledExactlyOnceWith(team.id, "plan-version");
  expect(update()).toBeNull();
});

it("reads public prices only on request and revokes the estimate when the user rechecks delivery dependencies", async () => {
  respond();
  render(<Final />);
  const estimate = await screen.findByRole("button", { name: "预估用量与费用" });
  expect(calls("teams/estimateRefresh")).toHaveLength(0);
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(() => {}));
  fireEvent.click(estimate);
  const [token, , params, signal] = calls("teams/estimateRefresh")[0];
  expect(token).toBe(project.token);
  expect(params).toEqual({ id: team.id, revision: "plan-version", with_billing: false });
  fireEvent.click(screen.getByRole("button", { name: "重新核对交付依赖" }));
  await screen.findByRole("button", { name: "预估用量与费用" });
  expect(signal?.aborted).toBe(true);
  expect(calls("teams/estimateRefresh")).toHaveLength(1);
  expect(refreshAffected).not.toHaveBeenCalled();
});

it("hides a retained publication with an older run and keeps the owner reachable while local edits block refresh", async () => {
  const report = plan();
  report.lanes[0].reasons = [{ kind: "file_changed", path: "source.md" }];
  report.blocked = "请由调研角色先核对手动修改并重新发布。";
  respond(report, { ...delivery, stale: true, run_id: "prior" });
  render(<Final />);
  await screen.findByText(report.blocked);
  expect(screen.getByText(/本地文件有改动/)).toBeTruthy();
  expect(screen.getByText(/最终稿已过期/)).toBeTruthy();
  expect(screen.queryByText("交付正文")).toBeNull();
  expect(screen.queryByRole("button", { name: "预估用量与费用" })).toBeNull();
  expect(update()).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "打开调研的对话" }));
  expect(open).toHaveBeenCalledWith("source");
});

it("keeps an unverified final out of the publish view while linking to the author's conversation", async () => {
  const report = plan();
  report.waves.pop();
  report.lanes[3].status = "unverified";
  report.lanes[3].reasons = [{ kind: "source_unavailable", source_id: "review" }];
  respond(report);
  render(<Final />);
  await screen.findByText("最终稿的依据尚未核实。");
  expect(screen.queryByText("交付正文")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看汇总会话" }));
  expect(open).toHaveBeenCalledWith("final");
});

it("reads once per visible snapshot and rechecks the report and final together on demand", async () => {
  const report = plan();
  report.waves = [];
  for (const lane of report.lanes) { lane.status = "current"; lane.reasons = [{ kind: "new_version" }]; }
  respond(report);
  const view = render(<Final />);
  await screen.findByText("交付正文");
  expect(update()).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /交付依赖.*交付一致/ }));
  expect(screen.queryByRole("button", { name: "预估用量与费用" })).toBeNull();
  expect(screen.getAllByText("回执已更新，内容相同")).toHaveLength(4);
  view.rerender(<Final value={{ ...team, name: "改名", events: [{ at: "new", kind: "review", message: "" }] }} />);
  expect(calls("teams/impact")).toHaveLength(1);
  respond();
  fireEvent.click(screen.getByRole("button", { name: "重新核对交付依赖" }));
  await screen.findByText("第 2 批");
  expect(screen.queryByText("交付正文")).toBeNull();
  expect(calls("teams/impact")).toHaveLength(2);
  expect(calls("teams/deliverable")).toHaveLength(2);
});

it.each(["workspace", "team", "session", "run", "unknown role", "duplicate role"])("rejects a mismatched %s", async field => {
  const report = plan();
  if (field === "workspace") report.workspace = "/elsewhere";
  if (field === "team") report.team_id = "other";
  if (field === "session") report.lanes[0].session_id = "old";
  if (field === "run") report.lanes[0].run_id = "old";
  if (field === "unknown role") report.waves.push(["phantom"]);
  if (field === "duplicate role") report.waves.push(["copy"]);
  respond(report);
  render(<Final />);
  expect((await screen.findByRole("alert")).textContent).toContain("和当前会话不一致");
  expect(screen.queryByText("交付正文")).toBeNull();
  expect(update()).toBeNull();
});

it("revokes a previous project's submit callback and aborts its outstanding read", async () => {
  respond();
  const view = renderHook(p => useDeliveryImpact(team, p, state, open), { initialProps: project });
  await waitFor(() => expect(view.result.current?.canRefresh).toBe(true));
  const old = view.result.current!;
  let finish!: (result: unknown) => void;
  vi.mocked(rpc).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  view.rerender({ workspace: "/other", token: "other" });
  expect(view.result.current?.report).toBeUndefined();
  await act(() => old.submit());
  expect(refreshAffected).not.toHaveBeenCalled();
  view.rerender(project);
  expect(calls("teams/impact")[1][3]?.aborted).toBe(true);
  await act(async () => { finish({ impact: { ...plan(), revision: "late" } }); });
  expect(view.result.current?.report?.revision).toBe("plan-version");
});

it("invalidates the preview on KEI re-import and keeps roles with unavailable bindings out of dispatch", async () => {
  respond();
  const view = renderHook((cfg: KeiConfig) => useDeliveryImpact(team, project, { ...state, config: cfg }, open),
    { initialProps: { ...config, revision: "kei-1" } });
  await waitFor(() => expect(view.result.current?.canRefresh).toBe(true));
  const previous = view.result.current!;
  respond({ ...plan(), revision: "next" });
  view.rerender({ ...config, revision: "kei-2", profile_status: { kei: { state: "missing_key", key_source: "profile" } } });
  await act(() => previous.submit());
  expect(calls("teams/impact")).toHaveLength(2);
  expect(view.result.current?.report?.revision).toBe("next");
  expect(view.result.current?.blocked).toContain("KEI API");
  expect(view.result.current?.canRefresh).toBe(false);
  expect(refreshAffected).not.toHaveBeenCalled();
});

it("requires a fresh preview after a revision conflict and never checks files during execution", async () => {
  respond();
  const view = render(<Final value={{ ...team, status: "running" }} />);
  expect(vi.mocked(rpc)).not.toHaveBeenCalled();
  view.rerender(<Final busy />);
  await screen.findByText("第 2 批");
  expect(update()?.hasAttribute("disabled")).toBe(true);
  view.rerender(<Final />);
  refreshAffected.mockRejectedValueOnce(new Error("文件版本已变化"));
  fireEvent.click(update()!);
  await screen.findByText("文件版本已变化");
  expect(update()).toBeNull();
  respond({ ...plan(), revision: "next" });
  fireEvent.click(screen.getByRole("button", { name: "重新核对交付依赖" }));
  await screen.findByText("第 2 批");
  fireEvent.click(update()!);
  await screen.findByText("更新已启动");
  expect(refreshAffected).toHaveBeenLastCalledWith(team.id, "next");
});

it("sends just the verified revision to ARIS and preserves a later conversation selection", async () => {
  let finish!: (result: unknown) => void;
  let latest = team;
  vi.mocked(rpc).mockImplementation(async (_token, method) => {
    if (method === "teams/list") return { teams: [latest, { ...team, id: "other" }] };
    if (method === "kei/config") return config;
    if (method === "teams/refreshAffected") return new Promise(resolve => { finish = resolve; });
    throw Error(method);
  });
  const { result } = renderHook(() => useTeams(project.token));
  await waitFor(() => expect(result.current.teams).toHaveLength(2));
  act(() => result.current.select(team.id));
  act(() => { void result.current.refreshAffected(team.id, "verified"); });
  expect(result.current.busy).toBe(true);
  act(() => result.current.select("other"));
  latest = { ...team, status: "running" };
  await act(async () => { finish({ accepted: true, team: latest }); });
  expect(calls("teams/refreshAffected")).toEqual([[project.token, "teams/refreshAffected", { id: team.id, revision: "verified" }]]);
  expect(result.current.teams[0].status).toBe("running");
  expect(result.current.selectedId).toBe("other");
});
