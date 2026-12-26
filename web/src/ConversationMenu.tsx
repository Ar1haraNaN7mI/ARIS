import * as Dialog from "@radix-ui/react-dialog";
import { ArchiveIcon, DrawingPinFilledIcon, DrawingPinIcon, Pencil1Icon } from "@radix-ui/react-icons";
import { useState } from "react";
import { errorText } from "./api";
import type { ConversationChange } from "./types";

// Use a portal so neither the scroll container nor virtualized rows clip the menu.
export function ConversationMenu({ name, pinned, running, anchor, save, close }: {
  name: string; pinned?: boolean; running: boolean; anchor: HTMLButtonElement;
  save: (change: ConversationChange) => Promise<void>; close: () => void;
}) {
  const [renaming, setRenaming] = useState(false);
  const [title, setTitle] = useState(name);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const bounds = anchor.getBoundingClientRect();
  const below = window.innerHeight - bounds.bottom;
  const down = below >= 170 || below >= bounds.top;
  const position = {
    left: Math.max(8, Math.min(bounds.right - 152, window.innerWidth - 164)),
    maxHeight: Math.max(84, (down ? below : bounds.top) - 12),
    ...(down
      ? { top: Math.max(8, bounds.bottom + 4) }
      : { bottom: Math.max(8, window.innerHeight - bounds.top + 4) }),
  };
  async function change(patch: ConversationChange) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await save(patch);
      close();
    } catch (reason) {
      setError(errorText(reason));
      setBusy(false);
    }
  }
  const valid = !!title.trim() && title.trim() !== name;
  return <Dialog.Root open onOpenChange={open => { if (!open && !busy) close(); }}>
    <Dialog.Portal>
      {renaming && <Dialog.Overlay className="project-dialog-overlay" />}
      <Dialog.Content className={renaming ? "project-dialog pr-rename-dialog" : "pr-conversation-menu"}
        style={renaming ? undefined : position} aria-describedby={undefined}
        onCloseAutoFocus={event => { event.preventDefault(); anchor.focus({ preventScroll: true }); }}>
        <Dialog.Title>{renaming ? "重命名会话" : name}</Dialog.Title>
        {renaming ? <form onSubmit={event => {
          event.preventDefault();
          if (valid) void change({ name: title.trim() });
        }}>
          <label>会话名称
            <input required value={title} autoFocus disabled={busy}
              onFocus={event => event.currentTarget.select()}
              onChange={event => { setTitle(event.target.value); setError(""); }} />
          </label>
          {error && <p role="alert">{error}</p>}
          <footer>
            <Dialog.Close type="button" disabled={busy}>取消</Dialog.Close>
            <button type="submit" disabled={busy || !valid}>{busy ? "保存中…" : "保存"}</button>
          </footer>
        </form> : <>
          <button disabled={busy} onClick={() => { setError(""); setRenaming(true); }}>
            <Pencil1Icon />重命名
          </button>
          <button disabled={busy} onClick={() => void change({ pinned: !pinned })}>
            {pinned ? <DrawingPinFilledIcon /> : <DrawingPinIcon />}{pinned ? "取消置顶" : "置顶"}
          </button>
          <button disabled={busy || running} title={running ? "任务结束后可归档" : "可在项目归档中恢复"}
            onClick={() => void change({ archived: true })}><ArchiveIcon />归档</button>
          {error && <p role="alert">{error}</p>}
        </>}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
