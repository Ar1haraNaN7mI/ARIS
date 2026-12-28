import { useContext, useLayoutEffect, useRef, useState } from "react";
import { ArrowTopRightIcon, Pencil1Icon } from "@radix-ui/react-icons";
import { errorText } from "./api";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import { openResultAuthor } from "./resultNavigation";
import type { ResultMeta } from "./resultDocument";

type Props = {
  token: string; workspace: string; publisher: ResultMeta; before: ResultMeta;
  reader: { session_id: string; turn_id: string };
};

export function ResultContact({ token, workspace, reader, publisher, before }: Props) {
  const navigation = useContext(MemoryNavigation);
  const [focus, setFocus] = useState("");
  const [editing, setEditing] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => request.current?.abort(), []);
  if (!navigation || publisher.session_id === reader.session_id) return null;
  const busy = navigation.busy || pending;
  async function open(revise: boolean) {
    if (!navigation || busy || request.current || (revise && !focus.trim())) return;
    const controller = new AbortController();
    request.current = controller;
    setPending(true);
    setError("");
    try {
      await openResultAuthor(token, workspace, reader, before, publisher, navigation, controller.signal,
        revise ? focus : undefined);
    } catch (reason) {
      if (!controller.signal.aborted) setError(errorText(reason) || "请重新核对原作者的交付。");
    } finally {
      if (!controller.signal.aborted) {
        request.current = null;
        setPending(false);
      }
    }
  }
  return <div className="prc-contact">
    <div className="prc-actions">
      <button type="button" disabled={busy} onClick={() => void open(false)}>
        <ArrowTopRightIcon aria-hidden="true" />打开原作者会话
      </button>
      <button type="button" disabled={busy} aria-expanded={editing} onClick={() => setEditing(!editing)}>
        <Pencil1Icon aria-hidden="true" />请原作者修订
      </button>
    </div>
    {editing && <>
      <label>给{publisher.agent_name}的修订意见
        <textarea rows={3} value={focus} disabled={busy} onChange={event => setFocus(event.target.value)}
          placeholder="例如，核对四月签约人数，补上统计口径和来源。"
          onKeyDown={event => event.stopPropagation()} />
      </label>
      <div className="prc-actions">
        <button type="button" disabled={!focus.trim() || busy} onClick={() => void open(true)}>
          前往作者会话起草
        </button>
        <span>仅带入你的意见和稿次，确认发送后才启动修订。</span>
      </div>
    </>}
    {pending && <div role="status">正在核对原作者与稿次…</div>}
    {error && <div role="alert">{error}</div>}
  </div>;
}
