import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import { Cross1Icon, LayersIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import type { Workflow, WorkflowGroup } from "./teamTypes";
import "./task-budget.css";
import "./workflow-preview.css";

type Props = { token: string; workspace: string; teamId?: string; goal: string; disabled: boolean };
type Report = {
  workspace: string; id?: string | null; enabled: boolean;
  task: Pick<Workflow, "intents" | "scope">; workflows: WorkflowGroup[];
};
type View = "loading" | { error: string } | { caption: string; content: ReactNode };

export function WorkflowPreview({ token, workspace, teamId, goal, disabled }: Props) {
  const [view, setView] = useState<View>();
  const request = useRef<AbortController | null>(null);
  const locked = disabled || !goal.trim() || !token || !workspace || (teamId !== undefined && !teamId.trim());

  function close() {
    request.current?.abort();
    request.current = null;
    setView(undefined);
  }
  // The draft is deliberately absent from React keys and from the history.
  // A change invalidates both an in-flight lookup and a visible comparison.
  useLayoutEffect(() => {
    setView(undefined);
    return () => { request.current?.abort(); request.current = null; };
  }, [token, workspace, teamId, goal, disabled]);

  async function preview() {
    if (locked || request.current) return;
    const controller = new AbortController();
    const { signal } = controller;
    request.current = controller;
    setView("loading");
    try {
      const [data, { workflowTaskSnapshot, WorkflowPreviewRows }] = await Promise.all([
        rpc<Report>(token, "teams/workflowPreview", {
          workspace, goal: goal.trim(), ...(teamId ? { id: teamId } : {}),
        }, signal),
        import("./WorkflowExperience"),
      ]);
      if (signal.aborted) return;
      if (data?.workspace !== workspace || (data.id ?? undefined) !== teamId) {
        throw new Error("返回的项目或会话与当前草稿不符，请重新预览。");
      }
      const task = workflowTaskSnapshot(data.task);
      if (!task || typeof data.enabled !== "boolean" || !Array.isArray(data.workflows) ||
          data.workflows.some(row => workflowTaskSnapshot(row)?.label !== task.label)) {
        throw new Error("无法核对这次任务与历史分工，请重新预览。");
      }
      const content = !data.enabled ? <p>项目学习已关闭。Admin 会按本次需求安排角色。</p>
        : task.general ? <p>这是通用请求，Admin 会直接判断是否需要协作。可以补充交付物和调研范围。</p>
        : !data.workflows.length ? <p>暂无匹配的分工经验。相同任务类型和规模的分工，至少有 3 个其他团队评价后才会供 Admin 参考。</p>
        : <WorkflowPreviewRows values={data.workflows} />;
      setView({ caption: task.caption, content });
    } catch (failure) {
      if (!signal.aborted) setView({ error: errorText(failure) || "读取分工经验失败。" });
    } finally {
      if (request.current === controller) request.current = null;
    }
  }

  return <Dialog.Root open={!!view} onOpenChange={open => open ? void preview() : close()}>
    <Dialog.Trigger asChild>
      <button type="button" className="tb-trigger" disabled={locked}
        title={goal.trim() ? "查看本项目同类任务的分工经验" : "先填写任务，再预览派工"}>
        <LayersIcon aria-hidden="true" />派工预览
      </button>
    </Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="tb-overlay" />
      <Dialog.Content className="tb-dialog wp-dialog">
        <header className="tb-line">
          <Dialog.Title>派工预览</Dialog.Title>
          <Dialog.Close type="button" aria-label="关闭派工预览"><Cross1Icon /></Dialog.Close>
        </header>
        <Dialog.Description>预览仅读取本地记录。发送后，Admin 会结合现有角色和预算决定实际分工。</Dialog.Description>
        {view === "loading" ? <p role="status">正在查找同类分工…</p> : view && ("error" in view
          ? <div className="tb-line">
              <p role="alert">{view.error}</p>
              <button type="button" onClick={() => void preview()}><ReloadIcon aria-hidden="true" />重新预览</button>
            </div>
          : <><strong className="wp-task">{view.caption}</strong>{view.content}</>)}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
