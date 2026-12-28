import { lazy, Suspense, useRef, useState } from "react";
import { TeamWorkspace } from "./TeamWorkspace";
import { errorText, rpc } from "./api";
import type { ProjectNavigation, Destination } from "./ProjectSidebar";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import { AttentionContext } from "./projectAttention";
import { useAttentionFeed } from "./attentionFeed";
import { inboxTarget } from "./resultInboxModel";
import { ResultInboxScope } from "./ResultInbox";
import { EditionScope } from "./EditionScope";
import { lastChat } from "./workspaceConversations";
import type { Bootstrap, Profile } from "./types";

const ChatWorkspace = lazy(() => import("./ChatWorkspace").then(({ ChatWorkspace }) => ({ default: ChatWorkspace })));

export function App({ initialData, latestProfile }: { initialData?: Bootstrap; latestProfile?: Profile }) {
  const [view, setView] = useState<{ boot?: Bootstrap; target: Destination; revision: number }>({
    boot: initialData, target: { kind: "team" }, revision: 0,
  });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const switching = useRef(false);
  const currentView = useRef(view);
  currentView.current = view;
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const navigation: ProjectNavigation = {
    busy, expanded, setExpanded,
    async open(token, path, target, name, signal) {
      if (signal?.aborted) return;
      if (switching.current) {
        if (target?.origin?.branchDraft) throw new Error("正在切换项目，稍后再打开分支草稿。");
        return;
      }
      switching.current = true;
      setBusy(true);
      setError("");
      try {
        const pending = target?.origin?.resultInbox;
        let boot: Bootstrap;
        if (target?.origin && "branchDraft" in target.origin) {
          const draft = target.origin.branchDraft;
          if (currentView.current !== view || !token || !path || !view.boot ||
              token !== view.boot.token || path !== view.boot.workspace || draft?.workspace !== path ||
              name !== undefined || target.kind !== "team" || target.id !== null ||
              Object.keys(target.origin).length !== 1 || typeof draft.text !== "string" || !draft.text.trim())
            throw new Error("分支草稿只能在当前项目的新会话打开，请重新打开项目记忆。");
          if (view.target.origin?.branchDraft)
            throw new Error("已有分支草稿正在编辑，请先发送或返回原草稿。");
          // Stay on the verified project. Opening a directory here would change
          // the active workspace and could route an old dialog into another project.
          const next: typeof view = {
            boot: view.boot,
            target: { kind: "team", id: null, origin: { branchDraft: { workspace: path, text: draft.text } } },
            revision: view.revision + 1,
          };
          // Invalidate a duplicate click even before React mounts the new composer.
          currentView.current = next;
          setExpanded(old => ({ ...old, [path]: true }));
          setView(next);
          return;
        } else if (pending) {
          const owner = inboxTarget(pending.item);
          if (name !== undefined || view.boot?.token !== token || view.boot.workspace !== path || pending.workspace !== path ||
              target?.kind !== "team" || target.id !== owner.team_id || target.origin?.agent !== owner.agent_id ||
              target.origin.session !== owner.session_id)
            throw new Error("协商收件箱已变化，请刷新后重新打开。");
          boot = view.boot;
        } else {
          boot = await rpc<Bootstrap>(token, name === undefined ? "projects/open" : "projects/create", { path, name }, signal);
        }
        if (signal?.aborted) return;
        if (target?.origin && boot.workspace !== path) throw new Error("项目目录已变化，请重新打开项目记忆。");
        const read = target?.origin?.resultRead;
        if (read && (read.workspace !== path || read.kind !== target?.kind || read.id !== target.id ||
            (read.kind === "chat" && read.id !== target.origin?.session)))
          throw new Error("读取记录与目标会话不匹配，请刷新读者列表。");
        if ((target?.origin?.assistant || target?.origin?.write) && (!target.id || !target.origin.session ||
            (target.kind === "chat" && target.id !== target.origin.session)))
          throw new Error(target.origin.write ? "写入记录与来源会话不匹配，请刷新版本。" : "回答与来源会话不匹配，请刷新影响范围。");
        if (target?.kind === "chat" && target.id && !boot.sessions.some(item => item.id === target.id))
          throw new Error("会话已归档或已移除，请重新展开项目。");
        setExpanded(old => ({ ...old, [boot.workspace]: true }));
        const lastId = lastChat(boot.workspace);
        const destination = target?.kind === "chat" && target.id === undefined
          ? { ...target, id: boot.sessions.find(item => item.id === lastId)?.id }
          : target ?? { kind: "team" as const };
        setView(old => ({ boot, target: destination, revision: old.revision + 1 }));
      } finally {
        switching.current = false;
        setBusy(false);
      }
    },
  };
  function changeMode(kind: Destination["kind"], current?: Bootstrap) {
    if (current) void navigation.open(current.token, current.workspace, { kind }).catch(reason => setError(errorText(reason)));
    else setView(old => ({ ...old, target: { kind } }));
  }
  const { boot, target, revision } = view;
  const attention = useAttentionFeed(boot?.token, boot?.workspace);
  const shared = { initialData: boot, latestProfile, navigation };
  const content = target.kind === "chat"
    ? <Suspense fallback={<p role="status">正在打开对话…</p>}>
      <ChatWorkspace key={revision} {...shared} onTeams={data => changeMode("team", data)} initialSession={target.id} initialOrigin={target.origin} />
    </Suspense>
    : <TeamWorkspace key={revision} {...shared} onChat={data => changeMode("chat", data)} initialTeam={target.id} initialOrigin={target.origin}
      onLeaveBranch={target.origin?.branchDraft ? () =>
        setView(old => old === view ? { ...old, target: { kind: "team", id: null } } : old) : undefined} />;
  return <><AttentionContext.Provider value={attention}>
    <ResultInboxScope key={JSON.stringify([boot?.workspace, boot?.token])}>
      <MemoryNavigation.Provider value={{ ...navigation, standaloneChat: target.kind === "chat" }}>
        <EditionScope key={revision} token={boot?.token} workspace={boot?.workspace}>{content}</EditionScope>
      </MemoryNavigation.Provider>
    </ResultInboxScope>
  </AttentionContext.Provider>{error && <div role="alert" className="pr-switch-error">{error}
    <button onClick={() => setError("")}>关闭</button></div>}</>;
}
