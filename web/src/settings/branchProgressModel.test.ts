import { describe, expect, it } from "vitest";
import type { Team, TeamAgent } from "../teamTypes";
import { authorMessage, type AuthorNotice } from "./authorRequest";
import {
  progressRows, validBranchTime, type BranchProgress, type BranchSubmission, type BranchVersion,
} from "./branchProgressModel";

const at = (n: number) => "2026-12-27T08:10:01.00000" + n + "Z";
const worker = (id: string, name: string): TeamAgent => ({
  id, name, role: id, profile_id: "new-profile", prompt: "", files: [], depends_on: [],
  status: "completed", session_id: "s" + id, subagent_id: "sub" + id,
});
const version = (n: number): BranchVersion => ({
  version: n, updated_at: at(n),
  actor: { kind: "agent", via: "team", team_id: "monthly", agent_id: "w", agent_name: "主笔",
    session_id: "sw", turn_id: "write-" + n, model: "model-" + n },
});

function fixture() {
  const plan = { branch: "海外月报", peer: true, notes: [
    { id: "cutoff", title: "统计时间", updated_at: at(0) },
    { id: "currency", title: "结算币种", updated_at: at(0) },
  ] };
  const team: Team = {
    id: "monthly", name: "月报", goal: "", created_at: at(0), files: [], handoffs: [], checkpoints: [],
    agents: [worker("w", "主笔已更名"), worker("r", "财务"), worker("p", "海外")],
    events: [], tunnels: [], messages: [], status: "completed",
  };
  const draft: BranchSubmission = { id: "draft", name: "新口径", base_version: 5, versions: [version(1)] };
  const data: BranchProgress = {
    workspace: "project", team_id: team.id, branch: plan.branch, other_drafts: 2,
    notes: [{ id: "currency", state: "current", current_version: 1, drafts: [] },
      { id: "cutoff", state: "current", current_version: 5, drafts: [draft] }],
  };
  const note = data.notes[1];
  function opinion(verdict: "approve" | "revise" | "question", reader = "r", latest = draft.versions[0], round = "") {
    const { version, updated_at } = latest;
    const id = note.id, proposal_id = draft.id, session_id = "s" + reader, turn_id = "read-" + reader + version + round;
    const target = { id, proposal_id, version, updated_at, author_id: "w", author_session_id: "sw" };
    const read = { ...target, session_id, turn_id };
    const tunnel_id = "t-" + turn_id, message_id = "m-" + turn_id, text = "核对日期";
    team.events.push(
      { at: at(2), agent_id: reader, kind: "proposal_read", message: JSON.stringify(read) },
      { at: at(3), agent_id: reader, kind: "proposal_review",
        message: JSON.stringify({ ...read, tunnel_id, message_id, verdict }) },
    );
    team.tunnels!.push({
      id: tunnel_id, participants: [reader, "w"], topic: "稿件", status: "closed", created_at: at(2), updated_at: at(3),
      messages: [{ from: reader, to: "w", id: message_id, seq: 1, session_id, turn_id, at: at(3), kind: "notice", text,
        data: { type: "aris.proposal_review", id, proposal_id, version, updated_at, verdict } }],
    });
    return { target, stamp: at(0), teamId: team.id, read: {
      at: at(2), actorId: reader, sessionId: session_id, turnId: turn_id,
      review: { text, verdict, at: at(3), tunnelId: tunnel_id, messageId: message_id },
    } };
  }
  function dispatch(notice: AuthorNotice) {
    team.messages!.push({ id: "follow", text: authorMessage(notice), at: at(4), queued: false,
      source: "user", agent_id: "w", cascade: false });
    team.events.push({ at: at(4), agent_id: "w", kind: "proposal_followup", message: "follow" });
  }
  const rows = () => progressRows(team, data, plan);
  const first = () => rows()[0];
  return { team, plan, data, note, draft, rows, first, opinion, dispatch };
}

describe("memory branch delivery against the submitted plan", () => {
  it("keeps the full recorded timestamp and rejects normalized impossible dates", () => {
    expect(validBranchTime("2024-02-29T23:20:31.123456789+08:00")).toBe(true);
    for (const date of ["2026-02-29T00:00:00Z", "2026-01-01T24:00:00Z", "2026-01-01", "invalid"])
      expect(validBranchTime(date)).toBe(false);
  });

  it("uses plan order, the exact submission model and the requested review policy", () => {
    const { rows, first, plan } = fixture();
    expect(rows()).toMatchObject([
      { title: "统计时间", status: "pending", drafts: [{ author: "主笔", agentId: "w", model: "model-1" }] },
      { title: "结算币种", status: "missing", drafts: [] },
    ]);
    plan.peer = false;
    expect(first()).toMatchObject({ status: "submitted", label: "已交稿" });
  });

  it.each(["changed", "deleted", "unavailable", "withdrawn"] as const)("never chases an empty %s note", state => {
    const { note, first } = fixture();
    note.state = state;
    note.drafts = [];
    expect(first().status).toBe("blocked");
    if (state === "withdrawn") expect(first().label).toBe("已移出或放弃");
  });

  it("isolates an invalid author, missing record or duplicate draft without marking the item undelivered", () => {
    for (const change of [
      ({ draft }: ReturnType<typeof fixture>) => { draft.versions[0].actor.team_id = "other"; },
      ({ draft }: ReturnType<typeof fixture>) => { draft.versions.unshift(version(3)); },
      ({ draft, note }: ReturnType<typeof fixture>) => { note.drafts.push(draft); },
      ({ data }: ReturnType<typeof fixture>) => { data.notes.pop(); },
    ]) {
      const f = fixture();
      f.opinion("approve");
      change(f);
      expect(f.rows()).toMatchObject([{ status: "blocked", drafts: [] }, { status: "missing" }]);
    }
  });

  it("rejects a mismatched team, branch or unexpected note", () => {
    const f = fixture();
    f.data.team_id = "other";
    expect(f.rows).toThrow();
    f.data.team_id = f.team.id;
    f.data.branch += "2";
    expect(f.rows).toThrow();
    f.data.branch = f.plan.branch;
    f.data.notes.push({ ...f.note, id: "another" });
    expect(f.rows).toThrow();
  });

  it("keeps an old receipt separate from the latest version even below millisecond precision", () => {
    const { opinion, first, draft } = fixture();
    const notice = opinion("approve");
    expect(first()).toMatchObject({ status: "reviewed", drafts: [{ reviews: [
      { name: "财务", version: 1, text: notice.read.review.text, messageId: notice.read.review.messageId },
    ] }] });
    draft.versions[0].updated_at = at(4);
    expect(first()).toMatchObject({ status: "pending", drafts: [{ reviews: [] }] });
    draft.versions[0] = version(1);
    draft.versions.unshift(version(2));
    expect(first()).toMatchObject({ status: "pending", label: "新稿待复审",
      drafts: [{ model: "model-2", reviews: [{ version: 1 }] }] });
    opinion("question");
    expect(first()).toMatchObject({ status: "revise", label: "待澄清", drafts: [{ reviews: [
      { version: 2, label: "待澄清" }, { version: 1, label: "建议采纳" },
    ] }] });
  });

  it("does not convert a standalone read or a changed notice into an opinion", () => {
    const { team, first, opinion } = fixture();
    opinion("approve");
    team.tunnels![0].messages[0].to = "p";
    expect(first().drafts[0].reviews).toEqual([{ name: "财务", version: 1, label: "已查阅 · 暂无意见" }]);
    expect(first().status).toBe("pending");
    team.events.shift();
    expect(first().drafts[0].reviews).toEqual([]);
  });

  it("suppresses mismatched reviewer sessions, role reuse and stale author links", () => {
    const { team, first, opinion } = fixture();
    opinion("approve");
    team.agents[1].session_id = "reassigned";
    expect(first().drafts[0].reviews).toEqual([]);
    team.agents[1].session_id = "sr";
    team.agents.push(worker("w", "另一个主笔"));
    expect(first().status).toBe("blocked");
    expect(first().drafts[0].agentId).toBeUndefined();
    expect(first().drafts[0].reviews).toEqual([]);
  });

  it("keeps past opinions after a user takes over, without linking the user to a worker", () => {
    const { first, draft, opinion } = fixture();
    opinion("approve");
    draft.versions.unshift({ ...version(2), actor: { kind: "user", via: "panel" } });
    expect(first()).toMatchObject({ status: "blocked",
      drafts: [{ author: "用户", label: "用户接手 · 待确认", reviews: [{ version: 1, label: "建议采纳" }] }] });
    expect(first().drafts[0].agentId).toBeUndefined();
    expect(first().drafts[0].model).toBeUndefined();
    draft.versions.unshift(version(3));
    expect(first()).toMatchObject({ status: "blocked", drafts: [] });
  });

  it("recognizes an Admin-only session without inventing a reviewer or worker jump", () => {
    const { team, draft, first, plan } = fixture();
    team.admin = { session_id: "admin", profile_id: "kei", model_id: "gpt", family: "gpt",
      phase: "answered", response: "" };
    draft.versions[0].actor = { kind: "agent", via: "team", team_id: team.id, session_id: "admin" };
    expect(first()).toMatchObject({ status: "blocked", drafts: [{ author: "ARIS" }] });
    expect(first().drafts[0].agentId).toBeUndefined();
    plan.peer = false;
    expect(first().status).toBe("submitted");
  });

  it("keeps past objections visible but uses the latest verdict from each reviewer", () => {
    const { team, draft, opinion, first } = fixture();
    opinion("revise");
    opinion("approve", "r", draft.versions[0], "-next");
    expect(first().label).toBe("审阅顺序待核对");
    team.tunnels![1].messages[0].at = at(4);
    expect(first()).toMatchObject({ status: "reviewed", label: "建议采纳" });
    expect(first().drafts[0].reviews).toHaveLength(2);
    opinion("question", "p");
    expect(first().label).toBe("审阅有分歧");
  });

  it("retains open requests despite another approval, and distinguishes notices from dispatched work", () => {
    const { opinion, dispatch, first, team } = fixture();
    const request = opinion("revise");
    opinion("approve", "p");
    expect(first().status).toBe("revise");
    const status = () => first().drafts[0].reviews[0].label;
    expect(status()).toBe("建议修改");
    dispatch(request);
    expect(status()).toBe("建议修改 · 原作者处理中");
    team.events.push({ kind: "proposal_retention_finished", agent_id: "w", at: at(6),
      message: JSON.stringify({ message_id: "follow", session_id: "sw", status: "completed", task_id: "new",
        run_id: "new", retained_task_id: "original", retained_run_id: "original" }) });
    expect(status()).toBe("建议修改 · 原作者已处理");
    expect(first().status).toBe("revise");
    team.events.push(team.events.at(-1)!);
    expect(status()).toContain("待核对");
  });

  it("refuses to count a dispatch that predates its opinion", () => {
    const { first, team, dispatch, opinion } = fixture();
    dispatch(opinion("question"));
    team.events.unshift(team.events.pop()!);
    expect(first().drafts[0].reviews[0].label).toContain("待核对");
  });

  it("does not credit a follow-up attached to a different request or a lookalike user message", () => {
    const { first, team, dispatch, opinion } = fixture();
    dispatch(opinion("revise"));
    team.messages![0].text += " copied";
    expect(first().drafts[0].reviews[0].label).toBe("建议修改");
    team.messages![0].text = team.messages![0].text.replace(" copied", "").replace("m-read-r1", "other");
    expect(first().drafts[0].reviews[0].label).toBe("建议修改");
  });

  it("never credits approval for a parallel submission, or an old merge for a pending one", () => {
    const { opinion, note, draft, first } = fixture();
    opinion("approve");
    note.drafts.push({ ...draft, id: "parallel" });
    expect(first().status).toBe("pending");
    Object.assign(draft, { merged_version: 6, branch_batch: "batch" });
    note.state = "changed";
    note.current_version = 6;
    expect(first()).toMatchObject({ status: "blocked", drafts: [{ status: "merged" }, { status: "blocked" }] });
    note.drafts.pop();
    expect(first()).toMatchObject({ status: "merged", label: "已合并" });
    note.current_version = 7;
    expect(first()).toMatchObject({ status: "merged", label: "已合并 · 后续有更新" });
  });
});
