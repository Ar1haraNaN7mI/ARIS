import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryProposals } from "./MemoryProposals";
import { MemoryTimeline } from "./MemoryTimeline";
import type { Proposal } from "./ProposalDraft";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/reports";
const at = (n: number) => `2026-12-05T00:00:00.00000000${n}Z`;
const current = { id: "note", title: "月报", content: "按下单日", source: "user", updated_at: at(0) };
const props = { token: "local", workspace, id: current.id, onBack: vi.fn(), onChange: vi.fn(), onMerged: vi.fn() };
function proposal(id: string, name: string, content: string): Proposal {
  const actor = { kind: "agent", via: "team", team_id: "finance", team_name: "财务组", agent_id: id,
    agent_name: name + "主笔", session_id: id + "-session", turn_id: "write-" + id } as const;
  return { id, name, base_version: 1, base: current, preview: { title: current.title, content, conflicts: [] },
    versions: [{ actor, version: 1, title: current.title, content, updated_at: at(1) }] };
}
const cash = proposal("cash", "回款", "按到账日");
const order = proposal("order", "订单", "按签约日");
const view = { workspace, current, current_version: 1, proposals: [cash, order] };
const directory = { workspace, conversations: [{ kind: "team", id: "finance", archived: false }] };
const opinion = "跨月退款应当单列。";
const revised = "还需核对月末在途款。";
const reader = { id: "reader", session_id: "reader-session", name: "交叉复核员" };
function inspect(text = opinion) {
  const event = { id: current.id, proposal_id: cash.id, version: 1, updated_at: cash.versions[0].updated_at };
  const target = { ...event, author_id: "cash", author_session_id: "cash-session",
    session_id: reader.session_id, turn_id: "review-cash" };
  const review = { verdict: "revise", tunnel_id: "t", message_id: "m" };
  const message = { id: "m", from: reader.id, to: "cash", kind: "notice", session_id: reader.session_id,
    turn_id: target.turn_id, text, at: at(3), data: { type: "aris.proposal_review", ...event, verdict: review.verdict } };
  const agents = view.proposals.map(p => ({ id: p.id, session_id: p.id + "-session", name: p.name + "主笔" }));
  return { workspace, team: { id: "finance", name: "财务组", agents: [...agents, reader], archived: false,
    events: [
      { at: at(2), agent_id: reader.id, kind: "proposal_read", message: JSON.stringify(target) },
      { at: at(3), agent_id: reader.id, kind: "proposal_review", message: JSON.stringify({ ...target, ...review }) },
    ], tunnels: [{ id: "t", participants: [reader.id, "cash"], messages: [message] }] } };
}
const button = (name: string) => screen.getByRole("button", { name });
const methods = () => vi.mocked(rpc).mock.calls.map(c => c[1]);
async function readOpinions(toggle: HTMLElement, text = opinion) {
  vi.mocked(rpc).mockResolvedValueOnce(directory).mockResolvedValueOnce(inspect(text));
  fireEvent.click(toggle);
  await waitFor(() => {
    const panel = screen.getByRole("region", { name: "合并审阅明细" });
    expect(panel.textContent).toContain(text);
    expect(panel.textContent).toContain(reader.name);
  });
}

it("keeps conflict picks and manual edits through a joint review refresh and submits only the edited merge", async () => {
  const preview = { ...view, title: [{ text: current.title, choices: [] }],
    content: [{ text: current.content, choices: view.proposals.map(p => ({ text: p.preview.content, proposal_ids: [p.id] })) }] };
  vi.mocked(rpc).mockResolvedValueOnce(view).mockResolvedValueOnce(preview);
  render(<MemoryProposals {...props} />);
  fireEvent.click(await screen.findByText("合并多个方案"));
  for (const p of view.proposals) fireEvent.click(screen.getByRole("checkbox", { name: "选择方案 · " + p.name }));
  fireEvent.click(button("预览所选方案"));
  const radio = "内容冲突 1 · 回款";
  fireEvent.click(await screen.findByRole("radio", { name: radio }));
  const title = "月报 · 统一口径";
  fireEvent.change(screen.getByLabelText("合并后标题"), { target: { value: title } });
  const preserved = () => {
    expect(screen.getByRole<HTMLInputElement>("radio", { name: radio }).checked).toBe(true);
    expect(screen.getByLabelText<HTMLInputElement>("合并后标题").value).toBe(title);
    expect(screen.getByLabelText<HTMLTextAreaElement>("合并后内容").value).toBe(cash.preview.content);
  };
  const toggle = button("核对审阅意见");
  await readOpinions(toggle);
  preserved();
  await readOpinions(button("刷新审阅"), revised);
  expect(screen.queryByText(opinion)).toBeNull();
  preserved();
  fireEvent.click(toggle);
  expect(screen.queryByText(revised)).toBeNull();
  preserved();
  expect(methods()).toEqual(["projectMemory/proposals", "projectMemory/previewProposals",
    "projects/history", "teams/inspect", "projects/history", "teams/inspect"]);
  expect(props.onMerged).not.toHaveBeenCalled();
  const entry = { ...current, title, content: cash.preview.content, updated_at: at(5) };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, entry, entries: [entry] });
  fireEvent.click(button("确认合并到正式版"));
  await waitFor(() => expect(props.onMerged).toHaveBeenCalledTimes(1));
  expect(rpc).toHaveBeenCalledTimes(7);
  expect(rpc).toHaveBeenLastCalledWith(props.token, "projectMemory/mergeProposals", {
    id: current.id, updated_at: current.updated_at, title, content: entry.content, confirm: true,
    picks: view.proposals.map(p => ({ proposal_id: p.id, version: 1 })),
  }, expect.any(AbortSignal));
});

it("keeps the single proposal preview editable while consulting the author's team", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ ...view, proposals: [cash] });
  render(<MemoryProposals {...props} />);
  fireEvent.click(await screen.findByText("预览合并"));
  const value = "按到账日，以银行流水为准";
  fireEvent.change(screen.getByLabelText("合并后内容"), { target: { value } });
  await readOpinions(button("核对审阅意见"));
  expect(screen.getByLabelText<HTMLTextAreaElement>("合并后内容").value).toBe(value);
  expect(methods()).toEqual(["projectMemory/proposals", "projects/history", "teams/inspect"]);
});

it("follows the retained draft after rollback and omits team lookups from a read-only answer reference", async () => {
  const actor = { kind: "user", via: "panel" };
  const entry = { ...current, content: cash.preview.content, updated_at: at(4) };
  const author = cash.versions[0].actor;
  const versions = [
    { actor, version: 4, action: "rollback", restored_from: 2, entry: { ...entry, updated_at: at(6) } },
    { actor, version: 3, action: "edited", entry: { ...entry, content: "按发货日", updated_at: at(5) } },
    { actor, version: 2, action: "edited", entry, proposal: { ...cash, version: 1, author, creator: author, adjusted: false } },
    { actor, version: 1, action: "created", entry: current },
  ];
  const base = { token: props.token, workspace, id: current.id, onBack: vi.fn() };
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions });
  const ui = render(<MemoryTimeline {...base} onUpdate={vi.fn()} />);
  await readOpinions(await screen.findByRole("button", { name: "核对审阅意见" }));
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions });
  ui.rerender(<MemoryTimeline {...base} reference={{ version: 2, updated_at: entry.updated_at, onUnavailable: vi.fn() }} />);
  await screen.findByText("回答时的版本");
  expect(screen.queryByText(opinion)).toBeNull();
  expect(screen.queryByRole("button", { name: "核对审阅意见" })).toBeNull();
  expect(methods()).toEqual(["projectMemory/history", "projects/history", "teams/inspect", "projectMemory/history"]);
});
