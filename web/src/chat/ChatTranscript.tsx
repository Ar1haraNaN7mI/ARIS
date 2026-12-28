import { ChevronRightIcon } from "@radix-ui/react-icons";
import type { ReactNode } from "react";
import Markdown from "react-markdown";
import { useUiPreferences } from "../uiPreferences";
import { sessionTimeline } from "../AgentTranscript";
import { MemoryReferences, MemoryUpdate } from "../MemoryReferences";
import { ModelReceipts } from "../ModelReceipts";
import { ToolIcon } from "../ToolIcon";
import { ProjectResultReceipt } from "../ProjectResultReceipt";
import { presentTool, toolState, toolStateLabels } from "../toolPresentation";
import { actionLabels, toolAction } from "../collaborationActions";
import type { Activity, SessionEvent } from "../types";

export function Reasoning({ text }: { text: string }) {
  return <details className="reasoning"><summary>模型思考</summary><pre>{text}</pre></details>;
}
export function ToolActivity({ item, args, running, token, workspace, sessionId, turnId, focused }: {
  item: Activity; args?: unknown; running: boolean; token?: string; workspace?: string; sessionId?: string; turnId?: string; focused?: boolean;
}) {
  const [preferences] = useUiPreferences();
  const tool = presentTool(item.name, args ?? { action: item.action });
  const action = toolAction(item.name, args);
  const state = toolState(item.ok, !!item.finished, running);
  return (
    <details key={String(preferences.showToolDetails)} className="tool-activity" open={focused || preferences.showToolDetails || undefined}>
      <summary>
        <ToolIcon kind={tool.kind} glyph={tool.glyph} action={action} state={state} />
        <span title={tool.title} className="tool-name">{action ? actionLabels[action] : tool.label}</span>
        <small>{toolStateLabels[state]}</small>
        <ChevronRightIcon />
      </summary>
      {item.name === "project_results" && item.finished && args !== undefined
        ? <ProjectResultReceipt args={args} ok={item.ok} content={item.text} token={token} workspace={workspace}
          sessionId={sessionId} turnId={turnId} />
        : item.text && <pre>{item.text}</pre>}
    </details>
  );
}
export function Message({ role, text, children, marker }: { role: "user" | "assistant"; text: string; children?: ReactNode; marker?: ReactNode }) {
  return (
    <article className={`message ${role}`} data-memory-answer={marker ? true : undefined} tabIndex={marker ? -1 : undefined}>
      {marker}
      <div className="message-label">
        {role === "user" ? "YOU" : "ARIS"}
        <span>{role === "user" ? "任务输入" : "回复"}</span>
      </div>
      <div className="message-body">
        {role === "assistant" ? (
          <Markdown
            components={{
              a: (props) => (
                <a {...props} target="_blank" rel="noreferrer noopener" />
              ),
            }}
          >
            {text}
          </Markdown>
        ) : (
          <p>{text}</p>
        )}
      </div>
      {children}
    </article>
  );
}
export function Transcript({ events, running, token, workspace, sessionId, selected, marker, onPrepareReview }: {
  events: SessionEvent[]; running: boolean; token?: string; workspace?: string; sessionId?: string;
  onPrepareReview?: (text: string) => void;
  selected?: SessionEvent; marker?: ReactNode;
}) {
  const [preferences] = useUiPreferences();
  return (
    <>
      {sessionTimeline(events).map((entry) => {
        const { event } = entry;
        if (entry.kind === "memory") return <MemoryUpdate key={event.id} event={entry.event} token={token} workspace={workspace}
          onPrepareReview={running ? undefined : onPrepareReview} />;
        if (entry.kind === "receipts") return <ModelReceipts key={event.id} events={entry.receipts}
          sessionId={sessionId} token={token} workspace={workspace} marker={event === selected ? marker : undefined} />;
        if (entry.kind === "message")
          return (
            <div key={event.id}>
              {event.reasoning && preferences.showThinking && <Reasoning text={event.reasoning} />}
              {event.text?.trim() && <Message role={event.type === "user_message" ? "user" : "assistant"} text={event.text}
                marker={event === selected ? marker : undefined}>
                {entry.references && <MemoryReferences token={token} workspace={workspace} references={entry.references} />}
              </Message>}
            </div>
          );
        if (entry.kind === "tool") {
          const { result } = entry;
          const activity = (
            <ToolActivity
              key={event.id}
              running={running && !entry.turnEnded}
              args={event.arguments}
              focused={!!result && result === selected && event.name === "project_results"}
              token={token} workspace={workspace} sessionId={sessionId} turnId={entry.turnId}
              item={{
                id: event.id,
                kind: "tool",
                name: event.name || result?.name,
                text: result?.content ?? JSON.stringify(event.arguments, null, 2),
                ok: result?.ok,
                finished: !!result,
              }}
            />
          );
          if (!result || result !== selected) return activity;
          return <div key={event.id} data-memory-answer tabIndex={-1}>{marker}{activity}</div>;
        }
        if (event.type === "system_note")
          return (
            <details className="system-note" key={event.id}>
              <summary>运行时记录</summary>
              <pre>{event.text}</pre>
            </details>
          );
        return null;
      })}
    </>
  );
}
