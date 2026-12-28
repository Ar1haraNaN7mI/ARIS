import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryNavigation } from "./MemoryNavigation";
import { ProjectMemory } from "./ProjectMemory";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "C:\\reports";
const note = { id: "policy", title: "报表时区", content: "UTC", source: "user", updated_at: "2026-10-08T07:20:05.000000001Z" };
const initial = { workspace, entries: [note], inject: true, generate: true };
const chat = {
  kind: "chat", id: "chat-1", name: "资料核查", session_id: "chat-1", turn_id: "turn-1", assistant_id: "answer-1",
  version: 2, at: "2026-10-08T07:22:00Z", archived: false, provided: true, searched: false, cited: false,
  active: false, delivery: false,
};
const team = { ...chat, kind: "team", id: "team-1", name: "行业报告", session_id: "session-4", agent_id: "editor",
  agent_name: "总编", model_id: "report-model", searched: true, provided: false, cited: true, delivery: true };
const previous = { ...team, version: 1, provided: true, searched: false, cited: false };
const live = { ...team, id: "team-2", name: "运营数据", agent_id: "analyst", agent_name: "分析师", session_id: "session-2",
  at: "2026-10-08T07:21:00Z", assistant_id: undefined, active: true, cited: false, delivery: false };
const impact = { workspace, id: note.id, latest_version: 2, latest_updated_at: note.updated_at,
  deleted: false, incomplete: false, rows: [chat, team, previous, live] };
const pointer = { id: note.id, version: team.version, team_id: team.id, agent_id: team.agent_id,
  session_id: team.session_id, turn_id: team.turn_id };
const publication = { ...pointer, workspace, at: "2026-10-08T07:22:19.000012Z", text: "留存的报告原文" };
const panel = <ProjectMemory token="local" workspace={workspace} />;
const clickImpact = () => fireEvent.click(screen.getByRole("button", { name: "影响范围" }));
const setVersion = (value: string) => fireEvent.change(screen.getByLabelText("影响范围版本"), { target: { value } });
const setEvidence = (value: string) => fireEvent.change(screen.getByLabelText("按记录类型筛选"), { target: { value } });

it("matches the version, evidence and result source together, including when the same answer saw both versions", async () => {
  const source = { team_name: "季度运营", team_id: "other", agent_name: "分析", agent_id: "source",
    session_id: "q1", turn_id: "original", result_id: "source-1", files: ["销售.csv"], saved_at: chat.at, relation: "searched" };
  const older = { ...previous, provided: false, via_results: [source], delivery: false };
  const current = { ...team, via_results: [{ ...source, result_id: "source-2", session_id: "q2",
    files: ["发货.md"], relation: "cited" }] };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ ...impact, rows: [current, older, { ...chat, via_results: [] }] });
  render(panel);
  fireEvent.click(await screen.findByText(note.title));
  clickImpact();
  const search = await screen.findByLabelText("搜索会话、智能体或模型");
  setVersion("all");
  setEvidence("result");
  expect(screen.getByText("1 个会话 · 1 位智能体 · 1 条记录")).toBeTruthy();
  expect(screen.getAllByText("经项目成果 · 1 份")).toHaveLength(2);
  expect(screen.queryByText(chat.name)).toBeNull();
  fireEvent.change(search, { target: { value: "销售.csv" } });
  expect(screen.getByText("v1", { selector: ".mi-evidence code" })).toBeTruthy();
  expect(screen.queryByText("v2", { selector: ".mi-evidence code" })).toBeNull();
  expect(screen.queryByText("查看最终稿")).toBeNull();
  expect(screen.queryByText("明确引用", { selector: "b" })).toBeNull();
  for (const value of ["cited", "searched", "provided"]) {
    setEvidence(value);
    expect(screen.getByText("该筛选条件下暂无记录")).toBeTruthy();
  }
  setEvidence("cited");
  fireEvent.change(search, { target: { value: "发货" } });
  expect(screen.getByText("v2", { selector: ".mi-evidence code" })).toBeTruthy();
  expect(screen.getByText("明确引用", { selector: "b" })).toBeTruthy();
  expect(screen.getAllByText("经项目成果 · 1 份")).toHaveLength(1);
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("looks up records on demand, shows live turns first and groups versions per answer without mixing evidence", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ ...impact, incomplete: true });
  render(panel);
  fireEvent.click(await screen.findByText(note.title));
  expect(rpc).toHaveBeenCalledTimes(1);
  clickImpact();
  expect(await screen.findByText(/3 个会话 · 2 位智能体 · 3 条记录/)).toBeTruthy();
  expect(screen.getByText(/部分记录未能读取/)).toBeTruthy();
  expect(screen.getByText(/全部版本中有 1 个任务/)).toBeTruthy();
  expect(document.querySelector(".mi-row strong")?.textContent).toBe(live.name);
  expect(screen.getAllByText("指派模型 report-model")).toHaveLength(2);
  expect(screen.getByText(/执行状态仅覆盖当前 ARIS 实例/)).toBeTruthy();
  expect(screen.getByLabelText<HTMLSelectElement>("影响范围版本").value).toBe("2");
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/impact", { id: note.id }, expect.any(AbortSignal));
  setVersion("all");
  expect(screen.getByText(/3 个会话 · 2 位智能体 · 3 条记录/)).toBeTruthy();
  const evidence = screen.getByText(team.name).closest(".mi-row")!.querySelectorAll(".mi-evidence");
  expect(evidence).toHaveLength(2);
  expect(evidence[0].textContent).toBe("v2明确引用检索命中");
  expect(evidence[1].textContent).toBe("v1系统提供");
  setEvidence("cited");
  expect(screen.getByText(/1 个会话 · 1 位智能体 · 1 条记录/)).toBeTruthy();
  expect(screen.queryByText("v1", { selector: ".mi-evidence code" })).toBeNull();
  setVersion("1");
  expect(screen.getByText("该筛选条件下暂无记录")).toBeTruthy();
  fireEvent.click(screen.getByText(/全部版本中有 1 个任务/));
  expect(screen.getByText(live.name)).toBeTruthy();
  expect(screen.queryByText(team.name)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("keeps the evidence of one shared publication separate for each memory revision", async () => {
  const source = { team_name: "运营", team_id: "archive", agent_name: "策划", agent_id: "author",
    session_id: "previous", turn_id: "write", result_id: "same-publication", files: [], saved_at: chat.at };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ ...impact, rows: [
    { ...team, via_results: [{ ...source, relation: "cited" }] },
    { ...previous, via_results: [{ ...source, relation: "searched" }] },
  ] });
  render(panel);
  fireEvent.click(await screen.findByText(note.title));
  clickImpact();
  await screen.findByText(team.name);
  setVersion("all");
  expect(screen.getByText("1 个会话 · 1 位智能体 · 1 条记录")).toBeTruthy();
  for (const [version, evidence] of [[1, "原团队检索命中"], [2, "原团队明确引用"]]) {
    const summary = screen.getByLabelText(`v${version} 经项目成果 · 1 份`);
    fireEvent.click(summary);
    expect(summary.closest("details")?.textContent).toContain(evidence);
    expect(summary.closest("details")?.textContent).toContain("same-publication");
  }
});

it("checks the conversation again and jumps by session, role and exact answer, not by title", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  const sameName = { ...team, id: "other-team" };
  vi.mocked(rpc).mockResolvedValueOnce(initial)
    .mockResolvedValueOnce({ ...impact, rows: [team, { ...chat, archived: true }] })
    .mockResolvedValueOnce({ conversations: [sameName] })
    .mockResolvedValueOnce({ conversations: [{ ...team, archived: true }] })
    .mockResolvedValueOnce({ conversations: [sameName, team] });
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(note.title));
  clickImpact();
  const link = await screen.findByText("查看回答");
  expect(within(screen.getByText(chat.name).closest<HTMLElement>(".mi-row")!).queryByRole("button")).toBeNull();
  expect(screen.getByText(/已归档会话可从项目侧栏恢复/)).toBeTruthy();
  fireEvent.click(link);
  expect(await screen.findByText(/找不到这段会话/)).toBeTruthy();
  fireEvent.click(link);
  expect(await screen.findByText(/会话已归档/)).toBeTruthy();
  expect(open).not.toHaveBeenCalled();
  fireEvent.click(link);
  await waitFor(() => expect(open).toHaveBeenCalledWith("local", workspace, {
    kind: "team", id: team.id, origin: { session: team.session_id, agent: team.agent_id, assistant: team.assistant_id },
  }, undefined, expect.any(AbortSignal)));
});

it("protects an unsaved draft during an exact revision mismatch and refreshes without overwriting it", async () => {
  const updated = { ...note, content: "UTC+8", updated_at: "2026-10-08T07:20:05.000000002Z" };
  vi.mocked(rpc).mockResolvedValueOnce(initial)
    .mockResolvedValueOnce({ ...impact, latest_updated_at: updated.updated_at })
    .mockResolvedValueOnce({ ...initial, entries: [updated] })
    .mockResolvedValueOnce({ ...impact, latest_updated_at: updated.updated_at });
  render(<MemoryNavigation.Provider value={{ open: vi.fn(), busy: false }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(note.title));
  fireEvent.click(screen.getByText("编辑"));
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: "转换为 UTC+8" } });
  clickImpact();
  expect(await screen.findByText(/这条记忆已变化/)).toBeTruthy();
  expect(screen.queryByText(chat.name)).toBeNull();
  fireEvent.click(screen.getByText("刷新记忆"));
  expect(await screen.findByText(updated.content)).toBeTruthy();
  expect(screen.getByDisplayValue("转换为 UTC+8")).toBeTruthy();
  expect(screen.getByText<HTMLButtonElement>("保存记忆").disabled).toBe(true);
  clickImpact();
  expect(await screen.findByText(/请先保存或取消编辑/)).toBeTruthy();
  expect(screen.getByText<HTMLButtonElement>("打开任务").disabled).toBe(true);
  expect(screen.getByDisplayValue("转换为 UTC+8")).toBeTruthy();
});

it("cancels a pending conversation jump if the user starts editing before it resolves", async () => {
  const open = vi.fn();
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ ...impact, rows: [chat] })
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(note.title));
  fireEvent.click(screen.getByText("编辑"));
  clickImpact();
  fireEvent.click(await screen.findByText("查看回答"));
  const signal = vi.mocked(rpc).mock.calls[2][3];
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: "草稿" } });
  expect(signal?.aborted).toBe(true);
  await act(async () => finish({ conversations: [chat] }));
  expect(open).not.toHaveBeenCalled();
  expect(screen.getByDisplayValue("草稿")).toBeTruthy();
});

it("opens a historical version before a one-click rollback and still warns about other active versions", async () => {
  const actor = { kind: "user", via: "panel" };
  const first = { version: 1, action: "created", actor, entry: { ...note, content: "UTC+8", updated_at: "2026-10-08T06:00:00Z" } };
  const latest = { version: 2, action: "edited", actor, entry: note };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ workspace, versions: [latest, first] })
    .mockResolvedValueOnce(impact).mockRejectedValueOnce(new Error("该记忆已由其他会话更新"));
  render(panel);
  fireEvent.click(await screen.findByText(note.title));
  fireEvent.click(screen.getByText("版本历史"));
  fireEvent.click(await screen.findByText("创建"));
  clickImpact();
  expect(await screen.findByText(team.name)).toBeTruthy();
  expect(screen.getByLabelText<HTMLSelectElement>("影响范围版本").value).toBe("1");
  expect(screen.queryByText(live.name)).toBeNull();
  expect(screen.getByText(/全部版本中有 1 个任务/)).toBeTruthy();
  fireEvent.click(screen.getByText("回滚到 v1"));
  expect(await screen.findByText(/已由其他会话更新/)).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/rollback", {
    workspace, id: note.id, updated_at: note.updated_at, version: 1,
  }, expect.any(AbortSignal));
});

it("keeps delete confirmation independent of a failed scan and rejects foreign or late results", async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockRejectedValueOnce(new Error("请求中断"))
    .mockResolvedValueOnce({ ...impact, workspace: "C:\\other" }).mockResolvedValueOnce({ ...impact, id: "other" })
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...initial, workspace: "D:\\other", entries: [] });
  const { rerender } = render(panel);
  fireEvent.click(await screen.findByText(note.title));
  fireEvent.click(screen.getByText("删除"));
  clickImpact();
  expect(await screen.findByText("请求中断")).toBeTruthy();
  fireEvent.click(screen.getByText("重试"));
  expect(await screen.findByText(/项目或记忆已变化/)).toBeTruthy();
  fireEvent.click(screen.getByText("重试"));
  expect(await screen.findByText(/项目或记忆已变化/)).toBeTruthy();
  expect(screen.queryByText(chat.name)).toBeNull();
  expect(screen.getByText<HTMLButtonElement>("确认删除").disabled).toBe(false);
  fireEvent.click(screen.getByText("重试"));
  const signal = vi.mocked(rpc).mock.calls[4][3];
  rerender(<ProjectMemory token="other" workspace="D:\\other" />);
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(impact));
  expect(screen.queryByText(chat.name)).toBeNull();
});

it("refreshes active turns explicitly, with a distinct empty state after completion", async () => {
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ ...impact, rows: [live] })
    .mockResolvedValueOnce({ ...impact, rows: [] });
  render(panel);
  fireEvent.click(await screen.findByText(note.title));
  clickImpact();
  expect(await screen.findByText(live.name)).toBeTruthy();
  fireEvent.click(screen.getByLabelText("刷新影响范围"));
  expect(await screen.findByText("本项目暂无可查记录")).toBeTruthy();
  expect(screen.queryByText(live.name)).toBeNull();
  expect(rpc).toHaveBeenCalledTimes(3);
});

it("finds later pages by role or model inside the editor without submitting or rescanning", async () => {
  const history = Array.from({ length: 7 }, (_, index) => ({
    ...chat, turn_id: "turn-" + index, assistant_id: "answer-" + index,
  }));
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ ...impact, rows: [...history, team] });
  render(panel);
  fireEvent.click(await screen.findByText(note.title));
  fireEvent.click(screen.getByText("编辑"));
  clickImpact();
  const search = await screen.findByLabelText("搜索会话、智能体或模型");
  expect(screen.getByText(/2 个会话 · 1 位智能体 · 8 条记录/)).toBeTruthy();
  expect(screen.queryByText(team.name)).toBeNull();
  fireEvent.click(screen.getByText(/查看更多/));
  expect(screen.getByText(team.name)).toBeTruthy();
  for (const term of [team.agent_name, team.model_id.toUpperCase(), team.name]) {
    fireEvent.change(search, { target: { value: term } });
    expect(fireEvent.keyDown(search, { key: "Enter" })).toBe(false);
    expect(screen.queryByText(chat.name)).toBeNull();
    expect(screen.getByText(team.name)).toBeTruthy();
  }
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("groups delivery snapshots without an answer anchor and opens only the owning lane", async () => {
  const open = vi.fn().mockResolvedValue(undefined);
  const retained = [team, previous].map(row => ({ ...row, assistant_id: undefined }));
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce({ ...impact, rows: retained })
    .mockResolvedValueOnce({ conversations: [team] });
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(note.title));
  clickImpact();
  await screen.findByText(team.name);
  setVersion("all");
  setEvidence("delivery");
  expect(screen.getByText(/1 个会话 · 1 位智能体 · 1 条记录/)).toBeTruthy();
  expect(screen.queryByText("查看回答")).toBeNull();
  fireEvent.click(screen.getByText("打开会话"));
  await waitFor(() => expect(open).toHaveBeenCalledWith("local", workspace, {
    kind: "team", id: team.id, origin: { session: team.session_id, agent: team.agent_id },
  }, undefined, expect.any(AbortSignal)));
});

it("reads only the requested archived chat publication as plain text, preserving the draft without navigating", async () => {
  const open = vi.fn();
  const text = "  原文\n![配图](https://example.invalid/a)\n<img src='x'> <a href='x'>原文</a>\n";
  vi.mocked(rpc).mockResolvedValueOnce(initial)
    .mockResolvedValueOnce({ ...impact, rows: [chat, live, { ...team, archived: true, assistant_id: undefined }] })
    .mockResolvedValueOnce({ ...publication, text });
  render(<MemoryNavigation.Provider value={{ open, busy: false }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(note.title));
  fireEvent.click(screen.getByText("编辑"));
  fireEvent.change(screen.getByLabelText("内容"), { target: { value: "未保存" } });
  clickImpact();
  const button = await screen.findByRole("button", { name: "查看最终稿" });
  expect(rpc).toHaveBeenCalledTimes(2);
  fireEvent.click(button);
  const body = await screen.findByRole("region", { name: "最终聊天稿原文" });
  expect(rpc).toHaveBeenCalledTimes(3);
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/delivery", pointer, expect.any(AbortSignal));
  expect(body.textContent).toBe(text);
  expect(body.querySelector("img, a")).toBeNull();
  expect(screen.getByText(/关联记忆 v2/).querySelector("time")?.dateTime).toBe(publication.at);
  fireEvent.click(screen.getByText("收起最终稿"));
  expect(screen.queryByRole("region", { name: "最终聊天稿原文" })).toBeNull();
  expect(screen.getByDisplayValue("未保存")).toBeTruthy();
  expect(open).not.toHaveBeenCalled();
});

it("discards the delivery when changing filters, keeps answer navigation, and reloads using the chosen version", async () => {
  const entry = { ...impact, rows: [team, previous] };
  vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce(entry)
    .mockResolvedValueOnce(publication).mockResolvedValueOnce({ ...publication, version: 1 })
    .mockResolvedValueOnce(entry);
  render(<MemoryNavigation.Provider value={{ open: vi.fn(), busy: false }}>{panel}</MemoryNavigation.Provider>);
  fireEvent.click(await screen.findByText(note.title));
  clickImpact();
  fireEvent.click(await screen.findByText("查看最终稿"));
  expect(await screen.findByText(publication.text)).toBeTruthy();
  expect(screen.getByRole("button", { name: "查看回答" })).toBeTruthy();
  setEvidence("delivery");
  expect(screen.queryByText(publication.text)).toBeNull();
  setVersion("1");
  fireEvent.click(screen.getByText("查看最终稿"));
  expect(await screen.findByText(/关联记忆 v1/)).toBeTruthy();
  expect(rpc).toHaveBeenLastCalledWith("local", "projectMemory/delivery", { ...pointer, version: 1 }, expect.any(AbortSignal));
  fireEvent.click(screen.getByLabelText("刷新影响范围"));
  expect(await screen.findByText("查看最终稿")).toBeTruthy();
  expect(screen.queryByText(publication.text)).toBeNull();
});

it("rejects a publication from any different source and retries without accepting empty or undated text", async () => {
  const mock = vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce(impact)
    .mockRejectedValueOnce(new Error("留存稿已更换"));
  const wrong = [{ workspace: "D:\\other" }, { id: "other" }, { version: 1 }, { team_id: "else" },
    { agent_id: "other" }, { session_id: "other" }, { turn_id: "other" }, { text: " " }, { at: "invalid" }];
  for (const overrides of wrong) mock.mockResolvedValueOnce({ ...publication, ...overrides });
  mock.mockResolvedValueOnce(publication);
  render(panel);
  fireEvent.click(await screen.findByText(note.title));
  clickImpact();
  fireEvent.click(await screen.findByText("查看最终稿"));
  expect(await screen.findByText("留存稿已更换")).toBeTruthy();
  for (const overrides of wrong) {
    fireEvent.click(screen.getByText("重试"));
    const pattern = "text" in overrides || "at" in overrides ? /缺少原文或留存时间/ : /最终稿与所选记录不符/;
    expect(await screen.findByText(pattern)).toBeTruthy();
    expect(screen.queryByText(publication.text)).toBeNull();
  }
  fireEvent.click(screen.getByText("重试"));
  expect(await screen.findByText(publication.text)).toBeTruthy();
});

it("aborts outstanding manuscript reads on closing, changing versions and switching projects", async () => {
  const finish: ((value: unknown) => void)[] = [];
  const mock = vi.mocked(rpc).mockResolvedValueOnce(initial).mockResolvedValueOnce(impact);
  for (let n = 0; n < 3; n++) mock.mockImplementationOnce(() => new Promise(resolve => finish.push(resolve)));
  mock.mockResolvedValueOnce({ ...initial, workspace: "D:\\other", entries: [] });
  const { rerender } = render(panel);
  fireEvent.click(await screen.findByText(note.title));
  clickImpact();
  fireEvent.click(await screen.findByText("查看最终稿"));
  fireEvent.click(screen.getByText("收起最终稿"));
  fireEvent.click(screen.getByText("查看最终稿"));
  setVersion("all");
  fireEvent.click(screen.getByText("查看最终稿"));
  await act(async () => { finish[0](publication); finish[1](publication); });
  expect(screen.queryByText(publication.text)).toBeNull();
  expect(screen.getByText("正在读取最终稿…")).toBeTruthy();
  rerender(<ProjectMemory token="other" workspace="D:\\other" />);
  for (const call of mock.mock.calls.slice(2, 5)) expect(call[3]?.aborted).toBe(true);
  await act(async () => finish[2](publication));
  expect(screen.queryByText(publication.text)).toBeNull();
});
