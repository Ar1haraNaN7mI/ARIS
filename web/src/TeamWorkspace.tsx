import { composerDraftKey, lastConversation, readDraft, rememberConversation } from "./workspaceConversations";
import { ProjectSidebar, type ProjectNavigation, type Destination } from "./ProjectSidebar";
import { matchesDeliveryRoles, resolveMemoryTunnel } from "./settings/MemoryNavigation";
import { resolveDraftInvitation } from "./draftInvitation";
import { authorRequest, resolveResultRole } from "./resultNavigation";
import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import { ChatBubbleIcon, Cross1Icon, FileTextIcon, GearIcon, HamburgerMenuIcon, ReloadIcon, StopIcon } from "@radix-ui/react-icons";
import { rpc } from "./api";
import { useHarness } from "./useHarness";
import { useTeams } from "./useTeams";
import { useTeamAttention } from "./attentionFeed";
import { invalidateAttention } from "./projectAttention";
import { inboxTarget, resolvedThread } from "./resultInboxModel";
import { threadTarget } from "./resultThreadModel";
import { useDeliveryImpact } from "./useDeliveryImpact";
import { useTeamActivity } from "./useTeamActivity";
import { ConversationUsage } from "./ConversationUsage";
import { DeliveryFeedback } from "./DeliveryFeedback";
import { ResultReaders } from "./ResultReaders";
import { ResultThreads } from "./ResultThreads";
import type { AnswerJump } from "./useTranscriptScroll";
import { BudgetNotice, TaskBudget } from "./TaskBudget";
import { TeamRecovery } from "./TeamRecovery";
import { canRecover } from "./laneRecovery";
import type { BudgetLimits } from "./teamTypes";
import { teamMeter } from "./liveUsage";
import { SettingsCenter } from "./SettingsCenter";
import { KeiSettingsPanel } from "./KeiSettingsPanel";
import { modelChoices, modelRouteLabel, profileProblem, usableProfiles } from "./modelChoices";
import { fixedModelHint, hasReadyModel, templateDraft } from "./templateModels";
import { ComputerSettings } from "./ComputerSettings";
import { TeamDetails } from "./TeamDetails";
import type { DeliveryFocus } from "./DeliveryDependencies";
import { TeamTimeline, MessageComposer } from "./TeamConversation";
import { ModelGlyph, ModelReel, ProcessRelay } from "./ProcessRelay";
import { AgentModelChoice } from "./ModelChoiceEvidence";
import { WorkspaceTrajectory } from "./WorkspaceTrajectory";
import { WorkflowReview } from "./WorkflowReview";
import { readBranchPlan } from "./settings/branchTask";
import type { BranchFollowup } from "./BranchFollowupComposer";
import { latestFixReview } from "./reviewFixDispatch";
import { ReviewFixes } from "./ReviewFixes";
import { useEditions } from "./EditionScope";
import { Emblem } from "./Emblem";
import { type TeamTemplate, type TeamDraft } from "./teamTypes";
import { ADMIN_VIEW, adminAgent, conversationAgents, isAdminOnly, teamIsActive, workerAgents } from "./teamConversationModel";
import type { Bootstrap, Profile } from "./types";
import { pendingMcpInput } from "./types";
import "./aris.css";
import "./workspace.css";
import "./template-models.css";

// Keep Markdown and transcript rendering out of the blank project launcher.
const ProcessChat = lazy(() => import("./ProcessChat").then(({ ProcessChat }) => ({ default: ProcessChat })));
const TeamTunnelThread = lazy(() => import("./TeamTunnel").then(({ TeamTunnelThread }) => ({ default: TeamTunnelThread })));
const TeamDelivery = lazy(() => import("./TeamDelivery").then(({ TeamDelivery }) => ({ default: TeamDelivery })));
const BranchProgress = lazy(() => import("./BranchProgress").then(({ BranchProgress }) => ({ default: BranchProgress })));
const BranchFollowupComposer = lazy(() => import("./BranchFollowupComposer").then(({ BranchFollowupComposer }) => ({ default: BranchFollowupComposer })));
const TeamComposer = lazy(() => import("./TeamComposer").then(({ TeamComposer }) => ({ default: TeamComposer })));

export { templateDraft };

export function TeamWorkspace({ initialData, latestProfile, onChat, navigation, initialTeam, initialOrigin, onLeaveBranch }: {
  navigation?: ProjectNavigation; initialTeam?: string | null; initialData?: Bootstrap;
  initialOrigin?: Destination["origin"];
  onLeaveBranch?: () => void;
  latestProfile?: Profile; onChat: (data?: Bootstrap) => void;
}) {
  const harness = useHarness(initialData, latestProfile, false);
  const { data } = harness;
  const state = useTeams(data?.token);
  const project = data?.workspace;
  useTeamAttention(project, state.teams, !state.loading && !state.pollError);
  const restored = useRef<string | undefined>(undefined);
  const newDraftKey = composerDraftKey(project);
  const { team, config } = state;
  const [settings, setSettings] = useState(false);
  const [mode, setMode] = useState<"home" | "team" | "models">("home");
  const [selection, setSelection] = useState("overview");
  const [reviewDraft, setReviewDraft] = useState<{ project: string; team: string; session: string | null; text: string }>();
  // Consume the request once, after selecting its original recipient. It must
  // never migrate to another project or overwrite a later edit to the draft.
  useEffect(() => { if (reviewDraft) setReviewDraft(undefined); }, [reviewDraft]);
  const [view, setView] = useState<"chat" | "timeline" | "browser" | "tunnel" | "delivery">("chat");
  const [answerOrigin, setAnswerOrigin] = useState<AnswerJump["origin"] & { submission?: { team: string; workspace: string } }>();
  const [inboxFocus, setInboxFocus] = useState<NonNullable<Destination["origin"]>["resultInbox"]>();
  const originTeam = answerOrigin?.submission?.team ?? answerOrigin?.receipt?.team ?? initialTeam;
  const originProject = answerOrigin?.submission?.workspace ?? answerOrigin?.receipt?.workspace ?? (answerOrigin?.memoryCheck ? initialData?.workspace ?? project : project);
  const [channel, setChannel] = useState<{
    project?: string; team: string; id: string; focusMessageId?: string; fromDispatch?: boolean;
  }>();
  const [mobileNav, setMobileNav] = useState(false);
  const [details, setDetails] = useState<boolean | DeliveryFocus>(false);
  const [arrivalRevision, setArrivalRevision] = useState<string>();
  const [createOpen, setCreateOpen] = useState(false);
  const [draftVersion, setDraftVersion] = useState(0);
  const [quickGoal, setQuickGoal] = useState("");
  // A navigation seeds one temporary composer. Never read or write the
  // project's ordinary draft from this slot, even after a successful send.
  const [branchDraft, setBranchDraft] = useState(() => {
    const draft = initialOrigin?.branchDraft;
    if (initialTeam === null && initialData?.token && initialData.workspace &&
        draft?.workspace === initialData.workspace && draft.text.trim())
      return { ...draft, token: initialData.token };
  });
  const connection = data ?? initialData;
  const branch = branchDraft && connection?.token === branchDraft.token &&
    connection.workspace === branchDraft.workspace ? branchDraft : undefined;
  const [initialTemplate, setInitialTemplate] = useState<TeamTemplate>();
  const [savedDraft, setSavedDraft] = useState<TeamDraft>();
  const [budgetDraft, setBudgetDraft] = useState<{ scope: string; limits: BudgetLimits }>();
  const budgetScope = JSON.stringify([data?.token, project]);
  const budget = budgetDraft?.scope === budgetScope ? budgetDraft.limits : undefined;
  const newBudget = data && <TaskBudget token={data.token} workspace={data.workspace} busy={state.busy}
    draft={budget} apply={limits => setBudgetDraft(limits ? { scope: budgetScope, limits } : undefined)} />;
  const [templates, setTemplates] = useState<TeamTemplate[]>([]);
  const [templateId, setTemplateId] = useState("");
  const [newProfile, setNewProfile] = useState("");
  const [adminProfiles, setAdminProfiles] = useState<Record<string, string>>({});
  const [localError, setLocalError] = useState("");
  const activeTeam = mode === "team" ? team : undefined;
  const plan = useMemo(() => activeTeam && readBranchPlan(activeTeam.goal), [activeTeam?.goal]);
  const followupKey = useMemo(() => plan && activeTeam && data && JSON.stringify([
    data.token, data.workspace, activeTeam.id, activeTeam.created_at, plan,
  ]), [plan, activeTeam?.id, activeTeam?.created_at, data?.token, data?.workspace]);
  const [supplement, setSupplement] = useState<BranchFollowup>();
  const branchRequest = supplement && supplement.scope === followupKey ? supplement : undefined;
  const branchPaused = !!(state.loading || state.pollError || navigation?.busy || settings || details || createOpen);
  const impact = useDeliveryImpact(details || view === "delivery" ? activeTeam : undefined,
    data, state, id => { setDetails(false); selectAgent(id); }, navigation?.busy);
  // Reuse the preview read for both entry points. A revision applies to
  // this navigation only, never to a later manual inspection.
  const arrivalTeam = typeof details === "object" ? details.team : initialTeam;
  const moved = !!arrivalRevision && !!impact?.report &&
    (impact.report.team_id !== arrivalTeam || impact.report.revision !== arrivalRevision);
  useEffect(() => {
    if (!arrivalRevision || (details && !impact?.report)) return;
    setArrivalRevision(undefined);
    if (details && moved) {
      setDetails(false);
      setLocalError("团队交付版本已变化，请刷新原清单后重新核对。");
    }
  }, [arrivalRevision, details, impact?.report, moved]);
  const activity = useTeamActivity(data?.token, activeTeam);
  const admin = activeTeam ? adminAgent(activeTeam) : undefined;
  const workers = activeTeam ? workerAgents(activeTeam) : [];
  const editions = useEditions();
  const agent = workers.find((item) => item.id === selection);
  const selectedAdmin = !!admin && (selection === ADMIN_VIEW || selection === admin.id);
  const conversation = selectedAdmin ? admin : agent;
  const recipient = inboxFocus && inboxTarget(inboxFocus.item);
  const focusedItem = inboxFocus && recipient && view === "chat" && inboxFocus.workspace === project &&
    activeTeam?.id === recipient.team_id && !selectedAdmin && agent?.id === recipient.agent_id &&
    agent.session_id === recipient.session_id ? inboxFocus.item : undefined;
  useEffect(() => {
    if (inboxFocus && !focusedItem) setInboxFocus(undefined);
  }, [inboxFocus, focusedItem]);
  const pending = agent && pendingMcpInput(activity.sessions[agent.id]);
  const channels = activeTeam?.tunnels || [];
  const focusedTunnel = channel && channel.project === project && channel.team === activeTeam?.id
    ? channels.find((item) => item.id === channel.id) : undefined;
  const relatedChannels = agent ? channels.filter((item) => item.participants.includes(agent.id)) : channels;
  const finalAuthor = workers.find((item) => item.delivery === "final");
  const simple = isAdminOnly(activeTeam);
  const running = teamIsActive(activeTeam);
  const fixReview = useMemo(() => activeTeam && latestFixReview(activeTeam), [activeTeam]);
  function openFixReceipt(author: string, session: string, turn: string) {
    const matches = workers.filter(a => a.id === author || a.session_id === session);
    if (!activeTeam || !data || matches.length !== 1 || matches[0].id !== author || matches[0].session_id !== session) {
      setLocalError("原作者会话已变化，请在复盘中核对派工记录。");
      return;
    }
    selectAgent(author);
    setAnswerOrigin({ agent: author, session, receipt: { kind: "revision", turn, team: activeTeam.id, workspace: data.workspace } });
  }
  const adminBusy = activeTeam?.admin?.phase === "planning";
  const profiles = usableProfiles(config);
  const profile = config?.profiles.find((item) => item.id === conversation?.profile_id);
  const reelAgent = agent || admin || activeTeam?.agents.find((item) => item.status === "running") || activeTeam?.agents[0];
  const reelProfile = mode === "team" ? (!agent && activeTeam && adminProfiles[activeTeam.id]) || reelAgent?.profile_id : newProfile;
  const unavailable = config && reelProfile && !profiles.some(p => p.id === reelProfile)
    ? profileProblem(config.profile_status?.[reelProfile]) || "档案未就绪" : "";
  const selectedTemplate = templates.find((item) => item.id === templateId);
  useEffect(() => {
    if (view !== "chat" || mode !== "team" || team?.id !== originTeam || project !== originProject) setAnswerOrigin(undefined);
  }, [view, mode, team?.id, originTeam, project, originProject]);
  useEffect(() => {
    if (!data?.token) return;
    const abort = new AbortController();
    void rpc<{ templates: TeamTemplate[] }>(data.token, "templates/list", {}, abort.signal).then((result) => { if (!abort.signal.aborted) setTemplates(result.templates); }).catch(() => { if (!abort.signal.aborted) setLocalError("模板暂时无法读取，可以直接发送消息。"); });
    return () => abort.abort();
  }, [data?.token, createOpen]);
  useEffect(() => {
    const desktop = window as Window & { __ARIS_DESKTOP__?: boolean; ipc?: { postMessage?: (message: string) => void } };
    if (data && desktop.__ARIS_DESKTOP__) desktop.ipc?.postMessage?.(JSON.stringify({ event: "aris-ready", version: 1 }));
  }, [data]);
  useEffect(() => {
    if (!project || state.loading || state.pollError || restored.current === project) return;
    restored.current = project;
    if (initialTeam === null) { rememberConversation(project); return; }
    const last = initialTeam ? { team: initialTeam, agent: "overview" } : lastConversation(project);
    const saved = last && state.teams.find((item) => item.id === last.team);
    const inbox = initialOrigin?.resultInbox;
    if (inbox) {
      const owner = inboxTarget(inbox.item);
      const target = saved && threadTarget(project, saved, workerAgents(saved).find(a => a.id === owner.agent_id));
      if (!saved || !target || inbox.workspace !== project || owner.team_id !== initialTeam ||
          state.teams.filter(item => item.id === initialTeam).length !== 1 ||
          owner.session_id !== target.session_id || owner.agent_id !== initialOrigin.agent ||
          owner.session_id !== initialOrigin.session || owner.agent_id === adminAgent(saved)?.id) {
        setLocalError("协商角色会话已变化，请刷新收件箱后重新打开。");
        invalidateAttention(project, "settings");
        return;
      }
      setInboxFocus(inbox);
    }
    if (saved?.archived) { setLocalError("来源会话已归档，请先在项目侧栏恢复会话。"); return; }
    if (last && saved) {
      const dependencies = initialOrigin?.dependencies;
      if (dependencies && !matchesDeliveryRoles(dependencies, project,
        workerAgents(saved).map(({ id, session_id }) => ({ agent_id: id, session_id })))) {
        setLocalError("交付对应的角色会话已变化，请从项目记忆重新核对。");
        return;
      }
      const members = conversationAgents(saved);
      // A role ID can be reused after a roster change. Only open the lane
      // that owns the original session, including a standalone administrator.
      const match = initialOrigin
        ? members.find(member => initialOrigin.session
          ? member.session_id === initialOrigin.session && (!initialOrigin.agent || member.id === initialOrigin.agent)
          : member.id === initialOrigin.agent)
        : members.find(member => member.id === last.agent);
      const lane = match?.id ?? "overview";
      if (initialTeam && (initialOrigin?.resultRead || initialOrigin?.resultAuthor)) {
        const role = resolveResultRole(saved, initialOrigin, project);
        if (!role || !match || match.id !== role.id || match.session_id !== role.session_id) {
          setLocalError("交付或角色会话已变化，或团队正在工作，请刷新读取记录后重试。");
          return;
        }
        if (initialOrigin.resultAuthor) {
          const text = authorRequest(initialOrigin.resultAuthor);
          if (text) setReviewDraft({ team: saved.id, project, session: initialOrigin.session!, text });
        }
      }
      if (initialTeam && initialOrigin?.draftInvitation) {
        const invitation = resolveDraftInvitation(saved, initialOrigin, project);
        if (!invitation || !match || match.session_id !== invitation.session) {
          setLocalError("审阅角色、模型或会话已变化，请从项目记忆重新邀请。");
          return;
        }
        setReviewDraft(invitation);
      }
      if (initialTeam) rememberConversation(project, saved.id, lane);
      state.select(saved.id);
      setMode("team");
      setSelection(lane);
      if (initialTeam && dependencies) {
        setArrivalRevision(dependencies.revision);
        setDetails(dependencies.revision && match && initialOrigin?.agent && initialOrigin.session
          ? { team: saved.id, revision: dependencies.revision, agent: match.id, session: initialOrigin.session }
          : true);
      } else if (initialTeam && (initialOrigin?.tunnel || initialOrigin?.message)) {
        const source = resolveMemoryTunnel(saved, { kind: "team", id: initialTeam, origin: initialOrigin });
        if (source) {
          setChannel({ ...source, team: initialTeam, project });
          setView("tunnel");
        } else {
          setLocalError("协作原文已移除或发生变化，已打开来源会话。");
        }
      } else if (initialTeam && (initialOrigin?.assistant || initialOrigin?.write || initialOrigin?.resultRead)) {
        setAnswerOrigin(initialOrigin);
      }
    }
    if (initialTeam && !saved) setLocalError("此会话已移除或不属于当前项目。");
  }, [project, state.loading, state.pollError, state.teams, state.select, initialTeam, initialOrigin]);
  function leaveBranch() {
    if (!branchDraft) return;
    onLeaveBranch?.();
    setBranchDraft(undefined);
    setSavedDraft(undefined);
    setCreateOpen(false);
    setInitialTemplate(undefined);
    setTemplateId("");
    setBudgetDraft(undefined);
    setNewProfile("");
  }
  useEffect(() => {
    if (branchDraft && !branch) leaveBranch();
  }, [branchDraft, branch]);
  function selectTeam(id: string, agentId = "overview") {
    leaveBranch();
    setInboxFocus(undefined); setAnswerOrigin(undefined); restored.current = project;
    rememberConversation(project, id, agentId); state.select(id); setMode("team"); setSelection(agentId); setView("chat"); setMobileNav(false);
  }
  function selectAgent(id: string) { setInboxFocus(undefined); setAnswerOrigin(undefined); rememberConversation(project, activeTeam?.id, id); setSelection(id); setView("chat"); setMobileNav(false); }
  function openTunnel(id: string, tunnelId: string, focusMessageId?: string, fromDispatch = false) {
    if (activeTeam?.id !== id) selectTeam(id);
    setChannel({ id: tunnelId, team: id, project, focusMessageId, fromDispatch }); setView("tunnel"); setMobileNav(false);
  }
  function newChat() {
    leaveBranch();
    restored.current = project; rememberConversation(project); state.select(undefined); setMode("home");
    setSelection("overview"); setView("chat"); setMobileNav(false); setLocalError(""); if (mode !== "home") setBudgetDraft(undefined);
  }
  function chooseRecentModel(id: string) {
    if (branch) {
      setMode("home");
      setLocalError("");
    } else newChat();
    setNewProfile(id);
  }
  function createTeam(draft: TeamDraft) {
    return state.create(budget ? { ...draft, budget } : draft);
  }
  function startDraft(template?: TeamTemplate) { setSavedDraft(undefined); setInitialTemplate(template); setDraftVersion((value) => value + 1); setCreateOpen(true); setMobileNav(false); }
  async function sendNewGoal(goal: string) {
    setLocalError("");
    if (!profiles.length) { setLocalError("请先连接一个模型，再发送消息。"); setMode("models"); return; }
    if (newProfile && unavailable && !selectedTemplate) {
      setLocalError("当前选择的模型" + unavailable + "，请在顶部切换模型或检查 KEI API。");
      return;
    }
    const draft = selectedTemplate && templateDraft(selectedTemplate, goal, profiles, newProfile);
    if (draft && draft.agents.some(member => !hasReadyModel(member, profiles))) {
      setSavedDraft(draft);
      setInitialTemplate(selectedTemplate);
      setDraftVersion(current => current + 1);
      setCreateOpen(true);
      return;
    }
    const created = draft ? await createTeam(draft) : budget
      ? await state.admin(goal, undefined, newProfile || undefined, budget)
      : await state.admin(goal, undefined, newProfile || undefined);
    if (!created) return;
    setBudgetDraft(undefined);
    selectTeam(created.id, !selectedTemplate ? adminAgent(created)?.id : undefined); setQuickGoal("");
    if (selectedTemplate) await state.run(created.id);
    return created;
  }
  function readyToSend(fixed?: string) {
    if (!config?.profile_status || !fixed) return true;
    const status = config.profile_status[fixed];
    if (status?.state === "ready") return true;
    const label = config.profiles.find(p => p.id === fixed)?.name || fixed;
    setLocalError(label + " · " + (profileProblem(status) || "档案已移除") + "，请切换模型或在 KEI API 中补全配置。");
    return false;
  }
  async function sendFollowUp(text: string) {
    if (!activeTeam) return;
    const selected = adminProfiles[activeTeam.id];
    if (!running && !readyToSend(agent?.profile_id || selected || activeTeam.admin?.profile_id)) return;
    setLocalError("");
    setAnswerOrigin(undefined);
    return agent ? state.message(activeTeam.id, text, agent.id) : state.admin(text, activeTeam.id, selected);
  }
  function resumeTeam() {
    if (!activeTeam) return;
    const waiting = activeTeam.agents.find(member => member.status === "waiting_input");
    if (activeTeam.status === "waiting_input" && waiting) {
      selectTeam(activeTeam.id, waiting.id);
      return;
    }
    if (activeTeam.admin && ["failed", "cancelled"].includes(activeTeam.admin.phase)) {
      if (!readyToSend(adminProfiles[activeTeam.id] || activeTeam.admin.profile_id)) return;
      void state.admin("继续完成上一次未完成的请求。", activeTeam.id, adminProfiles[activeTeam.id]);
    } else {
      void state.run(activeTeam.id);
    }
  }
  function changeModel(id: string) {
    setLocalError("");
    if (!id) { if (!profiles.length) setMode("models"); else setNewProfile(""); return; }
    if (activeTeam && reelAgent) {
      if (running) { setLocalError("本轮执行完成后可切换模型。"); return; }
      if (admin && !agent) setAdminProfiles((current) => ({ ...current, [activeTeam.id]: id }));
      else void state.model(activeTeam.id, reelAgent.id, id);
    } else setNewProfile(id);
  }
  const recovery = data && canRecover(activeTeam) ? {
    token: data.token, workspace: data.workspace, team: activeTeam, config, selected: agent?.id,
    busy: state.busy || !!navigation?.busy, configure: () => setMode("models"), recover: state.recover,
  } : undefined;
  return <div className={`aris-shell aw-shell lp-shell ${mobileNav ? "aw-nav-open" : ""} ${mode === "models" ? "lp-settings-mode" : ""}`}>
    <header className="aw-topbar"><button className="aw-icon aw-nav-toggle" aria-label="切换任务侧栏" onClick={() => setMobileNav((value) => !value)}><HamburgerMenuIcon /></button><button className="aw-brand" onClick={newChat}><Emblem size={22} /><strong>ARIS</strong><small className="lp-project-name" title={project}>{project?.split(/[\\/]/).filter(Boolean).at(-1) || "工作区"}</small></button><ModelReel allowAuto={mode !== "team"} profiles={profiles} selected={reelProfile} unavailable={unavailable} onSelect={changeModel} /><div className="aw-top-tools">{running && activeTeam ? <button className="aw-button" disabled={state.busy || activeTeam.status === "cancelling"} onClick={() => void state.cancel(activeTeam.id)}><StopIcon />{activeTeam.status === "cancelling" ? "停止中" : "停止"}</button> : recovery ? <TeamRecovery {...recovery} toolbar /> : activeTeam && activeTeam.status !== "completed" && <button className="aw-button primary" disabled={state.busy} onClick={resumeTeam}>{activeTeam.status === "waiting_input" ? "补充信息" : "▶ 继续"}</button>}<button className="aw-button" onClick={() => setMode("models")}><span className={`aw-connection ${profiles.length ? "ready" : ""}`} />KEI API</button><SettingsCenter harness={harness} open={settings} onOpenChange={(open) => { setSettings(open); if (open) setMobileNav(false); else void state.refreshConfig(); }} /></div></header>
    {mobileNav && <button className="aw-nav-scrim" aria-label="关闭任务侧栏" onClick={() => setMobileNav(false)} />}
    <aside className="aw-sidebar">
      <ProjectSidebar data={data} navigation={navigation} mode="team" busy={state.busy} loading={state.loading}
        teams={state.teams} profiles={config?.profiles} sessions={harness.sessions} selected={activeTeam?.id}
        onChange={(kind, id, change) => {
          if (kind === "chat") harness.applyConversationChange(id, change);
          else state.applyConversationChange(id, change);
        }}
        agent={selection} currentInboxItem={focusedItem && !resolvedThread(focusedItem) ? focusedItem : undefined}
        onNew={newChat} onSelect={selectTeam} />
      <footer className="lp-sidebar-footer">
        <button disabled={state.busy || navigation?.busy} onClick={() => onChat(data)}><ChatBubbleIcon />独立聊天</button>
        <button onClick={() => startDraft(selectedTemplate)}><GearIcon />模板与智能体</button>
      </footer>
    </aside>
    <main className="aw-main">
      {(localError || state.error || harness.connectionError) && <div className="aw-global-error" role="alert"><span>{localError || state.error || harness.connectionError}</span><button className="aw-icon" aria-label="重试连接" onClick={() => { setLocalError(""); state.retry(); }}><ReloadIcon /></button></div>}
      {mode === "models" ? <><div className="aw-page-header"><div><span>工作区 / 设置</span><h1>模型与连接</h1></div><button className="aw-button" onClick={() => setMode(team && !branch ? "team" : "home")}>返回聊天</button>{savedDraft && <button className="aw-button primary" onClick={() => setCreateOpen(true)}>继续编辑团队</button>}</div><div className="aw-settings-body">{data && <KeiSettingsPanel token={data.token} onChanged={state.refreshConfig} />}</div></> : <>
        <ProcessRelay teams={state.teams} profiles={config?.profiles || []} selectedTeamId={activeTeam?.id} selectedAgentId={conversation?.id} onSelect={selectTeam} onOpenTunnel={openTunnel} />
        <header className="lp-conversation-head">
          <span className="lp-thread-tag">{activeTeam ? activeTeam.name : "新会话"}</span>
          <strong>{view === "tunnel" ? "角色协作" : view === "delivery" ? "最终交付" : conversation ? conversation.name : simple ? "ARIS" : activeTeam ? "全部会话" : "ARIS"}</strong>
          <span className="lp-head-context">{conversation ? profile?.model || conversation.profile_id : simple ? activeTeam?.admin?.model_id : activeTeam ? `${workers.length} 个子任务` : data?.workspace.split(/[\\/]/).filter(Boolean).at(-1)}</span>
          {activeTeam && <div className="lp-view-actions">
            <button aria-pressed={view === "chat"} onClick={() => setView("chat")}>对话</button>
            {relatedChannels.length > 0 && <button aria-pressed={view === "tunnel"} onClick={() => openTunnel(activeTeam.id, relatedChannels.at(-1)!.id)}>协作</button>}
            {finalAuthor && <button aria-pressed={view === "delivery"} onClick={() => setView("delivery")}>最终交付</button>}
            <button aria-pressed={view === "timeline"} onClick={() => setView("timeline")}>记录</button>
            {agent && <button aria-pressed={view === "browser"} onClick={() => setView("browser")}>浏览器</button>}
            <button aria-label="交付与回滚" title="查看交付依赖、共享文件与回滚" onClick={() => setDetails(true)}><FileTextIcon /></button>
          </div>}
        </header>
        {activeTeam && data && <ConversationUsage token={data.token} workspace={data.workspace}
          target={{ team_id: activeTeam.id }} selected={conversation?.session_id ?? undefined}
          navigation={{
            team: activeTeam,
            open: ({ agent, session, turn, kind }) => {
              selectAgent(agent);
              setAnswerOrigin({ agent, session, receipt: { kind, turn, team: activeTeam.id, workspace: data.workspace } });
            },
            openTunnel: (id, message) => openTunnel(activeTeam.id, id, message, true),
          }}
          toolbar={<>
            <TaskBudget token={data.token} workspace={data.workspace} busy={state.busy}
              team={activeTeam} save={state.setBudget} />
            {view === "chat" && agent && <DeliveryFeedback token={data.token} workspace={data.workspace}
              team={activeTeam} agent={agent} disabled={state.busy || navigation?.busy} />}
            {view === "chat" && agent && <ResultReaders token={data.token} workspace={data.workspace}
              team={activeTeam} agent={agent} disabled={state.busy || navigation?.busy} />}
            {view === "chat" && agent && <ResultThreads token={data.token} workspace={data.workspace}
              focus={focusedItem}
              team={activeTeam} agent={agent} disabled={state.busy || navigation?.busy}
              onPrepare={project && !pending && !running && !adminBusy && !state.pollError && activeTeam.status !== "waiting_input"
                ? text => setReviewDraft({ project, team: activeTeam.id, session: agent.session_id!, text }) : undefined} />}
          </>}
          reading={teamMeter(activeTeam, activity.sessions, data.workspace)} />}
        {activeTeam && data && plan && followupKey && <Suspense fallback={null}>
          <BranchProgress team={activeTeam} plan={plan} token={data.token} workspace={data.workspace}
            paused={branchPaused} disabled={state.busy} sessions={activity.sessions} profiles={config?.profiles}
            controller={adminProfiles[activeTeam.id] || undefined}
            onSchedule={!branchRequest && !running && !adminBusy && !branchPaused && !state.busy &&
                activeTeam.status !== "waiting_input" ? async request => {
              const selected = adminProfiles[activeTeam.id] || undefined;
              if (request.workspace !== data.workspace || !readyToSend(selected || activeTeam.admin?.profile_id)) return;
              setLocalError("");
              return state.scheduleBranch(activeTeam.id, request, selected);
            } : undefined}
            onWrite={(agent, session, write) => {
              selectAgent(agent);
              setAnswerOrigin({ agent, session, write, submission: { team: activeTeam.id, workspace: data.workspace } });
            }}
            onAgent={selectAgent} onTunnel={(id, message) => openTunnel(activeTeam.id, id, message)}
            onPrepare={!branchRequest && !running && !adminBusy && !branchPaused && !state.busy &&
                activeTeam.status !== "waiting_input" ? (text, ids) => {
              selectAgent("overview");
              setSupplement({ scope: followupKey, text, ids });
            } : undefined} />
        </Suspense>}
        {activeTeam && <BudgetNotice team={activeTeam} />}
        {view === "chat" && recovery && <TeamRecovery {...recovery} />}
        {view === "chat" && activeTeam && agent && <AgentModelChoice key={activeTeam.id} agent={agent} />}
        {initialTeam && restored.current !== project && !activeTeam
          ? <div role="status" className="lp-empty-chat">{state.pollError ? "暂时无法读取这段会话" : "正在读取会话…"}</div>
          : activeTeam ? <>
          {activity.error && <div className="aw-global-error" role="alert">执行记录读取失败：{activity.error}</div>}
          <Suspense fallback={<div className="lp-content-scroll" role="status">正在加载对话…</div>}>
          {view === "tunnel" && focusedTunnel
            ? <TeamTunnelThread key={focusedTunnel.id} team={activeTeam} tunnel={focusedTunnel}
                workspace={data?.workspace} feedbackDisabled={state.busy || navigation?.busy}
                token={data?.token} focusMessageId={channel?.focusMessageId} fromDispatch={channel?.fromDispatch}
                onSelectActor={selectAgent} onSelectTunnel={id => openTunnel(activeTeam.id, id)} />
            : view === "delivery" && data
            ? <Suspense fallback={<p className="lp-delivery-notice" role="status">正在读取最终交付…</p>}>
                <TeamDelivery key={activeTeam.id} team={activeTeam} token={data.token} workspace={data.workspace}
                  feedbackDisabled={state.busy || navigation?.busy}
                  onPrepareRevision={project && !state.busy && !running && !navigation?.busy ? text => {
                    selectAgent("overview");
                    setReviewDraft({ project, team: activeTeam.id, session: null, text });
                  } : undefined}
                  impact={impact} onOpenTunnel={(id) => openTunnel(activeTeam.id, id)} />
              </Suspense>
            : view === "timeline"
            ? <div className="lp-content-scroll"><TeamTimeline team={activeTeam} token={data?.token} workspace={data?.workspace} sessions={activity.sessions} onSelectAgent={selectAgent}
                onOpenTunnel={(id, message) => openTunnel(activeTeam.id, id, message)} /></div>
            : view === "browser" && agent && data
            ? <div className="lp-content-scroll"><ComputerSettings token={data.token} agentId={agent.session_id || agent.id} /></div>
            : <ProcessChat team={activeTeam} token={data?.token} workspace={data?.workspace} sessions={activity.sessions}
                onPrepareReview={project && !running && !adminBusy && !state.pollError && !state.busy && !navigation?.busy && activeTeam.status !== "waiting_input"
                  ? (actor, text) => {
                    if (!actor.session_id) return;
                    if (!answerOrigin?.resultRead || conversation?.session_id !== actor.session_id) selectAgent(actor.id);
                    setReviewDraft({ project, team: activeTeam.id, session: actor.session_id, text });
                  } : undefined}
                jump={answerOrigin && activeTeam.id === originTeam && project === originProject
                  ? { origin: answerOrigin, clear: () => setAnswerOrigin(undefined) } : undefined}
                profiles={config?.profiles || []} agentId={conversation?.id} onSelectAgent={selectAgent} onOpenTunnel={(id, message) => openTunnel(activeTeam.id, id, message)} />}
          </Suspense>
          {activity.approvals.length > 0 && <section className="aw-approvals" aria-label="待确认的操作">
            {activity.approvals.map((approval) => <div key={approval.request_id}>
              <div><strong>{approval.name} 需要确认</strong><p>{approval.summary}</p></div>
              <button className="aw-button" onClick={() => void activity.resolve(approval.request_id, false)}>拒绝</button>
              <button className="aw-button primary" onClick={() => void activity.resolve(approval.request_id, true)}>允许这次操作</button>
            </div>)}
          </section>}
          {view === "chat" && !agent && finalAuthor?.status === "completed" && activeTeam.status === "completed" &&
            <button className="lp-open-final" onClick={() => setView("delivery")}><FileTextIcon />{finalAuthor.name} 已完成汇总 · 查看最终交付 →</button>}
          {data && fixReview && (running || activeTeam.status === "waiting_input") &&
            <div className="wr-panel"><div className="wr-body">
              <ReviewFixes label="最近一批修订进度" token={data.token} workspace={data.workspace} teamId={activeTeam.id}
                reviewId={fixReview} disabled onReceipt={openFixReceipt} />
            </div></div>}
          {data && ["completed", "failed", "cancelled"].includes(activeTeam.status) &&
            <WorkflowReview key={activeTeam.events.at(-1)?.at || activeTeam.admin?.request_id} token={data.token} subject="team_id" id={activeTeam.id}
              workspace={data.workspace}
              fixReview={fixReview} disableFixes={state.busy || !!state.pollError || !!navigation?.busy}
              onFixReceipt={openFixReceipt}
              onFollowups={plan => {
                const lane = plan.lanes.find(item => item.final_assembly) ?? plan.lanes[0];
                if (!lane || !plan.lanes.every(item => workers.some(author =>
                    author.id === item.agent_id && author.session_id === item.session_id))) {
                  setLocalError("交付作者或会话已变化，请重新核对修订进度。");
                  return;
                }
                setArrivalRevision(plan.revision);
                setDetails({ team: activeTeam.id, revision: plan.revision, agent: lane.agent_id, session: lane.session_id });
              }}
              onOpenTunnel={(id, message) => {
                const matches = channels.filter(channel => channel.id === id);
                if (matches.length !== 1 || matches[0].messages.filter(m => m.id === message).length !== 1) {
                  setLocalError("这条协作消息已经移除或发生变化。");
                  return;
                }
                openTunnel(activeTeam.id, id, message);
              }}
              onRevision={editions && (({ agent_id, session_id, published_turn, result_id }) => {
                if (published_turn && result_id) editions({ mode: "view", workspace: data.workspace,
                  team_id: activeTeam.id, agent_id, session_id, published_turn, result_id });
              })}
              onReceipt={row => { if (row.delivered_turn) openFixReceipt(row.agent_id, row.session_id, row.delivered_turn); }}
              startedAt={activeTeam.events.filter((event) => event.kind === "started" || event.kind === "admin_started").at(-1)?.at} />}
          {view !== "tunnel" && view !== "delivery" && <div className="lp-composer-wrap">
            {pending && <p className="model-warning" role="status">{pending.question}</p>}
            {branchRequest && data && plan && !conversation && !reviewDraft && view === "chat" ?
              <Suspense fallback={<div role="status">正在准备补交清单…</div>}>
                <BranchFollowupComposer key={branchRequest.scope} request={branchRequest} team={activeTeam} plan={plan}
                  token={data.token} workspace={data.workspace} disabled={state.busy || branchPaused || !!adminBusy || running ||
                    activeTeam.status === "waiting_input"}
                  onEdit={text => setSupplement(old => old?.scope === branchRequest.scope ? { ...old, text } : old)}
                  onCancel={() => setSupplement(old => old?.scope === branchRequest.scope ? undefined : old)}
                  onSend={sendFollowUp} />
              </Suspense> :
            <MessageComposer key={composerDraftKey(project, activeTeam.id, agent?.id) ?? activeTeam.id} draftKey={composerDraftKey(project, activeTeam.id, agent?.id)} agent={conversation} agents={simple ? undefined : workers}
              reviewDraft={reviewDraft && reviewDraft.project === project && reviewDraft.team === activeTeam.id ? reviewDraft : undefined}
              recipientLabel={activeTeam.admin ? "ARIS" : "整个团队"} files={activeTeam.files}
              running={!!running && !!agent && !adminBusy} busy={state.busy || !!adminBusy || (!agent && running)}
              onTargetChange={(id) => selectAgent(id || "overview")}
              preview={data && !agent && !running ? { token: data.token, workspace: data.workspace, teamId: activeTeam.id } : undefined}
              recall={data && (!agent || agent.session_id) ? {
                token: data.token, workspace: data.workspace, teamId: activeTeam.id,
                agentId: agent?.id, sessionId: agent?.session_id ?? undefined,
                disabled: !!pending || !!activeTeam.archived || activeTeam.status === "waiting_input" || agent?.status === "waiting_input" ||
                  !!navigation?.busy || !!state.pollError,
              } : undefined}
              onSend={sendFollowUp} />}
          </div>}
        </> : <><div className="lp-empty-chat"><Emblem size={30} /><p>开始一个新的会话</p><span>直接提问或交代任务，ARIS 会按需协作。</span>{!profiles.length && <button className="aw-button" onClick={() => setMode("models")}>连接 KEI API</button>}</div><div className="lp-composer-wrap">
          {newProfile && selectedTemplate && (!selectedTemplate.builtin || unavailable) &&
            <p className="template-model-hint" role="status">{selectedTemplate.builtin
              ? "顶部模型未就绪，内置模板将优先使用各角色的默认模型，再选择其他可用档案。"
              : fixedModelHint}</p>}
          {branch && <div className="aw-compose-footer" role="status">
            <span>项目记忆分支草稿仅在此页保留，发送后开始起草。</span>
            <button type="button" className="aw-button" disabled={state.busy || navigation?.busy} onClick={newChat}>返回原草稿</button>
          </div>}
          <MessageComposer key={branch ? "branch-draft" : newDraftKey || "new-chat"} draftKey={branch ? undefined : newDraftKey}
          newChat initialText={branch?.text ?? quickGoal}
          onDraftChange={branch ? text => setBranchDraft(old => old && { ...old, text }) : setQuickGoal}
          running={false} busy={state.busy || !!navigation?.busy} onSend={sendNewGoal}
          preview={data && !selectedTemplate ? { token: data.token, workspace: data.workspace } : undefined}
          recall={data && !selectedTemplate ? { token: data.token, workspace: data.workspace } : undefined}
          toolbar={<><select aria-label="选择工作流模板" value={templateId} onChange={(event) => setTemplateId(event.target.value)}><option value="">自动安排</option>{templates.map((template) => <option value={template.id} key={template.id}>{template.name}</option>)}</select><button type="button" className="lp-compose-action" onClick={() => startDraft(selectedTemplate)}>自定义</button>{newBudget}</>} />{state.busy && <div className="lp-planning">正在接收消息…</div>}</div></>}
      </>}
    </main>
    {mode !== "models" && <WorkspaceTrajectory teams={state.teams} activeTeamId={activeTeam?.id} selectedAgentId={view === "tunnel" ? undefined : conversation?.id} profiles={config?.profiles || []} sessions={activity.sessions} token={data?.token} workspace={data?.workspace} onSelectAgent={selectTeam} onOpenTunnel={openTunnel} />}
    <footer className="lp-footer"><span>最近</span><div>{modelChoices(profiles).slice(0, 8).map((model) => <button key={model.id} title={modelRouteLabel(model, profiles).title} onClick={() => chooseRecentModel(model.id)}><ModelGlyph family={model.family} /></button>)}</div><small>{state.teams.length} 条任务线 · {state.teams.filter(teamIsActive).length} 个运行中</small></footer>
    <Dialog.Root open={!!details && !moved} onOpenChange={setDetails}>
      <Dialog.Portal><Dialog.Overlay className="aw-dialog-overlay" />
        <Dialog.Content className="lp-details-dialog" aria-describedby={undefined}>
          <Dialog.Title className="sr-only">交付与回滚</Dialog.Title>
          {activeTeam && !moved && <TeamDetails key={JSON.stringify([project, activeTeam.id])}
            team={activeTeam} state={state} impact={impact} focus={typeof details === "object" ? details : undefined}
            onClose={() => setDetails(false)} />}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
    <Dialog.Root open={createOpen && (!branchDraft || !!branch)} onOpenChange={setCreateOpen}><Dialog.Portal><Dialog.Overlay className="aw-dialog-overlay" /><Dialog.Content className="aw-create-dialog" aria-describedby="aw-create-description"><header><div><Dialog.Title>模板与智能体</Dialog.Title><Dialog.Description id="aw-create-description">调整任务分工、依赖和每位智能体固定使用的模型。</Dialog.Description></div><Dialog.Close className="aw-icon" aria-label="关闭团队配置"><Cross1Icon /></Dialog.Close></header><div className="aw-create-scroll"><Suspense fallback={<div role="status" className="lp-empty-chat">正在打开团队配置…</div>}>
      <TeamComposer selectedProfile={mode === "team" ? undefined : newProfile} budget={newBudget} key={draftVersion} token={data?.token} config={config} busy={state.busy} initialGoal={branch?.text ?? (quickGoal || readDraft(newDraftKey))} initialTemplate={initialTemplate} initialDraft={savedDraft} onDraftChange={setSavedDraft} onConfigure={() => { setCreateOpen(false); setMode("models"); }} onCreate={async (draft) => { const created = await createTeam(draft); if (created) { setBudgetDraft(undefined); setCreateOpen(false); selectTeam(created.id); } }} />
    </Suspense></div></Dialog.Content></Dialog.Portal></Dialog.Root>
  </div>;
}
