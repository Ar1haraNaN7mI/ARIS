import { ChevronRightIcon } from "@radix-ui/react-icons";
import Markdown from "react-markdown";
import { useUiPreferences } from "../uiPreferences";
import { sessionTimeline } from "../AgentTranscript";
import { ToolIcon } from "../ToolIcon";
import { presentTool, toolState, toolStateLabels } from "../toolPresentation";
import { actionLabels, toolAction } from "../collaborationActions";
import type { Activity, SessionEvent } from "../types";

export function Reasoning({ text }: { text: string }) {
  return <details className="reasoning"><summary>模型思考</summary><pre>{text}</pre></details>;
}
export function ToolActivity({ item, args, running }: { item: Activity; args?: unknown; running: boolean }) {
  const [preferences] = useUiPreferences();
  const tool = presentTool(item.name, args);
  const action = toolAction(item.name, args);
  const state = toolState(item.ok, !!item.finished, running);
  return (
    <details key={String(preferences.showToolDetails)} className="tool-activity" open={preferences.showToolDetails || undefined}>
      <summary>
        <ToolIcon kind={tool.kind} glyph={tool.glyph} action={action} state={state} />
        <span title={tool.title} className="tool-name">{action ? actionLabels[action] : tool.label}</span>
        <small>{toolStateLabels[state]}</small>
        <ChevronRightIcon />
      </summary>
      {item.text && <pre>{item.text}</pre>}
    </details>
  );
}
export function Message({ role, text }: { role: "user" | "assistant"; text: string }) {
  return (
    <article className={`message ${role}`}>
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
    </article>
  );
}
export function Transcript({ events, running }: { events: SessionEvent[]; running: boolean }) {
  const [preferences] = useUiPreferences();
  return (
    <>
      {sessionTimeline(events).map((entry) => {
        const { event } = entry;
        if (event.type === "user_message" || event.type === "assistant_message")
          return (
            <div key={event.id}>
              {event.reasoning && preferences.showThinking && <Reasoning text={event.reasoning} />}
              <Message role={event.type === "user_message" ? "user" : "assistant"} text={event.text || ""} />
            </div>
          );
        if (entry.kind === "tool") {
          const { result } = entry;
          return (
            <ToolActivity
              key={event.id}
              running={running && !entry.turnEnded}
              args={event.arguments}
              item={{
                id: event.id,
                kind: "tool",
                name: event.name || result?.name,
                text:
                  result?.content || JSON.stringify(event.arguments, null, 2),
                ok: result?.ok,
                finished: !!result,
              }}
            />
          );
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
