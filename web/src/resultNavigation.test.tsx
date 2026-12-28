import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "./api";
import { ResultContact } from "./ResultContact";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import { openResultReader, resolveResultRole } from "./resultNavigation";
import type { ResultReader } from "./ResultReaders";
import type { Team } from "./teamTypes";

vi.mock("./api", async original => ({ ...(await original<typeof import("./api")>()), rpc: vi.fn() }));
const mock = vi.mocked(rpc);
afterEach(() => { cleanup(); vi.resetAllMocks(); });
const at = "2026-12-23T04:03:00Z";
const token = "local", workspace = "/project";
const publisher = { team_id: "budget", team_name: "不复制的任务标题", agent_id: "lead", agent_name: "主笔",
  turn_id: "published-turn", result_id: "revised", session_id: "source", saved_at: at, files: ["内部文件名.md"] };
const before = { ...publisher, result_id: "v1", turn_id: "prior" };
const reader: ResultReader = { kind: "team", id: "report", title: "下游会话标题", session_id: "consumer",
  agent_id: "reviewer", turn_id: "read-turn", result_id: "v1", at, current: false, reads: 1 };
const anchor = { session_id: reader.session_id, turn_id: reader.turn_id, result_id: reader.result_id };
const link = { workspace, ...anchor, publisher, run_id: "delivered", current: false, reread: false };
const navigation = { open: vi.fn(), busy: false };
const renderContact = () => render(<MemoryNavigation.Provider value={navigation}>
  <ResultContact {...{ token, workspace, before, publisher, reader }} />
</MemoryNavigation.Provider>);

it("keeps revision feedback local and carries only the user's note and the two turns to the latest author", async () => {
  mock.mockResolvedValueOnce(link);
  renderContact();
  fireEvent.click(screen.getByText("请原作者修订"));
  const submit = screen.getByText("前往作者会话起草") as HTMLButtonElement;
  expect(submit.disabled).toBe(true);
  const note = "逐项核对附表。" + "备注".repeat(3000);
  fireEvent.change(screen.getByLabelText("给主笔的修订意见"), { target: { value: note } });
  expect(mock).not.toHaveBeenCalled();
  fireEvent.click(submit);
  await waitFor(() => expect(navigation.open).toHaveBeenCalledOnce());
  expect(mock).toHaveBeenCalledExactlyOnceWith(token, "teams/resultLink", {
    workspace, ...anchor, current_id: publisher.result_id,
  }, expect.any(AbortSignal));
  expect(navigation.open).toHaveBeenCalledWith(token, workspace, { kind: "team", id: "budget",
    origin: { agent: "lead", session: "source", resultAuthor: {
      workspace, team: "budget", run: "delivered", prior: "prior", turn: "published-turn", focus: note,
    } },
  }, undefined, expect.any(AbortSignal));
});

it("does not move a cancelled inspection to another workspace", async () => {
  let finish!: (value: unknown) => void;
  mock.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const view = renderContact();
  fireEvent.click(screen.getByText("打开原作者会话"));
  view.unmount();
  await act(async () => finish(link));
  expect(navigation.open).not.toHaveBeenCalled();
});

it.each([
  { workspace: "other" }, { turn_id: "unrelated" }, { result_id: "v0" }, { run_id: "" },
  { publisher: { ...publisher, result_id: "superseded" } }, { current: true }, { reread: true },
])("rejects a stale or already refreshed reader destination %#", async change => {
  mock.mockResolvedValueOnce({ ...link, ...change });
  await expect(openResultReader(token, workspace, reader, publisher, navigation, new AbortController().signal, true))
    .rejects.toThrow();
  expect(navigation.open).not.toHaveBeenCalled();
});

it("does not redirect an Admin read to a different worker even with a recycled session", async () => {
  mock.mockResolvedValueOnce(link);
  await openResultReader(token, workspace, { ...reader, agent_id: undefined }, publisher, navigation,
    new AbortController().signal, true);
  const origin = navigation.open.mock.calls[0][2].origin;
  expect(JSON.stringify(origin)).not.toMatch(/不复制|下游会话标题|内部文件名/);
  const team: Team = { id: "report", name: "运营", status: "completed", files: [], events: [], checkpoints: [],
    created_at: at, goal: "更新", handoffs: [], admin: { session_id: "consumer", profile_id: "p", model_id: "m",
      family: "gpt", response: "", phase: "answered" }, agents: [
      { id: "another", name: "Admin", files: [], session_id: "consumer", profile_id: "p", prompt: "",
        depends_on: [], status: "completed", role: "role" },
    ] };
  expect(resolveResultRole(team, origin, workspace)?.id).toBe("another");
  expect(resolveResultRole({ ...team, admin: undefined }, origin, workspace)).toBeUndefined();
  expect(resolveResultRole({ ...team, status: "running" }, origin, workspace)).toBeUndefined();
  expect(resolveResultRole(team, origin, "other")).toBeUndefined();
});
