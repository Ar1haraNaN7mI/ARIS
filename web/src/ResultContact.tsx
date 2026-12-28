import { useContext, useLayoutEffect, useRef, useState } from "react";
import { ArrowTopRightIcon, Pencil1Icon } from "@radix-ui/react-icons";
import { errorText } from "./api";
import { MemoryNavigation } from "./settings/MemoryNavigation";
import { openResultAuthor, resultQuestionDraft } from "./resultNavigation";
import { ResultQuestion } from "./ResultQuestion";
import { CollaborationIcon } from "./CollaborationIcon";
import type { ResultMeta } from "./resultDocument";

type Props = {
  token: string; workspace: string; publisher: ResultMeta; before: ResultMeta;
  reader: { session_id: string; turn_id: string };
};

export function ResultContact({ token, workspace, reader, publisher, before }: Props) {
  const navigation = useContext(MemoryNavigation);
  const context = useContext(ResultQuestion);
  const question = context && context.target.workspace === workspace && context.target.session_id === reader.session_id &&
    context.target.team_id !== publisher.team_id ? context : undefined;
  const [focus, setFocus] = useState("");
  const [issue, setIssue] = useState("");
  const [editing, setEditing] = useState<"revision" | "question">();
  const [pending, setPending] = useState(false);
  const [prepared, setPrepared] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<{ controller: AbortController; question: boolean } | null>(null);
  useLayoutEffect(() => () => request.current?.controller.abort(), []);
  const asking = editing === "question" && !!question;
  const ready = !!question?.prepare && !navigation?.busy;
  const origin = JSON.stringify([token, workspace, reader.session_id, reader.turn_id,
    before.result_id, publisher.result_id, question?.target]);
  useLayoutEffect(() => {
    const controller = request.current?.controller;
    if (controller?.signal.aborted) {
      request.current = null;
      setPending(false);
      setError("当前角色或稿次已变化，请重新核对。");
    }
    return () => {
      if (request.current?.question) request.current.controller.abort();
    };
  }, [origin, ready]);
  if (!navigation || publisher.session_id === reader.session_id) return null;
  const busy = navigation.busy || pending;
  function toggle(mode: "revision" | "question") {
    setPrepared(false);
    setError("");
    setEditing(editing === mode ? undefined : mode);
  }
  async function open(mode: "visit" | "revision" | "question") {
    if (!navigation || busy || request.current || (mode === "revision" && !focus.trim()) ||
        (mode === "question" && (!ready || !issue.trim()))) return;
    const controller = new AbortController();
    request.current = { controller, question: mode === "question" };
    setPending(true);
    setPrepared(false);
    setError("");
    try {
      if (mode === "question") {
        if (!question?.prepare) return;
        const text = await resultQuestionDraft(token, question.target, reader, before, publisher, controller.signal, issue);
        controller.signal.throwIfAborted();
        question.prepare(text);
        setPrepared(true);
        return;
      }
      await openResultAuthor(token, workspace, reader, before, publisher, navigation, controller.signal,
        mode === "revision" ? focus : undefined);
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
      <button type="button" disabled={busy} onClick={() => void open("visit")}>
        <ArrowTopRightIcon aria-hidden="true" />打开原作者会话
      </button>
      <button type="button" disabled={busy} aria-expanded={editing === "revision"} onClick={() => toggle("revision")}>
        <Pencil1Icon aria-hidden="true" />请原作者修订
      </button>
      {question && <button type="button" disabled={busy} aria-expanded={asking} onClick={() => toggle("question")}>
        <CollaborationIcon action="ask_author" />向原作者提问
      </button>}
    </div>
    {asking && <>
      <label>想向{publisher.agent_name}核对什么
        <textarea rows={3} value={issue} disabled={busy} onChange={event => { setIssue(event.target.value); setPrepared(false); }}
          placeholder="例如，四月的签约人数是否包含续签？请给出统计依据。"
          onKeyDown={event => event.stopPropagation()} />
      </label>
      <div className="prc-actions">
        <button type="button" disabled={!issue.trim() || busy || !ready || prepared} onClick={() => void open("question")}>
          在当前角色起草
        </button>
        <span>{ready ? "发送后由当前角色查阅最新交付并提问。双方在「成果协商」里查看答复。" : "当前角色空闲后可起草提问。"}</span>
      </div>
      {prepared && <div role="status">已放入当前角色草稿，确认发送后才执行。</div>}
    </>}
    {editing === "revision" && <>
      <label>给{publisher.agent_name}的修订意见
        <textarea rows={3} value={focus} disabled={busy} onChange={event => setFocus(event.target.value)}
          placeholder="例如，核对四月签约人数，补上统计口径和来源。"
          onKeyDown={event => event.stopPropagation()} />
      </label>
      <div className="prc-actions">
        <button type="button" disabled={!focus.trim() || busy} onClick={() => void open("revision")}>
          前往作者会话起草
        </button>
        <span>仅带入你的意见和稿次，确认发送后才启动修订。</span>
      </div>
    </>}
    {pending && <div role="status">正在核对原作者与稿次…</div>}
    {error && <div role="alert">{error}</div>}
  </div>;
}
