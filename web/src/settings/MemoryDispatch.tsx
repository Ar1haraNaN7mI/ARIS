import { useEffect, useState } from "react";
import { errorText, rpc } from "../api";
import { CollaborationIcon } from "../CollaborationIcon";
import { writingDispatch } from "../followupActions";
import { AgentModelChoice } from "../ModelChoiceEvidence";
import { workerAgents } from "../teamConversationModel";
import type { Destination } from "../ProjectSidebar";
import type { Team, TeamAgent } from "../teamTypes";

type Props = {
  token: string; workspace: string; teamId: string; agentId: string; sessionId: string; turnId: string;
  model?: string; disabled: boolean; onSource?: (target: Destination) => void;
};

// The enclosing write receipt has verified project membership, archive state
// and the original session. Fetch the full team only on explicit inspection.
export function MemoryDispatch(props: Props) {
  const { token, workspace, teamId, agentId, sessionId, turnId } = props;
  return <Disclosure key={JSON.stringify([token, workspace, teamId, agentId, sessionId, turnId, props.model])} {...props} />;
}

function Disclosure(props: Props) {
  const [open, setOpen] = useState(false);
  return <div className="mi-dispatch">
    <button type="button" className="mi-toggle" aria-expanded={open} disabled={props.disabled}
      onClick={() => setOpen(value => !value)}>
      <CollaborationIcon action="dispatch" />{open ? "收起当轮分工" : "查看当轮分工"}
    </button>
    {open && <Assignment {...props} />}
  </div>;
}

function Assignment({ token, workspace, teamId, agentId, sessionId, turnId, model, disabled, onSource }: Props) {
  const [assignment, setAssignment] = useState<ReturnType<typeof writingDispatch>>();
  const [author, setAuthor] = useState<TeamAgent>();
  const [notice, setNotice] = useState("正在读取分工…");
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    async function load() {
      try {
        const { team } = await rpc<{ team: Team }>(token, "teams/inspect", { id: teamId, workspace }, signal);
        if (signal.aborted) return;
        if (team?.id !== teamId || team.archived) {
          setNotice("原团队已归档或无法找到。");
          return;
        }
        // A role's creation snapshot can also explain a first-turn write.
        // Never substitute another session or a later model binding.
        const candidates = workerAgents(team).filter(a => a.id === agentId || a.session_id === sessionId);
        const role = candidates[0];
        if (candidates.length === 1 && role?.id === agentId && role.session_id === sessionId &&
          model?.trim() && role.profile_id && role.model_choice?.profile_id === role.profile_id &&
          role.model_choice.model === model) setAuthor(role);
        const result = writingDispatch(team, agentId, sessionId, turnId);
        if (result) setAssignment(result);
        else setNotice("这轮写入没有可核对的 Admin 续办记录。");
      } catch (error) {
        if (!signal.aborted) setNotice(errorText(error) || "读取分工失败，请重新展开。");
      }
    }
    void load();
    return () => controller.abort();
  }, [token, workspace, teamId, agentId, sessionId, turnId, model]);
  return <>
    {author && <AgentModelChoice agent={author} />}
    {!assignment ? <span role="status">{notice}</span> : <div>
    第 {assignment.index} 次续办 · {assignment.selected ? "已派工" : "计划外开工"} · {assignment.reason}
    {onSource && assignment.links.map(link => <button key={link.key} type="button" className="sc-button" disabled={disabled}
      onClick={() => onSource({ kind: "team", id: teamId, origin: {
        agent: agentId, session: sessionId, tunnel: link.tunnel, message: link.message,
        dispatch: { id: assignment.id, turn: turnId },
      } })}>{link.label}</button>)}
    </div>}
  </>;
}
