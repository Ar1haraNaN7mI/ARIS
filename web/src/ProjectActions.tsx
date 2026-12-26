import * as Dialog from "@radix-ui/react-dialog";
import { Cross1Icon, KeyboardIcon, PlusIcon } from "@radix-ui/react-icons";
import { useEffect, useRef, useState } from "react";
import { errorText, rpc } from "./api";
import "./ProjectActions.css";

type Mode = "create" | "open";

export function ProjectActions({
  token,
  parent,
  busy,
  onOpen,
}: {
  token: string;
  parent: string;
  busy: boolean;
  onOpen: (path: string, createName?: string) => Promise<void>;
}) {
  const [mode, setMode] = useState<Mode | null>(null);
  const [name, setName] = useState("");
  const [folder, setFolder] = useState("");
  const [error, setError] = useState("");
  const [pending, setPending] = useState<"picker" | "submit" | null>(null);
  const picker = useRef<AbortController | null>(null);
  const trigger = useRef<HTMLButtonElement | null>(null);
  const creating = mode === "create";
  const locked = busy || pending !== null;
  const invalidName = creating && /^\.{1,2}$|[\\/]/.test(name.trim());
  const canSubmit = !locked && !!folder.trim() && (!creating || (!!name.trim() && !invalidName));

  useEffect(() => () => picker.current?.abort(), [token]);

  function showForm(next: Mode, button: HTMLButtonElement) {
    trigger.current = button;
    setName("");
    setFolder(next === "create" ? parent : "");
    setError("");
    setMode(next);
  }

  async function submit(path: string) {
    setPending("submit");
    setError("");
    try {
      if (creating) await onOpen(path, name.trim());
      else await onOpen(path);
      setMode(null);
    } catch (reason) {
      setFolder(path);
      setMode(mode ?? "open");
      setError(errorText(reason));
    } finally {
      setPending(null);
    }
  }

  async function browse() {
    const controller = new AbortController();
    picker.current = controller;
    setPending("picker");
    setError("");
    try {
      const { path } = await rpc<{ path: string | null }>(
        token,
        "projects/pickFolder",
        { initial: (mode && folder.trim()) || parent },
        controller.signal,
      );
      if (!path || controller.signal.aborted) return;
      if (mode) setFolder(path);
      else await submit(path);
    } catch (reason) {
      if (controller.signal.aborted) return;
      if (!mode) {
        setFolder("");
        setMode("open");
      }
      setError(errorText(reason));
    } finally {
      picker.current = null;
      setPending(null);
    }
  }

  return (
    <Dialog.Root open={mode !== null} onOpenChange={(open) => {
      if (!open && !pending) setMode(null);
    }}>
      <div className="project-actions">
        <div className="project-open-group">
          <button type="button" disabled={locked} onClick={(event) => {
            trigger.current = event.currentTarget;
            void browse();
          }}>
            <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.25" strokeLinejoin="round" aria-hidden>
              <path d="M2 12V3.5a1 1 0 0 1 1-1h3l1.6 2H13a1 1 0 0 1 1 1V7M2 12l1.6-5H15l-1.6 5.5a1 1 0 0 1-1 .75H3A1 1 0 0 1 2 12Z" />
            </svg>
            {!mode && pending ? (pending === "picker" ? "选择中…" : "打开中…") : "打开文件夹"}
          </button>
          <button type="button" disabled={locked} title="输入文件夹路径" aria-label="输入文件夹路径"
            aria-haspopup="dialog" onClick={(event) => showForm("open", event.currentTarget)}>
            <KeyboardIcon aria-hidden />
          </button>
        </div>
        <button type="button" disabled={locked} aria-haspopup="dialog"
          onClick={(event) => showForm("create", event.currentTarget)}>
          <PlusIcon aria-hidden />新建项目
        </button>
      </div>
      <Dialog.Portal>
        <Dialog.Overlay className="project-dialog-overlay" />
        <Dialog.Content className="project-dialog" onCloseAutoFocus={(event) => {
          event.preventDefault();
          trigger.current?.focus();
        }}>
          <Dialog.Title>{creating ? "新建项目" : "打开文件夹"}</Dialog.Title>
          <Dialog.Description>
            {creating ? "ARIS 会在父目录下创建同名文件夹。" : "粘贴本机文件夹的完整路径，或点击浏览选择。"}
          </Dialog.Description>
          <form onSubmit={(event) => {
            event.preventDefault();
            if (canSubmit) void submit(folder.trim());
          }} onChange={() => setError("")}>
            {creating && (
              <label>
                项目名称
                <input required value={name} disabled={locked} placeholder="输入项目名称"
                  aria-invalid={invalidName} onChange={(event) => setName(event.target.value)} />
              </label>
            )}
            <div className="project-path-row">
              <label>
                {creating ? "父目录" : "文件夹路径"}
                <input required value={folder} disabled={locked} placeholder="输入完整路径"
                  autoComplete="off" spellCheck={false} onChange={(event) => setFolder(event.target.value)} />
              </label>
              <button type="button" disabled={locked} onClick={() => void browse()}>
                {pending === "picker" ? "选择中…" : "浏览"}
              </button>
            </div>
            {(error || invalidName) && (
              <p role="alert">{error || "请填写单个文件夹名称，路径请填在父目录中。"}</p>
            )}
            <footer>
              <Dialog.Close type="button" disabled={!!pending}>取消</Dialog.Close>
              <button type="submit" disabled={!canSubmit}>
                {pending === "submit" ? "处理中…" : creating ? "创建项目" : "打开"}
              </button>
            </footer>
          </form>
          <Dialog.Close type="button" className="project-dialog-close" aria-label="关闭" disabled={!!pending}>
            <Cross1Icon aria-hidden />
          </Dialog.Close>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
