import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  ArrowUpIcon,
  CheckIcon,
  ChevronRightIcon,
  Cross1Icon,
  HamburgerMenuIcon,
  MixerHorizontalIcon,
  ReloadIcon,
  StopIcon,
} from "@radix-ui/react-icons";
import { Message, Reasoning, ToolActivity, Transcript } from "./chat/ChatTranscript";
import { MountedCatalog } from "./extensions/MountedCatalog";
import { Emblem } from "./Emblem";
import { SettingsCenter } from "./SettingsCenter";
import { useUiPreferences, shouldSend } from "./uiPreferences";
import { unlockNotificationAudio } from "./notifications";
import { useHarness } from "./useHarness";
import { WorkflowReview } from "./WorkflowReview";
import { MemoryRecallPreview } from "./MemoryRecallPreview";
import { isRunningState } from "./events";
import type { Bootstrap, Profile } from "./types";
import { pendingMcpInput } from "./types";
import { appendReviewDraft } from "./memoryTrace";
import { ProjectSidebar, type Destination, type ProjectNavigation } from "./ProjectSidebar";
import { useTranscriptScroll } from "./useTranscriptScroll";
import { ConversationUsage } from "./ConversationUsage";
import { meter } from "./liveUsage";
import { composerDraftKey, readDraft, saveDraft, rememberChat } from "./workspaceConversations";

export function ChatWorkspace({
  onTeams,
  navigation,
  initialSession,
  initialOrigin,
  initialData,
  latestProfile,
}: {
  onTeams: (data?: Bootstrap) => void;
  navigation?: ProjectNavigation;
  initialSession?: string | null;
  initialOrigin?: Destination["origin"];
  initialData?: Bootstrap;
  latestProfile?: Profile;
}) {
  const harness = useHarness(initialData, latestProfile, true, initialSession);
  const { data, sessions, currentId, snapshot, live } = harness;
  useEffect(() => {
    if (data?.workspace) rememberChat(data.workspace, currentId);
  }, [data?.workspace, currentId]);
  const draftKey = composerDraftKey(data?.workspace ?? initialData?.workspace, "chat", currentId) ?? "";
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const draft = drafts[draftKey] ?? readDraft(draftKey);
  function setDraft(text: string) {
    saveDraft(draftKey, text);
    setDrafts((previous) => ({ ...previous, [draftKey]: text }));
  }
  const [sidebar, setSidebar] = useState(false);
  const [catalog, setCatalog] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<"plugins">();
  const [preferences] = useUiPreferences();
  const desktopReady = useRef(false);
  useEffect(() => {
    const desktop = window as Window & {
      __ARIS_DESKTOP__?: boolean;
      ipc?: { postMessage?: (message: string) => void };
    };
    if (!data || desktopReady.current || !desktop.__ARIS_DESKTOP__ || typeof desktop.ipc?.postMessage !== "function") return;
    // The native shell's smoke check waits for a real Harness bootstrap, not
    // merely an HTML navigation. The message deliberately contains no data.
    desktop.ipc.postMessage(JSON.stringify({ event: "aris-ready", version: 1 }));
    desktopReady.current = true;
  }, [data]);
  const [origin, setOrigin] = useState(initialOrigin);
  const jump = (origin?.assistant || origin?.write || origin?.resultRead) && currentId && currentId === initialSession && origin.session === currentId
    ? { origin, clear: () => setOrigin(undefined) } : undefined;
  const composer = useRef<HTMLTextAreaElement>(null);
  function selectSession(id?: string) {
    setOrigin(undefined);
    harness.selectSession(id);
  }
  function newChat() {
    if (!data || harness.submitting || navigation?.busy) return;
    selectSession();
    harness.setError("");
    setSidebar(false);
    composer.current?.focus();
  }
  useEffect(() => {
    const keydown = (event: KeyboardEvent) => {
      if (event.isComposing || !(event.ctrlKey || event.metaKey) || document.querySelector('.pr-conversation-menu, .pr-rename-dialog')) return;
      if (event.key === ",") { event.preventDefault(); setSettingsOpen((value) => !value); }
      else if (!settingsOpen && event.shiftKey && event.key.toLowerCase() === "o") {
        event.preventDefault(); newChat();
      } else if (!settingsOpen && event.shiftKey && event.key.toLowerCase() === "l") {
        event.preventDefault(); composer.current?.focus();
      }
    };
    window.addEventListener("keydown", keydown);
    window.addEventListener("pointerdown", unlockNotificationAudio);
    window.addEventListener("keydown", unlockNotificationAudio);
    return () => {
      window.removeEventListener("keydown", keydown);
      window.removeEventListener("pointerdown", unlockNotificationAudio);
      window.removeEventListener("keydown", unlockNotificationAudio);
    };
  }, [settingsOpen, data, harness.submitting, navigation?.busy]);
  useEffect(() => {
    if (data && currentId !== initialSession) setOrigin(undefined);
  }, [data, currentId, initialSession]);
  const events = snapshot?.session.events || [];
  const usage = useMemo(() => {
    const session = snapshot?.session;
    if (session && (session.id !== currentId || (session.cwd && session.cwd !== data?.workspace))) return;
    return meter(live?.receipts?.length ? [...(session?.events ?? []), ...live.receipts] : session?.events);
  }, [currentId, data?.workspace, snapshot?.session, live?.receipts]);
  const pending = !live?.running && pendingMcpInput(snapshot);
  const activeSession = sessions?.find(item => item.id === currentId);
  const prepareReview = data && currentId && snapshot?.session.id === currentId && !pending &&
    !harness.submitting && !navigation?.busy && !live?.running ? (text: string) => {
      setDraft(appendReviewDraft(draft, text));
      composer.current?.focus();
    } : undefined;
  const { scrollProps, selected, marker, notice } = useTranscriptScroll(currentId, currentId, snapshot, jump, snapshot, live, {
    token: data?.token, workspace: initialData?.workspace ?? data?.workspace,
    archived: activeSession?.archived,
    onPrepareReview: prepareReview,
  });
  const hasMessages = events.some((event) => event.type === "assistant_message"
    ? event.text?.trim() || event.reasoning?.trim()
    : ["user_message", "tool_call", "system_note"].includes(event.type));
  const empty = !hasMessages && !live?.prompt && !live?.entries.length;
  async function submit(event: FormEvent) {
    event.preventDefault();
    const sent = draft;
    if (sent.trim()) setOrigin(undefined);
    if (await harness.send(sent)) {
      if (readDraft(draftKey) === sent) saveDraft(draftKey, "");
      setDrafts((previous) => previous[draftKey] === sent || previous[draftKey] === undefined
        ? { ...previous, [draftKey]: "" } : previous);
    }
  }
  const currentApprovals = harness.approvals.filter(
    (item) => item.task_id === (live?.taskId || snapshot?.task_id),
  );
  return (
    <div
      className={`harness ${sidebar ? "sidebar-open" : ""} ${catalog ? "catalog-open" : ""}`}
    >
      {sidebar && (
        <button
          className="mobile-scrim"
          aria-label="关闭会话侧栏"
          onClick={() => setSidebar(false)}
        />
      )}
      <aside className="sidebar">
        <a className="brand" href="/" aria-label="ARIS Harness 首页">
          <Emblem size={44} />
          <span>
            ARIS<span>UNIVERSAL HARNESS</span>
          </span>
        </a>
        <button className="outline-button" disabled={harness.submitting || navigation?.busy} onClick={() => onTeams(data)}>← 返回协作工作台</button>
        <ProjectSidebar data={data} navigation={navigation} mode="chat" busy={harness.submitting}
          sessions={sessions} selected={currentId}
          onChange={(kind, id, change) => { if (kind === "chat") harness.applyConversationChange(id, change); }}
          onNew={newChat}
          onSelect={id => { selectSession(id); setSidebar(false); }} />
        <div className="sidebar-bottom">
          <div className="operator">
            <span className="operator-avatar">
              {data?.profile.username.slice(0, 1).toUpperCase() || "—"}
            </span>
            <span>
              <b>{data?.profile.username || "连接本机…"}</b>
              <small>{data?.profile.badge_id || "OPERATOR"}</small>
            </span>
            <span className={`status-dot ${!data ? "offline" : ""}`} />
          </div>
          <SettingsCenter harness={harness} open={settingsOpen} requestedSection={settingsSection}
            onOpenChange={(open) => { setSettingsOpen(open); if (open) setSidebar(false); else setSettingsSection(undefined); }} />
        </div>
      </aside>
      <div className="workspace">
        <header className="workspace-header">
          <button
            className="icon-button mobile-menu"
            aria-label="打开会话侧栏"
            onClick={() => setSidebar(true)}
          >
            <HamburgerMenuIcon />
          </button>
          <div className="workspace-location">
            <span className="eyebrow">LOCAL WORKSPACE</span>
            <b title={data?.workspace}>
              {data?.workspace.split(/[\\/]/).filter(Boolean).at(-1) ||
                "等待连接"}
            </b>
          </div>
          <div className="header-right">
            <span
              className={`connection-label ${data?.model.ready ? "" : "muted"}`}
            >
              <span
                className={`status-dot ${data?.model.ready ? "" : "offline"}`}
              />
              {data?.model.name || "LOCAL RUNTIME"}
            </span>
            <button
              className={`outline-button catalog-toggle ${catalog ? "selected" : ""}`}
              aria-expanded={catalog}
              onClick={() => setCatalog((value) => !value)}
            >
              <MixerHorizontalIcon />
              <span>本机能力</span>
              {data && <b>{data.skills.length + data.plugins.length}</b>}
            </button>
          </div>
        </header>
        <main className="conversation">
          <div className="conversation-top">
            <span className="pr-chat-title" title={currentId}>
              {activeSession?.name || "新会话"}
            </span>
            <span className="subtle">
              {live?.running ? live.status : "独立聊天"}
            </span>
          </div>
          {currentId && data && usage && <ConversationUsage token={data.token} workspace={data.workspace}
            target={{ session_id: currentId }} reading={usage} />}
          {harness.connectionError && (
            <div className="notice error" role="alert">
              <strong>无法连接本机 Harness</strong>
              <p>{harness.connectionError}</p>
              <code>aris web</code>
              <button className="outline-button" onClick={harness.reconnect}>
                <ReloadIcon />
                重新连接
              </button>
            </div>
          )}
          {harness.eventError && (
            <div className="notice error" role="status">
              事件连接暂时中断，正在重连：{harness.eventError}
            </div>
          )}
          <div className="transcript" {...scrollProps}>
            {empty && (
              <div className="welcome">
                <div className="welcome-mark">
                  <Emblem size={144} />
                  <span>
                    ENGINEERING
                    <br />
                    DIVISION / ARIS
                  </span>
                </div>
                <span className="eyebrow">YOUR LOCAL AGENT WORKSPACE</span>
                <h1>
                  让想法，
                  <br />
                  开始运行。
                </h1>
                <p>
                  描述目标，交给 Harness。
                  <br />
                  会话、工具与工作区在本机协同。
                </p>
                <div className="welcome-registry">
                  <span>
                    <b>
                      {data
                        ? data.skills.length.toString().padStart(2, "0")
                        : "—"}
                    </b>{" "}
                    SKILLS
                  </span>
                  <span>
                    <b>
                      {data
                        ? data.plugins.length.toString().padStart(2, "0")
                        : "—"}
                    </b>{" "}
                    PLUGINS
                  </span>
                  <button onClick={() => setCatalog(true)}>
                    查看已挂载能力 <ChevronRightIcon />
                  </button>
                </div>
              </div>
            )}
            {harness.loadingSession && !snapshot && (
              <p className="loading-message" role="status">
                正在读取会话档案…
              </p>
            )}
            <Transcript key={currentId} events={events} token={data?.token} workspace={data?.workspace}
              sessionId={usage ? snapshot?.session.id : undefined}
              selected={selected} marker={marker}
              onPrepareReview={prepareReview}
              running={!!live?.running || snapshot?.state === "running"} />
            {live?.prompt &&
              !events.some(
                (event) =>
                  event.type === "user_message" &&
                  event.text === live.prompt &&
                  events.indexOf(event) > events.length - 8,
              ) && <Message role="user" text={live.prompt} />}
            {live?.entries.map((item) =>
              item.kind === "text" ? (
                <Message key={item.id} role="assistant" text={item.text} />
              ) : item.kind === "reasoning" ? (
                preferences.showThinking && <Reasoning key={item.id} text={item.text} />
              ) : (
                <ToolActivity key={item.id} item={item} running={live.running} />
              ),
            )}
            {live?.running && (
              <div className="live-status" role="status">
                <span className="status-dot pulse" />
                {live.status || "正在处理"}
                <span className="scan-line" />
              </div>
            )}
            {currentApprovals.map((item) => (
              <div className="approval" key={item.request_id}>
                <span className="eyebrow">TOOL AUTHORIZATION</span>
                <h3>{item.name}</h3>
                <pre>{item.summary}</pre>
                <div className="inline-actions">
                  <button
                    className="solid-button"
                    onClick={() =>
                      void harness.resolveApproval(item.request_id, true)
                    }
                  >
                    <CheckIcon />
                    允许执行
                  </button>
                  <button
                    className="outline-button"
                    onClick={() =>
                      void harness.resolveApproval(item.request_id, false)
                    }
                  >
                    拒绝
                  </button>
                </div>
              </div>
            ))}
            {(harness.error || live?.error) && (
              <div className="notice error" role="alert">
                {harness.error || live?.error}
              </div>
            )}
            {data && currentId && snapshot?.session.id === currentId && !live?.running && !pending &&
              (["completed", "failed", "cancelled"].includes(snapshot.state || "") || events.at(-1)?.type === "turn_end") &&
              <WorkflowReview key={snapshot.task_id || events.at(-1)?.id} token={data.token} subject="session_id" id={currentId}
                workspace={data.workspace}
                startedAt={events.filter((event) => event.type === "turn_start").at(-1)?.at} />}
            {notice}
          </div>
          <div className="composer-area">
            {pending && <p className="model-warning" role="status">{pending.question}</p>}
            {data && !data.model.ready && (
              <div className="model-warning">
                模型尚未配置凭据。请配置本机 LLM 后重启 <code>aris web</code>
                ；已有会话和能力仍可查看。
              </div>
            )}
            <form className="composer" onSubmit={(event) => void submit(event)}>
              <textarea
                ref={composer}
                aria-label="任务内容"
                placeholder={pending ? "补充所需信息，继续此任务…" : "描述你的任务…"}
                rows={3}
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
                onKeyDown={(event) => {
                  if (shouldSend({ ...event, isComposing: event.nativeEvent.isComposing }, preferences.sendKey)) {
                    event.preventDefault();
                    void submit(event);
                  }
                }}
                disabled={!data}
              />
              <div className="composer-bottom">
                <span className="composer-context">
                  <span className="status-dot" />
                  {data?.model.local ? "本机模型" : "本机工作区"}
                  <span className="composer-divider" />
                  {data?.model.name || "等待连接"}
                </span>
                {data && <MemoryRecallPreview token={data.token} workspace={data.workspace} sessionId={currentId}
                  query={draft} disabled={!!pending || harness.submitting || !!navigation?.busy || !!live?.running ||
                    isRunningState(snapshot?.state) || !!activeSession?.archived ||
                    (!!currentId && (harness.loadingSession || snapshot?.session.id !== currentId))} />}
                {live?.running ? (
                  <button
                    className="send-button stop-button"
                    type="button"
                    onClick={() => void harness.stop()}
                    disabled={!live.taskId && !snapshot?.task_id}
                    aria-label="暂停当前任务"
                  >
                    <StopIcon />
                    暂停
                  </button>
                ) : (
                  <button
                    className="send-button"
                    type="submit"
                    disabled={!data || !draft.trim() || harness.submitting}
                    aria-label={pending ? "补充并继续" : "发送任务"}
                  >
                    <ArrowUpIcon />
                  </button>
                )}
              </div>
            </form>
            <div className="composer-foot">
              <span>{preferences.sendKey === "enter" ? "Enter 发送 / Shift + Enter 换行" : "Ctrl / ⌘ + Enter 发送 / Enter 换行"}</span>
              <span>ARIS · RUST RUNTIME</span>
            </div>
          </div>
        </main>
      </div>
      {catalog && data && (
        <MountedCatalog data={data} onClose={() => setCatalog(false)} onManage={() => {
          setCatalog(false);
          setSettingsSection("plugins");
          setSettingsOpen(true);
        }} />
      )}
      <div className="notification-stack" aria-live="polite">
        {harness.notices.map((notice) => <div className="harness-notice" key={notice.id}>
          <button onClick={() => { selectSession(notice.sessionId); harness.dismissNotice(notice.id); }}>{notice.title}<small>查看会话 ↗</small></button>
          <button className="icon-button" aria-label="关闭通知" onClick={() => harness.dismissNotice(notice.id)}><Cross1Icon /></button>
        </div>)}
      </div>
    </div>
  );
}
