import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { acceptedTeams, loadReviewPlan, type PlanTeam, type ReviewPlan, type SelectedCheck } from "./reviewPlan";

vi.mock("../api", () => ({ rpc: vi.fn() }));
afterEach(() => { vi.resetAllMocks(); });

const workspace = "/reports";
const pointer = { id: "east", version: 3, updated_at: "2026-12-01T03:00:00.000000008Z",
  reviewed_at: "2026-12-01T04:01:02.000000009Z", check_id: "D1" };
const source: SelectedCheck = {
  title: "月报规则", request: { pointer, expected_sequence: 2 },
  check: { id: "D1", kind: "delivery", role: "编辑", conversation: "财务", agent_id: "writer", files: ["a.csv"],
    relation: "direct", versions: [1, 2], reason: "基准日变更", action: "更新表 1" },
};
const answer: SelectedCheck = {
  title: source.title, request: { pointer: { ...pointer, check_id: "A1" }, expected_sequence: 1 },
  check: { id: "A1", kind: "answer", role: "助手", conversation: "核对月报", files: [], relation: "cited", versions: [2],
    reason: "原回答沿用上月口径", action: "核对第二段" },
};
const role = { agent_id: "writer", name: "编辑", session_id: "w", files: ["a.csv"] };
const team: PlanTeam = { team_id: "beta", revision: "revision-1", name: "财务", roles: [
  { agent_id: "review", name: "编辑", session_id: "reader", files: [] }, role,
] };
const ready = { ...source, team_id: team.team_id, unavailable: null };
const plan: ReviewPlan = { workspace, generated_at: "2026-12-01T04:01:03Z", incomplete: false, items: [ready], teams: [team] };
const load = (selected = [source], signal = new AbortController().signal) =>
  loadReviewPlan("token", workspace, selected, signal);

it("sends only receipt pointers and groups executable deliveries by team, retaining additional roles and source order", async () => {
  const extra: SelectedCheck = { ...source, request: { ...source.request, pointer: { ...pointer, id: "west" } } };
  const row: SelectedCheck = { ...source, request: { ...source.request, pointer: { ...pointer, check_id: "D2" } },
    check: { ...source.check, id: "D2", relation: "downstream" } };
  const blocked: SelectedCheck = { ...row, request: { ...row.request, pointer: { ...pointer, check_id: "D3" } },
    check: { ...row.check, id: "D3" } };
  const second = { ...team, team_id: "alpha", revision: "revision-2", roles: [{ ...role, session_id: "writer-2" }] };
  const selected = [source, answer, row, extra, blocked];
  const host = { ...plan, incomplete: true, teams: [team, second], items: [
    ready, { ...answer, team_id: null, unavailable: null }, { ...row, team_id: second.team_id },
    { ...extra, team_id: team.team_id }, { ...blocked, unavailable: "等待补充" },
  ] };
  vi.mocked(rpc).mockResolvedValueOnce(host);
  const result = await load(selected.map(item => ({ ...item, query: "私密搜索", request: { ...item.request,
    note: "仅限本地的备注", pointer: { ...item.request.pointer, model: "本地模型" } } })));
  expect(rpc).toHaveBeenCalledExactlyOnceWith("token", "projectMemory/reviewPlan",
    { accepted: selected.map(item => item.request) }, expect.any(AbortSignal));
  expect(result).toEqual(host);
  expect(acceptedTeams(result)).toEqual([
    { team_id: "beta", requests: [source.request, extra.request] },
    { team_id: "alpha", requests: [row.request] },
  ]);
});

it("keeps answers and unavailable recommendations out of dispatch", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...plan, teams: [], items: [
    { ...answer, team_id: null }, { ...source, team_id: null, unavailable: "交付已变更" },
  ] });
  const result = await load([answer, source]);
  expect(result.items[1].unavailable).toBe("交付已变更");
  expect(acceptedTeams(result)).toEqual([]);
});

it("rejects invalid selections without issuing a local scan", async () => {
  const changed = { ...answer, request: { ...answer.request, pointer: { ...answer.request.pointer, version: 4 } } };
  for (const rows of [[], [source, source], [source, changed],
    [{ ...source, request: { ...source.request, expected_sequence: 0 } }],
    [{ ...source, request: { ...source.request, pointer: { ...pointer, check_id: "D3" } } }],
    [{ ...answer, check: { ...answer.check, id: "D1" }, request: source.request }],
    [{ ...source, check: { ...source.check, agent_id: undefined } }],
    [{ ...source, check: { ...source.check, versions: [pointer.version] } }],
  ]) await expect(load(rows)).rejects.toThrow(/复核计划/);
  expect(rpc).not.toHaveBeenCalled();
});

it("rejects substituted receipts, changed text, wrong projects and ambiguous team rosters", async () => {
  const swapped = (patch: Partial<typeof pointer>) => ({
    request: { ...source.request, pointer: { ...pointer, ...patch } },
  });
  const bad = [
    { workspace: "/other" }, { generated_at: "invalid" }, { incomplete: null },
    { items: [] }, { items: [ready, ready] }, { teams: [] }, { teams: [team, team] },
    { teams: [team, { ...team, team_id: "another" }] },
    ...[
      swapped({ id: "another" }), swapped({ updated_at: "2026-12-01T03:00:00.000000007Z" }),
      swapped({ reviewed_at: "2026-12-01T04:01:02.000000008Z" }), swapped({ version: 4 }), swapped({ check_id: "D2" }),
      { request: { ...source.request, expected_sequence: 1 } }, { title: "旧标题" },
      { check: { ...source.check, action: "替代建议" } }, { check: { ...source.check, role: "替代角色" } },
      { check: null }, { team_id: null }, { team_id: "other" }, { unavailable: "待确认" },
    ].map(patch => ({ items: [{ ...ready, ...patch }] })),
    ...[
      { name: "调研" }, { revision: "" }, { roles: [] }, { roles: [role, role] },
      { roles: [role, { ...role, agent_id: "reader" }] },
      { roles: [{ ...role, agent_id: "other" }] }, { roles: [{ ...role, session_id: "" }] },
      { roles: [{ ...role, name: "替代角色" }] }, { roles: [{ ...role, files: ["other.csv"] }] },
    ].map(patch => ({ teams: [{ ...team, ...patch }] })),
  ];
  for (const patch of bad) {
    vi.mocked(rpc).mockResolvedValueOnce({ ...plan, ...patch });
    await expect(load()).rejects.toThrow(/项目已切换|复核计划/);
  }
  for (const items of [[answer, ready], [ready, { ...answer, team_id: team.team_id }]]) {
    vi.mocked(rpc).mockResolvedValueOnce({ ...plan, items });
    await expect(load([source, answer])).rejects.toThrow(/复核计划/);
  }
});

it("ignores a late scan after switching away and issues no call when already aborted", async () => {
  const controller = new AbortController();
  vi.mocked(rpc).mockResolvedValueOnce(plan);
  const pending = load([source], controller.signal);
  controller.abort();
  await expect(pending).rejects.toMatchObject({ name: "AbortError" });
  await expect(load([source], controller.signal)).rejects.toMatchObject({ name: "AbortError" });
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("preserves exact custom role ids with spaces in answers, deliveries and dependent workers", async () => {
  const writer = { ...ready, check: { ...ready.check, agent_id: "财务 主笔" } };
  const reader = { ...answer, check: { ...answer.check, agent_id: "copy editor" } };
  const roles = [{ ...team.roles[0], agent_id: "copy editor" }, { ...role, agent_id: "财务 主笔" }];
  vi.mocked(rpc).mockResolvedValueOnce({ ...plan, items: [writer, reader], teams: [{ ...team, roles }] });
  const value = await load([writer, reader]);
  expect(value.teams[0].roles).toEqual(roles);
  expect(value.items[1].check.agent_id).toBe("copy editor");
});
