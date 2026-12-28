import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { rpc } from "../api";
import { MemoryTimeline } from "./MemoryTimeline";
import { resolveBranch, type Revision } from "./memoryOrigins";

vi.mock("../api", async original => ({ ...(await original<typeof import("../api")>()), rpc: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const workspace = "/studio", name = "秋季改版";
const props = { workspace, token: "studio", onBack: vi.fn(), onUpdate: vi.fn() };
const actor = { kind: "user", via: "panel" } as const;
const revision = (id: string, version: number, batch?: string): Revision => ({
  entry: { id, title: id, content: "记录 " + version, source: "user", updated_at: "2026-12-10T08:00:0" + version + "Z" },
  actor, version, action: "edited", proposals: [{
    id: "p" + id, name: "定稿", branch: name, branch_batch: batch, base_version: version - 1, version: 1,
    creator: actor, author: actor, adjusted: false,
  }],
});
const a = revision("文案", 2, "early"), b = revision("配色", 2, "early");
const later = revision("文案", 3, "later"), solo = revision("字重", 2);
const versions = [later, solo, a, b];
const link = { name, batch: "early", stamps: [a.entry, b.entry] };
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const summaries = () => document.querySelectorAll(".mt-summary");

it("opens exactly the stamped branch merge and searches other uses of the same branch name", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions });
  render(<MemoryTimeline {...props} branchLink={link} />);
  await screen.findByText(/同批合并 · 匹配 2 条记忆/);
  expect(summaries()).toHaveLength(2);
  expect(screen.getByText("合并分支 · 秋季改版")).toBeTruthy();
  expect(screen.getByText(/批次 ID.*early/)).toBeTruthy();
  click("退出批次");
  const search = screen.getByLabelText("搜索记忆历史");
  fireEvent.change(search, { target: { value: name } });
  expect(summaries()).toHaveLength(4);
  fireEvent.change(search, { target: { value: "later" } });
  expect(summaries()).toHaveLength(1);
  fireEvent.click(summaries()[0]);
  click("查看同批合并");
  expect(screen.getByText(/同批合并 · 匹配 1 条记忆/)).toBeTruthy();
  expect(screen.getByText(/批次 ID.*later/)).toBeTruthy();
  click("返回记忆分支");
  expect(props.onBack).toHaveBeenCalledOnce();
  expect(rpc).toHaveBeenCalledTimes(1);
});

it("checks the originating note before following another note in the same batch", async () => {
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [a] }).mockResolvedValueOnce({ workspace, versions });
  render(<MemoryTimeline {...props} id={a.entry.id} />);
  fireEvent.click(await screen.findByText("查看同批合并"));
  await screen.findByText(/同批合并 · 匹配 2 条记忆/);
  expect(summaries()).toHaveLength(2);
  click("返回版本历史");
  expect(summaries()).toHaveLength(1);
  expect(rpc).toHaveBeenCalledTimes(2);
});

it("rejects a partial or mismatched receipt instead of opening the latest same-name branch", async () => {
  expect(resolveBranch(versions, { ...link, stamps: [a.entry] })).toBeUndefined();
  expect(resolveBranch(versions, { ...link, batch: "later" })).toBeUndefined();
  expect(resolveBranch([...versions, b], link)).toBeUndefined();
  vi.mocked(rpc).mockResolvedValueOnce({ workspace, versions: [later, b] });
  render(<MemoryTimeline {...props} branchLink={link} />);
  await screen.findByText(/无法核对这次分支合并/);
  expect(summaries()).toHaveLength(0);
});
