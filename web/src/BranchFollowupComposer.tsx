import { useLayoutEffect, useRef, useState } from "react";
import { MessageComposer } from "./TeamConversation";
import { readBranchProgress, type BranchPlan } from "./settings/branchTask";
import type { Team } from "./teamTypes";

export type BranchFollowup = { scope: string; text: string; ids: string[] };

type Props = {
  request: BranchFollowup; team: Team; plan: BranchPlan; token: string; workspace: string;
  disabled: boolean; onEdit: (text: string) => void; onCancel: () => void;
  onSend: (text: string) => Promise<unknown>;
};

// Never append a follow-up to unrelated team text. This composer has no
// persistent draft key and is permanently addressed to the original team.
export function BranchFollowupComposer({ request, team, plan, token, workspace, disabled, onEdit, onCancel, onSend }: Props) {
  const [notice, setNotice] = useState("");
  const [checking, setChecking] = useState(false);
  const pending = useRef<AbortController | null>(null);
  const input = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => { input.current?.querySelector("textarea")?.focus(); }, []);
  useLayoutEffect(() => {
    if (disabled) setChecking(false);
    return () => { pending.current?.abort(); pending.current = null; };
  }, [disabled]);

  async function submit(text: string) {
    if (disabled || pending.current) return;
    const selected = new Set(request.ids);
    const notes = plan.notes.filter(n => selected.has(n.id));
    const scope = JSON.stringify({ branch: plan.branch, notes });
    if (!selected.size || notes.length !== selected.size || !text.split(/\r?\n/).includes(scope)) {
      setNotice("补交清单有改动。请保留原清单，或返回团队草稿重新准备。");
      return;
    }
    const controller = pending.current = new AbortController();
    setChecking(true);
    setNotice("");
    try {
      const fresh = await readBranchProgress(token, workspace, team, plan, controller.signal);
      if (pending.current !== controller) return;
      const missing = new Set(fresh.notes.filter(n => n.state === "current" && !n.drafts.length).map(n => n.id));
      if (request.ids.some(id => !missing.has(id))) {
        setNotice("投稿或正式版本已变化。本次未发送，请返回团队草稿刷新进度后重新准备。");
        return;
      }
    } catch {
      if (!controller.signal.aborted) setNotice("暂时无法核对补交清单。草稿已保留，请稍后再发送。");
      return;
    } finally {
      if (pending.current === controller) {
        pending.current = null;
        setChecking(false);
      }
    }
    const sent = await onSend(text);
    if (sent) onCancel();
    return sent;
  }

  return <div ref={input}>
    <div className="aw-compose-footer">
      <span>临时补交草稿 · {plan.branch} · {request.ids.length} 条 · 原草稿已保留</span>
      <button type="button" className="lp-compose-action" disabled={checking}
        onClick={onCancel}>返回团队草稿</button>
    </div>
    {notice && <p className="model-warning" role="alert">{notice}</p>}
    <MessageComposer initialText={request.text} recipientLabel="原起草团队" files={team.files}
      busy={disabled || checking} running={false} onDraftChange={onEdit} onSend={submit}
      preview={{ token, workspace, teamId: team.id }} recall={{ token, workspace, teamId: team.id, disabled: team.archived }} />
  </div>;
}
