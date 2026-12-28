import type { ToolKind, ToolState } from "./toolPresentation";
import { CollaborationIcon } from "./CollaborationIcon";
import type { CollaborationAction } from "./collaborationActions";
import "./ToolIcon.css";

const paths: Record<ToolKind, string> = {
  resultSearch: "M3 6H2V2h16v4H3v10h4 M17 6v2 M6 9h2 M16 13a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0Zm-1 2.5 3 3",
  resultRead: "M2 9h16v9q-4.5-2-8 0-3.5-2-8 0z M10 9v9 M10 2v4M7 4l3 3 3-3 M5 12h2m6 0h2",
  memorySave: "M4 2h12v16l-6-3-6 3z M7 8h6m-3-3v6",
  memoryDraft: "M5 3v11m0 0a2 2 0 1 0 .01 0M5 11q9 0 9-5M12 5a2 2 0 1 1 4 0 2 2 0 1 1-4 0M12 14h6m-3-3v6",
  memoryRevise: "M3 17V3h10v3M6 6h4M6 9h2M8 17l1-4 7-7 3 3-7 7-4 1M14 8l3 3",
  memoryCompare: "M2 3h6v14H2z M12 3h6v14h-6z M4 6h2M4 9h2M14 6h2M14 12h2",
  memoryReview: "M3 3h14v11h-5l-4 4v-4H3z M6.5 8l2.5 2.5 4.5-5",
  memorySearch: "M8 16H3V3h12v4M6 6h6M6 9h3 M16 13a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0Zm-1 2.5 3 3",
  mcpInput: "M3 3h14v10H9l-5 4v-4H3z M8 6a2 2 0 1 1 3 1.7Q10 8 10 9 M10 11h.1",
  mcpRun: "M3 7h5v6H3z M13 2h5v5h-5z M13 13h5v5h-5z M8 10h2.5V4.5H13m-2.5 5.5v5.5H13",
  mcpSearch: "M2 3h4v4H2z M2 13h4v4H2z M4 7v6m0-3h4 M14 5a4.5 4.5 0 1 1 0 9 4.5 4.5 0 0 1 0-9z M17 13l2.5 3",
  calculate: "M4 2h12v16H4z M6 5h8v3H6z M7 11h1m3 0h2m-6 3h1m3 0h2",
  closePage: "M2 3h16v14H2z M2 7h16 M8 10l4 4m0-4-4 4",
  tabs: "M2 7h12v10H2z M6 4h12v10", newPage: "M2 4h16v13H2z M7 10h6m-3-3v6",
  screenshot: "M2 6h4l2-3h4l2 3h4v11H2z M13.5 11a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0",
  pointer: "m5 2 11 9-6 1-3 6z", doubleClick: "m7 5 10 7-5 1-3 5z M3 4l2 2 M7 1v2 M1 9h3",
  move: "M2 10h16M10 2v16m-8-8 3-3m-3 3 3 3m13-3-3-3m3 3-3 3M10 2 7 5m3-3 3 3m-3 13-3-3m3 3 3-3",
  keyboard: "M2 5h16v11H2z M5 8h1m2 0h1m2 0h1m2 0h1m-9 5h8",
  key: "M3 3h14v14H3z M13 7v4H7m2-2-2 2 2 2", scroll: "M6 3h8v14H6z M10 5v4m-2 4 2 2 2-2",
  drag: "M2 14h4v4H2z M6 14l9-9m-5 0h5v5", wait: "M10 2a8 8 0 1 1 0 16 8 8 0 0 1 0-16 M10 5v5l4 2",
  skillLoad: "M2 4q4-2 8 1 4-3 8-1v11q-4-2-8 1-4-3-8-1z M10 5v11 M14 4v5l1.5-1L17 9V4",
  skillSearch: "M2 4q3-1 6 1 3-2 6-1v3 M2 4v10q3-1 6 1V5 M15 9a3 3 0 1 1 0 6 3 3 0 0 1 0-6z M17.3 14.3 20 17",
  skillRecommend: "m10 2 2.1 5.3L18 8l-4.4 3.9 1.3 5.6-4.9-3-4.9 3 1.3-5.6L2 8l5.9-.7z",
  catalog: "M3 3h3v14H3z M8 3h3v14H8z M13 4l2.7-.6 2.6 12.7-2.7.6z",
  pluginRun: "m7 5 3-3 3 3 1.3-1.3a2.2 2.2 0 1 1 3 3L16 8l2 2-4.5 4.5L11 12a2.1 2.1 0 1 0-3 3l1 1-2 2-5-5L6 9a2.1 2.1 0 1 0 1-4z",
  pluginSearch: "M3 2v4m5-4v4M2 6h7v2a3.5 3.5 0 0 1-7 0z M5.5 12v3 M13 9a3.5 3.5 0 1 1 0 7 3.5 3.5 0 0 1 0-7z M16 15l3 3",
  install: "M3 13v4h14v-4 M10 2v10m-4-4 4 4 4-4",
  reload: "M3 9a7 7 0 1 1 1 5 M3 3v6h6", unload: "M3 13v4h14v-4 M10 12V2m-4 4 4-4 4 4",
  fileRead: "M4 2h8l4 4v12H4z M12 2v5h4 M7 10h6m-6 3h5",
  fileWrite: "M4 2h8l4 4v12H4z M12 2v5h4 M7 12h6m-3-3v6",
  edit: "m3 13 10-10 3 3L6 16l-4 1z M11 5l3 3 M10 17h7",
  folder: "M2 5h6l2 2h8v9H2z", search: "M8 3a5 5 0 1 1 0 10A5 5 0 0 1 8 3z M12 12l5 5",
  terminal: "M2 4h16v12H2z M5 7l3 3-3 3 M10 13h4",
  web: "M10 2a8 8 0 1 1 0 16 8 8 0 0 1 0-16z M2 10h16 M10 2q6 8 0 16-6-8 0-16z",
  crawl: "M7 3h6v5H7z M10 8v3 M4 14v-3h12v3 M2 14h4v4H2z M14 14h4v4h-4z",
  browser: "M2 3h16v13H2z M2 7h16 M5 5h.2 M8 5h.2 M9 9l5 3-2 1-1 2z",
  video: "M2 5h11v10H2z M13 8l5-3v10l-5-3",
  image: "M2 3h16v14H2z M3 15l5-5 3 3 2-2 4 5 M13 6h1",
  tool: "M4 3h5v5H4z M12 3h5v5h-5z M4 11h5v5H4z M12 11h5v5h-5z",
};

export function ToolIcon({ kind, glyph = kind, state, action }: { kind: ToolKind; glyph?: ToolKind; state?: ToolState; action?: CollaborationAction }) {
  return <span className="tool-symbol" data-tool-icon={action || kind} data-tool-glyph={glyph} data-tool-state={state} aria-hidden="true">
    {action ? <CollaborationIcon action={action} /> : <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" focusable="false"><path d={paths[glyph]} /></svg>}
    {state === "success" || state === "failed" || state === "running" ? <i>{state === "success" ? "✓" : state === "failed" ? "×" : ""}</i> : null}
  </span>;
}
