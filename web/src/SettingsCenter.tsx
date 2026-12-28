import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useRef,
  useState,
  type FormEvent,
} from "react";
import * as Dialog from "@radix-ui/react-dialog";
import {
  ArchiveIcon,
  ChevronRightIcon,
  Cross1Icon,
  DownloadIcon,
  GearIcon,
  MagnifyingGlassIcon,
  ReloadIcon,
  TrashIcon,
} from "@radix-ui/react-icons";
import { Emblem } from "./Emblem";
import { bootstrap, errorText, isAbort, post, rpc } from "./api";
import { KeiSettingsPanel } from "./KeiSettingsPanel";
import { AccessPasswordSettings } from "./AccessPasswordSettings";
import { ComputerSettings } from "./ComputerSettings";
import { invalidateAttention, watchAttentionOpen, type AttentionDestination } from "./projectAttention";
import { acceptVisualProfile } from "./visualStyle";
import {
  resetUiPreferences,
  useUiPreferences,
  type UiPreferences,
} from "./uiPreferences";
import type { useHarness } from "./useHarness";
import type { Profile, SessionSummary } from "./types";
import { categories } from "./settings/categories";
import { Row, Section, Select, Toggle } from "./settings/Controls";
import { AppearanceSettings, NotificationSettings, KeyboardSettings } from "./settings/WorkspacePreferences";
import "./settings-center.css";

const ExtensionSettings = lazy(() => import("./ExtensionSettings").then(({ ExtensionSettings }) => ({ default: ExtensionSettings })));
const WorkspaceSettings = lazy(() => import("./WorkspaceSettings").then(({ WorkspaceSettings }) => ({ default: WorkspaceSettings })));
const ProjectMemory = lazy(() => import("./settings/ProjectMemory").then(({ ProjectMemory }) => ({ default: ProjectMemory })));
const ProjectUsage = lazy(() => import("./settings/ProjectUsage"));

type Characteristic = "default" | "more" | "less";
type EditableSettings = {
  model?: string | null;
  thinking?: boolean | null;
  personality?: string | null;
  custom_instructions?: string;
  memory_inject: boolean;
  memory_generate: boolean;
  approval: string;
  sandbox: string;
  security_research_mode: boolean;
  characteristics?: {
    warmth: Characteristic;
    enthusiasm: Characteristic;
    headers_lists: Characteristic;
    emoji: Characteristic;
  };
};
type SettingsSnapshot = {
  settings: EditableSettings;
  effective: {
    model: string;
    thinking: boolean;
    backend: string;
    permissions: string;
    sandbox: string;
    approval: string;
    memory_available: boolean;
    memory_inject: boolean;
    memory_generate: boolean;
  };
  storage: {
    session_count: number;
    archived_count: number;
    session_bytes: number;
    memory_bytes: number;
    event_bytes: number;
    total_bytes: number;
  };
  usage: {
    session_count: number;
    message_count: number;
    user_message_count: number;
    assistant_message_count: number;
    tool_call_count: number;
    event_count: number;
    token_usage_available: false;
  };
};
type Memory = {
  id: string;
  at: string;
  query?: string;
  goal?: string;
  tool?: string;
  note: string;
  ok: boolean;
  skill?: string | null;
  plugin?: string | null;
};
type HarnessMemory = {
  id: string; problem: string; edit: string; rationale: string; prediction: string;
  context: string; observation?: string; passed?: boolean | null; measurement_ms?: number | null;
  evaluation?: string; alternative?: string;
};
type Memories = {
  memories: Memory[];
  feedback: Memory[];
  total: number;
  feedback_total: number;
  delivery_ratings?: number | null;
  experiments?: HarnessMemory[];
  proposals?: HarnessMemory[];
};
const defaultCharacteristics = {
  warmth: "default",
  enthusiasm: "default",
  headers_lists: "default",
  emoji: "default",
} as const;
const bytes = (value: number | undefined) =>
  value == null
    ? "—"
    : value < 1024
      ? `${value} B`
      : value < 1024 * 1024
        ? `${(value / 1024).toFixed(1)} KB`
        : `${(value / 1024 / 1024).toFixed(1)} MB`;
const date = (value: string | null) =>
  value
    ? new Date(value).toLocaleString("zh-CN", {
        year: "numeric",
        month: "2-digit",
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit",
      })
    : "暂无消息";
const sessionName = (value: SessionSummary) =>
  value.name || `会话 ${value.id.slice(0, 8)}`;

export function SettingsCenter({
  harness,
  open,
  onOpenChange,
  requestedSection,
}: {
  harness: ReturnType<typeof useHarness>;
  open: boolean;
  onOpenChange: (value: boolean) => void;
  requestedSection?: "plugins";
}) {
  const { data, setData } = harness;
  const [ui, patchUi] = useUiPreferences();
  const [selected, setSelected] = useState("general");
  const [search, setSearch] = useState("");
  const [reviewEditing, setReviewEditing] = useState<boolean | "fade">(false);
  const [attention, setAttention] = useState<AttentionDestination>();
  useEffect(() => watchAttentionOpen(destination => {
    if (open || reviewEditing || !data?.workspace || destination.workspace !== data.workspace) return;
    setAttention(destination);
    setSelected("project-memory");
    setSearch("");
    onOpenChange(true);
    return true;
  }), [data?.workspace, open, reviewEditing, onOpenChange]);
  useEffect(() => {
    function openProjectMemory() {
      setAttention(undefined);
      setSelected("project-memory");
      setSearch("");
      onOpenChange(true);
    }
    window.addEventListener("aris-open-project-memory", openProjectMemory);
    return () => window.removeEventListener("aris-open-project-memory", openProjectMemory);
  }, [onOpenChange]);
  const [remote, setRemote] = useState<SettingsSnapshot>();
  const [draft, setDraft] = useState<EditableSettings>();
  const shownModel = useRef(data?.model);
  useEffect(() => {
    const prior = shownModel.current;
    shownModel.current = data?.model;
    if (!open || !prior || !data || prior === data.model) return;
    const { name, backend } = data.model;
    setRemote(previous => previous && {
      ...previous, effective: { ...previous.effective, model: name, backend },
    });
    setDraft(previous => previous?.model === prior.name ? { ...previous, model: name } : previous);
  }, [data?.model, open]);
  const [allSessions, setAllSessions] = useState<SessionSummary[]>([]);
  const [memories, setMemories] = useState<Memories>();
  const [manageMemory, setManageMemory] = useState(false);
  const [manageSessions, setManageSessions] = useState(false);
  const [sessionSearch, setSessionSearch] = useState("");
  const [editingSession, setEditingSession] = useState<{
    id: string;
    name: string;
  }>();
  const [memorySearch, setMemorySearch] = useState("");
  const [username, setUsername] = useState("");
  const [badge, setBadge] = useState("");
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [permission, setPermission] = useState<
    NotificationPermission | "unsupported"
  >(() =>
    typeof Notification === "undefined"
      ? "unsupported"
      : Notification.permission,
  );
  const [confirmation, setConfirmation] = useState<{
    title: string;
    text: string;
    discardReview?: boolean;
    action: () => void | Promise<void>;
  }>();
  const reviewEditingChanged = useCallback((editing: boolean, kind?: "fade") => {
    setReviewEditing(editing && (kind ?? true));
    // A search result may have opened this page without setting selected.
    if (editing) setSelected("project-memory");
    else setConfirmation(previous => previous?.discardReview ? undefined : previous);
  }, []);
  const generation = useRef(0);
  const operation = useRef(false);
  const nativeRefresh = useRef(0);
  const matches = categories.filter((category) =>
    (reviewEditing && category.id === "project-memory") ||
    `${category.label} ${category.english} ${category.keywords}`
      .toLowerCase()
      .includes(search.toLowerCase().trim()),
  );
  const current =
    matches.find((category) => category.id === selected) || matches[0];
  const memoryWorkspace = open && current?.id === "project-memory" ? data?.workspace : undefined;
  useEffect(() => {
    if (!memoryWorkspace || attention?.workspace !== memoryWorkspace) setAttention(undefined);
  }, [memoryWorkspace, attention]);
  useEffect(() => {
    if (memoryWorkspace) return () => invalidateAttention(memoryWorkspace, "settings");
  }, [memoryWorkspace]);
  const blocked = !!busy || loading || !data;
  const experiments = memories?.experiments ?? [];
  const graded = new Set(experiments.map((entry) => entry.id));
  const harnessMemory = [
    ...(memories?.proposals ?? []).filter((entry) => !graded.has(entry.id)),
    ...experiments.slice().reverse(),
  ];
  const memoryCount = (memories?.total ?? 0) + (memories?.feedback_total ?? 0) + harnessMemory.length +
    (memories?.delivery_ratings ?? 0);
  const archived = allSessions.filter((session) => session.archived);

  function navigate(section?: string, resetSearch = false) {
    const proceed = () => {
      if (!section) return onOpenChange(false);
      setSelected(section);
      setNotice("");
      if (resetSearch) setSearch("");
    };
    if (!reviewEditing || section === "project-memory") return proceed();
    setConfirmation({
      discardReview: true,
      title: reviewEditing === "fade" ? "放弃未保存的淡出设置？" : "放弃未保存的处理记录？",
      text: reviewEditing === "fade" ? "离开后，刚填的淡出天数将丢失。" : "离开后，这条复核建议的处理方式和备注草稿将丢失。",
      action: () => {
        setConfirmation(undefined);
        proceed();
      },
    });
  }

  useEffect(() => {
    if (open && requestedSection && !attention) navigate(requestedSection, true);
  }, [open, requestedSection]);

  useEffect(() => {
    function openProjectUsage() {
      navigate("usage", true);
      onOpenChange(true);
    }
    window.addEventListener("aris-open-project-usage", openProjectUsage);
    return () => window.removeEventListener("aris-open-project-usage", openProjectUsage);
  }, [onOpenChange, reviewEditing]);

  // ChatWorkspace toggles settings directly on Ctrl/Cmd + comma.
  useEffect(() => {
    if (!open || !reviewEditing) return;
    function shortcut(event: KeyboardEvent) {
      if (event.isComposing || !(event.ctrlKey || event.metaKey) || event.key !== ",") return;
      event.preventDefault();
      event.stopPropagation();
      if (!confirmation) navigate();
    }
    window.addEventListener("keydown", shortcut, true);
    return () => window.removeEventListener("keydown", shortcut, true);
  }, [open, reviewEditing, confirmation, onOpenChange]);

  useEffect(() => { if (data) acceptVisualProfile(data.profile); }, [data?.profile]);

  useEffect(() => {
    const serial = ++generation.current;
    if (!open) {
      setConfirmation(undefined);
      setEditingSession(undefined);
      return;
    }
    if (!data) return;
    const abort = new AbortController();
    setLoading(true);
    setError("");
    setNotice("");
    setRemote(undefined);
    setDraft(undefined);
    setMemories(undefined);
    setAllSessions([]);
    setConfirmation(undefined);
    setEditingSession(undefined);
    setUsername(data.profile.username);
    setBadge(data.profile.badge_id);
    const read = async () => {
      const results = await Promise.allSettled([
        rpc<SettingsSnapshot>(data.token, "settings/get", {}, abort.signal),
        rpc<{ sessions: SessionSummary[] }>(
          data.token,
          "sessions/list",
          { all: true },
          abort.signal,
        ),
        rpc<Memories>(data.token, "memory/list", {}, abort.signal),
      ]);
      if (abort.signal.aborted || serial !== generation.current) return;
      const [settings, sessions, memory] = results;
      if (settings.status === "fulfilled") {
        setRemote(settings.value);
        setDraft({
          ...settings.value.settings,
          model: settings.value.effective.model,
          thinking: settings.value.effective.thinking,
        });
      }
      if (sessions.status === "fulfilled")
        setAllSessions(sessions.value.sessions);
      if (memory.status === "fulfilled") setMemories(memory.value);
      const failures = results.filter((result) => result.status === "rejected");
      if (failures.length)
        setError(
          failures
            .map((result) =>
              errorText((result as PromiseRejectedResult).reason),
            )
            .join("；"),
        );
      setLoading(false);
    };
    void read();
    return () => {
      ++generation.current;
      abort.abort();
    };
  }, [open, data?.token]);


  function local(patch: Partial<UiPreferences>) {
    try {
      patchUi(patch);
      setNotice("已保存到当前浏览器。");
      setError("");
    } catch (failure) {
      setError(errorText(failure));
    }
  }
  async function perform(
    label: string,
    action: (isCurrent: () => boolean) => Promise<void>,
  ) {
    if (operation.current) return false;
    const serial = generation.current;
    const isCurrent = () => generation.current === serial;
    operation.current = true;
    setBusy(label);
    setNotice("");
    setError("");
    try {
      await action(isCurrent);
      if (isCurrent()) setNotice("已保存。");
      return isCurrent();
    } catch (failure) {
      if (generation.current === serial && !isAbort(failure))
        setError(errorText(failure));
      return false;
    } finally {
      operation.current = false;
      setBusy("");
    }
  }
  async function saveSettings(patch: Partial<EditableSettings>) {
    if (!data) return;
    await perform("保存设置", async (isCurrent) => {
      const result = await rpc<SettingsSnapshot>(
        data.token,
        "settings/update",
        { patch },
      );
      if (!isCurrent()) return;
      setRemote(result);
      setData(
        (previous) =>
          previous && {
            ...previous,
            model: { ...previous.model, name: result.effective.model },
          },
      );
    });
  }
  async function reloadLists(isCurrent: () => boolean) {
    if (!data) return;
    const [sessions, memory, settings] = await Promise.all([
      rpc<{ sessions: SessionSummary[] }>(data.token, "sessions/list", {
        all: true,
      }),
      rpc<Memories>(data.token, "memory/list"),
      rpc<SettingsSnapshot>(data.token, "settings/get"),
    ]);
    if (!isCurrent()) return;
    setAllSessions(sessions.sessions);
    setMemories(memory);
    setRemote(settings);
    await harness.refreshSessions();
  }
  async function refreshNativeSettings() {
    if (!data) return;
    const serial = generation.current;
    const request = ++nativeRefresh.current;
    try {
      const [settings, state] = await Promise.all([
        rpc<SettingsSnapshot>(data.token, "settings/get"),
        bootstrap(undefined, data.workspace),
      ]);
      if (serial !== generation.current || request !== nativeRefresh.current)
        return;
      setRemote(settings);
      setDraft((previous) => previous && {
        ...previous,
        model: settings.effective.model,
        thinking: settings.effective.thinking,
      });
      setData(state);
      await harness.refreshSessions();
    } catch (failure) {
      if (serial === generation.current && request === nativeRefresh.current)
        setError(`刷新工作台失败：${errorText(failure)}`);
    }
  }
  function confirmAction(
    title: string,
    text: string,
    method: string,
    params: Record<string, unknown> = {},
  ) {
    if (!data) return;
    setConfirmation({
      title,
      text,
      action: async () => {
        const saved = await perform(title, async (isCurrent) => {
          await rpc(data.token, method, params);
          if (isCurrent()) await reloadLists(isCurrent);
        });
        if (saved) setConfirmation(undefined);
      },
    });
  }
  async function restoreSession(id: string) {
    if (!data) return;
    await perform("恢复会话", async (isCurrent) => {
      await rpc(data.token, "sessions/unarchive", { id });
      if (isCurrent()) await reloadLists(isCurrent);
    });
  }
  async function exportSessions(format: "json" | "markdown", id?: string) {
    if (!data) return;
    await perform("导出会话", async (isCurrent) => {
      const result = await rpc<{
        filename: string;
        content: string;
        mime: string;
      }>(data.token, "sessions/export", { format, scope: "project", ...(id ? { id } : {}) });
      if (!isCurrent()) return;
      const url = URL.createObjectURL(
        new Blob([result.content], {
          type:
            result.mime ||
            (format === "json" ? "application/json" : "text/markdown"),
        }),
      );
      const link = document.createElement("a");
      link.href = url;
      link.download = result.filename;
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    });
  }
  async function enableDesktopNotifications() {
    if (typeof Notification === "undefined") return;
    try {
      const result = await Notification.requestPermission();
      setPermission(result);
      if (result === "granted") local({ desktopNotifications: true });
    } catch (failure) {
      setError(errorText(failure));
    }
  }
  const saveButton = (patch: Partial<EditableSettings>) => (
    <div className="sc-form-actions">
      <button
        className="sc-button sc-primary"
        disabled={blocked || !draft}
        onClick={() => void saveSettings(patch)}
      >
        {busy === "保存设置" ? "正在保存…" : "保存更改"}
      </button>
      <span>保存到本机 ARIS 设置</span>
    </div>
  );

  function sessionManager() {
    const visible = allSessions.filter((session) =>
      sessionName(session)
        .toLocaleLowerCase()
        .includes(sessionSearch.toLocaleLowerCase()),
    );
    return (
      <div className="sc-session-manager">
        <input
          className="sc-input"
          aria-label="搜索聊天"
          placeholder="搜索聊天名称"
          value={sessionSearch}
          onChange={(event) => setSessionSearch(event.target.value)}
        />
        {visible.map((session) => (
          <div className="sc-managed-session" key={session.id}>
            {editingSession?.id === session.id ? (
              <form
                className="sc-rename-form"
                onSubmit={async (event) => {
                  event.preventDefault();
                  if (!data || !editingSession) return;
                  const saved = await perform(
                    "重命名聊天",
                    async (isCurrent) => {
                      await rpc(data.token, "sessions/rename", {
                        id: session.id,
                        name: editingSession.name.trim(),
                      });
                      if (isCurrent()) await reloadLists(isCurrent);
                    },
                  );
                  if (saved) setEditingSession(undefined);
                }}
              >
                <input
                  className="sc-input"
                  aria-label="聊天名称"
                  value={editingSession.name}
                  required
                  disabled={blocked}
                  onChange={(event) =>
                    setEditingSession({
                      id: session.id,
                      name: event.target.value,
                    })
                  }
                />
                <button
                  className="sc-button"
                  disabled={blocked || !editingSession.name.trim()}
                >
                  保存名称
                </button>
                <button
                  type="button"
                  className="sc-button"
                  disabled={blocked}
                  onClick={() => setEditingSession(undefined)}
                >
                  取消
                </button>
              </form>
            ) : (
              <div className="sc-session-heading">
                <strong>{sessionName(session)}</strong>
                <small>
                  {date(session.updated_at)} ·{" "}
                  {session.archived ? "已归档" : "未归档"}
                </small>
              </div>
            )}
            <div className="sc-actions">
              <button
                className="sc-button"
                disabled={blocked}
                aria-label={`重命名 ${sessionName(session)}`}
                onClick={() =>
                  setEditingSession({
                    id: session.id,
                    name: session.name || "",
                  })
                }
              >
                重命名
              </button>
              <button
                className="sc-button"
                disabled={blocked}
                aria-label={`${session.archived ? "恢复" : "归档"} ${sessionName(session)}`}
                onClick={() => {
                  if (session.archived) void restoreSession(session.id);
                  else
                    confirmAction(
                      "归档这段会话？",
                      "从会话侧栏隐藏，记录仍会保留，可以恢复。",
                      "sessions/archive",
                      { id: session.id },
                    );
                }}
              >
                {session.archived ? "恢复" : "归档"}
              </button>
              <button
                className="sc-button"
                disabled={blocked}
                aria-label={`导出 ${sessionName(session)}`}
                onClick={() => void exportSessions("markdown", session.id)}
              >
                导出
              </button>
              <button
                className="sc-button sc-danger"
                disabled={blocked}
                aria-label={`删除 ${sessionName(session)}`}
                onClick={() =>
                  confirmAction(
                    "删除这段会话？",
                    "这段会话的聊天快照将被永久删除，无法恢复。追加式审计事件和工作区文件仍会保留。",
                    "sessions/delete",
                    { id: session.id },
                  )
                }
              >
                删除
              </button>
            </div>
          </div>
        ))}
        {!visible.length && (
          <p className="sc-description">
            {allSessions.length ? "没有匹配的聊天。" : "当前没有聊天记录。"}
          </p>
        )}
      </div>
    );
  }

  function panel() {
    if (!current)
      return (
        <div className="sc-empty">
          <MagnifyingGlassIcon />
          <h3>没有找到相关设置</h3>
          <p>试试“主题”“记忆”或“会话”。</p>
        </div>
      );
    switch (current.id) {
      case "general":
        return (
          <>
            <Section title="模型与响应">
              <Row
                title="默认模型"
                description="使用当前模型服务支持的模型名称。"
              >
                <input
                  className="sc-input sc-model-input"
                  aria-label="默认模型"
                  value={draft?.model || ""}
                  onChange={(event) =>
                    setDraft(
                      (previous) =>
                        previous && { ...previous, model: event.target.value },
                    )
                  }
                  disabled={blocked || !draft}
                />
              </Row>
              <Row
                title="思考模式"
                description="由当前模型及后端决定是否支持。"
              >
                <Toggle
                  label="思考模式"
                  checked={draft?.thinking === true}
                  onChange={(thinking) =>
                    setDraft(
                      (previous) => previous && { ...previous, thinking },
                    )
                  }
                  disabled={blocked || !draft}
                />
              </Row>
              {saveButton({
                model: draft?.model?.trim(),
                thinking: draft?.thinking,
              })}
            </Section>
            <Section>
              <Row title="界面语言" description="当前 ARIS 界面提供简体中文。">
                <span className="sc-value">简体中文</span>
              </Row>
              <Row title="当前模型服务">
                <span className="sc-value">
                  {remote?.effective.backend || data?.model.backend || "—"}
                </span>
              </Row>
              <Row title="当前工作区">
                <span className="sc-path" title={data?.workspace}>
                  {data?.workspace || "—"}
                </span>
              </Row>
            </Section>
          </>
        );
      case "appearance":
        return <AppearanceSettings ui={ui} local={local} />;
      case "notifications":
        return <NotificationSettings ui={ui} local={local} permission={permission} enableDesktopNotifications={enableDesktopNotifications} />;
      case "profile":
        return (
          <>
          <form
            onSubmit={async (event: FormEvent) => {
              event.preventDefault();
              if (!data) return;
              await perform("保存个人资料", async (isCurrent) => {
                const profile = await post<Profile>(
                  "/api/profile",
                  data.token,
                  { username, badge_id: badge },
                );
                if (!isCurrent()) return;
                setData((previous) => previous && { ...previous, profile });
                acceptVisualProfile(profile);
                setUsername(profile.username);
                setBadge(profile.badge_id);
              });
            }}
          >
            <div className="sc-profile-intro">
              <span className="sc-profile-avatar">
                {username.slice(0, 1).toUpperCase() || "D"}
              </span>
              <div>
                <h3>{data?.profile.username || "操作员"}</h3>
                <p>本机操作员资料</p>
              </div>
            </div>
            <Section>
              <label className="sc-field">
                访问身份
                <input
                  className="sc-input"
                  required
                  maxLength={32}
                  value={username}
                  onChange={(event) => setUsername(event.target.value)}
                  autoComplete="nickname"
                  disabled={blocked}
                />
              </label>
              <label className="sc-field">
                档案编号
                <input
                  className="sc-input"
                  required
                  maxLength={32}
                  value={badge}
                  onChange={(event) => setBadge(event.target.value)}
                  disabled={blocked}
                />
              </label>
              <p className="sc-description">访问身份和档案编号会同步到工作台与启动动画。</p>
              <div className="sc-form-actions">
                <button
                  type="submit"
                  className="sc-button sc-primary"
                  disabled={blocked}
                >
                  {busy ? "正在保存…" : "保存资料"}
                </button>
              </div>
            </Section>
          </form>
          {data && <AccessPasswordSettings token={data.token} />}
          </>
        );
      case "security":
        return (
          <>
            <Section title="本机执行权限">
              <Row title="工具审批">
                <Select
                  label="工具审批"
                  value={draft?.approval || "on-request"}
                  onChange={(approval) =>
                    setDraft(
                      (previous) => previous && { ...previous, approval },
                    )
                  }
                  disabled={blocked || !draft}
                  options={[
                    ["on-request", "需要时询问"],
                    ["untrusted", "非读取操作均询问"],
                    ["never", "不询问"],
                  ]}
                />
              </Row>
              <Row title="沙箱范围">
                <Select
                  label="沙箱范围"
                  value={draft?.sandbox || "workspace-write"}
                  onChange={(sandbox) =>
                    setDraft((previous) => previous && { ...previous, sandbox })
                  }
                  disabled={blocked || !draft}
                  options={[
                    ["read-only", "只读"],
                    ["workspace-write", "工作区读写"],
                    ["danger-full-access", "完全访问"],
                  ]}
                />
              </Row>
              <Row
                title="安全研究模式"
                description="调整任务提示方式，执行权限仍由上述设置决定。"
              >
                <Toggle
                  label="安全研究模式"
                  checked={draft?.security_research_mode === true}
                  onChange={(security_research_mode) =>
                    setDraft(
                      (previous) =>
                        previous && { ...previous, security_research_mode },
                    )
                  }
                  disabled={blocked || !draft}
                />
              </Row>
              {saveButton({
                approval: draft?.approval,
                sandbox: draft?.sandbox,
                security_research_mode: draft?.security_research_mode,
              })}
            </Section>
          </>
        );
      case "model-service":
        return data ? <KeiSettingsPanel token={data.token} onChanged={published => {
          if (!published?.effective_model) return refreshNativeSettings();
        }} /> : null;
      case "archived":
        return (
          <Section description="归档会话保留记录，可随时恢复到侧栏。">
            {archived.length ? (
              <div className="sc-session-list">
                {archived.map((session) => (
                  <div className="sc-session" key={session.id}>
                    <div>
                      <strong>{sessionName(session)}</strong>
                      <small>
                        {date(session.updated_at)} · {session.event_count}{" "}
                        条记录
                      </small>
                    </div>
                    <button
                      className="sc-button"
                      disabled={blocked}
                      onClick={() => void restoreSession(session.id)}
                    >
                      恢复
                    </button>
                    <button
                      className="sc-icon-button sc-danger"
                      aria-label={`删除${sessionName(session)}`}
                      disabled={blocked}
                      onClick={() =>
                        confirmAction(
                          "删除这段会话？",
                          "这段会话的聊天快照将被永久删除，无法恢复。追加式审计事件和工作区文件仍会保留。",
                          "sessions/delete",
                          { id: session.id },
                        )
                      }
                    >
                      <TrashIcon />
                    </button>
                  </div>
                ))}
              </div>
            ) : (
              <div className="sc-empty">
                <ArchiveIcon />
                <h3>暂无已归档聊天</h3>
                <p>归档后的会话会显示在这里。</p>
              </div>
            )}
          </Section>
        );
      case "storage":
        return (
          <>
            <div className="sc-storage-total">
              <strong>{bytes(remote?.storage.total_bytes)}</strong>
              <span>本机 ARIS 数据</span>
            </div>
            <Section>
              <Row
                title="会话记录"
                description={
                  remote
                    ? `${remote.storage.session_count} 个会话，其中 ${remote.storage.archived_count} 个已归档`
                    : "正在读取"
                }
              >
                <span className="sc-value">
                  {bytes(remote?.storage.session_bytes)}
                </span>
              </Row>
              <Row title="当前项目的记忆与学习记录">
                <span className="sc-value">
                  {bytes(remote?.storage.memory_bytes)}
                </span>
              </Row>
              <Row title="运行事件日志">
                <span className="sc-value">
                  {bytes(remote?.storage.event_bytes)}
                </span>
              </Row>
            </Section>
            <div className="sc-actions">
              <button
                className="sc-button"
                onClick={() => {
                  setSelected("data");
                  setSearch("");
                }}
              >
                管理会话数据 <ChevronRightIcon />
              </button>
              <button
                className="sc-button"
                onClick={() => {
                  setSelected("project-memory");
                  setSearch("");
                  setManageMemory(true);
                }}
              >
                管理项目记忆
              </button>
            </div>
          </>
        );
      case "personalization":
        return (
          <>
            <Section title="基础风格">
              <Row title="回应风格">
                <Select
                  label="回应风格"
                  value={draft?.personality || "default"}
                  onChange={(personality) =>
                    setDraft(
                      (previous) => previous && { ...previous, personality },
                    )
                  }
                  disabled={blocked || !draft}
                  options={[
                    ["default", "默认"],
                    ["concise", "简洁"],
                    ["explanatory", "详细解释"],
                    ["collaborative", "协作"],
                    ["friendly", "友好"],
                  ]}
                />
              </Row>
              {(
                [
                  ["warmth", "温暖程度"],
                  ["enthusiasm", "热情程度"],
                  ["headers_lists", "标题与列表"],
                  ["emoji", "表情符号"],
                ] as const
              ).map(([key, label]) => (
                <Row title={label} key={key}>
                  <Select
                    label={label}
                    value={draft?.characteristics?.[key] || "default"}
                    onChange={(value) =>
                      setDraft(
                        (previous) =>
                          previous && {
                            ...previous,
                            characteristics: {
                              ...defaultCharacteristics,
                              ...previous.characteristics,
                              [key]: value as Characteristic,
                            },
                          },
                      )
                    }
                    disabled={blocked || !draft}
                    options={[
                      ["less", "更少"],
                      ["default", "默认"],
                      ["more", "更多"],
                    ]}
                  />
                </Row>
              ))}
            </Section>
            <Section
              title="自定义指令"
              description="告诉 Harness 你希望它了解的背景、回应方式和工作偏好。"
            >
              <textarea
                className="sc-textarea"
                aria-label="自定义指令"
                value={draft?.custom_instructions || ""}
                onChange={(event) =>
                  setDraft(
                    (previous) =>
                      previous && {
                        ...previous,
                        custom_instructions: event.target.value,
                      },
                  )
                }
                rows={5}
                disabled={blocked || !draft}
                placeholder="例如：用中文回复，先给结论，再解释关键依据。"
              />
              {saveButton({
                personality: draft?.personality,
                characteristics: draft?.characteristics || defaultCharacteristics,
                custom_instructions: draft?.custom_instructions || "",
              })}
            </Section>
          </>
        );
      case "project-memory":
        return (
          <>
            {data && open && <ProjectMemory token={data.token} workspace={data.workspace} attention={attention}
              onReviewEditing={reviewEditingChanged}
              inject={remote?.effective.memory_inject} generate={remote?.effective.memory_generate} />}
            <Section title="记忆偏好" description="以下开关适用于本机所有项目。每个项目分别保存自己的记忆，你可以随时手动编辑。">
              {remote?.effective.memory_available === false && (
                <p className="sc-info">
                  当前项目配置已关闭自动读写。重新启用后，以下偏好生效。
                </p>
              )}
              <Row title="在任务中使用项目记忆" description="允许会话、管理员和子智能体读取同一项目的共享记忆、相关经验和已完成团队的交付成果。">
                <Toggle
                  label="在任务中使用项目记忆"
                  checked={draft?.memory_inject === true}
                  onChange={(memory_inject) =>
                    setDraft(
                      (previous) => previous && { ...previous, memory_inject },
                    )
                  }
                  disabled={blocked || !draft}
                />
              </Row>
              <Row title="自动保存新记忆" description="允许智能体记下项目约定、任务经验和复盘结果。">
                <Toggle
                  label="自动保存新记忆"
                  checked={draft?.memory_generate === true}
                  onChange={(memory_generate) =>
                    setDraft(
                      (previous) =>
                        previous && { ...previous, memory_generate },
                    )
                  }
                  disabled={blocked || !draft}
                />
              </Row>
              {saveButton({
                memory_inject: draft?.memory_inject,
                memory_generate: draft?.memory_generate,
              })}
            </Section>
            <Section title="项目学习记录">
              <Row
                title="任务经验与复盘"
                description={
                  memories
                    ? `${memories.total} 条工具经验 · ${memories.feedback_total} 条任务反馈 · ${harnessMemory.length} 条调度与优化记录 · ${memories.delivery_ratings ?? 0} 条交付评价`
                    : "读取项目学习记录"
                }
              >
                <button
                  className="sc-button"
                  aria-expanded={manageMemory}
                  onClick={() => setManageMemory((value) => !value)}
                >
                  {manageMemory ? "收起" : "管理"}
                </button>
              </Row>
              {manageMemory && (
                <div className="sc-memory-manager">
                  <input
                    className="sc-input"
                    aria-label="搜索学习记录"
                    placeholder="搜索任务或内容"
                    value={memorySearch}
                    onChange={(event) => setMemorySearch(event.target.value)}
                  />
                  {memories &&
                    [
                      ...memories.memories.map((item) => ({
                        ...item,
                        kind: "episode",
                      })),
                      ...memories.feedback.map((item) => ({
                        ...item,
                        kind: "feedback",
                      })),
                    ]
                      .filter((item) =>
                        `${item.query || item.goal} ${item.note} ${item.tool}`
                          .toLowerCase()
                          .includes(memorySearch.toLowerCase()),
                      )
                      .map((item) => (
                        <details
                          className="sc-memory"
                          key={`${item.kind}-${item.id}`}
                        >
                          <summary>
                            <span>
                              {item.query ||
                                item.goal ||
                                item.tool ||
                                "任务经验"}
                              <small>
                                {date(item.at)} ·{" "}
                                {item.kind === "episode"
                                  ? "工具经验"
                                  : "任务反馈"}
                              </small>
                            </span>
                            <ChevronRightIcon />
                          </summary>
                          <p>{item.note || "没有附加说明。"}</p>
                          <button
                            className="sc-button sc-danger"
                            disabled={blocked}
                            onClick={() =>
                              confirmAction(
                                "删除这条学习记录？",
                                "该记录将从当前项目的学习数据中移除。",
                                "memory/delete",
                                { id: item.id, kind: item.kind },
                              )
                            }
                          >
                            删除这条记录
                          </button>
                        </details>
                      ))}
                  {harnessMemory.filter((item) =>
                    [item.problem, item.edit, item.context, item.rationale, item.prediction, item.observation].join(" ")
                      .toLowerCase().includes(memorySearch.toLowerCase()),
                  ).map((item) => (
                    <details className="sc-memory" key={item.id}>
                      <summary><span>{item.edit}<small>{item.passed === undefined ? "待评测提案" : item.passed === null ? "调度实测" : item.passed ? "评测通过" : "评测未通过"} · {item.context}</small></span><ChevronRightIcon /></summary>
                      <p><strong>修改理由</strong>　{item.rationale}</p>
                      <p><strong>预期</strong>　{item.prediction}</p>
                      {item.observation && <p><strong>实测</strong>　{item.observation}{item.measurement_ms != null && `（${item.measurement_ms} ms）`}</p>}
                      {item.alternative && <p><strong>另一候选</strong>　{item.alternative}</p>}
                      {item.evaluation && <p><strong>验证方法</strong>　{item.evaluation}</p>}
                      <button className="sc-button sc-danger" disabled={blocked}
                        onClick={() => confirmAction("删除这条优化记录？", "该记录将从当前项目的学习数据中移除。", "memory/delete", { id: item.id, kind: "experiment" })}>
                        删除这条记录
                      </button>
                    </details>
                  ))}
                  {!!memories?.delivery_ratings && <p className="sc-description">可在「KEI API 模型 → 派工参考」查看或撤销单条交付评价。</p>}
                  {memories &&
                    memoryCount === 0 && (
                      <p className="sc-description">这个项目还没有学习记录。</p>
                    )}
                  <button
                    className="sc-button sc-danger"
                    disabled={
                      blocked ||
                      !memories ||
                      memoryCount === 0
                    }
                    onClick={() =>
                      confirmAction(
                        "清除当前项目的学习记录？",
                        "将清除这个项目的工具经验、任务反馈、交付评价、优化记录和学习到的路由权重。共享的长期记忆会保留。此操作无法撤销。",
                        "memory/clear",
                      )
                    }
                  >
                    清除项目学习记录
                  </button>
                </div>
              )}
            </Section>
          </>
        );
      case "keyboard":
        return <KeyboardSettings ui={ui} local={local} />;
      case "usage":
        return (
          <>
            {open && data && <ProjectUsage token={data.token} workspace={data.workspace} />}
            <details className="pu-storage">
              <summary>会话与本机数据</summary>
              <div className="sc-stats">
                <div>
                  <strong>{remote?.usage?.session_count ?? "—"}</strong>
                  <span>本机会话</span>
                </div>
                <div>
                  <strong>{remote?.usage?.message_count ?? "—"}</strong>
                  <span>聊天消息</span>
                </div>
                <div>
                  <strong>{remote?.usage?.tool_call_count ?? "—"}</strong>
                  <span>工具调用</span>
                </div>
              </div>
              <Section>
                <Row title="用户消息">
                  <span className="sc-value">
                    {remote?.usage?.user_message_count ?? "—"}
                  </span>
                </Row>
                <Row title="助手消息">
                  <span className="sc-value">
                    {remote?.usage?.assistant_message_count ?? "—"}
                  </span>
                </Row>
                <Row title="审计事件">
                  <span className="sc-value">
                    {remote?.usage?.event_count ?? "—"}
                  </span>
                </Row>
                <Row title="当前模型">
                  <span className="sc-value">
                    {remote?.effective.model || data?.model.name || "—"}
                  </span>
                </Row>
                <Row title="已挂载 Skills">
                  <span className="sc-value">{data?.skills?.length ?? "—"}</span>
                </Row>
                <Row title="数据占用">
                  <span className="sc-value">
                    {bytes(remote?.storage?.total_bytes)}
                  </span>
                </Row>
              </Section>
              <p className="sc-info">
                这里汇总项目下的原始会话，包含已归档会话及智能体会话。审计事件和数据占用包含本机共享记录。
              </p>
            </details>
          </>
        );
      case "data":
        return (
          <>
            <Section title="本机会话">
              <Row
                title="管理聊天"
                description="重命名、归档、导出或删除单个会话。"
              >
                <button
                  className="sc-button"
                  aria-expanded={manageSessions}
                  onClick={() => setManageSessions((value) => !value)}
                >
                  {manageSessions ? "收起聊天列表" : "管理聊天"}
                </button>
              </Row>
              {manageSessions && sessionManager()}
              <Row
                title="已归档聊天"
                description={`${archived.length} 个已归档会话`}
              >
                <button
                  className="sc-button"
                  onClick={() => {
                    setSelected("archived");
                    setSearch("");
                  }}
                >
                  管理
                </button>
              </Row>
              <Row
                title="归档本项目的普通对话"
                description="从会话侧栏隐藏，记录仍保留。"
              >
                <button
                  className="sc-button"
                  disabled={blocked}
                  onClick={() =>
                    confirmAction(
                      "归档当前项目的所有普通对话？",
                      "会话记录仍会保留，可在已归档聊天中恢复。",
                      "sessions/archive_all",
                      { scope: "project" },
                    )
                  }
                >
                  全部归档
                </button>
              </Row>
              <Row
                title="删除本项目的普通对话"
                description="删除会话快照，保留追加式审计事件和工作区文件。"
              >
                <button
                  className="sc-button sc-danger"
                  disabled={blocked}
                  onClick={() =>
                    confirmAction(
                      "删除当前项目的所有普通对话？",
                      "将永久删除当前项目的普通对话快照。工作区文件和审计记录会保留。",
                      "sessions/delete_all",
                      { scope: "project" },
                    )
                  }
                >
                  全部删除
                </button>
              </Row>
              <Row
                title="导出本项目的普通对话"
                description="下载会话快照，不包含配置或凭据。"
              >
                <div className="sc-actions">
                  <button
                    className="sc-button"
                    disabled={blocked}
                    onClick={() => void exportSessions("json")}
                  >
                    <DownloadIcon />
                    JSON
                  </button>
                  <button
                    className="sc-button"
                    disabled={blocked}
                    onClick={() => void exportSessions("markdown")}
                  >
                    Markdown
                  </button>
                </div>
              </Row>
            </Section>
            <Section title="浏览器偏好">
              <Row
                title="重置界面设置"
                description="恢复主题、通知和显示偏好，不删除会话、个人资料或启动开关。"
              >
                <button
                  className="sc-button"
                  onClick={() =>
                    setConfirmation({
                      title: "重置界面设置？",
                      text: "仅恢复当前浏览器中的界面偏好，会话和本机设置不会删除。",
                      action: async () => {
                        try {
                          resetUiPreferences();
                          setNotice("已恢复默认界面设置。");
                        } catch (failure) {
                          setError(errorText(failure));
                        }
                        setConfirmation(undefined);
                      },
                    })
                  }
                >
                  恢复默认
                </button>
              </Row>
            </Section>
          </>
        );
      case "plugins":
        return data ? <ExtensionSettings token={data.token} onChanged={refreshNativeSettings} /> : null;
      case "workspace":
      case "tasks":
      case "code-review":
        return data ? <WorkspaceSettings token={data.token} workspace={data.workspace} section={current.id === "code-review" ? "review" : current.id} onChanged={refreshNativeSettings} /> : null;
      case "computer":
        return data ? <ComputerSettings token={data.token} onChanged={refreshNativeSettings} /> : null;
      default:
        return null;
    }
  }

  return (
    <Dialog.Root open={open} onOpenChange={value => value ? onOpenChange(true) : navigate()}>
      <Dialog.Trigger asChild>
        <button className="settings-trigger">
          <GearIcon />
          <span>设置</span>
        </button>
      </Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Overlay className="sc-overlay" />
        <Dialog.Content
          className="sc-dialog"
          aria-describedby="sc-dialog-description"
        >
          <div className="sc-sidebar">
            <div className="sc-brand">
              <Emblem size={28} />
              <Dialog.Title>设置</Dialog.Title>
            </div>
            <label className="sc-search">
              <MagnifyingGlassIcon />
              <input
                aria-label="搜索设置"
                placeholder="搜索设置"
                value={search}
                onChange={(event) => setSearch(event.target.value)}
              />
              {search && (
                <button
                  type="button"
                  aria-label="清除搜索"
                  onClick={() => setSearch("")}
                >
                  <Cross1Icon />
                </button>
              )}
            </label>
            <nav className="sc-nav" aria-label="设置分类">
              {matches.map((category) => {
                const Icon = category.icon;
                return (
                  <div key={category.id}>
                    {category.group && !search && (
                      <p className="sc-nav-group">{category.group}</p>
                    )}
                    <button
                      className={current?.id === category.id ? "active" : ""}
                      aria-current={
                        current?.id === category.id ? "page" : undefined
                      }
                      onClick={() => navigate(category.id)}
                    >
                      <Icon />
                      <span>{category.label}</span>
                    </button>
                  </div>
                );
              })}
            </nav>
            <select
              className="sc-mobile-nav"
              aria-label="设置分类"
              value={current?.id || ""}
              onChange={(event) => navigate(event.target.value)}
            >
              {matches.map((category) => (
                <option key={category.id} value={category.id}>
                  {category.label}
                </option>
              ))}
            </select>
            <span className="sc-local-mark">ARIS · 本机工作区</span>
          </div>
          <div className="sc-main">
            <header className="sc-heading">
              <div>
                <h2>{current?.label || "搜索设置"}</h2>
                <Dialog.Description id="sc-dialog-description">
                  {current?.english || "Settings search"}
                </Dialog.Description>
              </div>
              <Dialog.Close className="sc-icon-button" aria-label="关闭设置">
                <Cross1Icon />
              </Dialog.Close>
            </header>
            <div className="sc-content" key={current?.id}>
              {loading && (
                <p className="sc-loading" role="status">
                  <ReloadIcon />
                  正在读取本机设置…
                </p>
              )}
              <Suspense fallback={<p className="sc-loading" role="status">正在载入设置…</p>}>{panel()}</Suspense>
            </div>
            {(error || notice || busy) && (
              <div
                className={`sc-status ${error ? "is-error" : ""}`}
                role={error ? "alert" : "status"}
              >
                {error || (busy ? `${busy}…` : notice)}
              </div>
            )}
          </div>
        </Dialog.Content>
      </Dialog.Portal>
      <Dialog.Root
        open={open && !!confirmation}
        onOpenChange={(value) => {
          if (!value && !busy) setConfirmation(undefined);
        }}
      >
        <Dialog.Portal>
          <Dialog.Overlay className="sc-confirm-overlay" />
          <Dialog.Content className="sc-confirm">
            <Dialog.Title>{confirmation?.title}</Dialog.Title>
            <Dialog.Description>{confirmation?.text}</Dialog.Description>
            {error && !confirmation?.discardReview && (
              <p className="sc-confirm-error" role="alert">
                {error}
              </p>
            )}
            <div className="sc-actions">
              <button
                className="sc-button"
                disabled={!!busy}
                onClick={() => setConfirmation(undefined)}
              >
                {confirmation?.discardReview ? "继续编辑" : "取消"}
              </button>
              <button
                className="sc-button sc-primary"
                disabled={!!busy}
                onClick={() => void confirmation?.action()}
              >
                {busy ? "正在处理…" : confirmation?.discardReview ? "放弃草稿" : "确认"}
              </button>
            </div>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
    </Dialog.Root>
  );
}
