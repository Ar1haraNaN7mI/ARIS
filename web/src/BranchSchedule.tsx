import { useId, useLayoutEffect, useRef, useState } from "react";
import { ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { CollaborationIcon } from "./CollaborationIcon";
import { recoveryId } from "./modelChoices";
import { branchActions, schedulePreview, type Preview, type Schedule } from "./BranchScheduleModel";
import type { ProgressRow } from "./settings/branchProgressModel";
import type { BranchPlan } from "./settings/branchTask";
import type { ModelProfile, Team } from "./teamTypes";

export type BranchSelection = { workspace: string; guard: string; steps: number[] };
type Props = {
  token: string; workspace: string; team: Team; plan: BranchPlan; rows: ProgressRow[]; profiles?: ModelProfile[];
  controller?: string; onSchedule: (request: BranchSelection) => Promise<unknown>;
};

function available({ items }: Preview) {
  return items.flatMap((item, i) => item.seat ? [i] : []);
}

export function BranchSchedule({ token, workspace, team, plan, rows, profiles, controller: adminProfile, onSchedule }: Props) {
  const panel = useId();
  const [preview, setPreview] = useState<Preview>();
  const [selected, select] = useState(new Set<number>());
  const [error, setError] = useState("");
  const [pending, setPending] = useState<"read" | "send">();
  const active = useRef<AbortController | null>(null);
  const open = !!(preview || error || pending);
  const enabled = preview ? available(preview) : [];
  const steps = enabled.filter(i => selected.has(i));
  const workers = new Set(steps.map(i => preview!.items[i].seat!.agent_id));

  function clear() {
    active.current?.abort();
    active.current = null;
    setPreview(undefined);
    setPending(undefined);
    setError("");
  }
  useLayoutEffect(() => {
    clear();
    return () => active.current?.abort();
  }, [rows, adminProfile]);

  async function inspect() {
    if (active.current) return;
    const controller = active.current = new AbortController();
    setPreview(undefined);
    setError("");
    setPending("read");
    try {
      const data = await rpc<Schedule>(token, "projectMemory/branchSchedule", {
        workspace, team_id: team.id, branch: plan.branch, notes: plan.notes,
        ...(adminProfile && { profile_id: adminProfile }),
      }, controller.signal);
      if (controller.signal.aborted) return;
      const result = schedulePreview(data, workspace, team, plan, rows);
      setPreview(result);
      select(new Set(available(result)));
    } catch (failure) {
      if (!controller.signal.aborted) setError(errorText(failure) || "暂时无法读取分工，请稍后再试。");
    } finally {
      if (!controller.signal.aborted) { active.current = null; setPending(undefined); }
    }
  }

  async function submit() {
    if (active.current || !preview || !steps.length) return;
    const controller = active.current = new AbortController();
    setPending("send");
    try {
      const accepted = await onSchedule({ workspace, guard: preview.guard, steps });
      if (!accepted) throw new Error("未收到续办确认，请先核对团队状态。");
      if (!controller.signal.aborted) clear();
    } catch (failure) {
      if (controller.signal.aborted) return;
      clear();
      setError(errorText(failure) || "请刷新投稿进度后重新确认分工。");
    }
  }

  function toggle(index: number) {
    const next = new Set(selected);
    if (!next.delete(index)) next.add(index);
    select(next);
  }

  return <>
    <button type="button" aria-expanded={open} aria-controls={panel} disabled={pending === "send"}
      title="查看整个分支的分工建议，确认后发送" onClick={() => open ? clear() : void inspect()}>
      <CollaborationIcon action="dispatch" size={14} />{open ? "收起分工" : "续办分工"}
    </button>
    {open && <section id={panel} className="bp-schedule" aria-label="续办分工">
      <div className="bp-line">
        <strong>{plan.branch} · 续办分工</strong>
        {pending === "read" ? <span role="status">正在核对投稿和 KEI 负载…</span> :
          <button type="button" disabled={!!pending} onClick={() => void inspect()}>
            <ReloadIcon aria-hidden="true" />刷新分工
          </button>}
      </div>
      {error && <p role="alert">{error}</p>}
      {preview && (!preview.items.length ? <p>当前没有需要续办的投稿或审阅。</p> : <>
        <p>Admin 只安排勾选的分工，正式版由你确认合并。</p>
        {preview.items.map(({ title, draft, kind, opinions, seat, assignee }, i) => {
          const model = seat && profiles?.find(p => p.id === recoveryId(seat.profile_id))?.model;
          const [label, icon] = branchActions[kind];
          return <label key={i} className="bp-step">
            <input type="checkbox" disabled={!!pending || !seat} checked={!!seat && selected.has(i)} onChange={() => toggle(i)} />
            <span>
              <span className="bp-line">
                <strong>{title}</strong>
                <span className="bp-line" data-status={kind === "dispute" ? "revise" : "pending"}>
                  <CollaborationIcon action={icon} size={14} />{label}
                </span>
                {assignee && <strong>→ {assignee}</strong>}
              </span>
              {draft && <span className="bp-line">{draft}</span>}
              {!!opinions.length && <span className="bp-line">{opinions.join("　")}</span>}
              {seat ? <span className="bp-line">
                <span>KEI · {model || seat.profile_id}</span>
                <span>{seat.active_key
                  ? `该 Key 有 ${seat.active_key} 个请求进行中，其中此模型 ${seat.active_model} 个`
                  : "该 Key 当前空闲"}</span>
              </span> : <span data-status="blocked">暂无可派队友</span>}
            </span>
          </label>;
        })}
        {enabled.length < preview.items.length &&
          <p>未分配的条目会保留。交叉审阅需要另一位队友。请核对团队预算、工具权限和 KEI 模型配置后刷新。</p>}
        {!!enabled.length && <div className="bp-line bp-send">
          <button type="button" disabled={!!pending}
            onClick={() => select(new Set(steps.length === enabled.length ? [] : enabled))}>
            {steps.length === enabled.length ? "清空选择" : "全选可派项"}
          </button>
          <span aria-live="polite">已选 {steps.length} 项 · {workers.size} 位队友</span>
          <button type="button" disabled={!!pending || !steps.length} onClick={() => void submit()}>
            {pending === "send" ? "正在发送…" : "交给 Admin"}
          </button>
        </div>}
      </>)}
    </section>}
  </>;
}
