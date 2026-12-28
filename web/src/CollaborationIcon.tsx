import type { CollaborationAction } from "./collaborationActions";

// Each outline fits the 18px lane marker. Invitations, acceptances and
// declines share a person outline; their action marks stay distinct in monochrome.
const person = "M10 9a3 3 0 1 0-6 0 3 3 0 0 0 6 0ZM2 18v-1a5 5 0 0 1 10 0v1";
const outlines: Record<CollaborationAction, string> = {
  ask_author: "M2 3h10v10H7l-4 4v-4H2z M5.4 6a1.6 1.6 0 1 1 2.6 1.2L7 8.4 M7 10.5h.01 M14 8h4m-2-2 2 2-2 2",
  result_threads: "M2 3h5v4H2z M13 3h5v4h-5z M4.5 7v3H15.5V7 M10 10v3 M6 13h8v4H6z",
  read_thread: "M2 3h12v5M2 3v11h3l3 3v-3h1 M5 6h6 M5 9h3 M16.7 12.8a3.2 3.2 0 1 1-6.4 0 3.2 3.2 0 1 1 6.4 0 M16 15l2 3",
  reply_thread: "M7 5H3v11h5l3 2v-2h6V5h-5 M10 8 7 5l3-3 M7 5h3a4 4 0 0 1 4 4 M6 12h8",
  followup_thread: "M4 5h9l-2-2 M13 5l-2 2 M16 15H7l2 2 M7 15l2-2 M2 8v4 M18 8v4 M8.5 9a1.5 1.5 0 1 1 2.5 1l-1 1 M10 12.4h.01",
  accept_thread: "M2 3h16v10h-7l-4 4v-4H2z M4.5 8l2 2 4-4 M9.5 9l1.5 1.5 4-4",
  close_thread: "M3 3h14v11h-5l-4 3v-3H3z M7.5 6l5 5 M12.5 6l-5 5",
  consultation_preserved: "M8 17H3V2h9l4 4v2 M11 2v5h5 M6 7h2 M6 10h3 M11 11h7v3q0 3-3.5 4Q11 17 11 14Z M13 14l1 1 2-2",
  capacity_offer: "M2.5 11a7.5 7.5 0 0 1 15 0 M5 9l1.5 1 M10 5.8V8 M15 9l-1.5 1 M10 15l-2.5-4 M8 17h4",
  capacity_reserved: "M2 5a6 2.5 0 1 0 12 0 6 2.5 0 1 0-12 0 M2 5v8q0 2.5 5 2.5 M2 9q0 2.5 5 2.5 M10 12h8v6h-8z M12 12v-2a2 2 0 0 1 4 0v2",
  idle_invite: "M2 10h3c5 0 4-5 9-5h3 M14 2l3 3-3 3 M5 10c5 0 4 5 9 5h3 M14 12l3 3-3 3",
  delivery_reused: "M10 17H3V3h8l3 3v3 M10 3v4h4 M6 8h1 M6 11h3 M9 14h9 M15 11l3 3-3 3",
  admin_replanned: "M3 17v-4q0-3 3-3h8 M11 7l3 3-3 3 M3 12V6a2 2 0 0 1 2-2h5 M14 2l4 4m0-4-4 4",
  sources: "M3 4h2v2H3z M8 5h9 M3 9h2v2H3z M8 10h9 M3 14h2v2H3z M8 15h9",
  read_draft: "M8 17H3V2h9l3 3v2 M11 2v4h4 M6 7h2 M6 10h2 M16 12.5a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0 M15 15l3 3",
  review_draft: "M3 3h14v11h-5l-4 4v-4H3z M6.5 8l2.5 2.5 4.5-5",
  author_request: "M3 16V3h8l3 3v2 M10 3v4h4 M6 8h2 M6 11h2 M18 12h-7l3-3 M11 12l3 3 M8 17H3",
  author_retry: "M3 9a7.5 7.5 0 1 1 1.5 5 M3 4v5h5 M9 7l5 3-5 3z",
  author_done: "M9 17H3V3h9l3 3v3 M11 3v4h4 M6 8h2 M6 11h3 M10 14l2.5 2.5L18 11",
  author_stopped: "M7 17H3V3h9l3 3v2 M11 3v4h4 M6 8h2 M6 11h1 M10 10h8v8h-8z M13 12.6v2.8 M15 12.6v2.8",
  read_source: "M9 2.5a6.5 6.5 0 1 0 0 13 6.5 6.5 0 1 0 0-13 M6 7.5h6M6 10.5h4 M13.7 13.7l4 4",
  review_source: "M8 3H3v14h7 M6 7h2 M6 10h2 M6 13h4 M12 6a2.7 2.7 0 1 1 4.1 2.3c-1.2.7-1.4 1-1.4 2.1 M14.7 13v.2",
  source_answer: "M8 3H3v14h7 M6 7h3 M6 10h2 M6 13h3 M13.5 7l-3 3 3 3 M11 10h4a2.5 2.5 0 0 1 2.5 2.5V15",
  message: "M3 3.5h14v10H9l-5 3.5v-3.5H3z M6 7h8 M6 10h5",
  notice: "M4 8h4l7-4v12l-7-4H4z M6 12l1.5 5h3l-2-5 M17 8v4",
  question: "M10 2.5a7 7 0 0 1 0 14H8l-4.5 2 1.2-4.4A7 7 0 0 1 10 2.5Z M8.2 7.3a2 2 0 1 1 3.2 1.6c-1.1.7-1.4 1.1-1.4 2 M10 13h.01",
  answer: "M8 4 2.5 9.5 8 15 M3 9.5h7a6 6 0 0 1 6 6v.5",
  proposal: "M7 13c0-2-2.5-2.8-2.5-6a5.5 5.5 0 0 1 11 0c0 3.2-2.5 4-2.5 6z M7.8 15.6h4.4 M9 18h2",
  accept: "m10 2 6.5 2.5v5.8c0 3.6-3.4 6.3-6.5 7.8-3.1-1.5-6.5-4.2-6.5-7.8V4.5z M6.8 9.8l2.1 2.1 4.5-4.6",
  cowork_invite: person + " M15 4v6 M12 7h6",
  cowork_accept: person + " M12 7l2.2 2.2 4-4.5",
  cowork_decline: person + " M13 5l4.5 4.5 M17.5 5 13 9.5",
  cowork_result: "M3 12v4.5h14V12 M10 2.5v9.2 M6.5 8.2l3.5 3.5 3.5-3.5",
  cowork_turn_started: "M2.5 7h15v10h-15z M7 7V4h6v3 M8.5 9.4l4 2.6-4 2.6z",
  cowork_turn_finished: "M3 16V4h5l2 2h6v2 M17 10v1a3.5 3.5 0 0 1-3.5 3.5H8 M10.5 11.5l-3 3 3 3.1",
  final_review: "M8.5 17H3V2.5h8l3 3v2 M6 6h3 M6 9h2 M15.5 12.5a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0Z M14.7 15.2l3.6 3.2",
  review_followup: "M8.5 17H3V3h11v4 M6 6h5 M6 9h3 M6 12h1 M10 14.5l5.8-5.8 2.5 2.5-5.8 5.8-3 .5z M14 10.5l2.5 2.5",
  dependency_refresh: "M2 2.5h4v4H2z M4 6.5v6a3 3 0 0 0 3 3h1 M17.5 10a5 5 0 1 0 .1 4 M17.5 6.5V10H14",
  open: "M8 4H3v12h5 M10 10h8 M15 7l3 3-3 3",
  close: "M3 10h8 M6 7l-3 3 3 3 M12 4h5v12h-5",
  read: "M1.5 10S4.8 4.7 10 4.7s8.5 5.3 8.5 5.3-3.3 5.3-8.5 5.3S1.5 10 1.5 10Z M12.1 10a2.1 2.1 0 1 0-4.2 0 2.1 2.1 0 0 0 4.2 0Z",
  resume: "M11.5 1.8 4.5 11H9l-1 7.2 7.5-10H11z",
  end_followup: "M3 3v7a4 4 0 0 0 4 4h7 M14 10v8",
  handoff: "M2 5h9v5H2z M8 13h9 M14 10l3 3-3 3",
  dispatch: "M8.5 2h3v3h-3z M10 5v4 M4.5 13V9h11v4 M2.5 13h4v4h-4z M13.5 13h4v4h-4z",
  create: "M3 3.5h10v13H3z M6 7h4 M6 10h2 M15.5 9.5v7 M12 13h7",
};

export function CollaborationIcon({ action, size = 16 }: { action: CollaborationAction; size?: number }) {
  return <svg className="collaboration-icon" data-action-icon={action} aria-hidden="true" focusable="false"
    width={size} height={size} viewBox="0 0 20 20" fill="none" stroke="currentColor"
    strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round"><path d={outlines[action]} /></svg>;
}
