import { useContext, useEffect, useRef, useState } from "react";
import { Pencil2Icon } from "@radix-ui/react-icons";
import { errorText, rpc } from "../api";
import { eligibleReviewers, resolveDraftInvitation, reviewerChoices } from "../draftInvitation";
import { usableProfiles } from "../modelChoices";
import type { Destination } from "../ProjectSidebar";
import type { ProposalReviewTarget } from "../proposalReviews";
import type { KeiConfig, ModelProfile, Team } from "../teamTypes";
import { MemoryNavigation, MemoryReading } from "./MemoryNavigation";
import { canInviteReviewer, checkMemorySource } from "./memoryOrigins";
import type { Proposals } from "./ProposalDraft";

type Props = {
  token: string; workspace: string; team: Team; target: ProposalReviewTarget; disabled: boolean;
};

export function DraftInvitation(props: Props) {
  const { team, target } = props;
  const navigation = useContext(MemoryNavigation);
  const reading = useContext(MemoryReading);
  if (!navigation) return null;
  if (team.archived) return <small>恢复来源会话后可以邀请审阅。</small>;
  if (reading === false) return <small>开启项目记忆读取后可以邀请审阅。</small>;
  if (team.status !== "completed") return <small>来源任务完成后可以邀请审阅。</small>;
  if (!eligibleReviewers(team, target).length) return <small>原团队中没有其他可审阅的队友。</small>;
  return <InvitationForm {...props} navigation={navigation} />;
}

function InvitationForm({ token, workspace, team, target, disabled, navigation }: Props & {
  navigation: NonNullable<React.ContextType<typeof MemoryNavigation>>;
}) {
  const request = useRef<AbortController | null>(null);
  const [pending, setPending] = useState(false);
  const [profiles, setProfiles] = useState<ModelProfile[]>();
  const [session, setSession] = useState("");
  const [focus, setFocus] = useState("");
  const [error, setError] = useState("");
  useEffect(() => () => { request.current?.abort(); request.current = null; }, []);
  const busy = disabled || navigation.busy || pending;
  const choices = reviewerChoices(team, target, profiles ?? []);
  const selected = choices.find(row => row.role.session_id === session);

  async function prepare(open: boolean) {
    if (busy || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setPending(true);
    setError("");
    try {
      const config = await rpc<KeiConfig>(token, "kei/config", {}, signal);
      if (signal.aborted) return;
      const ready = usableProfiles(config);
      setProfiles(ready);
      if (!open) {
        setSession(reviewerChoices(team, target, ready).find(c => c.model)?.role.session_id ?? "");
        return;
      }
      if (!selected?.model || !ready.some(p => p.id === selected.role.profile_id && p.model === selected.model))
        throw new Error("KEI 模型已变化，请重新选择审阅角色。");
      const destination: Destination = { kind: "team", id: team.id, origin: {
        session, agent: selected.role.id,
        draftInvitation: { target, focus, workspace, profile: selected.role.profile_id },
      } };
      await checkMemorySource(token, workspace, destination, signal);
      if (signal.aborted) return;
      const { id, proposal_id, version, updated_at } = target;
      const [view, result] = await Promise.all([
        rpc<Proposals>(token, "projectMemory/proposals", { id, proposal_id }, signal),
        rpc<{ team: Team }>(token, "teams/inspect", { id: team.id, workspace }, signal),
      ]);
      if (signal.aborted) return;
      const drafts = view.proposals?.filter(p => p.id === proposal_id);
      const versions = drafts?.length === 1 ? drafts[0].versions : undefined;
      const latest = versions?.[0];
      if (view.workspace !== workspace || view.current?.id !== id || !canInviteReviewer(versions, latest) ||
          latest?.version !== version || latest.updated_at !== updated_at ||
          latest.actor.team_id !== team.id || latest.actor.agent_id !== target.author_id ||
          latest.actor.session_id !== target.author_session_id)
        throw new Error("稿件已更新或不再待合并，请重新打开方案。");
      if (result.team?.id !== team.id || !resolveDraftInvitation(result.team, destination.origin!, workspace))
        throw new Error("团队或角色会话已变化，请刷新审阅记录。");
      await navigation.open(token, workspace, destination, undefined, signal);
    } catch (failure) {
      if (!signal.aborted) setError(errorText(failure));
    } finally {
      if (request.current === controller) {
        request.current = null;
        setPending(false);
      }
    }
  }

  return <div className="mp-invite">
    <div className="mp-review-line">
      <button className="sc-button" type="button" disabled={busy} onClick={() => void prepare(false)}>
        {profiles ? "刷新可用模型" : "邀请队友审阅"}
      </button>
      {profiles && <select className="sc-input" aria-label="审阅角色" disabled={busy}
        value={session} onChange={e => { setSession(e.target.value); setError(""); }}>
        {!session && <option value="">选择审阅角色</option>}
        {choices.map(({ role, model, reviewed }) => {
          const sameName = team.agents.some(r => r.id !== role.id && r.name === role.name);
          return <option key={role.id} value={role.session_id} disabled={!model}>
            {role.name || role.id}{sameName && role.name ? `（${role.id}）` : ""} · {model ?? "模型未就绪"}
            {role.delivery === "final" ? " · 负责最终交付" : ""}{reviewed ? " · 已审阅" : ""}
          </option>;
        })}
      </select>}
    </div>
    {profiles && !choices.some(c => c.model) && <small>请先在 KEI API 设置中连接队友使用的模型，再刷新。</small>}
    {profiles && choices.some(c => c.model) && <>
      <textarea className="sc-input" aria-label="审阅重点" disabled={busy} rows={2} value={focus}
        onChange={e => setFocus(e.target.value)} placeholder="审阅重点（选填），例如核对统计口径与跨月边界" />
      <div className="mp-review-line">
        <span>仅追加到原会话草稿。发送后会更新{selected?.role.delivery === "final" ? "最终交付角色" : "该角色"}的最新答复。</span>
        <button type="button" className="sc-button" disabled={busy || !selected?.model}
          onClick={() => void prepare(true)}><Pencil2Icon />前往会话起草</button>
      </div>
    </>}
    {error && <div role="alert" className="pm-error">{error}</div>}
  </div>;
}
